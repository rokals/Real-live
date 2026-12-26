//! Caméra virtuelle : Teams, Zoom ou un navigateur voient Real-Live comme une webcam.
//!
//! Un tel pilote doit être installé et enregistré dans le système. Plutôt que
//! d'en imposer un de plus, on alimente celui d'OBS Studio sous Windows, et
//! celui de v4l2loopback sous Linux.
use crate::output::{Format, Output, Packer, Shot};

pub(crate) use system::{Camera, available};

#[cfg(windows)]
mod system {
    use super::*;
    use crate::output::copy_rows;
    use ffmpeg_next::format::Pixel;
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicU32, Ordering::*};
    use std::time::Instant;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileMappingW(
            file: Handle,
            security: *const c_void,
            protect: u32,
            high: u32,
            low: u32,
            name: *const u16,
        ) -> Handle;
        fn MapViewOfFile(mapping: Handle, access: u32, high: u32, low: u32, size: usize) -> *mut u8;
        fn UnmapViewOfFile(view: *const u8) -> i32;
        fn CloseHandle(h: Handle) -> i32;
        fn GetLastError() -> u32;
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(key: isize, path: *const u16, options: u32, access: u32, out: *mut isize) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }

    const CLASSES_ROOT: isize = 0x8000_0000_u32 as i32 as isize;
    const KEY_READ: u32 = 0x2_0019;
    const PAGE_READWRITE: u32 = 4;
    const MAP_ALL: u32 = 0xF001F;
    const ALREADY_EXISTS: u32 = 183;
    const READY: u32 = 2;
    const STARTING: u32 = 1;
    const STOPPING: u32 = 3;
    /// Entête du fichier partagé, arrondie à 32 octets.
    const HEADER: usize = 96;
    const FRAME_HEADER: usize = 32;

    /// Début du fichier partagé, tel que le lit la caméra d'OBS.
    #[repr(C)]
    struct Header {
        write: AtomicU32,
        read: AtomicU32,
        state: AtomicU32,
        offsets: [u32; 3],
        kind: u32,
        width: u32,
        height: u32,
        /// Durée d'une image, en unités de 100 ns.
        interval: u64,
        reserved: [u32; 8],
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    pub(crate) fn available() -> bool {
        let path = wide("CLSID\\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}");
        let mut key = 0;
        // SAFETY: simple lecture du registre.
        unsafe {
            let found = RegOpenKeyExW(CLASSES_ROOT, path.as_ptr(), 0, KEY_READ, &mut key) == 0;
            if found {
                RegCloseKey(key);
            }
            found
        }
    }

    struct Queue {
        mapping: Handle,
        view: *mut u8,
        format: Format,
        slot: usize,
    }

    impl Queue {
        fn new(format: Format) -> Result<Self, String> {
            let picture = format.width as usize * format.height as usize * 3 / 2;
            let slot = (picture + FRAME_HEADER).next_multiple_of(32);
            let size = HEADER + slot * 3;
            let name = wide("OBSVirtualCamVideo");
            // SAFETY: fichier en mémoire à nous seuls : on refuse s'il existe
            // déjà. L'entête tient dans la taille demandée.
            unsafe {
                let mapping = CreateFileMappingW(
                    -1isize as Handle,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    size as u32,
                    name.as_ptr(),
                );
                let taken = GetLastError() == ALREADY_EXISTS;
                if mapping.is_null() {
                    return Err("caméra virtuelle : mémoire partagée refusée".into());
                }
                if taken {
                    CloseHandle(mapping);
                    return Err("la caméra virtuelle est déjà utilisée, sans doute par OBS".into());
                }
                let view = MapViewOfFile(mapping, MAP_ALL, 0, 0, 0);
                if view.is_null() {
                    CloseHandle(mapping);
                    return Err("caméra virtuelle : mémoire partagée illisible".into());
                }
                let h = &mut *(view as *mut Header);
                h.offsets = [0, 1, 2].map(|n| (HEADER + slot * n) as u32);
                (h.width, h.height) = (format.width, format.height);
                h.interval = (10_000_000.0 / format.fps()) as u64;
                h.state.store(STARTING, Release);
                Ok(Self { mapping, view, format, slot })
            }
        }

        fn header(&self) -> &Header {
            // SAFETY: la vue vit autant que `self`.
            unsafe { &*(self.view as *const Header) }
        }

        fn write(&mut self, luma: (&[u8], usize), chroma: (&[u8], usize), time: u64) {
            let n = self.header().write.fetch_add(1, AcqRel).wrapping_add(1);
            let (w, h) = (self.format.width as usize, self.format.height as usize);
            // SAFETY: l'emplacement est dans la vue ; le lecteur lit une autre image.
            let slot = unsafe {
                std::slice::from_raw_parts_mut(
                    self.view.add(HEADER + self.slot * (n as usize % 3)),
                    self.slot,
                )
            };
            slot[..8].copy_from_slice(&time.to_ne_bytes());
            let (y, uv) = slot[FRAME_HEADER..].split_at_mut(w * h);
            copy_rows(luma.0, luma.1, y, w, w);
            copy_rows(chroma.0, chroma.1, &mut uv[..w * (h / 2)], w, w);
            self.header().read.store(n, Release);
            self.header().state.store(READY, Release);
        }
    }

    impl Drop for Queue {
        fn drop(&mut self) {
            self.header().state.store(STOPPING, Release);
            // SAFETY: rendus une seule fois.
            unsafe {
                UnmapViewOfFile(self.view);
                CloseHandle(self.mapping);
            }
            self.view = null_mut();
        }
    }

    pub(crate) struct Camera {
        queue: Option<Queue>,
        packer: Packer,
        start: Instant,
    }

    impl Camera {
        pub fn open() -> Result<Self, String> {
            if !available() {
                return Err("caméra virtuelle absente : installe OBS Studio".into());
            }
            Ok(Self::new())
        }

        pub fn new() -> Self {
            Self { queue: None, packer: Packer::default(), start: Instant::now() }
        }
    }

    impl Output for Camera {
        fn send(&mut self, shot: Shot) -> Result<(), String> {
            let format = shot.format();
            if self.queue.as_ref().is_none_or(|q| q.format != format) {
                self.queue = None;
                self.queue = Some(Queue::new(format)?);
            }
            let f = self.packer.run(&shot, Pixel::NV12)?;
            let time = self.start.elapsed().as_nanos() as u64;
            if let Some(q) = &mut self.queue {
                q.write((f.data(0), f.stride(0)), (f.data(1), f.stride(1)), time);
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Relit le fichier partagé comme le fait la caméra d'OBS.
        #[test]
        fn frames_land_where_the_camera_reads_them() {
            assert_eq!(size_of::<Header>(), 80);
            let mut camera = Camera::new();
            let red: Vec<u8> = [255, 0, 0, 255].repeat(64 * 36);
            let shot = Shot { data: &red, width: 64, height: 36, stride: 256, rate: (50, 1), sound: &[] };
            for _ in 0..4 {
                camera.send(shot).unwrap();
            }
            let q = camera.queue.as_ref().unwrap();
            let h = q.header();
            assert_eq!((h.read.load(Acquire), h.state.load(Acquire)), (4, READY));
            assert_eq!((h.width, h.height, h.interval), (64, 36, 200_000));
            let at = h.offsets[4 % 3] as usize + FRAME_HEADER;
            let read = |n: usize| unsafe { *q.view.add(at + n) } as i32;
            // Rouge en BT.601 réduit : Y 81, U 90, V 240.
            for (n, expected) in [(0, 81), (64 * 36 - 1, 81), (64 * 36, 90), (64 * 36 + 1, 240)] {
                assert!((read(n) - expected).abs() <= 2, "{n} : {}", read(n));
            }
            // Un second émetteur est refusé, pas mélangé au premier.
            assert!(Camera::new().send(shot).is_err());
            drop(camera);
            Camera::new().send(shot).unwrap();
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use ffmpeg_next::format::Pixel;
    use std::ffi::{c_int, c_ulong};
    use std::fs::File;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;

    unsafe extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    const SET_FORMAT: c_ulong = 0xC0D0_5605;
    const VIDEO_OUTPUT: u32 = 2;
    const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
    const PROGRESSIVE: u32 = 1;
    const REC709: u32 = 3;

    /// `struct v4l2_format`, avec sa seule variante utile ici.
    #[repr(C, align(8))]
    struct V4lFormat {
        kind: u32,
        _pad: u32,
        width: u32,
        height: u32,
        pixels: u32,
        field: u32,
        stride: u32,
        size: u32,
        space: u32,
        rest: [u32; 43],
    }

    fn device() -> Option<PathBuf> {
        // v4l2loopback se range parmi les périphériques virtuels.
        let list = std::fs::read_dir("/sys/devices/virtual/video4linux").ok()?;
        let mut names: Vec<_> = list.flatten().map(|e| e.file_name()).collect();
        names.sort();
        names.first().map(|n| PathBuf::from("/dev").join(n))
    }

    pub(crate) fn available() -> bool {
        device().is_some()
    }

    pub(crate) struct Camera {
        path: PathBuf,
        file: Option<(File, Format)>,
        packer: Packer,
        line: Vec<u8>,
    }

    impl Camera {
        pub fn open() -> Result<Self, String> {
            let path = device().ok_or("caméra virtuelle absente : installe v4l2loopback")?;
            Ok(Self { path, file: None, packer: Packer::default(), line: Vec::new() })
        }
    }

    impl Output for Camera {
        fn send(&mut self, shot: Shot) -> Result<(), String> {
            let format = shot.format();
            let row = shot.width as usize * 2;
            if self.file.as_ref().is_none_or(|f| f.1 != format) {
                self.file = None;
                let text = |e: std::io::Error| format!("{} : {e}", self.path.display());
                let file = File::options().read(true).write(true).open(&self.path).map_err(text)?;
                let mut wanted = V4lFormat {
                    kind: VIDEO_OUTPUT,
                    _pad: 0,
                    width: shot.width,
                    height: shot.height,
                    pixels: YUYV,
                    field: PROGRESSIVE,
                    stride: row as u32,
                    size: row as u32 * shot.height,
                    space: REC709,
                    rest: [0; 43],
                };
                // SAFETY: structure de la taille annoncée par le code d'appel.
                if unsafe { ioctl(file.as_raw_fd(), SET_FORMAT, &raw mut wanted) } < 0 {
                    return Err(text(std::io::Error::last_os_error()));
                }
                self.file = Some((file, format));
            }
            let f = self.packer.run(&shot, Pixel::YUYV422)?;
            self.line.clear();
            for l in f.data(0).chunks(f.stride(0)).take(shot.height as usize) {
                self.line.extend_from_slice(&l[..row]);
            }
            let Some((file, _)) = &mut self.file else { return Ok(()) };
            file.write_all(&self.line).map_err(|e| e.to_string())
        }
    }

    #[test]
    fn format_matches_the_kernel_structure() {
        assert_eq!(size_of::<V4lFormat>(), 208);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod system {
    use super::*;

    pub(crate) fn available() -> bool {
        false
    }

    pub(crate) struct Camera;

    impl Camera {
        pub fn open() -> Result<Self, String> {
            let _ = Packer::default;
            Err("caméra virtuelle indisponible sur ce système".into())
        }
    }

    impl Output for Camera {
        fn send(&mut self, shot: Shot) -> Result<(), String> {
            let _: Format = shot.format();
            Ok(())
        }
    }
}
