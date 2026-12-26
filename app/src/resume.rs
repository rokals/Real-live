//! Tout ce qu'il faut pour reprendre un show là où il en était, noté chaque
//! seconde. Le fichier disparaît quand le logiciel se ferme normalement.
use crate::project::Project;
use crate::session::Session;
use crate::settings::Settings;
use crossbeam_channel::{Sender, bounded};
use rl_engine::{Command, Engine, InputId, MIXES, Mix, OVERLAYS, Snapshot, TimerOrder, TimerState};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const EVERY: Duration = Duration::from_secs(1);
/// Le temps que les entrées passent à l'antenne, qui les lance d'office.
const SETTLE: Duration = Duration::from_millis(400);

/// Ce qu'une réal montrait.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Live {
    program: Option<InputId>,
    preview: Option<InputId>,
    black: bool,
    overlays: [bool; OVERLAYS],
}

/// Où en était un média.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Media {
    id: InputId,
    playing: bool,
    /// Secondes dans un fichier, ou rang dans une playlist.
    at: f64,
    list: bool,
    looping: bool,
    duration: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Show {
    /// Secondes depuis 1970.
    time: f64,
    pub settings: Settings,
    project: Project,
    /// Fichier du projet, et son contenu tel qu'enregistré.
    pub path: Option<PathBuf>,
    pub saved: Project,
    active: usize,
    live: [Live; MIXES],
    media: Vec<Media>,
    #[serde(default)]
    timers: Vec<(InputId, TimerState)>,
    pub recording: bool,
    pub streams: Vec<u32>,
}

fn time() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn file() -> Option<PathBuf> {
    eframe::storage_dir(crate::APP_ID).map(|d| d.join("show-en-cours.json"))
}

/// Mot du gardien, à montrer au redémarrage.
fn note() -> Option<PathBuf> {
    eframe::storage_dir(crate::APP_ID).map(|d| d.join("chute.txt"))
}

pub fn fallen(reason: &str) {
    if let Some(n) = note() {
        let _ = fs::write(n, reason);
    }
}

/// Motif de la chute dont on se relève, une seule fois.
pub fn take_fall() -> Option<String> {
    let note = note()?;
    let reason = fs::read_to_string(&note).ok()?;
    let _ = fs::remove_file(note);
    Some(reason)
}

impl Show {
    pub fn load() -> Option<Self> {
        let text = fs::read_to_string(file()?).ok()?;
        // Un fichier coupé net ou d'une autre version ne vaut rien, tant pis.
        serde_json::from_str(&text).map_err(|e| log::warn!("show en cours illisible : {e}")).ok()
    }

    pub fn capture(
        settings: &Settings,
        session: &Session,
        snap: &Snapshot,
        path: Option<&Path>,
        saved: &Project,
    ) -> Self {
        let live = |n: usize| {
            let m = &snap.mixes[n];
            Live { program: m.program, preview: m.preview, black: m.black.0, overlays: m.overlays }
        };
        let media = snap.inputs.iter().filter_map(|i| {
            if let Some(l) = i.list {
                let (at, looping) = (l.index as f64, l.looping);
                return Some(Media { id: i.id, playing: l.playing, at, list: true, looping, duration: 0.0 });
            }
            let m = i.media.as_ref()?;
            let duration = m.info.as_ref().map_or(0.0, |i| i.duration);
            let (at, looping) = (m.position, m.looping);
            Some(Media { id: i.id, playing: m.playing, at, list: false, looping, duration })
        });
        Self {
            time: time(),
            settings: settings.clone(),
            project: Project::capture(session, snap, settings.format),
            path: path.map(Path::to_path_buf),
            saved: saved.clone(),
            active: session.active,
            live: std::array::from_fn(live),
            media: media.collect(),
            timers: snap.inputs.iter().filter_map(|i| Some((i.id, i.timer.as_ref()?.state))).collect(),
            recording: false,
            streams: Vec::new(),
        }
    }

    /// Remet tout en place. Le reste vient un instant après, avec `Later`.
    pub fn apply(self, engine: &Engine, session: &mut Session) -> Later {
        // L'image a continué jusqu'à la chute, un peu après la dernière note.
        let lost = (time() - self.time).clamp(0.0, 2.0);
        engine.send(Command::SetFormat(self.project.format));
        self.project.apply(engine, session);
        session.active = self.active.min(MIXES - 1);
        let mut media = self.media;
        for m in &mut media {
            if m.list {
                engine.send(Command::GoTo(m.id, m.at as usize));
                continue;
            }
            if m.playing {
                m.at += lost;
                if m.looping && m.duration > 0.0 {
                    m.at %= m.duration;
                }
            }
            engine.send(Command::Seek(m.id, m.at));
        }
        // Un minuteur en marche a continué de compter pendant la chute.
        let away = (time() - self.time).max(0.0);
        for (id, mut s) in self.timers {
            s.elapsed += if s.running { away } else { 0.0 };
            engine.send(Command::Timer(id, TimerOrder::Set(s)));
        }
        for (n, l) in self.live.iter().enumerate() {
            engine.mix(n, Mix::FadeToBlack(l.black));
            // Sous le noir, rien ne doit apparaître en attendant.
            if !l.black {
                engine.mix(n, Mix::CutTo(l.program));
            }
            engine.mix(n, Mix::Preview(l.preview));
            for (o, on) in l.overlays.iter().enumerate() {
                engine.mix(n, Mix::Overlay(o, *on));
            }
        }
        Later { begun: Instant::now(), live: self.live, media }
    }
}

/// Fin de la reprise, une fois les entrées à l'antenne.
pub struct Later {
    begun: Instant,
    live: [Live; MIXES],
    media: Vec<Media>,
}

impl Later {
    /// Vrai quand c'est fait.
    pub fn step(&self, engine: &Engine) -> bool {
        let black = self.live.iter().any(|l| l.black);
        // Le fondu au noir se referme d'abord.
        if self.begun.elapsed() < if black { Duration::from_secs(2) } else { SETTLE } {
            return false;
        }
        for (n, l) in self.live.iter().enumerate().filter(|(_, l)| l.black) {
            engine.mix(n, Mix::CutTo(l.program));
            engine.mix(n, Mix::Preview(l.preview));
        }
        for m in &self.media {
            engine.send(Command::Play(m.id, m.playing));
        }
        true
    }
}

/// Note le show en cours, sans jamais faire attendre l'interface.
pub struct Keeper {
    /// Rien tant qu'un autre Real-Live tourne : c'est son show qui est noté.
    work: Option<Work>,
    last: Instant,
}

struct Work {
    tx: Sender<Show>,
    thread: std::thread::JoinHandle<()>,
    path: PathBuf,
    /// Tenu tant que ce logiciel tourne.
    _lock: fs::File,
}

impl Work {
    fn start() -> Option<Self> {
        let path = file()?;
        fs::create_dir_all(path.parent()?).ok()?;
        let lock = path.with_extension("verrou");
        let lock = fs::File::options().create(true).truncate(false).write(true).open(lock).ok()?;
        lock.try_lock().ok()?;
        let (tx, rx) = bounded::<Show>(1);
        let to = path.clone();
        let thread = std::thread::spawn(move || {
            for show in rx {
                if let Err(e) = write(&show, &to) {
                    log::warn!("show en cours : {e}");
                }
            }
        });
        Some(Self { tx, thread, path, _lock: lock })
    }
}

fn write(show: &Show, path: &Path) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut f = fs::File::create(&temporary)?;
    f.write_all(&serde_json::to_vec(show)?)?;
    // Sans quoi une coupure de courant laisserait un fichier vide.
    f.sync_data()?;
    drop(f);
    fs::rename(&temporary, path)
}

impl Keeper {
    pub fn new() -> Self {
        Self { work: Work::start(), last: Instant::now() }
    }

    /// Faux si un autre Real-Live tourne déjà.
    pub fn alone(&self) -> bool {
        self.work.is_some()
    }

    /// À appeler à chaque image ; ne fait rien le plus souvent.
    pub fn update(&mut self, show: impl FnOnce() -> Show) {
        if self.last.elapsed() < EVERY {
            return;
        }
        self.last = Instant::now();
        // L'autre a pu se fermer, comme après une mise à jour.
        if self.work.is_none() {
            self.work = Work::start();
        }
        if let Some(w) = &self.work {
            // Disque lent : la note suivante sera plus fraîche.
            let _ = w.tx.try_send(show());
        }
    }

    /// Fermeture normale : plus rien à reprendre.
    pub fn finish(&mut self) {
        if let Some(Work { tx, thread, path, _lock }) = self.work.take() {
            drop(tx);
            let _ = thread.join();
            let _ = fs::remove_file(path);
        }
    }
}
