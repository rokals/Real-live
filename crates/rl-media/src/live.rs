//! Sources en direct : on montre l'image la plus fraîche, on n'attend jamais.
use crate::capture::{self, CaptureSpec, Driver};
use crate::convert::Converter;
use crate::deinterlace::{Deinterlacer, is_interlaced};
use crate::frame::VideoFrame;
use crate::isolated::{self, Outlet};
use ffmpeg_next::{Rational, frame};
use rl_audio::{Bridge, Channels, Frame, Microphone, RATE, SpeakerState};
use rl_core::Hold;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Images gardées : assez pour absorber l'irrégularité de la carte, pas plus,
/// car chacune ajoute du retard à l'antenne.
const DEPTH: usize = 2;
/// Sans image depuis ce délai, il n'y a plus de signal.
const SILENCE: Duration = Duration::from_millis(1500);
const RETRY: Duration = Duration::from_secs(1);
const MAX_SIDE: u32 = 8192;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Signal {
    Connecting,
    Live,
    /// Appareil ouvert, mais aucune image n'arrive.
    Silent,
    /// Appareil absent ou refusé ; on réessaie tout seul.
    Lost(String),
}

#[derive(Clone, Debug)]
pub struct LiveStatus {
    pub signal: Signal,
    pub width: u32,
    pub height: u32,
    /// Cadence réellement reçue, après désentrelacement.
    pub fps: f32,
    pub interlaced: bool,
    pub aspect: f32,
    /// Images reçues mais jamais montrées, faute de place.
    pub skipped: u64,
}

struct State {
    queue: VecDeque<VideoFrame>,
    status: LiveStatus,
    last: Option<Instant>,
    /// Début et nombre d'images de la mesure de cadence en cours.
    window: (Instant, u32),
}

/// Avance gardée sur le son intégré d'une source, en secondes.
const SOUND_AHEAD: f64 = 0.02;

/// Point d'arrivée du son intégré d'une source, depuis n'importe quel fil.
#[derive(Clone)]
pub(crate) struct Ear(Arc<EarState>);

struct EarState {
    bridge: Bridge,
    rate: AtomicU32,
    heard: AtomicBool,
    channels: Channels,
    outlet: Option<Arc<Outlet>>,
}

impl Ear {
    fn new(channels: Channels, outlet: Option<Arc<Outlet>>) -> Self {
        let bridge = Bridge::new(SOUND_AHEAD);
        Self(Arc::new(EarState {
            bridge,
            rate: AtomicU32::new(RATE),
            heard: AtomicBool::new(false),
            channels,
            outlet,
        }))
    }

    pub fn push(&self, rate: u32, frames: &[Frame]) {
        if rate == 0 || frames.is_empty() {
            return;
        }
        if let Some(o) = &self.0.outlet {
            return o.heard(rate, frames);
        }
        if self.0.rate.swap(rate, Relaxed) != rate {
            self.0.bridge.set_rates(rate, RATE);
        }
        self.0.bridge.push(frames);
        self.0.heard.store(true, Relaxed);
    }

    /// `value(échantillon, voie)`, pour les sources à plusieurs voies.
    pub fn pick(&self, rate: u32, frames: usize, channels: usize, value: impl Fn(usize, usize) -> f32) {
        let block: Vec<_> = (0..frames).map(|n| self.0.channels.pick(channels, |c| value(n, c))).collect();
        self.push(rate, &block);
    }
}

/// Point d'arrivée des images d'un appareil, quel que soit son pilote.
pub(crate) struct Sink {
    state: Mutex<State>,
    stop: AtomicBool,
    program: AtomicBool,
    preview: AtomicBool,
    only_changes: AtomicBool,
    only_sound: AtomicBool,
    pub ear: Ear,
    outlet: Option<Arc<Outlet>>,
}

impl Sink {
    /// `outlet` : dans un processus de lecture, tout repart par là.
    pub fn new(channels: Channels, outlet: Option<Arc<Outlet>>) -> Self {
        Self {
            state: Mutex::new(State {
                queue: VecDeque::new(),
                status: LiveStatus {
                    signal: Signal::Connecting,
                    width: 0,
                    height: 0,
                    fps: 0.0,
                    interlaced: false,
                    aspect: 16.0 / 9.0,
                    skipped: 0,
                },
                last: None,
                window: (Instant::now(), 0),
            }),
            stop: AtomicBool::new(false),
            program: AtomicBool::new(false),
            preview: AtomicBool::new(false),
            only_changes: AtomicBool::new(false),
            only_sound: AtomicBool::new(false),
            ear: Ear::new(channels, outlet.clone()),
            outlet,
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
    }

    pub fn set_tally(&self, program: bool, preview: bool) {
        self.program.store(program, Relaxed);
        self.preview.store(preview, Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }

    /// (à l'antenne, en aperçu)
    pub fn tally(&self) -> (bool, bool) {
        (self.program.load(Relaxed), self.preview.load(Relaxed))
    }

    /// La source n'envoie une image que lorsqu'elle change : son silence est normal.
    pub fn only_changes(&self) {
        if let Some(o) = &self.outlet {
            o.only_changes();
        }
        self.only_changes.store(true, Relaxed);
    }

    /// Aucune image ne viendra jamais : c'est une radio, pas une caméra.
    pub fn only_sound(&self) {
        if let Some(o) = &self.outlet {
            return o.only_sound();
        }
        self.only_sound.store(true, Relaxed);
        self.signal(Signal::Live);
    }

    pub fn signal(&self, signal: Signal) {
        if let Some(o) = &self.outlet {
            return o.signal(signal);
        }
        self.state.hold().status.signal = signal;
    }

    pub fn store(&self, frame: VideoFrame, aspect: f32, interlaced: bool) {
        if let Some(o) = &self.outlet {
            return o.live(&frame, aspect, interlaced);
        }
        let (width, height) = frame.size();
        let now = Instant::now();
        let mut old = None;
        let mut s = self.state.hold();
        if s.queue.len() >= DEPTH {
            old = s.queue.pop_front();
            s.status.skipped += 1;
        }
        s.queue.push_back(frame);
        s.last = Some(now);
        s.window.1 += 1;
        let elapsed = now - s.window.0;
        if elapsed >= Duration::from_secs(1) {
            s.status.fps = s.window.1 as f32 / elapsed.as_secs_f32();
            s.window = (now, 0);
        }
        let st = &mut s.status;
        (st.signal, st.width, st.height, st.aspect, st.interlaced) =
            (Signal::Live, width, height, aspect, interlaced);
        drop(s);
        drop(old);
    }
}

/// Prépare les images brutes d'un appareil : désentrelacement puis format GPU.
pub(crate) struct Intake<'a> {
    sink: &'a Sink,
    converter: Converter,
    deinterlacer: Option<Deinterlacer>,
    count: i64,
}

impl<'a> Intake<'a> {
    pub fn new(sink: &'a Sink) -> Self {
        Self { sink, converter: Converter::default(), deinterlacer: None, count: 0 }
    }

    pub fn push(&mut self, mut raw: frame::Video) {
        let ratio = raw.aspect_ratio();
        let sar =
            if ratio.numerator() > 0 && ratio.denominator() > 0 { f64::from(ratio) as f32 } else { 1.0 };
        let aspect = raw.width() as f32 * sar / raw.height().max(1) as f32;
        let interlaced = is_interlaced(&raw);
        // Une fois lancé, le désentrelaceur garde la main : une image marquée
        // progressive au milieu ne doit pas doubler celles qu'il retient.
        if !interlaced && self.deinterlacer.is_none() {
            return self.finish(raw, aspect, false);
        }
        self.count += 1;
        raw.set_pts(Some(self.count));
        if self.deinterlacer.as_ref().is_none_or(|d| !d.fits(&raw)) {
            match Deinterlacer::new(&raw, Rational::new(1, 25)) {
                Ok(d) => self.deinterlacer = Some(d),
                Err(e) => {
                    log::warn!("désentrelacement impossible : {e}");
                    return self.finish(raw, aspect, true);
                }
            }
        }
        match self.deinterlacer.as_mut().unwrap().feed(&raw) {
            Ok(frames) => {
                for (f, _) in frames {
                    self.finish(f, aspect, true);
                }
            }
            Err(e) => log::warn!("désentrelacement : {e}"),
        }
    }

    fn finish(&mut self, frame: frame::Video, aspect: f32, interlaced: bool) {
        match self.converter.run(frame, MAX_SIDE) {
            Ok(f) => self.sink.store(f, aspect, interlaced),
            Err(e) => log::warn!("conversion : {e}"),
        }
    }
}

/// Entrée en direct. L'appareil est lu sur son propre fil.
pub struct Live {
    sink: Arc<Sink>,
    /// Carte son qui accompagne l'image, ou qui est toute la source.
    card: Option<Microphone>,
    /// Il n'y a que la carte son.
    alone: bool,
}

impl Live {
    pub fn open(spec: CaptureSpec) -> Self {
        let sink = Arc::new(Sink::new(spec.channels, None));
        if spec.driver == Driver::Sound {
            let card = Some(Microphone::open(spec.id, spec.channels));
            return Self { sink, card, alone: true };
        }
        let card = spec.sound.as_ref().map(|s| Microphone::open(s.id.clone(), spec.channels));
        let worker = sink.clone();
        let spawned = std::thread::Builder::new().name("capture".into()).spawn(move || {
            if isolated::live(&spec, &worker).is_err() {
                keep_reading(&spec, &worker);
            }
        });
        if let Err(e) = spawned {
            sink.signal(Signal::Lost(e.to_string()));
        }
        Self { sink, card, alone: false }
    }

    /// Image suivante à montrer, s'il y en a une nouvelle.
    pub fn advance(&mut self) -> Option<VideoFrame> {
        let mut s = self.sink.state.hold();
        if s.status.signal == Signal::Live && s.last.is_some_and(|t| t.elapsed() > SILENCE) {
            if !self.sink.only_changes.load(Relaxed) {
                s.status.signal = Signal::Silent;
            }
            s.status.fps = 0.0;
        }
        s.queue.pop_front()
    }

    /// Son du moment. Rend faux si la source n'en a pas.
    pub fn sound(&self, out: &mut [Frame]) -> bool {
        match &self.card {
            Some(c) => c.pull(out),
            None if self.sink.ear.0.heard.load(Relaxed) => self.sink.ear.0.bridge.pull(out),
            None => return false,
        }
        true
    }

    pub fn has_sound(&self) -> bool {
        self.card.is_some() || self.sink.ear.0.heard.load(Relaxed)
    }

    /// Faux pour un micro ou une radio.
    pub fn has_picture(&self) -> bool {
        !self.alone && !self.sink.only_sound.load(Relaxed)
    }

    /// Prévient la source, si elle sait l'afficher (voyant d'une caméra NDI).
    pub fn set_tally(&self, program: bool, preview: bool) {
        self.sink.set_tally(program, preview);
    }

    pub fn status(&self) -> LiveStatus {
        let mut status = self.sink.state.hold().status.clone();
        if let (true, Some(card)) = (self.alone, &self.card) {
            status.signal = match card.state() {
                SpeakerState::Opening => Signal::Connecting,
                SpeakerState::Playing(_) => Signal::Live,
                SpeakerState::Failed(e) => Signal::Lost(e),
            };
        }
        status
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.sink.stop();
    }
}

/// Ouvre l'appareil et recommence tant qu'il le faut : un câble débranché en
/// plein show doit se rebrancher sans toucher au logiciel.
pub(crate) fn keep_reading(spec: &CaptureSpec, sink: &Sink) {
    let mut last = String::new();
    while !sink.stopped() {
        let error = match capture::read(spec, sink) {
            Ok(()) => return,
            Err(e) => e,
        };
        if error != last {
            log::warn!("{} : {error}", spec.name);
        }
        last.clone_from(&error);
        sink.signal(Signal::Lost(error));
        let until = Instant::now() + RETRY;
        while Instant::now() < until && !sink.stopped() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
