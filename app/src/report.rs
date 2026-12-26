//! Rapports de plantage : un texte lisible par chute, dans un dossier à part.
use crate::logs;
use rl_engine::media;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Fichiers gardés, les plus récents.
const KEPT: usize = 40;
/// Lignes du journal jointes au rapport.
const LINES: usize = 200;
/// Une même source qui tombe en boucle ne remplit pas le disque.
const PAUSE: Duration = Duration::from_secs(60);

pub fn folder() -> Option<PathBuf> {
    eframe::storage_dir(crate::APP_ID).map(|d| d.join("plantages"))
}

pub fn now() -> String {
    jiff::ZonedDateTime::now().strftime("%Y-%m-%d %Hh%Mm%S").to_string()
}

/// Dernières lignes d'un journal, sans le lire en entier.
fn tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = fs::File::open(path)?;
        let from = f.metadata()?.len().saturating_sub(64 << 10);
        f.seek(SeekFrom::Start(from))?;
        let mut text = Vec::new();
        f.read_to_end(&mut text)?;
        Ok(text)
    };
    let text = read().unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<_> = text.lines().collect();
    lines[lines.len().saturating_sub(LINES)..].join("\n")
}

/// Écrit un rapport et rend son chemin.
pub fn write(what: &str, reason: &str, details: &str) -> Option<PathBuf> {
    let folder = folder()?;
    let _ = fs::create_dir_all(&folder);
    let text = format!(
        "Real-Live {} — {what}\nMotif : {reason}\nDate : {}\nSystème : {} {}\n\n{details}\n\n\
         --- Journal ---\n{}\n",
        env!("CARGO_PKG_VERSION"),
        now(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        logs::path().map(|p| tail(&p)).unwrap_or_default(),
    );
    let path = folder.join(format!("{} {what}.txt", now()));
    let written = fs::write(&path, text);
    prune(&folder);
    written.map_err(|e| log::error!("rapport : {e}")).ok().map(|()| path)
}

fn prune(folder: &Path) {
    let Ok(files) = fs::read_dir(folder) else { return };
    let mut files: Vec<_> = files.flatten().map(|f| f.path()).filter(|p| p.is_file()).collect();
    // Les noms commencent par la date.
    files.sort();
    let extra = files.len().saturating_sub(KEPT);
    files[..extra].iter().for_each(|f| _ = fs::remove_file(f));
}

/// Un processus de lecture est tombé ; le programme continue.
pub fn reader(crash: &media::Crash) {
    static LAST: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let last = last.get_or_insert_default();
    if last.get(&crash.source).is_some_and(|t| t.elapsed() < PAUSE) {
        return;
    }
    last.insert(crash.source.clone(), Instant::now());
    let details = format!(
        "Lecture de : {}\nProcessus : {}\nL'antenne n'a pas été coupée.\n\n--- Dernières lignes du lecteur ---\n{}",
        crash.source,
        crash.process,
        crash.lines.join("\n"),
    );
    write("lecteur", &crash.reason, &details);
}
