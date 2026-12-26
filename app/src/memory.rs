//! Mémoire du logiciel et de ses processus de lecture réunis.
use rl_engine::media;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// En octets ; mesurée une fois par seconde au plus.
pub fn used() -> usize {
    static LAST: Mutex<Option<(Instant, usize)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    match *last {
        Some((t, bytes)) if t.elapsed() < Duration::from_secs(1) => bytes,
        _ => {
            let ours = memory_stats::memory_stats().map_or(0, |m| m.physical_mem);
            let bytes = ours + media::readers().iter().filter_map(|r| private(r.0)).sum::<usize>();
            *last = Some((Instant::now(), bytes));
            bytes
        }
    }
}

/// Sans ce qu'un processus partage avec nous : images et bibliothèques.
#[cfg(target_os = "linux")]
fn private(process: u32) -> Option<usize> {
    let text = std::fs::read_to_string(format!("/proc/{process}/statm")).ok()?;
    let mut fields = text.split_whitespace().skip(1).map(|f| f.parse::<usize>().unwrap_or(0));
    Some(fields.next()?.saturating_sub(fields.next()?) * 4096)
}

#[cfg(windows)]
fn private(process: u32) -> Option<usize> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: poignée vérifiée puis fermée ; structure à la taille annoncée.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            return None;
        }
        let mut info: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(handle, (&raw mut info).cast::<PROCESS_MEMORY_COUNTERS>(), size);
        CloseHandle(handle);
        (ok != 0).then_some(info.PrivateUsage.min(info.WorkingSetSize))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn private(_: u32) -> Option<usize> {
    None
}
