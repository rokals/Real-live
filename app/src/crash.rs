//! Photo de la mémoire au moment d'un plantage, prise par le gardien : le
//! processus qui tombe n'est plus en état de rien faire lui-même.
use crate::report;
use crash_handler::{CrashContext, CrashEventResult, CrashHandler, make_crash_event};
use minidumper::{Client, LoopAction, MinidumpBinary, Server, ServerHandler, SocketName};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Adresse du gardien, transmise à tous les processus qu'il lance.
const ADDRESS: &str = "REAL_LIVE_GARDIEN";

struct Photographer;

impl ServerHandler for Photographer {
    fn create_minidump_file(&self) -> Result<(std::fs::File, PathBuf), std::io::Error> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let folder = report::folder().ok_or(std::io::ErrorKind::NotFound)?;
        std::fs::create_dir_all(&folder)?;
        let n = COUNT.fetch_add(1, Relaxed);
        let path = folder.join(format!("{} memoire {n}.dmp", report::now()));
        Ok((std::fs::File::create(&path)?, path))
    }

    fn on_minidump_created(&self, _: Result<MinidumpBinary, minidumper::Error>) -> LoopAction {
        LoopAction::Continue
    }

    fn on_message(&self, _: u32, _: Vec<u8>) {}
}

/// Côté gardien : se tient prêt, sur son propre fil.
pub fn serve() {
    let path = std::env::temp_dir().join(format!("real-live-{}.gardien", std::process::id()));
    let mut server = match Server::with_name(SocketName::from(path.as_path())) {
        Ok(s) => s,
        Err(e) => return log::warn!("rapports sans photo mémoire : {e}"),
    };
    // SAFETY: au tout début du gardien, avant qu'il lance quoi que ce soit.
    unsafe { std::env::set_var(ADDRESS, &path) };
    std::thread::spawn(move || {
        static NEVER: AtomicBool = AtomicBool::new(false);
        if let Err(e) = server.run(Box::new(Photographer), &NEVER, None) {
            log::warn!("photo mémoire : {e}");
        }
    });
}

/// Pour les essais : `REAL_LIVE_CHUTE=faute:8` fait tomber le logiciel au bout de
/// huit secondes, la première fois seulement ; `blocage:8` fige son moteur.
/// À appeler depuis le moteur, à chaque image.
pub struct Rehearsal(Option<(bool, Instant)>);

impl Rehearsal {
    pub fn new() -> Self {
        let wanted = std::env::var("REAL_LIVE_CHUTE").ok().filter(|_| !crate::guardian::resuming());
        let parse = |w: String| {
            let (kind, seconds) = w.split_once(':')?;
            let at = Instant::now() + Duration::from_secs(seconds.parse().ok()?);
            Some((kind == "blocage", at))
        };
        Self(wanted.and_then(parse))
    }

    pub fn step(&self) {
        match self.0 {
            Some((true, at)) if Instant::now() > at => loop {
                std::thread::park();
            },
            // SAFETY: justement pas ; c'est le but.
            Some((false, at)) if Instant::now() > at => unsafe {
                std::ptr::null_mut::<u32>().write_volatile(1)
            },
            _ => {}
        }
    }
}

/// Côté processus surveillé : prévient le gardien juste avant de tomber.
pub fn watch() {
    let Some(address) = std::env::var_os(ADDRESS) else { return };
    let address = PathBuf::from(address);
    let client = match Client::with_name(SocketName::from(address.as_path())) {
        Ok(c) => c,
        Err(e) => return log::warn!("rapports sans photo mémoire : {e}"),
    };
    // SAFETY: rien n'est alloué ni verrouillé ici, seul un message part.
    let event = unsafe {
        make_crash_event(move |context: &CrashContext| {
            let _ = client.request_dump(context);
            // Non traité : le processus meurt de sa vraie cause, que le gardien lit.
            CrashEventResult::Handled(false)
        })
    };
    match CrashHandler::attach(event) {
        // Doit durer autant que le processus.
        Ok(handler) => std::mem::forget(handler),
        Err(e) => log::warn!("rapports sans photo mémoire : {e}"),
    }
}
