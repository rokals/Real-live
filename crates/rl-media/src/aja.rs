use crate::capture::{CaptureDevice, CaptureSpec, Driver};
use crate::frame::from_card;
use crate::live::{Intake, Signal, Sink};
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
        let info = card.info();
        log::info!("{} : signal {}×{}", spec.name, info.width, info.height);
        pixels.resize(info.bytes(), 0);
        while !sink.stopped() {
            match card.read(&mut pixels) {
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
