use crate::input::{Input, InputInfo, find, placed, scene};
use crate::model::{InputConfig, InputId, OVERLAYS, OverlayConfig, Playlist, SourceSpec, TransitionConfig};
use crate::playlist::ListPlayer;
use crate::pressure::Pressure;
use crate::transition::Transition;
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use rl_core::{MemoryBudget, Rolling, Tick, Ticker, VideoFormat};
use rl_gpu::{Compositor, Draw, Fill, Rect, Target};
use rl_media::Player;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Cadence visée pour les vignettes : inutile de les rafraîchir à 50 i/s.
const THUMB_FPS: f64 = 12.0;
const THUMB: (u32, u32) = (320, 180);
/// Pour un multiview plein écran, il faut plus de détail et de fluidité.
const MONITOR_FPS: f64 = 30.0;
const MONITOR: (u32, u32) = (640, 360);
/// Un stinger qui n'a rien montré après ce délai est abandonné.
const STINGER_TIMEOUT: f32 = 1.0;
const BLACK_SECONDS: f32 = 1.0;
/// Plafond commun à toutes les images vidéo décodées d'avance.
pub const DEFAULT_BUDGET: usize = 512 << 20;

#[derive(Clone, Debug)]
pub enum Command {
    Add(InputId, SourceSpec),
    Remove(InputId),
    /// Change le fichier d'une entrée en gardant tous ses réglages.
    Replace(InputId, SourceSpec),
    /// Retire toutes les entrées et remet le mélangeur à zéro.
    Clear,
    Configure(InputId, Box<InputConfig>),
    Preview(Option<InputId>),
    /// Met une entrée directement à l'antenne, sans passer par l'aperçu.
    CutTo(Option<InputId>),
    /// Coupe franche : aperçu et programme s'échangent.
    Cut,
    /// Même échange, avec la transition choisie.
    Auto,
    SetTransition(TransitionConfig),
    /// Position de la barre de transition, 0..1.
    TBar(f32),
    FadeToBlack(bool),
    SetOverlay(usize, OverlayConfig),
    Overlay(usize, bool),
    /// Vignettes plus grandes et plus fluides, pour un multiview.
    Monitoring(bool),
    SetFormat(VideoFormat),
    Play(InputId, bool),
    Loop(InputId, bool),
    /// Change une playlist sans interrompre ce qui passe.
    Edit(InputId, Playlist),
    /// Passe à un fichier de la playlist.
    GoTo(InputId, usize),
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
    pub preview: Option<InputId>,
    pub program_target: Target,
    pub preview_target: Target,
    /// Avancement de la transition en cours.
    pub transition: Option<f32>,
    /// Fondu au noir demandé, et son niveau 0..1.
    pub black: (bool, f32),
    pub overlays: [bool; OVERLAYS],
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

    /// Rajoute une entrée d'un projet sous son numéro d'origine.
    pub fn restore(&self, id: InputId, spec: SourceSpec) {
        self.next_id.fetch_max(id.0 + 1, Relaxed);
        self.send(Command::Add(id, spec));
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

#[derive(Clone, Copy, Default)]
struct Overlay {
    config: OverlayConfig,
    on: bool,
    level: f32,
}

struct Worker {
    comp: Compositor,
    rx: Receiver<Command>,
    format: VideoFormat,
    ticker: Ticker,
    program: Option<InputId>,
    preview: Option<InputId>,
    transition: Option<Transition>,
    transition_config: TransitionConfig,
    overlays: [Overlay; OVERLAYS],
    black: bool,
    black_level: f32,
    monitoring: bool,
    target: Target,
    preview_target: Target,
    /// Ancienne et nouvelle image pendant une transition.
    mix: [Target; 2],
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
        let target = || comp.create_target(format.width, format.height);
        let (program, preview, mix) = (target(), target(), [target(), target()]);
        let window = format.rate.fps().round() as usize;
        Self {
            comp,
            rx,
            format,
            ticker: Ticker::new(format.rate),
            program: None,
            preview: None,
            transition: None,
            transition_config: TransitionConfig::default(),
            overlays: Default::default(),
            black: false,
            black_level: 0.0,
            monitoring: false,
            target: program,
            preview_target: preview,
            mix,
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
                self.inputs.push(Input::new(
                    id,
                    spec,
                    &self.comp,
                    self.thumb_size(),
                    &self.budget,
                    self.hardware,
                ));
            }
            Command::Remove(id) => {
                // Retirée en pleine transition : on garde celle qui reste.
                if let Some(t) = self.transition.take_if(|t| t.from == Some(id) || t.to == Some(id)) {
                    self.program = if t.to == Some(id) { t.from } else { t.to };
                }
                self.inputs.retain(|i| i.id != id);
                self.program.take_if(|p| *p == id);
                self.preview.take_if(|p| *p == id);
            }
            Command::Replace(id, spec) => {
                let mut new =
                    Input::new(id, spec, &self.comp, self.thumb_size(), &self.budget, self.hardware);
                if let Some(old) = self.input(id) {
                    new.config = std::mem::take(&mut old.config);
                    let looping = old.player.as_ref().is_some_and(|p| p.status().looping);
                    if let Some(p) = &mut new.player {
                        p.set_looping(looping);
                    }
                    *old = new;
                }
            }
            Command::Clear => {
                self.inputs.clear();
                (self.program, self.preview, self.transition) = (None, None, None);
                self.overlays = Default::default();
                self.transition_config = TransitionConfig::default();
            }
            Command::Configure(id, config) => {
                if let Some(i) = self.input(id) {
                    i.config = *config;
                }
            }
            Command::Preview(id) if self.showable(id) => self.preview = id,
            Command::CutTo(id) if self.showable(id) => {
                self.transition = None;
                self.program = id;
            }
            Command::Preview(_) | Command::CutTo(_) => {}
            Command::Cut => match self.transition.take() {
                // Pendant une transition, « couper » veut dire « finis tout de suite ».
                Some(t) => self.arrive(t),
                None => std::mem::swap(&mut self.program, &mut self.preview),
            },
            Command::Auto => match &mut self.transition {
                // La barre est lâchée en route : la fin se fait toute seule.
                Some(t) => t.manual = false,
                None => self.begin(false),
            },
            Command::SetTransition(config) => self.transition_config = config,
            Command::TBar(p) => self.t_bar(p),
            Command::FadeToBlack(on) => self.black = on,
            Command::SetOverlay(n, config) => {
                if let Some(o) = self.overlays.get_mut(n) {
                    o.config = config;
                }
            }
            Command::Overlay(n, on) => {
                if let Some(o) = self.overlays.get_mut(n) {
                    o.on = on;
                }
            }
            Command::Monitoring(on) if on != self.monitoring => {
                self.monitoring = on;
                let (w, h) = self.thumb_size();
                for i in &mut self.inputs {
                    i.thumb = self.comp.create_target(w, h);
                }
            }
            Command::Monitoring(_) => {}
            Command::SetFormat(format) if format != self.format => {
                log::info!("format programme : {}", format.label());
                let window = format.rate.fps().round() as usize;
                let target = || self.comp.create_target(format.width, format.height);
                (self.target, self.preview_target, self.mix) = (target(), target(), [target(), target()]);
                self.ticker = Ticker::new(format.rate);
                self.format = format;
                self.work = Rolling::new(window);
                self.late = Rolling::new(window);
                self.interval = Rolling::new(window);
                self.last_frame = None;
            }
            Command::SetFormat(_) => {}
            Command::Play(id, on) => {
                self.with_player(id, |p| p.set_playing(on));
                self.with_list(id, |l| l.set_playing(on));
            }
            Command::Loop(id, on) => {
                self.with_player(id, |p| p.set_looping(on));
                self.with_list(id, |l| l.set_looping(on));
            }
            Command::Edit(id, list) => {
                if let Some(i) = self.input(id).filter(|i| i.list.is_some()) {
                    i.spec = SourceSpec::List(list.clone());
                }
                self.with_list(id, |l| l.edit(list));
            }
            Command::GoTo(id, n) => self.with_list(id, |l| l.go_to(n)),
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

    fn with_list(&mut self, id: InputId, f: impl FnOnce(&mut ListPlayer)) {
        if let Some(l) = self.input(id).and_then(|i| i.list.as_mut()) {
            f(l);
        }
    }

    /// Existe et a une image à montrer (ou le noir).
    fn showable(&mut self, id: Option<InputId>) -> bool {
        id.is_none_or(|id| self.input(id).is_some_and(|i| i.has_picture()))
    }

    fn thumb_size(&self) -> (u32, u32) {
        if self.monitoring { MONITOR } else { THUMB }
    }

    fn begin(&mut self, manual: bool) {
        if self.preview == self.program {
            return;
        }
        let t = Transition {
            from: self.program,
            to: self.preview,
            config: self.transition_config,
            progress: 0.0,
            manual,
            elapsed: 0.0,
        };
        if t.is_stinger() {
            self.with_player(t.config.stinger.unwrap(), |p| {
                p.set_looping(false);
                p.seek(0.0);
            });
        }
        self.transition = Some(t);
    }

    fn arrive(&mut self, t: Transition) {
        self.program = t.to;
        // L'aperçu reçoit l'ancien programme, sauf si autre chose a été préparé.
        if self.preview == t.to {
            self.preview = t.from;
        }
    }

    fn t_bar(&mut self, p: f32) {
        if self.transition.is_none() && p > 0.0 {
            self.begin(true);
        }
        let Some(t) = &mut self.transition else { return };
        t.manual = true;
        t.progress = p.clamp(0.0, 1.0);
        if p >= 1.0 {
            let t = self.transition.take().unwrap();
            self.arrive(t);
        } else if p <= 0.0 {
            self.transition = None;
        }
    }

    fn advance(&mut self, dt: Duration) {
        let dt = dt.as_secs_f32();
        self.follow_stinger();
        if let Some(t) = self.transition.as_mut()
            && t.advance(dt)
        {
            let t = self.transition.take().unwrap();
            self.arrive(t);
        }
        let toward = |level: f32, on: bool, seconds: f32| {
            let step = if seconds > 0.0 { dt / seconds } else { 1.0 };
            (level + if on { step } else { -step }).clamp(0.0, 1.0)
        };
        self.black_level = toward(self.black_level, self.black, BLACK_SECONDS);
        for o in &mut self.overlays {
            let on = o.on && o.config.source.is_some();
            o.level = toward(o.level, on, o.config.fade_ms as f32 / 1000.0);
        }
        self.update_on_air();
        for input in &mut self.inputs {
            input.advance(dt as f64);
        }
    }

    /// Cale la transition sur la lecture réelle du stinger.
    fn follow_stinger(&mut self) {
        let Some(t) = self.transition.filter(Transition::is_stinger) else { return };
        let status = find(&self.inputs, t.config.stinger).and_then(|i| i.player.as_ref()).map(|p| p.status());
        let started = status.as_ref().is_some_and(|s| s.playing && s.position > 0.0);
        let progress = match status {
            Some(s) if s.ended => 1.0,
            Some(s) if started => {
                let duration = s.info.as_ref().map_or(0.0, |i| i.duration).max(0.001);
                // Jamais 1 avant la fin réelle : la dernière image doit passer.
                (s.position / duration).min(0.999) as f32
            }
            _ if t.elapsed > STINGER_TIMEOUT => {
                log::warn!("stinger sans image : coupe franche");
                1.0
            }
            _ => 0.0,
        };
        if let Some(t) = &mut self.transition {
            t.progress = progress;
        }
    }

    /// Une vidéo démarre en arrivant à l'antenne et s'arrête en la quittant.
    /// Entre les deux, les commandes manuelles sont respectées.
    fn update_on_air(&mut self) {
        let mut roots = vec![self.program];
        let mut stinger = None;
        if let Some(t) = &self.transition {
            roots.push(t.to);
            stinger = t.config.stinger.filter(|_| t.is_stinger());
        }
        let mut on_air: HashSet<InputId> = stinger.into_iter().collect();
        on_air.extend(self.overlays.iter().filter(|o| o.level > 0.0 || o.on).filter_map(|o| o.config.source));
        for root in roots.into_iter().flatten() {
            on_air.insert(root);
            if let Some(i) = find(&self.inputs, Some(root)) {
                on_air.extend(i.config.layers.iter().filter(|l| l.visible).map(|l| l.source));
            }
        }
        let armed = self.transition_config.stinger;
        for i in &mut self.inputs {
            let now = on_air.contains(&i.id);
            if let Some(p) = i.player.as_mut().filter(|_| now != i.on_air) {
                p.set_playing(now);
                if !now && armed == Some(i.id) {
                    // Rembobiné d'avance : le prochain lancement est immédiat.
                    p.seek(0.0);
                }
            }
            if let Some(l) = i.list.as_mut().filter(|_| now != i.on_air) {
                l.set_playing(now);
            }
            i.on_air = now;
            i.set_tally(now, self.preview == Some(i.id));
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
        let inputs = &self.inputs;
        let mut passes: Vec<(&Target, Vec<Draw>)> =
            vec![(&self.preview_target, scene(inputs, self.preview, aspect, seconds))];

        let mut program = match &self.transition {
            None => scene(inputs, self.program, aspect, seconds),
            Some(t) if t.is_stinger() => stinger(inputs, t, aspect, seconds),
            Some(t) => {
                // Deux images complètes d'abord : un fondu calque par calque
                // laisserait voir l'arrière-plan au travers.
                passes.push((&self.mix[0], scene(inputs, t.from, aspect, seconds)));
                passes.push((&self.mix[1], scene(inputs, t.to, aspect, seconds)));
                let (a, b) = t.pieces();
                [(a, &self.mix[0]), (b, &self.mix[1])]
                    .into_iter()
                    .map(|((rect, crop, opacity), target)| Draw {
                        crop,
                        opacity,
                        ..Draw::new(Fill::Target(target), rect)
                    })
                    .collect()
            }
        };
        for o in self.overlays.iter().filter(|o| o.level > 0.0) {
            if let Some(i) = find(inputs, o.config.source) {
                program.extend(placed(i, &o.config.placement, aspect, seconds).into_iter().map(|mut d| {
                    d.opacity *= o.level;
                    d
                }));
            }
        }
        if self.black_level > 0.0 {
            let mut d = Draw::new(Fill::Color([0.0, 0.0, 0.0, 1.0]), Rect::FULL);
            d.opacity = self.black_level;
            program.push(d);
        }
        passes.push((&self.target, program));

        // Les vignettes sont réparties sur plusieurs images pour lisser la charge.
        let fps = if self.monitoring { MONITOR_FPS } else { THUMB_FPS };
        let every = (self.format.rate.fps() / fps).round().max(1.0) as u64;
        for (n, input) in inputs.iter().enumerate() {
            if (tick.index + n as u64).is_multiple_of(every) {
                passes.push((&input.thumb, scene(inputs, Some(input.id), 16.0 / 9.0, seconds)));
            }
        }
        self.comp.render(&passes);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            format: self.format,
            program: self.program,
            preview: self.preview,
            program_target: self.target.clone(),
            preview_target: self.preview_target.clone(),
            transition: self.transition.map(|t| t.progress),
            black: (self.black, self.black_level),
            overlays: self.overlays.map(|o| o.on),
            inputs: self.inputs.iter().map(Input::info).collect(),
            stats: self.stats,
        }
    }
}

/// La coupe se fait sous la vidéo, à l'instant choisi.
fn stinger<'a>(inputs: &'a [Input], t: &Transition, aspect: f32, seconds: f32) -> Vec<Draw<'a>> {
    let video = find(inputs, t.config.stinger);
    let status = video.and_then(|i| i.player.as_ref()).map(|p| p.status());
    let position = status.map_or(0.0, |s| if s.playing || s.ended { s.position } else { 0.0 });
    let past = position * 1000.0 >= t.config.stinger_cut_ms as f64;
    let mut draws = scene(inputs, if past { t.to } else { t.from }, aspect, seconds);
    // Avant la première image, la texture montre encore la fin du passage précédent.
    if position > 0.0 {
        draws.extend(video.into_iter().flat_map(|i| placed(i, &i.config.placement, aspect, seconds)));
    }
    draws
}
