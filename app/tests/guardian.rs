//! Fait tomber le vrai logiciel, fenêtre comprise, et regarde le gardien agir.
//! Demande un écran : `cargo test -p real-live --test guardian -- --ignored`.
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let id = self.0.id().to_string();
        if cfg!(windows) {
            let _ = Command::new("taskkill").args(["/F", "/T", "/PID", &id]).output();
        } else {
            let _ = Command::new("pkill").args(["-TERM", "-P", &id]).status();
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn folder() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("real-live").join("data")
    } else {
        std::env::temp_dir().join(format!("essai-gardien-{}", std::process::id())).join("real-live")
    }
}

fn launch(rehearsal: &str) -> Running {
    let mut c = Command::new(env!("CARGO_BIN_EXE_real-live"));
    c.env("REAL_LIVE_CHUTE", rehearsal);
    if !cfg!(windows) {
        c.env("XDG_DATA_HOME", folder().parent().unwrap());
    }
    Running(c.spawn().unwrap())
}

fn until(what: &str, limit: u64, ok: impl Fn() -> bool) {
    let t = Instant::now();
    while !ok() {
        let log = std::fs::read_to_string(folder().join("real-live.log")).unwrap_or_default();
        assert!(t.elapsed() < Duration::from_secs(limit), "{what}\n{log}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn reports(end: &str) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder().join("plantages")).into_iter().flatten().flatten();
    files.map(|f| f.path()).filter(|p| p.to_string_lossy().ends_with(end)).collect()
}

fn age(path: &Path) -> Duration {
    path.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).unwrap_or(Duration::MAX)
}

#[test]
#[ignore = "demande un écran"]
fn the_show_comes_back_after_a_crash_or_a_freeze() {
    let _ = std::fs::remove_dir_all(folder());
    let show = folder().join("show-en-cours.json");
    for (n, (rehearsal, reason)) in
        [("faute:12", "mémoire interdit"), ("blocage:12", "ne répondait plus")].into_iter().enumerate()
    {
        let _ = std::fs::remove_file(&show);
        let running = launch(rehearsal);
        until("le show n'est pas noté", 40, || show.exists());
        until("aucun rapport", 60, || reports("logiciel.txt").len() > n);
        let report = reports("logiciel.txt").into_iter().max().unwrap();
        let text = std::fs::read_to_string(report).unwrap();
        assert!(text.contains(reason) && text.contains("démarre"), "{text}");
        let log = folder().join("real-live.log");
        until("pas de reprise", 40, || {
            std::fs::read_to_string(&log).is_ok_and(|l| l.contains("reprise du show"))
        });
        until("le show repris n'est plus suivi", 40, || age(&show) < Duration::from_millis(900));
        drop(running);
        std::thread::sleep(Duration::from_secs(1));
    }
    // La photo de la mémoire, pour la vraie faute seulement.
    let dumps = reports(".dmp");
    assert!(!dumps.is_empty(), "pas de photo mémoire");
    assert!(std::fs::read(&dumps[0]).unwrap().starts_with(b"MDMP"));
    let _ = std::fs::remove_dir_all(folder());
}
