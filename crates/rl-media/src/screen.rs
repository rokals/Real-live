//! Capture d'un écran ou d'une fenêtre de cette machine.
use crate::capture::{CaptureDevice, Driver};
use ffmpeg_next::{Dictionary, ffi, format::Pixel, frame};
use std::ffi::CStr;

/// Écrans puis fenêtres ouvertes.
pub fn screens() -> Vec<CaptureDevice> {
    let device = |id, name| CaptureDevice { driver: Driver::Screen, id, name };
    let mut list: Vec<_> =
        (0..system::count()).map(|n| device(format!("screen:{n}"), format!("Écran {}", n + 1))).collect();
    list.extend(system::windows().into_iter().map(|w| device(format!("window:{w}"), w)));
    list
}

type Source = (&'static CStr, String, Dictionary<'static>);

pub(crate) fn source(id: &str) -> Result<Source, String> {
    let mut options = Dictionary::new();
    if let Some(n) = id.strip_prefix("screen:") {
        let n: u32 = n.parse().map_err(|_| "écran inconnu")?;
        if cfg!(windows) {
            // Duplication du bureau : l'écran est lu par la carte graphique.
            let graph = format!("ddagrab=output_idx={n}:framerate=60,hwdownload,format=bgra");
            return Ok((c"lavfi", graph, options));
        }
        if cfg!(target_os = "linux") {
            options.set("framerate", "60");
            options.set("draw_mouse", "1");
            return Ok((c"x11grab", std::env::var("DISPLAY").unwrap_or_else(|_| ":0".into()), options));
        }
    } else if let Some(title) = id.strip_prefix("window:")
        && cfg!(windows)
    {
        options.set("framerate", "60");
        return Ok((c"gdigrab", format!("title={title}"), options));
    }
    Err("capture d'écran indisponible sur ce système".into())
}

/// Windows laisse n'importe quoi dans l'alpha du bureau : il est toujours opaque.
pub(crate) fn drop_alpha(f: &mut frame::Video) {
    if f.format() == Pixel::BGRA {
        // SAFETY: même disposition en mémoire, seul le sens du 4e octet change.
        unsafe { (*f.as_mut_ptr()).format = ffi::AVPixelFormat::from(Pixel::BGRZ) as i32 };
    }
}

#[cfg(windows)]
mod system {
    use std::ffi::c_void;

    type Window = *mut c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn EnumWindows(each: unsafe extern "system" fn(Window, isize) -> i32, context: isize) -> i32;
        fn IsWindowVisible(w: Window) -> i32;
        fn IsIconic(w: Window) -> i32;
        fn GetWindowTextW(w: Window, text: *mut u16, size: i32) -> i32;
        fn GetWindowThreadProcessId(w: Window, process: *mut u32) -> u32;
    }

    const MONITORS: i32 = 80;

    pub fn count() -> u32 {
        // SAFETY: simple lecture.
        unsafe { GetSystemMetrics(MONITORS) }.max(0) as u32
    }

    pub fn windows() -> Vec<String> {
        unsafe extern "system" fn each(w: Window, context: isize) -> i32 {
            // SAFETY: `context` est la liste ci-dessous ; tampon borné.
            unsafe {
                let list = &mut *(context as *mut Vec<String>);
                let mut process = 0;
                GetWindowThreadProcessId(w, &mut process);
                // Ni les fenêtres cachées ou réduites, ni les nôtres (effet miroir).
                if IsWindowVisible(w) != 0 && IsIconic(w) == 0 && process != std::process::id() {
                    let mut text = [0u16; 256];
                    let n = GetWindowTextW(w, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
                    let title = String::from_utf16_lossy(&text[..n]);
                    if !title.trim().is_empty() && title != "Program Manager" && !list.contains(&title) {
                        list.push(title);
                    }
                }
            }
            1
        }
        let mut list: Vec<String> = Vec::new();
        // SAFETY: la liste vit pendant tout l'appel.
        unsafe { EnumWindows(each, &raw mut list as isize) };
        list
    }
}

#[cfg(not(windows))]
mod system {
    pub fn count() -> u32 {
        (cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_some()) as u32
    }

    pub fn windows() -> Vec<String> {
        Vec::new()
    }
}
