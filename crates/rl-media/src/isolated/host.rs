//! Côté processus de lecture : il décode avec le code habituel, mais dépose ses
//! images dans la mémoire partagée et raconte le reste au logiciel.
use super::shm::Segment;
use super::wire::{self, Answer, Job, News, Order, Place, Question, Shape, VERSION, Wanted};
use crate::capture::{self, CaptureSpec};
use crate::frame::VideoFrame;
use crate::live::{Signal, Sink};
use crate::player::{self, MediaInfo};
use crate::{decoder, encode, output, sound};
use rl_audio::Frame;
use rl_core::Hold;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{Stdin, stdin};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Une seule sortie par processus : tout passe par ici, le journal compris.
static OUTPUT: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

fn tell(news: &News, frames: &[Frame]) {
    let Some(out) = OUTPUT.get() else { return };
    let sent = wire::send(&mut *out.lock().unwrap_or_else(|e| e.into_inner()), news, frames);
    if sent.is_err() {
        // Plus personne n'écoute.
        std::process::exit(0);
    }
}

struct Diary;

impl log::Log for Diary {
    fn enabled(&self, m: &log::Metadata) -> bool {
        let ours = m.target().starts_with("rl_") || m.target().starts_with("real_live");
        m.level() <= if ours { log::Level::Info } else { log::Level::Warn }
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            tell(&News::Log(record.level() as u8, record.args().to_string()), &[]);
        }
    }

    fn flush(&self) {}
}

/// Réponses attendues du logiciel, et places disponibles.
#[derive(Default)]
struct Replies {
    picture: Option<Option<Place>>,
    sound: bool,
    grants: Vec<Place>,
    /// Zones déjà ouvertes, par numéro.
    open: HashMap<u32, Segment>,
}

/// Sortie d'un lecteur qui tourne à part.
#[derive(Default)]
pub(crate) struct Outlet {
    replies: Mutex<Replies>,
    changed: Condvar,
    /// Taille annoncée des images en direct.
    size: Mutex<usize>,
}

impl Outlet {
    pub fn opened(&self, info: MediaInfo) {
        tell(&News::Info { info, opened: true }, &[]);
    }

    pub fn corrected(&self, info: MediaInfo) {
        tell(&News::Info { info, opened: false }, &[]);
    }

    pub fn failed(&self, reason: String) {
        tell(&News::Failed(reason), &[]);
    }

    pub fn end(&self, generation: u64) {
        tell(&News::End { generation }, &[]);
    }

    /// Attend une place, puis livre l'image. Faux si elle n'intéresse plus personne.
    pub fn picture(&self, frame: &VideoFrame, generation: u64, [time, start, end]: [f64; 3]) -> bool {
        tell(&News::Room { bytes: frame.packed(), generation }, &[]);
        let mut r = self.replies.hold();
        let place = loop {
            if let Some(answer) = r.picture.take() {
                break answer;
            }
            r = self.changed.wait(r).unwrap();
        };
        let Some(shape) = place.as_ref().and_then(|p| store(&mut r, p, frame)) else { return false };
        drop(r);
        let place = place.map_or(0, |p| p.id);
        tell(&News::Picture { place, shape, generation, time, start, end }, &[]);
        true
    }

    /// Image en direct : si aucune place n'est libre, elle est sautée.
    pub fn live(&self, frame: &VideoFrame, aspect: f32, interlaced: bool) {
        let bytes = frame.packed();
        if std::mem::replace(&mut *self.size.hold(), bytes) != bytes {
            self.replies.hold().grants.clear();
            tell(&News::Need { bytes }, &[]);
        }
        let mut r = self.replies.hold();
        // La toute première attend sa place ; les suivantes en ont d'avance.
        if r.grants.is_empty() {
            let wait = std::time::Duration::from_millis(15);
            r = self.changed.wait_timeout_while(r, wait, |r| r.grants.is_empty()).unwrap().0;
        }
        let Some(n) = r.grants.iter().position(|p| p.bytes == bytes) else { return };
        let place = r.grants.remove(n);
        let Some(shape) = store(&mut r, &place, frame) else { return };
        drop(r);
        tell(&News::Live { place: place.id, shape, aspect, interlaced }, &[]);
    }

    pub fn signal(&self, signal: Signal) {
        tell(&News::Signal(signal), &[]);
    }

    pub fn only_changes(&self) {
        tell(&News::OnlyChanges, &[]);
    }

    pub fn only_sound(&self) {
        tell(&News::OnlySound, &[]);
    }

    pub fn heard(&self, rate: u32, frames: &[Frame]) {
        tell(&News::Heard { rate }, frames);
    }

    pub fn sound_present(&self) {
        tell(&News::SoundPresent, &[]);
    }

    /// Attend que le logiciel veuille la suite du son.
    pub fn sound_room(&self, generation: u64) {
        tell(&News::SoundRoom { generation }, &[]);
        let mut r = self.replies.hold();
        while !std::mem::take(&mut r.sound) {
            r = self.changed.wait(r).unwrap();
        }
    }

    pub fn sound(&self, generation: u64, time: f64, frames: &[Frame]) {
        tell(&News::Sound { generation, time }, frames);
    }

    pub fn sound_end(&self, generation: u64, at: f64) {
        tell(&News::SoundEnd { generation, at }, &[]);
    }
}

fn store(r: &mut Replies, place: &Place, frame: &VideoFrame) -> Option<Shape> {
    let segment = match r.open.entry(place.id) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => match Segment::open(&place.name, place.bytes) {
            Ok(s) => e.insert(s),
            Err(e) => {
                log::error!("mémoire partagée : {e}");
                return None;
            }
        },
    };
    Some(frame.pack(segment.write()))
}

/// Programme d'un processus de lecture. Ne rend la main qu'à la fin du travail.
pub fn run() -> ! {
    claim_output();
    crate::init();
    let _ = log::set_logger(&Diary);
    log::set_max_level(log::LevelFilter::Info);
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}\n{}", std::backtrace::Backtrace::force_capture());
        default(info);
        // Un fil perdu laisserait un lecteur muet : mieux vaut repartir à neuf.
        std::process::exit(101);
    }));
    tell(&News::Hello(VERSION.into()), &[]);
    let mut input = stdin();
    let job = match wire::receive::<Order>(&mut input) {
        Ok((Order::Start(job), _)) => *job,
        _ => std::process::exit(0),
    };
    sabotage(&job);
    match job {
        Job::File { path, hardware } => file(input, path, hardware),
        Job::Capture(spec) => live(input, &spec),
        Job::Ask(question) => {
            // Si plus personne n'attend la réponse, autant s'arrêter.
            std::thread::spawn(move || {
                while wire::receive::<Order>(&mut input).is_ok() {}
                std::process::exit(0);
            });
            answer(question);
        }
    }
    tell(&News::Done, &[]);
    std::process::exit(0);
}

/// Pour les essais : `REAL_LIVE_CRASH=nom` fait tomber le lecteur de ce fichier.
fn sabotage(job: &Job) {
    let Ok(name) = std::env::var("REAL_LIVE_CRASH") else { return };
    if matches!(job, Job::File { path, .. } if path.to_string_lossy().contains(&name)) {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            crash()
        });
    }
}

/// Réserve le tuyau aux messages : un pilote bavard écrit sur la sortie standard.
fn claim_output() {
    #[cfg(unix)]
    let file = {
        use std::os::fd::FromRawFd;
        // SAFETY: descripteurs standard, au tout début du programme.
        unsafe {
            let ours = libc::dup(1);
            libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::dup2(2, 1);
            std::fs::File::from_raw_fd(ours)
        }
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE, SetStdHandle};
        // SAFETY: poignée donnée par le logiciel au lancement ; plus personne d'autre ne l'a.
        unsafe {
            let ours = GetStdHandle(STD_OUTPUT_HANDLE);
            SetStdHandle(STD_OUTPUT_HANDLE, std::ptr::null_mut());
            std::fs::File::from(OwnedHandle::from_raw_handle(ours))
        }
    };
    let _ = OUTPUT.set(Mutex::new(file));
}

fn file(mut input: Stdin, path: PathBuf, hardware: bool) {
    let outlet = Arc::new(Outlet::default());
    let picture = Arc::new(player::Shared::remote(outlet.clone()));
    let voice = Arc::new(sound::Shared::remote(outlet.clone()));
    let (p, v, o) = (picture.clone(), voice.clone(), outlet);
    std::thread::spawn(move || {
        while let Ok((order, _)) = wire::receive::<Order>(&mut input) {
            match order {
                Order::Picture(w) => {
                    let mut s = p.state.hold();
                    let Wanted { generation, seek_to, range, reduce, looping } = w;
                    s.eof &= s.generation == generation;
                    (s.generation, s.seek_to, s.range) = (generation, seek_to, range);
                    (s.reduce, s.looping) = (reduce, looping);
                    p.wake.notify_all();
                }
                Order::Sound(w) => v.order(w.generation, w.seek_to, w.range, w.looping),
                other => reply(&o, other),
            }
        }
        std::process::exit(0);
    });
    let (path2, voice2) = (path.clone(), voice);
    let voice = std::thread::spawn(move || sound::run(&path2, &voice2));
    decoder::run(&path, hardware, &picture);
    let _ = voice.join();
}

fn reply(outlet: &Outlet, order: Order) {
    let mut r = outlet.replies.hold();
    match order {
        Order::Place(p) => r.picture = Some(p),
        Order::SoundPlace => r.sound = true,
        Order::Grant(p) => r.grants.push(p),
        Order::Forget(id) => _ = r.open.remove(&id),
        _ => {}
    }
    outlet.changed.notify_all();
}

fn live(mut input: Stdin, spec: &CaptureSpec) {
    let outlet = Arc::new(Outlet::default());
    let sink = Arc::new(Sink::new(spec.channels, Some(outlet.clone())));
    let s = sink.clone();
    std::thread::spawn(move || {
        while let Ok((order, _)) = wire::receive::<Order>(&mut input) {
            match order {
                Order::Tally(program, preview) => s.set_tally(program, preview),
                other => reply(&outlet, other),
            }
        }
        // La carte se referme proprement ; sinon le logiciel nous arrêtera.
        s.stop();
    });
    crate::live::keep_reading(spec, &sink);
}

fn answer(question: Question) {
    let answer = match question {
        Question::Measure { path, range } => {
            let progress = |t| {
                tell(&News::Answer(Answer::Progress(t)), &[]);
                true
            };
            Answer::Measure(sound::measure_here(&path, range, progress))
        }
        Question::Devices => Answer::Devices(capture::devices_here()),
        Question::Modes(device) => Answer::Modes(capture::modes_here(&device)),
        Question::Destinations => Answer::Destinations(output::destinations_here()),
        Question::Encoders => {
            let (found, outdated) = encode::encoders_here();
            Answer::Encoders { found, outdated }
        }
    };
    tell(&News::Answer(answer), &[]);
}

/// Accès mémoire interdit, comme en ferait un pilote.
fn crash() -> ! {
    log::error!("plantage demandé");
    // SAFETY: justement pas ; c'est le but.
    unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
    std::process::abort()
}
