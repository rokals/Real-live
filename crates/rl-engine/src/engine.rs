use crate::input::{Input, InputId, InputInfo, SourceSpec};
use crate::pressure::Pressure;
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use rl_core::{MemoryBudget, Rolling, Tick, Ticker, VideoFormat};
use rl_gpu::{Compositor, Draw, Target};
use rl_media::Player;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Cadence visée pour les vignettes : inutile de les rafraîchir à 50 i/s.
const THUMB_FPS: f64 = 12.0;
/// Plafond commun à toutes les images vidéo décodées d'avance.
pub const DEFAULT_BUDGET: usize = 512 << 20;

#[derive(Clone, Debug)]
pub enum Command {
    Add(InputId, SourceSpec),
    Remove(InputId),
    /// Met une entrée à l'antenne (coupe franche), ou le noir.
    Cut(Option<InputId>),
    SetFormat(VideoFormat),
    Play(InputId, bool),
    Loop(InputId, bool),
    /// Position en secondes dans le média.
    Seek(InputId, f64),
    /// Plafond des images décodées d'avance, en octets.
    SetBudget(usize),
    /// Vaut pour les vidéos ouvertes ensuite.
    SetHardwareDecoding(bool),
    ResetStats,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub frames: u64,
    /// Images perdues faute de temps (processeur ou carte graphique en retard).
    pub dropped: u64,
    pub fps: f32,
    /// Temps de travail de la dernière image, en ms.
    pub last_ms: f32,
    /// Temps de travail du moteur par image, en ms.
    pub work_ms: f32,
    pub work_ms_max: f32,
    /// Plus gros retard récent au réveil, en ms.
    pub jitter_ms: f32,
    /// Mémoire des images décodées d'avance, en octets.
    pub buffered: usize,
    pub budget: usize,
    /// L'interface est redessinée une image sur `ui_divider`.
    pub ui_divider: u64,
}

/// Photo cohérente de l'état du moteur à une image donnée.
#[derive(Clone)]
pub struct Snapshot {
    pub format: VideoFormat,
    pub program: Option<InputId>,
    pub program_view: wgpu::TextureView,
    pub program_target: Target,
    pub inputs: Vec<InputInfo>,
    pub stats: Stats,
}

pub struct Engine {
    tx: Option<Sender<Command>>,
    snapshot: Arc<Mutex<Arc<Snapshot>>>,
    next_id: AtomicU32,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Démarre le moteur. `on_frame` est appelé après chaque image, ou moins
    /// souvent si la machine peine : c'est le signal pour redessiner l'interface.
    pub fn start(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: VideoFormat,
        on_frame: impl Fn() + Send + 'static,
    ) -> Self {
        rl_media::init();
        let comp = Compositor::new(device, queue);
        let (tx, rx) = unbounded();
        let worker = Worker::new(comp, format, rx);
        let snapshot = Arc::new(Mutex::new(Arc::new(worker.snapshot())));
        let shared = snapshot.clone();
        let thread = std::thread::Builder::new()
            .name("moteur".into())
            .spawn(move || worker.run(shared, on_frame))
            .expect("création du fil moteur");
        Self { tx: Some(tx), snapshot, next_id: AtomicU32::new(1), thread: Some(thread) }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn send(&self, command: Command) {
        if let Some(tx) = &self.tx {
            // Échoue seulement si le moteur est mort : `is_alive` le signale.
            let _ = tx.send(command);
        }
    }

    pub fn add(&self, spec: SourceSpec) -> InputId {
        let id = InputId(self.next_id.fetch_add(1, Relaxed));
        self.send(Command::Add(id, spec));
        id
    }

    pub fn is_alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    comp: Compositor,
    rx: Receiver<Command>,
    format: VideoFormat,
    ticker: Ticker,
    program: Option<InputId>,
    target: Target,
    inputs: Vec<Input>,
    budget: MemoryBudget,
    hardware: bool,
    /// Images restantes avant de compter les pertes : le démarrage est toujours chahuté.
    warm_up: u32,
    pressure: Pressure,
    /// Images perdues à la dernière évaluation de la charge.
    dropped_before: u64,
    stats: Stats,
    work: Rolling,
    late: Rolling,
    interval: Rolling,
    last_frame: Option<Instant>,
}

impl Worker {
    fn new(comp: Compositor, format: VideoFormat, rx: Receiver<Command>) -> Self {
        let target = comp.create_target(format.width, format.height);
        let window = format.rate.fps().round() as usize;
        Self {
            comp,
            rx,
            format,
            ticker: Ticker::new(format.rate),
            program: None,
            target,
            inputs: Vec::new(),
            budget: MemoryBudget::new(DEFAULT_BUDGET),
            hardware: false,
            warm_up: window as u32,
            pressure: Pressure::default(),
            dropped_before: 0,
            stats: Stats::default(),
            work: Rolling::new(window),
            late: Rolling::new(window),
            interval: Rolling::new(window),
            last_frame: None,
        }
    }

    fn run(mut self, shared: Arc<Mutex<Arc<Snapshot>>>, on_frame: impl Fn()) {
        loop {
            let tick = self.ticker.wait();
            let begin = Instant::now();
            loop {
                match self.rx.try_recv() {
                    Ok(c) => self.apply(c),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let mut dropped = tick.skipped;
            // Les vidéos avancent du temps réellement écoulé, même si une image
            // est perdue : elles ne ralentissent jamais.
            let dt = self.format.rate.time_of(tick.skipped + 1);
            self.advance(dt);
            if self.comp.ready() {
                self.render(tick);
                self.stats.frames += 1;
                if let Some(last) = self.last_frame.replace(begin) {
                    self.interval.push((begin - last).as_secs_f32());
                }
            } else {
                dropped += 1;
            }
            if self.warm_up > 0 {
                self.warm_up -= 1;
            } else {
                self.stats.dropped += dropped;
            }
            self.stats.last_ms = begin.elapsed().as_secs_f32() * 1000.0;
            self.work.push(self.stats.last_ms);
            self.late.push(tick.late.as_secs_f32() * 1000.0);
            let mean = self.interval.mean();
            self.stats.fps = if mean > 0.0 { 1.0 / mean } else { 0.0 };
            self.stats.work_ms = self.work.mean();
            self.stats.work_ms_max = self.work.max();
            self.stats.jitter_ms = self.late.max();
            self.stats.buffered = self.budget.used();
            self.stats.budget = self.budget.limit();
            let fps = self.format.rate.fps();
            if self.warm_up == 0 && tick.index.is_multiple_of(fps.round() as u64) {
                let dropped = self.stats.dropped.saturating_sub(self.dropped_before);
                self.dropped_before = self.stats.dropped;
                self.pressure.update(self.stats.work_ms * fps as f32 / 1000.0, dropped);
            }
            self.stats.ui_divider = self.pressure.divider();
            let snapshot = Arc::new(self.snapshot());
            // L'ancienne photo est lâchée hors du verrou.
            let _old = std::mem::replace(&mut *shared.lock().unwrap(), snapshot);
            if tick.index.is_multiple_of(self.stats.ui_divider) {
                on_frame();
            }
        }
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Add(id, spec) => {
                log::info!("entrée {} : {spec:?}", id.0);
                self.inputs.push(Input::new(id, spec, &self.comp, &self.budget, self.hardware));
            }
            Command::Remove(id) => {
                self.inputs.retain(|i| i.id != id);
                if self.program == Some(id) {
                    self.program = None;
                }
            }
            Command::Cut(id) => {
                if id == self.program || id.is_some_and(|id| !self.input(id).is_some_and(|i| i.has_picture()))
                {
                    return;
                }
                // Une vidéo démarre en arrivant à l'antenne et s'arrête en la quittant.
                if let Some(p) = self.program.and_then(|id| self.input(id)?.player.as_mut()) {
                    p.set_playing(false);
                }
                if let Some(p) = id.and_then(|id| self.input(id)?.player.as_mut()) {
                    p.set_playing(true);
                }
                self.program = id;
            }
            Command::SetFormat(format) if format != self.format => {
                log::info!("format programme : {}", format.label());
                let window = format.rate.fps().round() as usize;
                self.target = self.comp.create_target(format.width, format.height);
                self.ticker = Ticker::new(format.rate);
                self.format = format;
                self.work = Rolling::new(window);
                self.late = Rolling::new(window);
                self.interval = Rolling::new(window);
                self.last_frame = None;
            }
            Command::SetFormat(_) => {}
            Command::Play(id, on) => self.with_player(id, |p| p.set_playing(on)),
            Command::Loop(id, on) => self.with_player(id, |p| p.set_looping(on)),
            Command::Seek(id, to) => self.with_player(id, |p| p.seek(to)),
            Command::SetBudget(bytes) => self.budget.set_limit(bytes),
            Command::SetHardwareDecoding(on) => self.hardware = on,
            Command::ResetStats => {
                self.stats.dropped = 0;
                self.stats.frames = 0;
            }
        }
    }

    fn input(&mut self, id: InputId) -> Option<&mut Input> {
        self.inputs.iter_mut().find(|i| i.id == id)
    }

    fn with_player(&mut self, id: InputId, f: impl FnOnce(&mut Player)) {
        if let Some(p) = self.input(id).and_then(|i| i.player.as_mut()) {
            f(p);
        }
    }

    fn advance(&mut self, dt: Duration) {
        for input in &mut self.inputs {
            input.advance(dt.as_secs_f64());
        }
    }

    fn render(&mut self, tick: Tick) {
        for input in &mut self.inputs {
            input.upload(&self.comp);
        }
        let seconds = self.format.rate.time_of(tick.index).as_secs_f64();
        // Bouclé pour garder la précision du flottant 32 bits pendant des jours.
        let seconds = (seconds % 3600.0) as f32;
        let aspect = self.format.aspect();
        let program = self.inputs.iter().find(|i| Some(i.id) == self.program);
        let mut passes: Vec<(&Target, Vec<Draw>)> =
            vec![(&self.target, program.map(|i| i.draws(aspect, seconds)).unwrap_or_default())];
        // Les vignettes sont réparties sur plusieurs images pour lisser la charge.
        let every = (self.format.rate.fps() / THUMB_FPS).round().max(1.0) as u64;
        for (n, input) in self.inputs.iter().enumerate() {
            if (tick.index + n as u64).is_multiple_of(every) {
                passes.push((&input.thumb, input.draws(16.0 / 9.0, seconds)));
            }
        }
        self.comp.render(&passes);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            format: self.format,
            program: self.program,
            program_view: self.target.view.clone(),
            program_target: self.target.clone(),
            inputs: self.inputs.iter().map(Input::info).collect(),
            stats: self.stats,
        }
    }
}
