use crate::input::{Input, InputInfo, add_scene, clean, find, scene};
use crate::mixer::{Mix, MixInfo, Mixer};
use crate::model::{InputConfig, InputId, MIXES, Playlist, Route, SourceSpec};
use crate::model::{Listen, SpeakerConfig};
use crate::playlist::ListPlayer;
use crate::pressure::Pressure;
use crate::recording::{Recording, RecordingState, RecordingStatus, Recordist};
use crate::sender::{Outgoing, Sending, SendingStatus};
use crate::sound::{Sound, SpeakerStatus};
use crate::streaming::{Streamer, Streaming, StreamingStatus};
use crate::timer::{Running, Timer, TimerOrder};
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use rl_audio::Frame;
use rl_core::Hold;
use rl_core::{MemoryBudget, Rolling, Tick, Ticker, VideoFormat};
use rl_gpu::{Compositor, Draw, Fill, Rect, Target};
use rl_media::Player;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Acquire, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Cadence visée pour les vignettes : inutile de les rafraîchir à 50 i/s.
const THUMB_FPS: f64 = 12.0;
const THUMB: (u32, u32) = (320, 180);
/// Pour un multiview plein écran, il faut plus de détail et de fluidité.
const MONITOR_FPS: f64 = 30.0;
const MONITOR: (u32, u32) = (640, 360);
/// Plafond commun à toutes les images vidéo décodées d'avance.
pub const DEFAULT_BUDGET: usize = 512 << 20;

/// Images ratées d'affilée avant de renoncer : l'état du moteur est alors perdu.
const SLIPS: u32 = 25;

#[derive(Clone, Debug)]
pub enum Command {
    Add(InputId, SourceSpec),
    Remove(InputId),
    /// Change le fichier d'une entrée en gardant tous ses réglages.
    Replace(InputId, SourceSpec),
    /// Retire toutes les entrées et remet le mélangeur à zéro.
    Clear,
    Configure(InputId, Box<InputConfig>),
    /// Commande d'une des réals.
    Mix(usize, Mix),
    /// Fait tourner la seconde réal même si aucune sortie ne la montre.
    SetDual(bool),
    /// Ce que montrent les sorties : le moteur prépare les images nécessaires.
    SetRoutes(Vec<Route>),
    /// Sorties réseau, cartes et caméra. Celles dont la destination ne change pas
    /// ne sont pas interrompues.
    SetSending(Vec<Sending>),
    /// Enregistrements voulus : un fichier absent de la liste est refermé, un
    /// nouveau démarre, les autres continuent.
    Record(Vec<Recording>),
    /// Streams voulus. Ajouter ou retirer une destination n'interrompt pas les
    /// autres.
    Stream(Vec<Streaming>),
    /// Vignettes plus grandes et plus fluides, pour un multiview.
    Monitoring(bool),
    SetFormat(VideoFormat),
    Play(InputId, bool),
    Loop(InputId, bool),
    /// Change une playlist sans interrompre ce qui passe.
    Edit(InputId, Playlist),
    /// Change les réglages d'un minuteur sans l'arrêter.
    SetTimer(InputId, Box<Timer>),
    Timer(InputId, TimerOrder),
    /// Passe à un fichier de la playlist.
    GoTo(InputId, usize),
    /// Position en secondes dans le média.
    Seek(InputId, f64),
    /// Plafond des images décodées d'avance, en octets.
    SetBudget(usize),
    /// Vaut pour les vidéos ouvertes ensuite.
    SetHardwareDecoding(bool),
    ResetStats,
    /// Cartes son et ce qu'on y entend.
    SetSpeakers(Vec<SpeakerConfig>),
    /// Copie d'un son, bloc par bloc, jusqu'à ce que le destinataire disparaisse.
    Tap(Listen, Sender<Vec<Frame>>),
    /// Entrées à écouter seules sur les cartes réglées en écoute.
    Solo(Vec<InputId>),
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
    pub mixes: [MixInfo; MIXES],
    /// Entrées envoyées telles quelles vers une sortie.
    pub feeds: Vec<(Route, Target)>,
    pub sending: Vec<SendingStatus>,
    pub recordings: Vec<RecordingStatus>,
    pub streams: Vec<StreamingStatus>,
    pub speakers: Vec<SpeakerStatus>,
    pub inputs: Vec<InputInfo>,
    pub stats: Stats,
}

impl Snapshot {
    /// Image à montrer sur une sortie ; `None` pour le noir.
    pub fn route(&self, route: Route) -> Option<&Target> {
        match route {
            Route::Program(n) => self.mixes.get(n).map(|m| &m.program_target),
            Route::Preview(n) => self.mixes.get(n).map(|m| &m.preview_target),
            Route::Input(_) | Route::Clean(_) => self.feeds.iter().find(|f| f.0 == route).map(|f| &f.1),
            Route::Black => None,
        }
    }
}

/// Accès à l'état du moteur depuis un autre fil ou une autre fenêtre.
#[derive(Clone)]
pub struct Viewer(Arc<Mutex<Arc<Snapshot>>>);

impl Viewer {
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.0.hold().clone()
    }
}

pub struct Engine {
    tx: Option<Sender<Command>>,
    viewer: Viewer,
    next_id: AtomicU32,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Démarre le moteur. `on_frame` est appelé après chaque image : les sorties
    /// sont à redessiner. Il reçoit vrai si l'interface doit l'être aussi, ce
    /// qui se fait plus rare quand la machine peine.
    pub fn start(
        device: wgpu::Device,
        queue: wgpu::Queue,
        format: VideoFormat,
        on_frame: impl Fn(bool) + Send + 'static,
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
        Self { tx: Some(tx), viewer: Viewer(snapshot), next_id: AtomicU32::new(1), thread: Some(thread) }
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.viewer.snapshot()
    }

    pub fn viewer(&self) -> Viewer {
        self.viewer.clone()
    }

    /// Commande de la réal `n` (0 ou 1).
    pub fn mix(&self, n: usize, command: Mix) {
        self.send(Command::Mix(n, command));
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

struct Worker {
    comp: Compositor,
    rx: Receiver<Command>,
    format: VideoFormat,
    ticker: Ticker,
    mixes: [Mixer; MIXES],
    dual: bool,
    routes: Vec<Route>,
    feeds: Vec<(Route, Target)>,
    sending: Vec<Outgoing>,
    recordings: Vec<Recordist>,
    /// Enregistrements dont l'encodeur se prépare.
    opening: Arc<AtomicUsize>,
    /// Fichiers qui se referment.
    closing: Vec<Recordist>,
    streams: Vec<Streamer>,
    /// Encodages de stream qui se terminent.
    ending: Vec<JoinHandle<()>>,
    sound: Sound,
    /// Image des sorties sans source.
    black: Target,
    monitoring: bool,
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
        let black = comp.create_target(format.width, format.height);
        let mixes = [Mixer::new(&comp, format, true), Mixer::new(&comp, format, false)];
        let window = format.rate.fps().round() as usize;
        Self {
            comp,
            rx,
            format,
            ticker: Ticker::new(format.rate),
            mixes,
            dual: false,
            routes: Vec::new(),
            feeds: Vec::new(),
            sending: Vec::new(),
            recordings: Vec::new(),
            opening: Default::default(),
            closing: Vec::new(),
            streams: Vec::new(),
            ending: Vec::new(),
            sound: Sound::default(),
            black,
            monitoring: false,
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

    fn run(mut self, shared: Arc<Mutex<Arc<Snapshot>>>, on_frame: impl Fn(bool)) {
        let mut slips = 0;
        loop {
            let tick = self.ticker.wait();
            // Une erreur sur une image ne coupe pas le programme : on passe à la suivante.
            let step = AssertUnwindSafe(|| self.step(tick, &shared, &on_frame));
            match catch_unwind(step) {
                Ok(true) => slips = 0,
                Ok(false) => return,
                Err(_) => slips += 1,
            }
            if slips >= SLIPS {
                log::error!("moteur arrêté après {slips} erreurs d'affilée");
                return;
            }
        }
    }

    /// Une image. Faux quand le moteur doit s'arrêter.
    fn step(&mut self, tick: Tick, shared: &Mutex<Arc<Snapshot>>, on_frame: &impl Fn(bool)) -> bool {
        let begin = Instant::now();
        loop {
            match self.rx.try_recv() {
                Ok(c) => self.apply(c),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Les images en route retiendraient leurs sorties ouvertes.
                    self.sending.clear();
                    self.record(Vec::new());
                    self.stream(Vec::new());
                    let _ = self.comp.device().poll(wgpu::PollType::wait_indefinitely());
                    // On ne part pas avant que les fichiers soient refermés.
                    self.closing.iter_mut().for_each(Recordist::join);
                    self.ending.drain(..).for_each(|t| _ = t.join());
                    rl_media::farewell();
                    return false;
                }
            }
        }
        let mut dropped = tick.skipped;
        // Les vidéos avancent du temps réellement écoulé, même si une image
        // est perdue : elles ne ralentissent jamais.
        let dt = self.format.rate.time_of(tick.skipped + 1);
        self.advance(dt);
        // Avant l'image : une carte graphique débordée ne coupe jamais le son.
        self.sound.run(self.format.rate, tick.skipped + 1, &mut self.inputs, &mut self.mixes);
        for s in &mut self.sending {
            s.listen(Sound::of(s.config.route, &self.inputs, &self.mixes));
        }
        // Lu une seule fois : tous ceux d'un même départ partent à la même image.
        let ready = self.opening.load(Acquire) == 0;
        for r in &mut self.recordings {
            r.start(ready);
            let block = Sound::of(r.config.route, &self.inputs, &self.mixes);
            r.listen(block, tick.skipped + 1);
        }
        for s in &mut self.streams {
            let block = Sound::of(s.config.route, &self.inputs, &self.mixes);
            s.listen(block, tick.skipped + 1);
        }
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
        let _old = std::mem::replace(&mut *shared.hold(), snapshot);
        on_frame(tick.index.is_multiple_of(self.stats.ui_divider));
        true
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Add(id, spec) => {
                log::info!("entrée {} : {spec:?}", id.0);
                let size = self.thumb_size();
                self.inputs.push(Input::new(id, spec, &self.comp, size, &self.budget, self.hardware));
                // Une sortie l'attendait peut-être déjà.
                self.update_feeds();
            }
            Command::Remove(id) => {
                self.mixes.iter_mut().for_each(|m| m.forget(id));
                self.inputs.retain(|i| i.id != id);
                self.update_feeds();
            }
            Command::Replace(id, spec) => {
                let mut new =
                    Input::new(id, spec, &self.comp, self.thumb_size(), &self.budget, self.hardware);
                if let Some(old) = self.input(id) {
                    new.configure(std::mem::take(&mut old.config));
                    let looping = old.player.as_ref().is_some_and(|p| p.status().looping);
                    if let Some(p) = &mut new.player {
                        p.set_looping(looping);
                    }
                    *old = new;
                }
            }
            Command::Clear => {
                self.inputs.clear();
                self.mixes.iter_mut().for_each(Mixer::clear);
                self.update_feeds();
            }
            Command::Configure(id, config) => {
                if let Some(i) = self.input(id) {
                    i.configure(*config);
                }
            }
            Command::Mix(n, command) => {
                if let Some(m) = self.mixes.get_mut(n) {
                    m.apply(command, &mut self.inputs);
                }
            }
            Command::SetDual(on) => {
                self.dual = on;
                self.update_feeds();
            }
            Command::SetRoutes(routes) => {
                self.routes = routes;
                self.update_feeds();
            }
            Command::SetSending(list) => {
                let mut old = std::mem::take(&mut self.sending);
                for config in list {
                    let same = old.iter().position(|o| o.config.to == config.to);
                    self.sending.push(match same {
                        Some(n) => {
                            let mut o = old.swap_remove(n);
                            o.config = config;
                            o
                        }
                        None => Outgoing::new(config),
                    });
                }
                self.update_feeds();
            }
            Command::Record(list) => {
                self.record(list);
                self.update_feeds();
            }
            Command::Stream(list) => {
                self.stream(list);
                self.update_feeds();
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
                self.ticker = Ticker::new(format.rate);
                self.format = format;
                self.sound.restart();
                self.streams.iter_mut().for_each(|s| s.resize(&self.comp, format));
                self.mixes.iter_mut().for_each(|m| m.resize(&self.comp, format));
                self.feeds.clear();
                self.black = self.comp.create_target(format.width, format.height);
                self.update_feeds();
                self.work = Rolling::new(window);
                self.late = Rolling::new(window);
                self.interval = Rolling::new(window);
                self.last_frame = None;
            }
            Command::SetFormat(_) => {}
            Command::Play(id, on) => {
                self.with_player(id, |p| p.set_playing(on));
                self.with_list(id, |l| l.set_playing(on));
                self.with_timer(id, |t| t.play(on));
            }
            Command::SetTimer(id, timer) => {
                if let Some(i) = self.input(id).filter(|i| i.timer.is_some()) {
                    i.spec = SourceSpec::Timer(timer.clone());
                }
                self.with_timer(id, |t| t.set(*timer));
            }
            Command::Timer(id, order) => self.with_timer(id, |t| t.order(order)),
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
            Command::SetSpeakers(list) => self.sound.set_speakers(list),
            Command::Solo(list) => self.sound.solo = list,
            Command::Tap(from, to) => self.sound.tap(from, to),
            Command::ResetStats => {
                self.stats.dropped = 0;
                self.stats.frames = 0;
            }
        }
    }

    fn record(&mut self, list: Vec<Recording>) {
        let mut old = std::mem::take(&mut self.recordings);
        for config in list {
            let same = old.iter().position(|o| o.config.path == config.path);
            self.recordings.push(match same {
                Some(n) => old.remove(n),
                None => Recordist::new(config, self.format, &self.opening),
            });
        }
        self.sound.clean = self
            .recordings
            .iter()
            .filter_map(|r| match r.config.route {
                Route::Clean(id) => Some(id),
                _ => None,
            })
            .collect();
        // Un échec reste affiché jusqu'à la commande suivante.
        self.closing.retain(|c| !c.finished());
        // Un échec déjà affiché n'a plus rien à refermer.
        for mut r in old.into_iter().filter(|r| !r.finished()) {
            r.stop();
            self.closing.push(r);
        }
    }

    fn stream(&mut self, list: Vec<Streaming>) {
        let mut old = std::mem::take(&mut self.streams);
        for config in list {
            let same = old.iter_mut().position(|o| o.accept(&config));
            self.streams.push(match same {
                Some(n) => old.remove(n),
                None => Streamer::new(config, &self.comp, self.format),
            });
        }
        self.ending.retain(|t| !t.is_finished());
        self.ending.extend(old.into_iter().filter_map(Streamer::stop));
    }

    fn input(&mut self, id: InputId) -> Option<&mut Input> {
        self.inputs.iter_mut().find(|i| i.id == id)
    }

    fn with_timer(&mut self, id: InputId, f: impl FnOnce(&mut Running)) {
        if let Some(t) = self.input(id).and_then(|i| i.timer.as_mut()) {
            f(t);
        }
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

    /// Prépare la seconde réal et les entrées en sortie directe, ou libère
    /// leur mémoire dès que plus personne ne les regarde.
    fn update_feeds(&mut self) {
        let routed = |r: &Route| matches!(r, Route::Program(1) | Route::Preview(1));
        let sent = self.sending.iter().map(|s| s.config.route);
        let streamed = self.streams.iter().map(|s| s.config.route);
        let filmed = self.recordings.iter().filter(|r| r.config.settings.is_some());
        let recorded = filmed.map(|r| r.config.route);
        let routes: Vec<_> =
            self.routes.iter().copied().chain(sent).chain(recorded).chain(streamed).collect();
        let second = self.dual || routes.iter().any(routed);
        self.mixes[1].enable(&self.comp, self.format, second);
        let mut feeds = Vec::new();
        for r in &routes {
            if let Some(id) = r.input()
                && find(&self.inputs, Some(id)).is_some()
                && !feeds.iter().any(|f: &(Route, Target)| f.0 == *r)
            {
                let old = self.feeds.iter().find(|f| f.0 == *r).map(|f| f.1.clone());
                let new = || self.comp.create_target(self.format.width, self.format.height);
                feeds.push((*r, old.unwrap_or_else(new)));
            }
        }
        self.feeds = feeds;
    }

    fn thumb_size(&self) -> (u32, u32) {
        if self.monitoring { MONITOR } else { THUMB }
    }

    fn advance(&mut self, dt: Duration) {
        let dt = dt.as_secs_f32();
        for m in self.mixes.iter_mut().filter(|m| m.enabled) {
            m.advance(dt, &self.inputs);
        }
        self.update_on_air();
        let size = (self.format.width, self.format.height);
        let mut over = Vec::new();
        for input in &mut self.inputs {
            if input.advance(dt as f64, size) {
                over.push(input.id);
            }
        }
        for id in over {
            for m in self.mixes.iter_mut().filter(|m| m.enabled) {
                m.follow(id, &mut self.inputs);
            }
        }
    }

    /// Une vidéo démarre en arrivant à l'antenne et s'arrête en la quittant.
    /// Entre les deux, les commandes manuelles sont respectées.
    fn update_on_air(&mut self) {
        let mixes = || self.mixes.iter().filter(|m| m.enabled);
        let seen: Vec<HashSet<InputId>> = self.mixes.iter().map(|m| m.on_air(&self.inputs)).collect();
        let mut direct = HashSet::new();
        // Enregistrer une entrée n'est pas la mettre à l'antenne : ni voyant rouge, ni
        // départ automatique.
        let sent = self.sending.iter().map(|s| s.config.route);
        let streamed = self.streams.iter().map(|s| s.config.route);
        let shown = self.routes.iter().copied().chain(sent).chain(streamed);
        shown.filter_map(Route::input).for_each(|id| add_scene(&self.inputs, id, &mut direct));
        let previews: Vec<_> = mixes().filter_map(|m| m.preview).collect();
        let armed: Vec<_> = mixes().filter_map(|m| m.config.stinger).collect();
        for i in &mut self.inputs {
            i.programs = std::array::from_fn(|n| seen[n].contains(&i.id));
            let now = i.programs.contains(&true) || direct.contains(&i.id);
            if let Some(p) = i.player.as_mut().filter(|_| now != i.on_air) {
                if !now || i.config.playback.auto {
                    p.set_playing(now);
                }
                if !now && (armed.contains(&i.id) || i.config.playback.rewind) {
                    // Rembobiné d'avance : le prochain lancement est immédiat.
                    p.rewind();
                }
            }
            if let Some(l) = i.list.as_mut().filter(|_| now != i.on_air) {
                l.set_playing(now);
            }
            if let Some(t) = i.timer.as_mut().filter(|t| now && !i.on_air && t.starts_on_air()) {
                t.play(true);
            }
            i.on_air = now;
            i.set_tally(now, previews.contains(&i.id));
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
        let mut passes: Vec<(&Target, Vec<Draw>)> = Vec::new();
        for m in self.mixes.iter().filter(|m| m.enabled) {
            m.draw(inputs, aspect, seconds, &mut passes);
        }
        for (route, target) in &self.feeds {
            let draws = match route {
                Route::Clean(id) => clean(inputs, *id, aspect, seconds),
                r => scene(inputs, r.input(), aspect, seconds),
            };
            passes.push((target, draws));
        }

        // Les vignettes sont réparties sur plusieurs images pour lisser la charge.
        let fps = if self.monitoring { MONITOR_FPS } else { THUMB_FPS };
        let every = (self.format.rate.fps() / fps).round().max(1.0) as u64;
        for (n, input) in inputs.iter().enumerate() {
            if (tick.index + n as u64).is_multiple_of(every) {
                passes.push((&input.thumb, scene(inputs, Some(input.id), 16.0 / 9.0, seconds)));
            }
        }
        let shown = |route| {
            let target = match route {
                Route::Program(n) => self.mixes.get(n).map(Mixer::program_target),
                Route::Preview(n) => self.mixes.get(n).map(Mixer::preview_target),
                Route::Input(_) | Route::Clean(_) => self.feeds.iter().find(|f| f.0 == route).map(|f| &f.1),
                Route::Black => None,
            };
            target.unwrap_or(&self.black)
        };
        for s in &self.streams {
            if let Some(small) = &s.scaled {
                passes.push((small, vec![Draw::new(Fill::Target(shown(s.config.route)), Rect::FULL)]));
            }
        }
        self.comp.render(&passes);
        for s in &mut self.sending {
            s.push(&self.comp, shown(s.config.route), self.format.rate);
        }
        for r in &mut self.recordings {
            r.push(&self.comp, shown(r.config.route), self.format.rate);
        }
        for s in &mut self.streams {
            s.push(&self.comp, shown(s.config.route), self.format.rate);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            format: self.format,
            mixes: std::array::from_fn(|n| self.mixes[n].info()),
            feeds: self.feeds.clone(),
            sending: self.sending.iter().map(Outgoing::status).collect(),
            recordings: {
                let closing = self.closing.iter().map(Recordist::status);
                // Refermé sans accroc : plus rien à en dire.
                let closing = closing
                    .zip(&self.closing)
                    .filter(|(s, c)| !c.finished() || matches!(s.state, RecordingState::Failed(_)));
                self.recordings.iter().map(Recordist::status).chain(closing.map(|c| c.0)).collect()
            },
            streams: self.streams.iter().map(Streamer::status).collect(),
            speakers: self.sound.status(),
            inputs: self.inputs.iter().map(Input::info).collect(),
            stats: self.stats,
        }
    }
}
