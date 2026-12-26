//! Gardien : un tout petit processus qui lance le logiciel, le regarde vivre, et
//! le relance sur le même show s'il tombe.
use crate::{crash, report, resume};
use std::io::Read;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub const SHOW: &str = "--show";
pub const READER: &str = "--lecteur";
const RESUME: &str = "--reprise";

/// Rendu par un logiciel qui se sait perdu et demande à repartir.
pub const RESTART: i32 = 75;
/// Sans signe du moteur pendant ce temps, il est bloqué.
const PATIENCE: u32 = 8;
/// Chutes rapprochées au-delà desquelles on repart sans reprendre le show, puis
/// on renonce.
const BARE: usize = 3;
const GIVE_UP: usize = 6;
const CLOSE: Duration = Duration::from_secs(120);

/// Faut-il reprendre le show, sans rien demander ?
pub fn resuming() -> bool {
    std::env::args_os().any(|a| a == RESUME)
}

pub fn run() -> ExitCode {
    crash::serve();
    let mut falls: Vec<Instant> = Vec::new();
    loop {
        let mut command = match std::env::current_exe() {
            Ok(exe) => Command::new(exe),
            Err(_) => return ExitCode::FAILURE,
        };
        command.arg(SHOW).args(std::env::args_os().skip(1)).stdout(Stdio::piped());
        if !falls.is_empty() && falls.len() < BARE {
            command.arg(RESUME);
        }
        let Ok(mut child) = command.spawn() else { return ExitCode::FAILURE };
        let begun = Instant::now();
        let (status, frozen) = watch(&mut child);
        let reason = match status {
            _ if frozen => "le moteur ne répondait plus".to_string(),
            Some(s) if fell(s) => rl_engine::media::explain(s),
            Some(s) => return ExitCode::from(s.code().unwrap_or(0) as u8),
            None => return ExitCode::FAILURE,
        };
        falls.retain(|t| t.elapsed() < CLOSE);
        falls.push(Instant::now());
        let details = format!(
            "Tournait depuis : {} s\nChutes en deux minutes : {}",
            begun.elapsed().as_secs(),
            falls.len()
        );
        report::write("logiciel", &reason, &details);
        if falls.len() >= GIVE_UP {
            return ExitCode::FAILURE;
        }
        resume::fallen(&reason);
    }
}

/// Une vraie chute, et non quelqu'un qui ferme le logiciel, même de force.
fn fell(status: ExitStatus) -> bool {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        // Interruption, fin demandée, terminal fermé.
        return !matches!(signal, 1 | 2 | 15);
    }
    // Windows range ses plantages au-delà de 0xC0000000 ; le gestionnaire des
    // tâches, lui, rend 1.
    status.code().is_some_and(|c| c == RESTART || c == 101 || c as u32 >= 0xC000_0000)
}

/// Attend la fin. Vrai s'il a fallu l'arrêter parce qu'il ne bougeait plus.
fn watch(child: &mut Child) -> (Option<ExitStatus>, bool) {
    let (tx, beats) = channel();
    if let Some(mut out) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut byte = [0; 64];
            while out.read(&mut byte).is_ok_and(|n| n > 0) && tx.send(()).is_ok() {}
        });
    }
    let (mut alive, mut silent) = (false, 0);
    loop {
        let t = Instant::now();
        match beats.recv_timeout(Duration::from_secs(1)) {
            Ok(()) => (alive, silent) = (true, 0),
            // Un ordinateur qui sort de veille n'est pas un logiciel bloqué.
            Err(RecvTimeoutError::Timeout) if t.elapsed() < Duration::from_secs(3) => silent += alive as u32,
            Err(RecvTimeoutError::Timeout) => silent = 0,
            Err(RecvTimeoutError::Disconnected) => return (child.wait().ok(), false),
        }
        if let Ok(Some(status)) = child.try_wait() {
            return (Some(status), false);
        }
        if silent >= PATIENCE {
            let _ = child.kill();
            return (child.wait().ok(), true);
        }
    }
}

/// Côté logiciel : prouve chaque seconde que le moteur avance.
#[derive(Clone, Default)]
pub struct Pulse(Arc<AtomicU64>);

impl Pulse {
    pub fn start() -> Self {
        let pulse = Self::default();
        let count = pulse.0.clone();
        std::thread::spawn(move || {
            use std::io::Write;
            let mut seen = 0;
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = count.load(Relaxed);
                if std::mem::replace(&mut seen, now) != now {
                    let mut out = std::io::stdout();
                    if out.write_all(b".").and_then(|()| out.flush()).is_err() {
                        return;
                    }
                }
            }
        });
        pulse
    }

    pub fn beat(&self) {
        self.0.fetch_add(1, Relaxed);
    }
}
