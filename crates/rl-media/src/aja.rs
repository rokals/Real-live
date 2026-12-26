use crate::capture::{CaptureDevice, CaptureSpec, Driver};
use crate::frame::from_card;
use crate::live::{Intake, Signal, Sink};
use crate::output::{Destination, Format, Output, Packer, Shot, copy_rows};
use ffmpeg_next::format::Pixel;
use rl_aja::{Capture, OpenError, Read};
use std::time::Duration;

pub(crate) fn devices() -> Vec<CaptureDevice> {
    let port = |p: rl_aja::Port| CaptureDevice { driver: Driver::Aja, id: p.id, name: p.name };
    rl_aja::ports().into_iter().map(port).collect()
}

pub(crate) fn read(spec: &CaptureSpec, sink: &Sink) -> Result<(), String> {
    let mut intake = Intake::new(sink);
    let mut pixels = Vec::new();
    while !sink.stopped() {
        let mut card = match Capture::open(&spec.id) {
            Ok(c) => c,
            Err(OpenError::NoSignal) => {
                sink.signal(Signal::Silent);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            Err(OpenError::Failed(e)) => return Err(e),
        };
        let (info, voices) = (card.info(), card.voices());
        log::info!("{} : signal {}×{}", spec.name, info.width, info.height);
        pixels.resize(info.bytes(), 0);
        while !sink.stopped() {
            let sound = |s: &[i32]| {
                let value = |n: usize, c: usize| s[n * voices + c] as f32 / (1u32 << 31) as f32;
                sink.ear.pick(48_000, s.len() / voices.max(1), voices, value);
            };
            match card.read(&mut pixels, sound) {
                Read::Frame => {
                    let size = (info.width as u32, info.height as u32);
                    let frame =
                        from_card(Pixel::UYVY422, size, &pixels, info.stride as usize, info.top_first());
                    if let Some(f) = frame {
                        intake.push(f);
                    }
                }
                // La lecture attend déjà l'image suivante dans la carte.
                Read::Nothing => {}
                Read::Changed => break,
            }
        }
    }
    Ok(())
}

pub(crate) fn outputs() -> Vec<Destination> {
    rl_aja::outputs().into_iter().map(|p| Destination::Aja { id: p.id, name: p.name }).collect()
}

/// Émission vers une carte, dans le format exact du programme.
pub(crate) struct Playback {
    id: String,
    card: Option<(rl_aja::Playback, Format)>,
    packer: Packer,
    pixels: Vec<u8>,
}

impl Playback {
    pub fn open(id: &str) -> Self {
        Self { id: id.into(), card: None, packer: Packer::default(), pixels: Vec::new() }
    }
}

impl Output for Playback {
    fn send(&mut self, shot: Shot) -> Result<(), String> {
        let format = shot.format();
        if self.card.as_ref().is_none_or(|c| c.1 != format) {
            self.card = None;
            let card = rl_aja::Playback::open(&self.id, (shot.width, shot.height), shot.rate)?;
            self.card = Some((card, format));
        }
        let Some((card, _)) = &mut self.card else { return Ok(()) };
        let picture = self.packer.run(&shot, Pixel::UYVY422)?;
        let info = card.info();
        let (row, stride) = (shot.width as usize * 2, info.stride as usize);
        self.pixels.resize(info.bytes(), 0);
        copy_rows(picture.data(0), picture.stride(0), &mut self.pixels, stride, row);
        if card.write(&self.pixels) { Ok(()) } else { Err("la carte ne répond plus".into()) }
    }
}
