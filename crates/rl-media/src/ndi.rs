//! Réception et émission NDI®. La bibliothèque NDI n'est pas livrée : on charge celle de
//! NDI Tools ou du « NDI Runtime » installés sur la machine.
//!
//! NDI® is a registered trademark of Vizrt NDI AB. <https://ndi.video>
use crate::capture::{CaptureDevice, CaptureSpec, Driver};
use crate::frame::from_card;
use crate::live::{Intake, Signal, Sink};
use crate::output::{Output, Shot};
use ffmpeg_next::format::Pixel;
use libloading::Library;
use rl_audio::RATE;
use rl_core::Hold;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Raw = *mut c_void;

#[repr(C)]
struct Source {
    name: *const c_char,
    address: *const c_char,
}

#[repr(C)]
struct FindOptions {
    local: bool,
    groups: *const c_char,
    extra_ips: *const c_char,
}

#[repr(C)]
struct ReceiveOptions {
    source: Source,
    color: c_int,
    bandwidth: c_int,
    fields: bool,
    name: *const c_char,
}

#[repr(C)]
struct Tally {
    program: bool,
    preview: bool,
}

#[repr(C)]
struct Video {
    width: c_int,
    height: c_int,
    four_cc: u32,
    rate: [c_int; 2],
    aspect: f32,
    layout: c_int,
    timecode: i64,
    data: *mut u8,
    stride: c_int,
    metadata: *const c_char,
    timestamp: i64,
}

#[repr(C)]
struct Audio {
    rate: c_int,
    channels: c_int,
    samples: c_int,
    timecode: i64,
    /// Une voie après l'autre.
    data: *mut f32,
    channel_stride: c_int,
    metadata: *const c_char,
    timestamp: i64,
}

#[repr(C)]
struct SendOptions {
    name: *const c_char,
    groups: *const c_char,
    clock_video: bool,
    clock_audio: bool,
}

const PROGRESSIVE: c_int = 1;
/// Horodatage laissé à NDI.
const SYNTHESIZE: i64 = i64::MAX;
const RGBX: u32 = u32::from_le_bytes(*b"RGBX");
const COLOR_UYVY_BGRA: c_int = 1;
const BANDWIDTH_HIGHEST: c_int = 100;
const FRAME_VIDEO: c_int = 1;
const FRAME_AUDIO: c_int = 2;
const FRAME_ERROR: c_int = 4;
const UYVY: u32 = u32::from_le_bytes(*b"UYVY");
const BGRA: u32 = u32::from_le_bytes(*b"BGRA");
const BGRX: u32 = u32::from_le_bytes(*b"BGRX");

struct Ndi {
    find_sources: unsafe extern "C" fn(Raw, *mut u32) -> *const Source,
    find_wait: unsafe extern "C" fn(Raw, u32) -> bool,
    receive_create: unsafe extern "C" fn(*const ReceiveOptions) -> Raw,
    receive_destroy: unsafe extern "C" fn(Raw),
    capture: unsafe extern "C" fn(Raw, *mut Video, *mut Audio, Raw, u32) -> c_int,
    free_audio: unsafe extern "C" fn(Raw, *const Audio),
    free_video: unsafe extern "C" fn(Raw, *const Video),
    set_tally: unsafe extern "C" fn(Raw, *const Tally) -> bool,
    connections: unsafe extern "C" fn(Raw) -> c_int,
    send_create: unsafe extern "C" fn(*const SendOptions) -> Raw,
    send_destroy: unsafe extern "C" fn(Raw),
    send_video: unsafe extern "C" fn(Raw, *const Video),
    send_audio: unsafe extern "C" fn(Raw, *const Audio),
    send_viewers: unsafe extern "C" fn(Raw, u32) -> c_int,
    /// Recherche permanente : une source met quelques secondes à se signaler.
    /// Un seul fil à la fois, la liste rendue ne vaut que jusqu'à l'appel suivant.
    finder: Mutex<Finder>,
}

struct Finder(Raw);
// SAFETY: utilisé uniquement sous le verrou de `Ndi::finder`.
unsafe impl Send for Finder {}

fn candidates() -> Vec<PathBuf> {
    let name = if cfg!(windows) {
        "Processing.NDI.Lib.x64.dll"
    } else if cfg!(target_os = "macos") {
        "libndi.dylib"
    } else {
        "libndi.so.6"
    };
    let mut list: Vec<PathBuf> = ["NDI_RUNTIME_DIR_V6", "NDI_RUNTIME_DIR_V5"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|d| PathBuf::from(d).join(name))
        .collect();
    if cfg!(windows) {
        return list;
    }
    if cfg!(target_os = "macos") {
        list.push(PathBuf::from("/usr/local/lib").join(name));
    }
    list.extend([name, "libndi.so.5"].map(PathBuf::from));
    list
}

fn load() -> Option<Ndi> {
    for path in candidates() {
        // SAFETY: bibliothèque officielle NDI, fonctions déclarées comme dans
        // ses en-têtes. Elle n'est jamais déchargée.
        unsafe {
            let Ok(library) = Library::new(&path) else { continue };
            let library = Box::leak(Box::new(library));
            macro_rules! function {
                ($name:literal) => {
                    match library.get(concat!($name, "\0").as_bytes()) {
                        Ok(f) => *f,
                        Err(e) => {
                            log::warn!("NDI : {e}");
                            continue;
                        }
                    }
                };
            }
            let initialize: unsafe extern "C" fn() -> bool = function!("NDIlib_initialize");
            let find_create: unsafe extern "C" fn(*const FindOptions) -> Raw =
                function!("NDIlib_find_create_v2");
            let ndi = Ndi {
                find_sources: function!("NDIlib_find_get_current_sources"),
                find_wait: function!("NDIlib_find_wait_for_sources"),
                receive_create: function!("NDIlib_recv_create_v3"),
                receive_destroy: function!("NDIlib_recv_destroy"),
                capture: function!("NDIlib_recv_capture_v2"),
                free_audio: function!("NDIlib_recv_free_audio_v2"),
                free_video: function!("NDIlib_recv_free_video_v2"),
                set_tally: function!("NDIlib_recv_set_tally"),
                connections: function!("NDIlib_recv_get_no_connections"),
                send_create: function!("NDIlib_send_create"),
                send_destroy: function!("NDIlib_send_destroy"),
                send_video: function!("NDIlib_send_send_video_v2"),
                send_audio: function!("NDIlib_send_send_audio_v2"),
                send_viewers: function!("NDIlib_send_get_no_connections"),
                finder: Mutex::new(Finder(ptr::null_mut())),
            };
            if !initialize() {
                log::warn!("NDI : processeur trop ancien");
                return None;
            }
            let options = FindOptions { local: true, groups: ptr::null(), extra_ips: ptr::null() };
            *ndi.finder.hold() = Finder(find_create(&options));
            log::info!("NDI chargé depuis {}", path.display());
            return Some(ndi);
        }
    }
    None
}

fn ndi() -> Option<&'static Ndi> {
    static NDI: OnceLock<Option<Ndi>> = OnceLock::new();
    NDI.get_or_init(load).as_ref()
}

/// Vrai si le runtime NDI est installé sur cette machine.
pub fn available() -> bool {
    ndi().is_some()
}

impl Ndi {
    /// Sources visibles : (nom, adresse).
    fn sources(&self) -> Vec<(String, String)> {
        let finder = self.finder.hold();
        if finder.0.is_null() {
            return Vec::new();
        }
        let text = |p: *const c_char| {
            // SAFETY: chaînes valides tant qu'on tient le verrou.
            if p.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        // SAFETY: chercheur valide ; la liste est copiée avant de rendre le verrou.
        unsafe {
            let mut count = 0;
            let list = (self.find_sources)(finder.0, &mut count);
            if list.is_null() {
                return Vec::new();
            }
            let list = std::slice::from_raw_parts(list, count as usize);
            list.iter().map(|s| (text(s.name), text(s.address))).collect()
        }
    }
}

pub(crate) fn devices() -> Vec<CaptureDevice> {
    let Some(ndi) = ndi() else { return Vec::new() };
    if ndi.sources().is_empty() {
        let finder = ndi.finder.hold();
        // SAFETY: chercheur valide sous verrou. Deux secondes suffisent en général ;
        // les sources arrivent une à une, on attend qu'elles se taisent.
        let start = Instant::now();
        let mut wait = 2000;
        while unsafe { (ndi.find_wait)(finder.0, wait) } && start.elapsed() < Duration::from_secs(3) {
            wait = 400;
        }
    }
    let device = |(name, _): (String, String)| CaptureDevice { driver: Driver::Ndi, id: name.clone(), name };
    ndi.sources().into_iter().map(device).collect()
}

struct Receiver<'a> {
    ndi: &'a Ndi,
    raw: Raw,
}

impl Drop for Receiver<'_> {
    fn drop(&mut self) {
        // SAFETY: détruit une seule fois.
        unsafe { (self.ndi.receive_destroy)(self.raw) };
    }
}

pub(crate) fn read(spec: &CaptureSpec, sink: &Sink) -> Result<(), String> {
    let ndi = ndi().ok_or("NDI n'est pas installé (ndi.video)")?;
    // L'adresse évite d'attendre la découverte, mais elle peut changer : le nom suffit.
    let address = ndi.sources().into_iter().find(|s| s.0 == spec.id).map(|s| s.1).unwrap_or_default();
    let c = |s: &str| CString::new(s).map_err(|e| e.to_string());
    let (name, address, me) = (c(&spec.id)?, c(&address)?, c("Real-Live")?);
    let options = ReceiveOptions {
        source: Source {
            name: name.as_ptr(),
            address: if address.is_empty() { ptr::null() } else { address.as_ptr() },
        },
        color: COLOR_UYVY_BGRA,
        bandwidth: BANDWIDTH_HIGHEST,
        // NDI désentrelace lui-même.
        fields: false,
        name: me.as_ptr(),
    };
    // SAFETY: options et chaînes valides pendant l'appel.
    let raw = unsafe { (ndi.receive_create)(&options) };
    if raw.is_null() {
        return Err("NDI refuse cette source".into());
    }
    let receiver = Receiver { ndi, raw };
    let mut intake = Intake::new(sink);
    let mut tally = None;
    let mut quiet = 0;
    while !sink.stopped() {
        let now = sink.tally();
        if tally != Some(now) {
            tally = Some(now);
            // SAFETY: récepteur valide.
            unsafe { (ndi.set_tally)(receiver.raw, &Tally { program: now.0, preview: now.1 }) };
        }
        let mut video = std::mem::MaybeUninit::<Video>::zeroed();
        let mut audio = std::mem::MaybeUninit::<Audio>::zeroed();
        // SAFETY: NDI remplit `video` ou `audio` selon ce qu'il annonce ; on
        // copie, puis on rend.
        unsafe {
            match (ndi.capture)(receiver.raw, video.as_mut_ptr(), audio.as_mut_ptr(), ptr::null_mut(), 100) {
                FRAME_VIDEO => {
                    quiet = 0;
                    let v = video.assume_init_ref();
                    if let Some(f) = convert(v) {
                        intake.push(f);
                    }
                    (ndi.free_video)(receiver.raw, v);
                }
                FRAME_AUDIO => {
                    quiet = 0;
                    let a = audio.assume_init_ref();
                    listen(a, sink);
                    (ndi.free_audio)(receiver.raw, a);
                }
                FRAME_ERROR => return Err("liaison NDI perdue".into()),
                _ => {
                    quiet += 1;
                    // Émetteur éteint : NDI se reconnecte seul quand il revient.
                    if quiet == 20 && (ndi.connections)(receiver.raw) == 0 {
                        sink.signal(Signal::Lost("source NDI absente du réseau".into()));
                    }
                }
            }
        }
        if quiet > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

/// # Safety
/// `a` décrit un son encore détenu par NDI.
unsafe fn listen(a: &Audio, sink: &Sink) {
    let stride = a.channel_stride.max(0) as usize / size_of::<f32>();
    let (channels, samples) = (a.channels.max(0) as usize, a.samples.max(0) as usize);
    if a.data.is_null() || stride < samples || channels == 0 {
        return;
    }
    // SAFETY: NDI garantit `channels` voies espacées de `stride` valeurs.
    let data = unsafe { std::slice::from_raw_parts(a.data, stride * (channels - 1) + samples) };
    sink.ear.pick(a.rate.max(0) as u32, samples, channels, |n, c| data[c * stride + n]);
}

/// # Safety
/// `v` décrit une image encore détenue par NDI.
unsafe fn convert(v: &Video) -> Option<ffmpeg_next::frame::Video> {
    let format = match v.four_cc {
        UYVY => Pixel::UYVY422,
        BGRA => Pixel::BGRA,
        BGRX => Pixel::BGRZ,
        _ => return None,
    };
    if v.data.is_null() || v.width <= 0 || v.height <= 0 || v.stride <= 0 {
        return None;
    }
    // SAFETY: NDI garantit `height` lignes de `stride` octets.
    let pixels = unsafe { std::slice::from_raw_parts(v.data, v.stride as usize * v.height as usize) };
    let mut f = from_card(format, (v.width as u32, v.height as u32), pixels, v.stride as usize, None)?;
    if v.aspect > 0.0 {
        let sar = v.aspect as f64 * v.height as f64 / v.width as f64;
        // SAFETY: image que l'on vient de créer.
        unsafe {
            (*f.as_mut_ptr()).sample_aspect_ratio =
                ffmpeg_next::ffi::AVRational { num: (sar * 10_000.0).round() as c_int, den: 10_000 };
        }
    }
    Some(f)
}

/// Émission d'une source sur le réseau.
pub struct Sender {
    ndi: &'static Ndi,
    raw: Raw,
    /// Son à envoyer, une voie après l'autre.
    sound: Vec<f32>,
}

impl Sender {
    pub fn open(name: &str) -> Result<Self, String> {
        let ndi = ndi().ok_or("NDI n'est pas installé (ndi.video)")?;
        let name = CString::new(name).map_err(|e| e.to_string())?;
        // Le moteur donne déjà la cadence.
        let options =
            SendOptions { name: name.as_ptr(), groups: ptr::null(), clock_video: false, clock_audio: false };
        // SAFETY: options et nom valides pendant l'appel.
        let raw = unsafe { (ndi.send_create)(&options) };
        if raw.is_null() {
            return Err("NDI refuse cette sortie : son nom est peut-être déjà pris".into());
        }
        Ok(Self { ndi, raw, sound: Vec::new() })
    }
}

impl Output for Sender {
    fn send(&mut self, shot: Shot) -> Result<(), String> {
        if !shot.valid() {
            return Err("image invalide".into());
        }
        let video = Video {
            width: shot.width as c_int,
            height: shot.height as c_int,
            four_cc: RGBX,
            rate: [shot.rate.0 as c_int, shot.rate.1 as c_int],
            aspect: 0.0, // pixels carrés
            layout: PROGRESSIVE,
            timecode: SYNTHESIZE,
            data: shot.data.as_ptr() as *mut u8,
            stride: shot.stride as c_int,
            metadata: ptr::null(),
            timestamp: 0,
        };
        // SAFETY: taille vérifiée ; l'envoi synchrone ne garde pas le pointeur
        // et n'écrit pas dedans.
        unsafe { (self.ndi.send_video)(self.raw, &video) };
        if shot.sound.is_empty() {
            return Ok(());
        }
        self.sound.clear();
        self.sound.extend(shot.sound.iter().map(|f| f[0]).chain(shot.sound.iter().map(|f| f[1])));
        let samples = shot.sound.len();
        let audio = Audio {
            rate: RATE as c_int,
            channels: 2,
            samples: samples as c_int,
            timecode: SYNTHESIZE,
            data: self.sound.as_mut_ptr(),
            channel_stride: (samples * size_of::<f32>()) as c_int,
            metadata: ptr::null(),
            timestamp: 0,
        };
        // SAFETY: deux voies de `samples` valeurs ; l'envoi copie avant de rendre la main.
        unsafe { (self.ndi.send_audio)(self.raw, &audio) };
        Ok(())
    }

    fn viewers(&self) -> Option<u32> {
        // SAFETY: émetteur valide, sans attente.
        Some(unsafe { (self.ndi.send_viewers)(self.raw, 0) }.max(0) as u32)
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        // SAFETY: détruit une seule fois.
        unsafe { (self.ndi.send_destroy)(self.raw) };
    }
}
