//! Lancement et surveillance d'un processus de lecture.
use super::wire::{self, Job, News, Order, VERSION};
use crate::guard;
use rl_audio::Frame;
use rl_core::Hold;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Dernières lignes gardées pour expliquer un plantage.
const LINES: usize = 40;
/// Pour finir de lui-même, une fois l'arrêt demandé.
const PATIENCE: Duration = Duration::from_secs(3);

/// Ce qui est tombé, et ce qu'on en sait.
#[derive(Clone, Debug)]
pub struct Crash {
    /// Fichier ou appareil concerné.
    pub source: String,
    /// « signal 11 », « code 0xC0000005 ».
    pub reason: String,
    pub lines: Vec<String>,
    pub process: u32,
}

static PROGRAM: OnceLock<(PathBuf, Vec<OsString>)> = OnceLock::new();
type Handler = Box<dyn Fn(&Crash) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Désormais, les médias se lisent dans des processus lancés avec ce programme,
/// qui doit appeler `host`.
pub fn isolate(program: PathBuf, arguments: &[&str]) {
    let _ = PROGRAM.set((program, arguments.iter().map(Into::into).collect()));
}

/// Appelé à chaque plantage d'un processus de lecture.
pub fn on_crash(handler: impl Fn(&Crash) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(handler));
}

/// Programme à lancer, si la lecture est isolée.
pub(crate) fn program() -> Option<&'static (PathBuf, Vec<OsString>)> {
    PROGRAM.get()
}

/// Processus de lecture en cours : numéro, et ce qu'ils lisent.
static RUNNING: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

pub fn readers() -> Vec<(u32, String)> {
    RUNNING.hold().clone()
}

pub(super) struct Process {
    child: Child,
    _guard: guard::Guard,
    source: String,
    lines: Arc<Mutex<VecDeque<String>>>,
}

/// Envoi des ordres, depuis plusieurs fils.
#[derive(Clone)]
pub(super) struct Orders(Arc<Mutex<Option<ChildStdin>>>);

pub(super) struct Reports {
    from: BufReader<ChildStdout>,
    source: String,
    lines: Arc<Mutex<VecDeque<String>>>,
}

/// Il n'a pas pu démarrer, ou n'est pas de notre version : mieux vaut lire ici.
pub(super) struct Unusable;

impl Process {
    pub fn start(job: Job, source: &str) -> Result<(Self, Orders, Reports), Unusable> {
        let Some((program, arguments)) = program() else { return Err(Unusable) };
        let mut command = Command::new(program);
        command.args(arguments).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        guard::before(&mut command);
        let mut child = command.spawn().map_err(|e| {
            log::warn!("lecture à part impossible : {e}");
            Unusable
        })?;
        let guard = guard::Guard::new(&child);
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Unusable);
        };
        let lines = Arc::new(Mutex::new(VecDeque::new()));
        let mut reports =
            Reports { from: BufReader::new(output), source: source.into(), lines: lines.clone() };
        RUNNING.hold().push((child.id(), source.into()));
        let mut process = Self { child, _guard: guard, source: source.into(), lines };
        match reports.next() {
            Some((News::Hello(v), _)) if v == VERSION => {}
            _ => {
                log::warn!("lecture à part impossible : le programme a changé depuis son lancement");
                process.stop();
                return Err(Unusable);
            }
        }
        let orders = Orders(Arc::new(Mutex::new(Some(input))));
        orders.send(&Order::Start(Box::new(job)));
        Ok((process, orders, reports))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Attend la fin après l'arrêt demandé, et l'impose s'il le faut.
    pub fn stop(&mut self) {
        let t = Instant::now();
        while t.elapsed() < PATIENCE {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// À appeler quand ses rapports s'arrêtent sans qu'on l'ait demandé.
    pub fn crashed(&mut self) -> Crash {
        // Un processus qui ne parle plus mais tourne encore ne sert plus à rien.
        self.stop();
        let reason = self.child.wait().map_or_else(|e| e.to_string(), explain);
        let lines = self.lines.hold().iter().cloned().collect();
        let crash = Crash { source: self.source.clone(), reason, lines, process: self.id() };
        log::error!("lecture de {} : plantage ({})", crash.source, crash.reason);
        if let Some(handler) = HANDLER.get() {
            handler(&crash);
        }
        crash
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        RUNNING.hold().retain(|r| r.0 != self.child.id());
        // Déjà fini dans le cas normal ; sinon, il ne doit pas nous survivre.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Comment un processus s'est terminé, en clair.
pub fn explain(status: ExitStatus) -> String {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        let name = match signal {
            4 => " (instruction invalide)",
            6 => " (arrêt volontaire)",
            7 | 10 | 11 => " (accès mémoire interdit)",
            8 => " (calcul impossible)",
            9 => " (tué, mémoire pleine ?)",
            _ => "",
        };
        return format!("signal {signal}{name}");
    }
    match status.code().map(|c| c as u32) {
        Some(101) => "erreur interne (panic)".into(),
        Some(0xC000_0005) => "code 0xC0000005 (accès mémoire interdit)".into(),
        Some(0xC000_00FD) => "code 0xC00000FD (pile pleine)".into(),
        Some(0xC000_0374) => "code 0xC0000374 (mémoire corrompue)".into(),
        Some(0xC000_0409) => "code 0xC0000409 (arrêt volontaire)".into(),
        Some(c) if c > 255 => format!("code 0x{c:08X}"),
        Some(c) => format!("code {c}"),
        None => "arrêt inconnu".into(),
    }
}

impl Orders {
    /// Un envoi raté ne dit rien de plus que la fin des rapports.
    pub fn send(&self, order: &Order) {
        if let Some(input) = &mut *self.0.hold() {
            let _ = wire::send(input, order, &[]);
        }
    }

    /// Ferme le tuyau : le processus comprend qu'il doit s'arrêter.
    pub fn close(&self) {
        *self.0.hold() = None;
    }
}

impl Reports {
    /// Message suivant ; rien si le processus est fini. Son journal passe dans le nôtre.
    pub fn next(&mut self) -> Option<(News, Vec<Frame>)> {
        loop {
            match wire::receive(&mut self.from).ok()? {
                (News::Log(level, text), _) => {
                    let level = [log::Level::Error, log::Level::Warn, log::Level::Info, log::Level::Debug]
                        [(level as usize).clamp(1, 4) - 1];
                    log::log!(level, "{text}");
                    let mut lines = self.lines.hold();
                    if lines.len() == LINES {
                        lines.pop_front();
                    }
                    lines.push_back(format!("{level} {text}"));
                }
                (News::Hello(v), s) => return Some((News::Hello(v), s)),
                message => return Some(message),
            }
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }
}
