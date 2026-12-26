//! Entrées et sorties des cartes AJA (KONA, Io, Corvid, T-TAP Pro…). Le pilote AJA doit
//! être installé sur la machine ; sans lui, la liste est vide.

/// Une entrée physique d'une carte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Info {
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    interlaced: i32,
    top_first: i32,
}

impl Info {
    /// `Some(true)` : entrelacé, trame du haut en premier.
    pub fn top_first(&self) -> Option<bool> {
        (self.interlaced != 0).then_some(self.top_first != 0)
    }

    pub fn bytes(&self) -> usize {
        self.stride.max(0) as usize * self.height.max(0) as usize
    }
}

#[derive(Debug)]
pub enum OpenError {
    /// La carte va bien, mais rien n'arrive sur cette entrée.
    NoSignal,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    Frame,
    Nothing,
    /// Signal changé ou perdu : rouvrir.
    Changed,
}

#[cfg(aja)]
mod native {
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    unsafe extern "C" {
        fn rl_aja_list(found: extern "C" fn(*mut c_void, *const c_char, *const c_char), context: *mut c_void);
        fn rl_aja_open(id: *const c_char, silent: *mut c_int, error: *mut c_char, size: c_int)
        -> *mut c_void;
        fn rl_aja_info(capture: *mut c_void, out: *mut Info);
        fn rl_aja_read(
            capture: *mut c_void,
            to: *mut u8,
            size: c_int,
            sound: *mut i32,
            room: c_int,
            heard: *mut c_int,
        ) -> c_int;
        fn rl_aja_voices(capture: *mut c_void) -> c_int;
        fn rl_aja_close(capture: *mut c_void);
        fn rl_aja_outputs(
            found: extern "C" fn(*mut c_void, *const c_char, *const c_char),
            context: *mut c_void,
        );
        fn rl_aja_play(
            id: *const c_char,
            width: c_int,
            height: c_int,
            num: c_int,
            den: c_int,
            error: *mut c_char,
            size: c_int,
        ) -> *mut c_void;
        fn rl_aja_write(
            playback: *mut c_void,
            from: *const u8,
            size: c_int,
            sound: *const i32,
            heard: c_int,
        ) -> c_int;
    }

    pub const SUPPORTED: bool = true;

    pub fn ports() -> Vec<Port> {
        list(rl_aja_list)
    }

    pub fn outputs() -> Vec<Port> {
        list(rl_aja_outputs)
    }

    type Found = extern "C" fn(*mut c_void, *const c_char, *const c_char);

    fn list(search: unsafe extern "C" fn(Found, *mut c_void)) -> Vec<Port> {
        extern "C" fn found(context: *mut c_void, id: *const c_char, name: *const c_char) {
            // SAFETY: `context` est la liste ci-dessous, les textes sont valides pendant l'appel.
            unsafe {
                let list = &mut *(context as *mut Vec<Port>);
                let text = |p| CStr::from_ptr(p).to_string_lossy().into_owned();
                list.push(Port { id: text(id), name: text(name) });
            }
        }
        let mut list: Vec<Port> = Vec::new();
        // SAFETY: la liste vit pendant tout l'appel.
        unsafe { search(found, &raw mut list as *mut c_void) };
        list
    }

    pub struct Capture(*mut c_void, Vec<i32>);

    /// Son d'une image : 16 voies, 67 ms au pire, arrondi au large.
    const SOUND: usize = 64 * 1024;

    // SAFETY: un seul fil à la fois s'en sert, ce que garantit `&mut`.
    unsafe impl Send for Capture {}

    impl Capture {
        pub fn open(id: &str) -> Result<Self, OpenError> {
            let id = CString::new(id).map_err(|e| OpenError::Failed(e.to_string()))?;
            let mut error = [0 as c_char; 256];
            let mut silent = 0;
            // SAFETY: tampons valides et bornés, toujours terminés par un zéro.
            unsafe {
                let c = rl_aja_open(id.as_ptr(), &mut silent, error.as_mut_ptr(), error.len() as c_int);
                match (c.is_null(), silent) {
                    (false, _) => Ok(Self(c, vec![0; SOUND])),
                    (true, 0) => {
                        Err(OpenError::Failed(CStr::from_ptr(error.as_ptr()).to_string_lossy().into_owned()))
                    }
                    _ => Err(OpenError::NoSignal),
                }
            }
        }

        pub fn info(&self) -> Info {
            let mut info = Info::default();
            // SAFETY: capture ouverte.
            unsafe { rl_aja_info(self.0, &mut info) };
            info
        }

        /// Voies entrelacées dans le son.
        pub fn voices(&self) -> usize {
            // SAFETY: capture ouverte.
            unsafe { rl_aja_voices(self.0) }.max(0) as usize
        }

        /// `to` doit faire exactement `info().bytes()`. `sound` reçoit le son de l'image,
        /// en 48 kHz et 32 bits.
        pub fn read(&mut self, to: &mut [u8], sound: impl FnOnce(&[i32])) -> Read {
            let mut heard = 0;
            let room = (self.1.len() * 4) as c_int;
            // SAFETY: chaque tampon et sa taille vont ensemble.
            let r = unsafe {
                let to = (to.as_mut_ptr(), to.len() as c_int);
                rl_aja_read(self.0, to.0, to.1, self.1.as_mut_ptr(), room, &mut heard)
            };
            match r {
                1 => {
                    sound(&self.1[..(heard.max(0) as usize / 4).min(self.1.len())]);
                    Read::Frame
                }
                0 => Read::Nothing,
                _ => Read::Changed,
            }
        }
    }

    /// Sortie d'une carte, ouverte dans un format précis.
    pub struct Playback(*mut c_void);

    impl Playback {
        pub fn open(id: &str, (width, height): (u32, u32), (num, den): (u32, u32)) -> Result<Self, String> {
            let id = CString::new(id).map_err(|e| e.to_string())?;
            let mut error = [0 as c_char; 256];
            // SAFETY: tampon valide et borné, toujours terminé par un zéro.
            unsafe {
                let c = rl_aja_play(
                    id.as_ptr(),
                    width as c_int,
                    height as c_int,
                    num as c_int,
                    den as c_int,
                    error.as_mut_ptr(),
                    error.len() as c_int,
                );
                if c.is_null() {
                    return Err(CStr::from_ptr(error.as_ptr()).to_string_lossy().into_owned());
                }
                Ok(Self(c))
            }
        }

        pub fn info(&self) -> Info {
            let mut info = Info::default();
            // SAFETY: sortie ouverte.
            unsafe { rl_aja_info(self.0, &mut info) };
            info
        }

        /// Voies à entrelacer dans le son.
        pub fn voices(&self) -> usize {
            // SAFETY: sortie ouverte.
            unsafe { rl_aja_voices(self.0) }.max(0) as usize
        }

        /// Attend qu'une place se libère dans la carte ; faux si l'image a été sautée,
        /// rien si la carte ne répond plus.
        pub fn write(&mut self, from: &[u8], sound: &[i32]) -> Option<bool> {
            let heard = size_of_val(sound) as c_int;
            // SAFETY: chaque tampon et sa taille vont ensemble.
            match unsafe { rl_aja_write(self.0, from.as_ptr(), from.len() as c_int, sound.as_ptr(), heard) } {
                ..0 => None,
                r => Some(r > 0),
            }
        }
    }

    impl Drop for Playback {
        fn drop(&mut self) {
            // SAFETY: fermée une seule fois.
            unsafe { rl_aja_close(self.0) };
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            // SAFETY: fermée une seule fois.
            unsafe { rl_aja_close(self.0) };
        }
    }
}

#[cfg(not(aja))]
mod native {
    use super::*;

    pub const SUPPORTED: bool = false;

    pub fn ports() -> Vec<Port> {
        Vec::new()
    }

    pub fn outputs() -> Vec<Port> {
        Vec::new()
    }

    pub struct Playback(());

    impl Playback {
        pub fn open(_: &str, _: (u32, u32), _: (u32, u32)) -> Result<Self, String> {
            Err("version construite sans AJA".into())
        }

        pub fn info(&self) -> Info {
            Info::default()
        }

        pub fn voices(&self) -> usize {
            0
        }

        pub fn write(&mut self, _: &[u8], _: &[i32]) -> Option<bool> {
            None
        }
    }

    pub struct Capture(());

    impl Capture {
        pub fn open(_: &str) -> Result<Self, OpenError> {
            Err(OpenError::Failed("version construite sans AJA".into()))
        }

        pub fn info(&self) -> Info {
            Info::default()
        }

        pub fn voices(&self) -> usize {
            0
        }

        pub fn read(&mut self, _: &mut [u8], _: impl FnOnce(&[i32])) -> Read {
            Read::Changed
        }
    }
}

pub use native::{Capture, Playback, SUPPORTED, outputs, ports};

#[cfg(test)]
mod tests {
    use super::*;

    /// Sans carte ni pilote, tout doit répondre proprement.
    #[test]
    fn no_card_is_not_an_error() {
        assert!(outputs().is_empty());
        assert!(Playback::open("absente/2", (1920, 1080), (50, 1)).is_err());
        eprintln!("AJA inclus : {SUPPORTED}, entrées : {:?}", ports());
        assert!(matches!(Capture::open("absente/1"), Err(OpenError::Failed(_))));
        assert!(matches!(Capture::open("nimporte"), Err(OpenError::Failed(_))));
    }
}
