//! Les processus que nous lançons ne doivent jamais nous survivre, même si nous
//! sommes tués net.
use std::process::{Child, Command};

#[cfg(windows)]
pub(crate) use windows::{Guard, before};

#[cfg(not(windows))]
pub(crate) use unix::{Guard, before};

#[cfg(windows)]
mod windows {
    use super::{Child, Command};
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    type Handle = *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(security: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(job: Handle, class: i32, info: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(h: Handle) -> i32;
    }

    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
    #[repr(C)]
    #[derive(Default)]
    struct Limits {
        times: [i64; 2],
        flags: u32,
        working_set: [usize; 2],
        active: u32,
        affinity: usize,
        priority: [u32; 2],
        io: [u64; 6],
        memory: [usize; 4],
    }

    const EXTENDED_LIMITS: i32 = 9;
    const KILL_ON_CLOSE: u32 = 0x2000;

    /// Groupe que Windows détruit avec tous ses processus dès que nous disparaissons.
    pub struct Guard(Handle);

    /// Sans fenêtre de console.
    pub fn before(command: &mut Command) {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    impl Guard {
        pub fn new(child: &Child) -> Self {
            // SAFETY: structure conforme à l'en-tête Windows, poignées valides.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let limits = Limits { flags: KILL_ON_CLOSE, ..Default::default() };
                let size = size_of::<Limits>() as u32;
                SetInformationJobObject(job, EXTENDED_LIMITS, (&raw const limits).cast(), size);
                if AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    log::warn!("processus non rattaché : {}", std::io::Error::last_os_error());
                }
                Self(job)
            }
        }

        pub fn close(&mut self) {
            let job = std::mem::replace(&mut self.0, std::ptr::null_mut());
            if !job.is_null() {
                // SAFETY: fermée une seule fois.
                unsafe { CloseHandle(job) };
            }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.close();
        }
    }
}

#[cfg(not(windows))]
mod unix {
    use super::{Child, Command};

    pub struct Guard;

    pub fn before(command: &mut Command) {
        #[cfg(target_os = "linux")]
        {
            use std::ffi::{c_int, c_ulong};
            use std::os::unix::process::CommandExt;
            unsafe extern "C" {
                fn prctl(option: c_int, ...) -> c_int;
            }
            const PR_SET_PDEATHSIG: c_int = 1;
            const SIGKILL: c_ulong = 9;
            // SAFETY: simple appel système, sans allocation. Le fil qui lance le
            // processus vit aussi longtemps que lui.
            unsafe {
                command.pre_exec(|| {
                    prctl(PR_SET_PDEATHSIG, SIGKILL);
                    Ok(())
                });
            }
        }
        let _ = command;
    }

    impl Guard {
        pub fn new(_: &Child) -> Self {
            Self
        }

        pub fn close(&mut self) {}
    }
}
