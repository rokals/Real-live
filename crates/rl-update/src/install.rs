use crate::Result;
use std::fs;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};

const STAGING: &str = ".maj";
const BACKUP: &str = ".ancienne-version";

/// Déplie `archive` puis remplace les fichiers de `dir`.
///
/// Un exécutable ou une DLL en cours d'utilisation ne peut pas être écrasé
/// sous Windows, mais peut être déplacé : c'est ce que l'on fait.
pub fn install(archive: &[u8], dir: &Path) -> Result<()> {
    let staging = dir.join(STAGING);
    let backup = dir.join(BACKUP);
    let fail = |what: &str, e: std::io::Error| format!("{what} : {e}");
    remove(&staging).map_err(|e| fail("nettoyage", e))?;
    remove(&backup).map_err(|e| fail("nettoyage", e))?;
    fs::create_dir_all(&staging).map_err(|e| fail("dossier non modifiable", e))?;

    let unpacked = unpack(archive, &staging).and_then(|()| {
        let files = list(&staging).map_err(|e| fail("lecture", e))?;
        if files.is_empty() { Err("archive vide".into()) } else { Ok(files) }
    });
    let files = match unpacked {
        Ok(f) => f,
        Err(e) => {
            let _ = remove(&staging);
            return Err(e);
        }
    };

    let mut done: Vec<(&PathBuf, bool)> = Vec::new();
    for file in &files {
        match swap(&staging, &backup, dir, file) {
            Ok(had_old) => done.push((file, had_old)),
            Err(e) => {
                for (file, had_old) in done.into_iter().rev() {
                    let _ = fs::rename(dir.join(file), staging.join(file));
                    if had_old {
                        let _ = fs::rename(backup.join(file), dir.join(file));
                    }
                }
                let _ = remove(&staging);
                return Err(fail(&file.display().to_string(), e));
            }
        }
    }
    let _ = remove(&staging);
    Ok(())
}

/// À appeler au démarrage : efface la version précédente, devenue inutile.
pub fn cleanup(dir: &Path) {
    for name in [STAGING, BACKUP] {
        if let Err(e) = remove(&dir.join(name)) {
            log::warn!("nettoyage de {name} : {e}");
        }
    }
}

fn swap(staging: &Path, backup: &Path, dir: &Path, file: &Path) -> std::io::Result<bool> {
    let (new, old, target) = (staging.join(file), backup.join(file), dir.join(file));
    for p in [&old, &target] {
        fs::create_dir_all(p.parent().unwrap())?;
    }
    let had_old = target.exists();
    if had_old {
        fs::rename(&target, &old)?;
    }
    if let Err(e) = fs::rename(&new, &target) {
        if had_old {
            let _ = fs::rename(&old, &target);
        }
        return Err(e);
    }
    Ok(had_old)
}

fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn unpack(archive: &[u8], to: &Path) -> Result<()> {
    if archive.starts_with(b"PK") {
        let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| e.to_string())?;
        // `extract` refuse les chemins qui sortent du dossier.
        zip.extract(to).map_err(|e| e.to_string())
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
        // Idem pour `unpack`.
        tar.unpack(to).map_err(|e| e.to_string())
    }
}

/// Fichiers sous `root`, en chemins relatifs, sans le dossier racine
/// `real-live/` que contiennent les archives.
fn list(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let wrapper = root.join("real-live");
    if wrapper.is_dir() {
        for entry in fs::read_dir(&wrapper)? {
            let entry = entry?;
            // `real-live/real-live` est l'exécutable : passage par un nom temporaire.
            fs::rename(entry.path(), root.join(format!("~{}", entry.file_name().display())))?;
        }
        fs::remove_dir(&wrapper)?;
        for entry in fs::read_dir(root)?.collect::<std::io::Result<Vec<_>>>()? {
            if let Some(name) = entry.file_name().to_string_lossy().strip_prefix('~') {
                fs::rename(entry.path(), root.join(name))?;
            }
        }
    }
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() && !path.is_symlink() {
                dirs.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                debug_assert!(relative.components().all(|c| matches!(c, Component::Normal(_))));
                files.push(relative);
            }
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn replaces_and_keeps_user_files() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        fs::write(d.join("real-live"), "v1").unwrap();
        fs::write(d.join("perso.txt"), "à moi").unwrap();
        let z = zip_of(&[("real-live/real-live", "v2"), ("real-live/lib/a.so", "lib")]);
        install(&z, d).unwrap();
        assert_eq!(fs::read_to_string(d.join("real-live")).unwrap(), "v2");
        assert_eq!(fs::read_to_string(d.join("lib/a.so")).unwrap(), "lib");
        assert_eq!(fs::read_to_string(d.join("perso.txt")).unwrap(), "à moi");
        cleanup(d);
        assert_eq!(fs::read_dir(d).unwrap().count(), 3);
    }

    #[test]
    fn rolls_back_on_failure() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        fs::write(d.join("a"), "v1").unwrap();
        // `b` est un fichier alors que la mise à jour veut y créer un dossier.
        fs::write(d.join("b"), "obstacle").unwrap();
        let z = zip_of(&[("real-live/a", "v2"), ("real-live/b/c", "v2")]);
        assert!(install(&z, d).is_err());
        assert_eq!(fs::read_to_string(d.join("a")).unwrap(), "v1");
        assert_eq!(fs::read_to_string(d.join("b")).unwrap(), "obstacle");
    }

    #[test]
    fn corrupt_or_malicious_archive_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("app");
        fs::create_dir(&d).unwrap();
        fs::write(d.join("a"), "v1").unwrap();
        assert!(install(b"PK pas un zip", &d).is_err());
        let _ = install(&zip_of(&[("../evade", "x")]), &d);
        assert!(!t.path().join("evade").exists() && !d.join("evade").exists());
        assert_eq!(fs::read_to_string(d.join("a")).unwrap(), "v1");
    }
}
