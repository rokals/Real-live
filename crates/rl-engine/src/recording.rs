//! Enregistrements : un fil par fichier, tous partis à la même image. Rien ne se perd entre l'image et le
//! son : une image manquante est remplacée par la précédente.
use crate::feed::{Feed, Shot};
use crate::model::Route;
use crossbeam_channel::{Receiver, Sender, unbounded};
use rl_audio::Frame;
use rl_core::Hold;
use rl_core::{FrameRate, VideoFormat};
use rl_gpu::{Compositor, Target, nv12_size};
use rl_media::{DISK_FULL, RecordSettings, Recorder, WaveWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Après une panne, on rouvre un fichier ; trop de pannes d'affilée, on renonce.
const TRIES: u32 = 3;
const CALM: Duration = Duration::from_secs(10);
/// Un encodeur qui n'en finit pas de s'ouvrir ne retient pas les autres.
const PATIENCE: Duration = Duration::from_secs(5);

/// Un fichier et ce qu'il enregistre.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub route: Route,
    /// Rien : le son seul, dans un fichier WAV.
    pub settings: Option<RecordSettings>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RecordingState {
    /// L'encodeur se prépare : rien n'est encore enregistré.
    Starting,
    Running,
    /// Arrêté, le fichier se referme.
    Finishing,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordingStatus {
    /// Fichier demandé.
    pub path: PathBuf,
    pub route: Route,
    pub state: RecordingState,
    pub seconds: f64,
    pub bytes: u64,
    /// Images répétées faute de temps.
    pub lost: u64,
    /// Plus d'un quand le format a changé ou après une panne.
    pub files: u32,
    pub encoder: String,
}

/// Ce que reçoit le fil : des images avec leur son, ou le son seul.
#[derive(Clone)]
enum Way {
    Picture(Sender<Shot>),
    Sound(Sender<Vec<Frame>>),
}

/// Compte un encodeur qui s'ouvre, jusqu'à ce qu'il soit prêt ou qu'il renonce.
struct Opening(Arc<AtomicUsize>);

impl Opening {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::AcqRel);
        Self(count.clone())
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct Recordist {
    pub config: Recording,
    feed: Feed,
    /// Fermé à l'arrêt.
    tx: Option<Way>,
    asked: Instant,
    started: bool,
    status: Arc<Mutex<RecordingStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Recordist {
    pub fn new(config: Recording, format: VideoFormat, opening: &Arc<AtomicUsize>) -> Self {
        let status = Arc::new(Mutex::new(RecordingStatus {
            path: config.path.clone(),
            route: config.route,
            state: RecordingState::Starting,
            seconds: 0.0,
            bytes: 0,
            lost: 0,
            files: 0,
            encoder: String::new(),
        }));
        let opening = Opening::new(opening);
        let (path, shared) = (config.path.clone(), status.clone());
        let builder = std::thread::Builder::new().name("enregistrement".into());
        let (tx, thread) = match config.settings {
            Some(settings) => {
                let (tx, rx) = unbounded();
                let writer = Writer {
                    path,
                    settings,
                    status: shared,
                    file: None,
                    before: Default::default(),
                    tries: 0,
                    opened: Instant::now(),
                };
                let format = (nv12_size(format.width, format.height), format.rate);
                (Way::Picture(tx), builder.spawn(move || writer.run(rx, format, opening)))
            }
            None => {
                let (tx, rx) = unbounded();
                (Way::Sound(tx), builder.spawn(move || write_sound(&path, &shared, rx, opening)))
            }
        };
        let thread = thread.map_err(|e| status.hold().state = RecordingState::Failed(e.to_string())).ok();
        let (feed, asked) = (Feed::default(), Instant::now());
        Self { config, feed, tx: Some(tx), asked, started: false, status, thread }
    }

    /// Part quand tous ceux lancés avec lui sont prêts : une fois au montage, les
    /// fichiers sont alignés dès leur première image.
    pub fn start(&mut self, ready: bool) {
        if !self.started && (ready || self.asked.elapsed() > PATIENCE) {
            self.started = self.status.hold().state == RecordingState::Running;
        }
    }

    fn running(&self) -> bool {
        self.started && self.status.hold().state == RecordingState::Running
    }

    /// Le temps passe : `elapsed` images, et leur son.
    pub fn listen(&mut self, block: &[Frame], elapsed: u64) {
        if !self.running() {
            return;
        }
        match &self.tx {
            Some(Way::Picture(_)) => self.feed.listen(block, elapsed),
            Some(Way::Sound(tx)) => _ = tx.send(block.to_vec()),
            None => {}
        }
    }

    pub fn push(&mut self, comp: &Compositor, target: &Target, rate: FrameRate) {
        let Some(Way::Picture(tx)) = self.tx.clone().filter(|_| self.running()) else { return };
        self.feed.push(comp, target, rate, move |shot| _ = tx.send(shot));
    }

    /// Plus rien n'entre ; le fil écrit ce qui reste et referme le fichier.
    pub fn stop(&mut self) {
        self.tx = None;
        let mut s = self.status.hold();
        if !matches!(s.state, RecordingState::Failed(_)) {
            s.state = RecordingState::Finishing;
        }
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    pub fn join(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    pub fn status(&self) -> RecordingStatus {
        self.status.hold().clone()
    }
}

/// Ce qui est déjà dans les fichiers refermés.
#[derive(Default)]
struct Before {
    seconds: f64,
    bytes: u64,
    lost: u64,
}

struct File {
    recorder: Recorder,
    format: ((u32, u32), FrameRate),
    /// Numéro de sa première image.
    first: u64,
}

struct Writer {
    path: PathBuf,
    settings: RecordSettings,
    status: Arc<Mutex<RecordingStatus>>,
    file: Option<File>,
    before: Before,
    tries: u32,
    opened: Instant,
}

impl Writer {
    fn run(mut self, rx: Receiver<Shot>, format: ((u32, u32), FrameRate), opening: Opening) {
        // L'encodeur s'ouvre avant la première image : le début n'est pas haché.
        let mut done = self.open(format, 0);
        if done.is_ok() {
            let mut s = self.status.hold();
            if s.state == RecordingState::Starting {
                s.state = RecordingState::Running;
            }
        }
        drop(opening);
        while done.is_ok() {
            let Ok(shot) = rx.recv() else { break };
            done = self.write(shot);
        }
        let closed = self.close();
        if let Err(e) = done.and(closed) {
            log::error!("enregistrement {} : {e}", self.path.display());
            self.status.hold().state = RecordingState::Failed(e);
        }
    }

    fn open(&mut self, format: ((u32, u32), FrameRate), first: u64) -> Result<(), String> {
        let files = self.status.hold().files + 1;
        let (size, rate) = format;
        make_folder(&self.path)?;
        let path = part(&self.path, files);
        let recorder = Recorder::create(&path, &self.settings, size, (rate.num, rate.den))?;
        let mut s = self.status.hold();
        s.files = files;
        s.encoder = recorder.encoder();
        drop(s);
        self.file = Some(File { recorder, format, first });
        self.opened = Instant::now();
        Ok(())
    }

    fn write(&mut self, shot: Shot) -> Result<(), String> {
        let p = &shot.picture;
        let format = ((p.width, p.height), shot.rate);
        if self.file.as_ref().is_some_and(|f| f.format != format) {
            // Un fichier n'a qu'une taille et qu'une cadence.
            self.close()?;
        }
        if self.file.is_none() {
            self.open(format, shot.index)?;
        }
        let Some(f) = &mut self.file else { return Ok(()) };
        let index = shot.index - f.first;
        // Une lecture ratée ne donne pas d'image : la suivante bouchera le trou.
        let Some(sent) = p.read(|data| f.recorder.push(data, index, &shot.sound)) else { return Ok(()) };
        if let Err(e) = sent {
            if self.opened.elapsed() > CALM {
                self.tries = 0;
            }
            self.tries += 1;
            if self.tries >= TRIES || e == DISK_FULL {
                return Err(e);
            }
            log::warn!("enregistrement {} : {e} ; nouveau fichier", self.path.display());
            // Le fichier abîmé se referme comme il peut.
            let _ = self.close();
            return Ok(());
        }
        let r = &f.recorder;
        let mut s = self.status.hold();
        s.seconds = self.before.seconds + r.seconds();
        s.bytes = self.before.bytes + r.bytes();
        s.lost = self.before.lost + r.lost();
        Ok(())
    }

    fn close(&mut self) -> Result<(), String> {
        let Some(f) = self.file.take() else { return Ok(()) };
        self.before.seconds += f.recorder.seconds();
        self.before.bytes += f.recorder.bytes();
        self.before.lost += f.recorder.lost();
        let empty = (f.recorder.seconds() == 0.0).then(|| f.recorder.path().to_path_buf());
        let finished = f.recorder.finish();
        // Arrêté avant la première image : pas de fichier vide.
        if let Some(path) = empty {
            let _ = std::fs::remove_file(path);
            return Ok(());
        }
        finished
    }
}

fn make_folder(path: &Path) -> Result<(), String> {
    let Some(dir) = path.parent() else { return Ok(()) };
    std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))
}

/// Une source sans image.
fn write_sound(path: &Path, status: &Mutex<RecordingStatus>, rx: Receiver<Vec<Frame>>, opening: Opening) {
    let write = || {
        make_folder(path)?;
        let mut file = WaveWriter::create(&part(path, 1))?;
        {
            let mut s = status.hold();
            (s.files, s.encoder) = (1, "WAV".into());
            if s.state == RecordingState::Starting {
                s.state = RecordingState::Running;
            }
        }
        drop(opening);
        for block in rx {
            file.push(&block)?;
            let mut s = status.hold();
            (s.seconds, s.bytes) = (file.seconds(), file.bytes());
        }
        file.finish()
    };
    if let Err(e) = write() {
        log::error!("enregistrement {} : {e}", path.display());
        status.hold().state = RecordingState::Failed(e);
    }
}

/// « Direct.mp4 », puis « Direct_2.mp4 » ; jamais par-dessus un fichier existant.
fn part(path: &Path, number: u32) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    let name = |n: u32| match n {
        1 => path.to_path_buf(),
        n => path.with_file_name(format!("{stem}_{n}.{extension}")),
    };
    (number..).map(name).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}
