//! Place libre sur un disque.
use std::path::Path;

/// Octets libres là où se trouve, ou se trouvera, ce dossier.
pub fn free(folder: &Path) -> Option<u64> {
    space(folder.ancestors().find(|p| p.is_dir())?)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // Largeurs différentes d'un système à l'autre.
fn space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    // SAFETY: structure de nombres, remplie par l'appel ; chemin terminé par un zéro.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut s) == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
    }
}

#[cfg(windows)]
fn space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: chemin terminé par un zéro ; les résultats dont on se passe sont facultatifs.
    let ok =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[test]
fn even_a_missing_folder_has_a_disk() {
    let here = std::env::temp_dir();
    assert!(free(&here).unwrap() > 0);
    assert!(free(&here.join("pas/encore/là")).is_some());
}
