//! Mémoire partagée entre le logiciel et ses processus de lecture : une image
//! décodée passe de l'un à l'autre sans jamais traverser un tuyau.
use std::io;

/// Zone partagée. Elle disparaît avec le dernier qui la tient, plantage compris.
pub(crate) struct Segment {
    data: *mut u8,
    bytes: usize,
    #[allow(dead_code)] // Tenu pour garder la zone en vie.
    handle: system::Handle,
}

// SAFETY: simple zone d'octets ; l'accès est réglé par le protocole, un seul des
// deux côtés y touche à la fois.
unsafe impl Send for Segment {}
unsafe impl Sync for Segment {}

impl Segment {
    /// Nouvelle zone, et le nom qui permet à l'autre processus de l'ouvrir.
    pub fn create(bytes: usize) -> io::Result<(Self, String)> {
        let (handle, name) = system::create(bytes)?;
        let data = system::map(&handle, bytes)?;
        Ok((Self { data, bytes, handle }, name))
    }

    pub fn open(name: &str, bytes: usize) -> io::Result<Self> {
        let handle = system::open(name)?;
        let data = system::map(&handle, bytes)?;
        Ok(Self { data, bytes, handle })
    }

    pub fn read(&self) -> &[u8] {
        // SAFETY: zone de `bytes` octets, en place tant que `self` vit.
        unsafe { std::slice::from_raw_parts(self.data, self.bytes) }
    }

    pub fn write(&mut self) -> &mut [u8] {
        // SAFETY: comme `read` ; l'autre côté n'y touche pas entre-temps.
        unsafe { std::slice::from_raw_parts_mut(self.data, self.bytes) }
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        system::unmap(self.data, self.bytes);
    }
}

#[cfg(unix)]
mod system {
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd};

    pub type Handle = File;

    /// Sans nom dans le système : rien ne traîne après un plantage.
    #[cfg(target_os = "linux")]
    pub fn create(bytes: usize) -> io::Result<(Handle, String)> {
        // SAFETY: nom terminé par un zéro ; le descripteur neuf est confié à `File`.
        let fd = unsafe { libc::memfd_create(c"real-live".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(bytes as u64)?;
        let name = format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd());
        Ok((file, name))
    }

    #[cfg(target_os = "linux")]
    pub fn open(name: &str) -> io::Result<Handle> {
        File::options().read(true).write(true).open(name)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn create(bytes: usize) -> io::Result<(Handle, String)> {
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "real-live-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Relaxed)
        ));
        let file = File::options().read(true).write(true).create_new(true).open(&path)?;
        file.set_len(bytes as u64)?;
        Ok((file, path.to_string_lossy().into_owned()))
    }

    #[cfg(not(target_os = "linux"))]
    pub fn open(name: &str) -> io::Result<Handle> {
        let file = File::options().read(true).write(true).open(name)?;
        // Les deux côtés la tiennent : son nom ne sert plus.
        let _ = std::fs::remove_file(name);
        Ok(file)
    }

    pub fn map(file: &Handle, bytes: usize) -> io::Result<*mut u8> {
        // SAFETY: fichier ouvert et assez long ; résultat vérifié.
        let data = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if data == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(data.cast()) }
    }

    pub fn unmap(data: *mut u8, bytes: usize) {
        // SAFETY: zone rendue par `map`, avec la même taille.
        unsafe { libc::munmap(data.cast(), bytes) };
    }
}

#[cfg(windows)]
mod system {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW,
        PAGE_READWRITE, UnmapViewOfFile,
    };

    pub type Handle = OwnedHandle;

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain([0]).collect()
    }

    fn own(handle: windows_sys::Win32::Foundation::HANDLE) -> io::Result<Handle> {
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: poignée neuve et valide, dont nous sommes seuls propriétaires.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub fn create(bytes: usize) -> io::Result<(Handle, String)> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("Local\\RealLive-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed));
        let (high, low) = ((bytes as u64 >> 32) as u32, bytes as u32);
        // SAFETY: nom terminé par un zéro ; zone gardée en mémoire, sans fichier.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                high,
                low,
                wide(&name).as_ptr(),
            )
        };
        Ok((own(handle)?, name))
    }

    pub fn open(name: &str) -> io::Result<Handle> {
        // SAFETY: nom terminé par un zéro.
        own(unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, wide(name).as_ptr()) })
    }

    pub fn map(handle: &Handle, bytes: usize) -> io::Result<*mut u8> {
        // SAFETY: poignée valide ; résultat vérifié.
        let view = unsafe { MapViewOfFile(handle.as_raw_handle(), FILE_MAP_ALL_ACCESS, 0, 0, bytes) };
        if view.Value.is_null() { Err(io::Error::last_os_error()) } else { Ok(view.Value.cast()) }
    }

    pub fn unmap(data: *mut u8, _: usize) {
        // SAFETY: vue rendue par `map`.
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: data.cast() }) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_see_the_same_bytes() {
        let (mut a, name) = Segment::create(10_000).unwrap();
        a.write()[9_999] = 42;
        let mut b = Segment::open(&name, 10_000).unwrap();
        assert_eq!(b.read()[9_999], 42);
        b.write()[0] = 7;
        drop(b);
        assert_eq!((a.read()[0], a.read().len()), (7, 10_000));
        drop(a);
        assert!(Segment::open(&name, 10_000).is_err());
    }
}
