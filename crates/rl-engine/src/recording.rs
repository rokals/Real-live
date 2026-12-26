//! Enregistrements : un fil par fichier. Rien ne se perd entre l'image et le
//! son : une image manquante est remplacée par la précédente.
use crate::model::Route;
use crossbeam_channel::{Receiver, Sender, unbounded};
use rl_audio::Frame;
use rl_core::{FrameRate, VideoFormat};
use rl_gpu::{Compositor, Picture, Readback, Target, nv12_size};
use rl_media::{DISK_FULL, RecordSettings, Recorder};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Images en attente au plus : de quoi absorber une hésitation du disque.
const WAITING: usize = 10;
/// Après une panne, on rouvre un fichier ; trop de pannes d'affilée, on renonce.
const TRIES: u32 = 3;
const CALM: Duration = Duration::from_secs(10);

/// Un fichier et ce qu'il enregistre.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: PathBuf,
    pub route: Route,
    pub settings: RecordSettings,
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

struct Shot {
    picture: Picture,
    /// Images écoulées depuis le début, manquantes comprises.
    index: u64,
    rate: FrameRate,
    sound: Vec<Frame>,
}

pub(crate) struct Recordist {
    pub config: Recording,
    readback: Readback,
    /// Fermé à l'arrêt.
    tx: Option<Sender<Shot>>,
    /// Son depuis la dernière image partie vers la mémoire.
    carry: Vec<Frame>,
    index: u64,
    status: Arc<Mutex<RecordingStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Recordist {
    pub fn new(config: Recording, format: VideoFormat) -> Self {
        let (tx, rx) = unbounded();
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
        let writer = Writer {
            path: config.path.clone(),
            settings: config.settings,
            status: status.clone(),
            file: None,
            before: Default::default(),
            tries: 0,
            opened: Instant::now(),
        };
        let format = (nv12_size(format.width, format.height), format.rate);
        let thread = std::thread::Builder::new()
            .name("enregistrement".into())
            .spawn(move || writer.run(rx, format))
            .map_err(|e| status.lock().unwrap().state = RecordingState::Failed(e.to_string()))
            .ok();
        Self {
            config,
            readback: Readback::new(WAITING),
            tx: Some(tx),
            carry: Vec::new(),
            index: 0,
            status,
            thread,
        }
    }

    fn running(&self) -> bool {
        self.tx.is_some() && self.status.lock().unwrap().state == RecordingState::Running
    }

    /// Le temps passe : `elapsed` images, et leur son.
    pub fn listen(&mut self, block: &[Frame], elapsed: u64) {
        if self.running() {
            self.carry.extend(block);
            self.index += elapsed;
        }
    }

    pub fn push(&mut self, comp: &Compositor, target: &Target, rate: FrameRate) {
        let Some(tx) = self.tx.clone().filter(|_| self.index > 0 && self.running()) else { return };
        let (index, sound) = (self.index - 1, Arc::new(Mutex::new(std::mem::take(&mut self.carry))));
        let taken = sound.clone();
        let sent = self.readback.copy_nv12(comp, target, move |picture| {
            let sound = std::mem::take(&mut *taken.lock().unwrap());
            let _ = tx.send(Shot { picture, index, rate, sound });
        });
        if !sent {
            // Rien n'est parti : ce son ira avec l'image suivante.
            self.carry = std::mem::take(&mut *sound.lock().unwrap());
        }
    }

    /// Plus rien n'entre ; le fil écrit ce qui reste et referme le fichier.
    pub fn stop(&mut self) {
        self.tx = None;
        let mut s = self.status.lock().unwrap();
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
        self.status.lock().unwrap().clone()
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
    fn run(mut self, rx: Receiver<Shot>, format: ((u32, u32), FrameRate)) {
        // L'encodeur s'ouvre avant la première image : le début n'est pas haché.
        let mut done = self.open(format, 0);
        if done.is_ok() {
            let mut s = self.status.lock().unwrap();
            if s.state == RecordingState::Starting {
                s.state = RecordingState::Running;
            }
        }
        while done.is_ok() {
            let Ok(shot) = rx.recv() else { break };
            done = self.write(shot);
        }
        let closed = self.close();
        if let Err(e) = done.and(closed) {
            log::error!("enregistrement {} : {e}", self.path.display());
            self.status.lock().unwrap().state = RecordingState::Failed(e);
        }
    }

    fn open(&mut self, format: ((u32, u32), FrameRate), first: u64) -> Result<(), String> {
        let files = self.status.lock().unwrap().files + 1;
        let (size, rate) = format;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{} : {e}", dir.display()))?;
        }
        let path = part(&self.path, files);
        let recorder = Recorder::create(&path, &self.settings, size, (rate.num, rate.den))?;
        let mut s = self.status.lock().unwrap();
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
        let mut s = self.status.lock().unwrap();
        s.seconds = self.before.seconds + r.seconds();
        s.bytes = self.before.bytes + r.bytes();
        s.lost = self.before.lost + r.lost;
        Ok(())
    }

    fn close(&mut self) -> Result<(), String> {
        let Some(f) = self.file.take() else { return Ok(()) };
        self.before.seconds += f.recorder.seconds();
        self.before.bytes += f.recorder.bytes();
        self.before.lost += f.recorder.lost;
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
