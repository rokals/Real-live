//! Cartes Blackmagic DeckLink, UltraStudio et Intensity, par leur interface
//! native. Rien n'est livré avec le logiciel : on parle au pilote « Desktop
//! Video » installé sur la machine, et sans lui la liste est simplement vide.
//!
//! Les tables ci-dessous reprennent l'ordre et les identifiants du SDK 12.0,
//! que les pilotes plus récents continuent d'accepter.
use crate::capture::{CaptureDevice, CaptureMode, CaptureSpec, Driver};
use crate::live::{Ear, Intake, Sink};
use crate::output::{self, Destination, Output, Packer, Shot as Picture, copy_rows, to_int};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame;
use rl_audio::{Bridge, SILENCE};
use std::ffi::{c_long, c_ulong, c_void};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Hr = i32;
type Raw = *mut c_void;

const SOUND_RATE: u32 = 48_000;
const SOUND_BITS: u32 = 32;
const E_NOINTERFACE: Hr = 0x8000_4002_u32 as i32;
const UYVY: u32 = u32::from_be_bytes(*b"2vuy");
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const LOWER_FIRST: u32 = u32::from_be_bytes(*b"lowr");
const UPPER_FIRST: u32 = u32::from_be_bytes(*b"uppr");
const HD1080P50: u32 = u32::from_be_bytes(*b"Hp50");
const SUPPORTS_DETECTION: u32 = u32::from_be_bytes(*b"infd");
const PERSISTENT_ID: u32 = u32::from_be_bytes(*b"peid");
const IO_SUPPORT: u32 = u32::from_be_bytes(*b"vios");
const DEVICE_HANDLE: u32 = u32::from_be_bytes(*b"devh");
const ENABLE_DETECTION: u32 = 1;
const DETECTED_RGB: u32 = 1 << 1;
const NO_SOURCE: u32 = 1 << 31;

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Guid(u32, u16, u16, [u8; 8]);

/// COM veut les trois premiers champs dans l'ordre de la machine ; la version
/// Linux du SDK les veut tels qu'on les lit.
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    if cfg!(windows) { Guid(a, b, c, d) } else { Guid(a.to_be(), b.to_be(), c.to_be(), d) }
}

const IID_INPUT: Guid = guid(0xC21CDB6E, 0xF414, 0x46E4, [0xA6, 0x36, 0x80, 0xA5, 0x66, 0xE0, 0xED, 0x37]);
const IID_OUTPUT: Guid = guid(0xBE2D9020, 0x461E, 0x442F, [0x84, 0xB7, 0xE9, 0x49, 0xCB, 0x95, 0x3B, 0x9D]);
const IID_ATTRIBUTES: Guid =
    guid(0x17D4BF8E, 0x4911, 0x473A, [0x80, 0xA0, 0x73, 0x1C, 0xF6, 0xFF, 0x34, 0x5B]);

const IID_CALLBACK: Guid = guid(0xC6FCE4C9, 0xC4E4, 0x4047, [0x82, 0xFB, 0x5D, 0x23, 0x82, 0x32, 0xA9, 0x02]);
const IID_UNKNOWN: Guid = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

// Sous Windows l'identifiant passe par adresse, sous Linux par valeur.
#[cfg(windows)]
type RefIid = *const Guid;
#[cfg(not(windows))]
type RefIid = Guid;

fn iid(g: &'static Guid) -> RefIid {
    #[cfg(windows)]
    return g;
    #[cfg(not(windows))]
    return *g;
}

#[cfg(windows)]
type Flag = i32;
#[cfg(not(windows))]
type Flag = u8;
/// `BSTR` sous Windows, chaîne C allouée par `malloc` ailleurs.
type Text = *mut c_void;

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(Raw, RefIid, *mut Raw) -> Hr,
    add_ref: unsafe extern "system" fn(Raw) -> c_ulong,
    release: unsafe extern "system" fn(Raw) -> c_ulong,
}

#[repr(C)]
struct Iterator_ {
    base: Unknown,
    next: unsafe extern "system" fn(Raw, *mut Raw) -> Hr,
}

#[repr(C)]
struct DeckLink {
    base: Unknown,
    model_name: unsafe extern "system" fn(Raw, *mut Text) -> Hr,
    display_name: unsafe extern "system" fn(Raw, *mut Text) -> Hr,
}

#[repr(C)]
struct Attributes {
    base: Unknown,
    flag: unsafe extern "system" fn(Raw, u32, *mut Flag) -> Hr,
    int: unsafe extern "system" fn(Raw, u32, *mut i64) -> Hr,
    float: unsafe extern "system" fn(Raw, u32, *mut f64) -> Hr,
    string: unsafe extern "system" fn(Raw, u32, *mut Text) -> Hr,
}

#[repr(C)]
struct Mode {
    base: Unknown,
    name: unsafe extern "system" fn(Raw, *mut Text) -> Hr,
    code: unsafe extern "system" fn(Raw) -> u32,
    width: unsafe extern "system" fn(Raw) -> c_long,
    height: unsafe extern "system" fn(Raw) -> c_long,
    rate: unsafe extern "system" fn(Raw, *mut i64, *mut i64) -> Hr,
    dominance: unsafe extern "system" fn(Raw) -> u32,
    flags: unsafe extern "system" fn(Raw) -> u32,
}

#[repr(C)]
struct Input {
    base: Unknown,
    supports: unsafe extern "system" fn(Raw, u32, u32, u32, u32, u32, *mut u32, *mut Flag) -> Hr,
    mode: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
    modes: unsafe extern "system" fn(Raw, *mut Raw) -> Hr,
    preview: unsafe extern "system" fn(Raw, Raw) -> Hr,
    enable: unsafe extern "system" fn(Raw, u32, u32, u32) -> Hr,
    disable: unsafe extern "system" fn(Raw) -> Hr,
    available: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    allocator: unsafe extern "system" fn(Raw, Raw) -> Hr,
    enable_audio: unsafe extern "system" fn(Raw, u32, u32, u32) -> Hr,
    disable_audio: unsafe extern "system" fn(Raw) -> Hr,
    available_audio: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
    start: unsafe extern "system" fn(Raw) -> Hr,
    stop: unsafe extern "system" fn(Raw) -> Hr,
    pause: unsafe extern "system" fn(Raw) -> Hr,
    flush: unsafe extern "system" fn(Raw) -> Hr,
    callback: unsafe extern "system" fn(Raw, Raw) -> Hr,
    clock: unsafe extern "system" fn(Raw, i64, *mut i64, *mut i64, *mut i64) -> Hr,
}

#[repr(C)]
struct Frame {
    base: Unknown,
    width: unsafe extern "system" fn(Raw) -> c_long,
    height: unsafe extern "system" fn(Raw) -> c_long,
    row_bytes: unsafe extern "system" fn(Raw) -> c_long,
    pixel_format: unsafe extern "system" fn(Raw) -> u32,
    flags: unsafe extern "system" fn(Raw) -> u32,
    bytes: unsafe extern "system" fn(Raw, *mut Raw) -> Hr,
}

#[repr(C)]
struct SoundPacket {
    base: Unknown,
    count: unsafe extern "system" fn(Raw) -> c_long,
    bytes: unsafe extern "system" fn(Raw, *mut Raw) -> Hr,
}

#[repr(C)]
struct Playout {
    base: Unknown,
    supports: unsafe extern "system" fn(Raw, u32, u32, u32, u32, u32, *mut u32, *mut Flag) -> Hr,
    mode: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
    modes: ListModes,
    preview: unsafe extern "system" fn(Raw, Raw) -> Hr,
    enable: unsafe extern "system" fn(Raw, u32, u32) -> Hr,
    disable: unsafe extern "system" fn(Raw) -> Hr,
    allocator: unsafe extern "system" fn(Raw, Raw) -> Hr,
    create: unsafe extern "system" fn(Raw, i32, i32, i32, u32, u32, *mut Raw) -> Hr,
    ancillary: unsafe extern "system" fn(Raw, u32, *mut Raw) -> Hr,
    display: unsafe extern "system" fn(Raw, Raw) -> Hr,
    /// Émission programmée d'avance : on ne s'en sert pas.
    scheduled: [usize; 3],
    enable_audio: unsafe extern "system" fn(Raw, u32, u32, u32, u32) -> Hr,
    disable_audio: unsafe extern "system" fn(Raw) -> Hr,
    write_audio: unsafe extern "system" fn(Raw, Raw, u32, *mut u32) -> Hr,
    preroll: [usize; 3],
    buffered_audio: unsafe extern "system" fn(Raw, *mut u32) -> Hr,
}

/// Objet du pilote ; rend sa référence en sortant de portée.
struct Com<T: 'static> {
    raw: Raw,
    table: &'static T,
}

impl<T> Com<T> {
    /// # Safety
    /// `raw` est nul ou un objet du type `T` dont on possède une référence.
    unsafe fn own(raw: Raw) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        // SAFETY: un objet COM commence par l'adresse de sa table, qui vit
        // autant que le pilote.
        Some(Self { raw, table: unsafe { &**(raw as *const *const T) } })
    }

    fn unknown(&self) -> &'static Unknown {
        // SAFETY: toute table commence par les trois fonctions de base.
        unsafe { &*(self.table as *const T as *const Unknown) }
    }

    fn cast<U>(&self, id: &'static Guid) -> Option<Com<U>> {
        let mut out = std::ptr::null_mut();
        // SAFETY: objet valide ; en cas de succès on possède la référence rendue.
        unsafe {
            let r = (self.unknown().query)(self.raw, iid(id), &mut out);
            if r < 0 { None } else { Com::own(out) }
        }
    }
}

impl<T> Clone for Com<T> {
    fn clone(&self) -> Self {
        // SAFETY: objet valide ; la copie possède la référence prise ici.
        unsafe { (self.unknown().add_ref)(self.raw) };
        Self { raw: self.raw, table: self.table }
    }
}

impl<T> Deref for Com<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.table
    }
}

impl<T> Drop for Com<T> {
    fn drop(&mut self) {
        // SAFETY: on possède exactement une référence.
        unsafe { (self.unknown().release)(self.raw) };
    }
}

// SAFETY: le SDK garantit ces objets utilisables depuis n'importe quel fil.
unsafe impl<T> Send for Com<T> {}
unsafe impl<T> Sync for Com<T> {}

#[cfg(windows)]
mod system {
    use super::*;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: Raw, model: u32) -> Hr;
        fn CoCreateInstance(
            class: *const Guid,
            outer: Raw,
            context: u32,
            id: *const Guid,
            out: *mut Raw,
        ) -> Hr;
    }
    #[link(name = "oleaut32")]
    unsafe extern "system" {
        fn SysFreeString(text: Text);
        fn SysStringLen(text: Text) -> u32;
    }

    const CLASS: Guid = guid(0xBA6C6F44, 0x6DA5, 0x4DCE, [0x94, 0xAA, 0xEE, 0x2D, 0x13, 0x72, 0xA6, 0x76]);
    const IID_ITERATOR: Guid =
        guid(0x50FB36CD, 0x3063, 0x4B73, [0xBD, 0xBB, 0x95, 0x80, 0x87, 0xF2, 0xD8, 0xBA]);

    pub fn iterator() -> Option<Com<Iterator_>> {
        let mut out = std::ptr::null_mut();
        // SAFETY: appels COM ordinaires. Une double initialisation du fil est
        // sans effet, et tous nos fils de capture sont à nous.
        unsafe {
            CoInitializeEx(std::ptr::null_mut(), 0);
            let r = CoCreateInstance(&CLASS, std::ptr::null_mut(), 0x17, &IID_ITERATOR, &mut out);
            if r < 0 { None } else { Com::own(out) }
        }
    }

    /// # Safety
    /// `text` est nul ou un `BSTR` que l'on possède.
    pub unsafe fn take(text: Text) -> String {
        if text.is_null() {
            return String::new();
        }
        unsafe {
            let units = std::slice::from_raw_parts(text as *const u16, SysStringLen(text) as usize);
            let s = String::from_utf16_lossy(units);
            SysFreeString(text);
            s
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::*;
    use std::ffi::{CStr, c_char};

    unsafe extern "C" {
        fn free(p: *mut c_void);
    }

    pub fn iterator() -> Option<Com<Iterator_>> {
        #[cfg(target_os = "macos")]
        return None;
        #[cfg(not(target_os = "macos"))]
        {
            // Remplaçable pour les tests, faute de carte.
            let name = std::env::var("REAL_LIVE_DECKLINK").unwrap_or_else(|_| "libDeckLinkAPI.so".into());
            // SAFETY: bibliothèque officielle du pilote. On ne la décharge
            // jamais : ses objets peuvent vivre sur d'autres fils.
            unsafe {
                let library = std::mem::ManuallyDrop::new(libloading::Library::new(name).ok()?);
                let create: libloading::Symbol<unsafe extern "C" fn() -> Raw> =
                    library.get(b"CreateDeckLinkIteratorInstance_0004\0").ok()?;
                Com::own(create())
            }
        }
    }

    /// # Safety
    /// `text` est nul ou une chaîne C allouée par `malloc` que l'on possède.
    pub unsafe fn take(text: Text) -> String {
        if text.is_null() {
            return String::new();
        }
        unsafe {
            let s = CStr::from_ptr(text as *const c_char).to_string_lossy().into_owned();
            free(text);
            s
        }
    }
}

struct Card {
    device: CaptureDevice,
    card: Com<DeckLink>,
    detection: bool,
    /// Sait recevoir (1) et émettre (2).
    abilities: i64,
}

fn all_cards() -> Vec<Card> {
    let mut cards: Vec<Card> = Vec::new();
    let Some(iterator) = system::iterator() else { return cards };
    loop {
        let mut raw = std::ptr::null_mut();
        // SAFETY: itérateur valide ; `S_OK` seul annonce une carte.
        let next = unsafe {
            if (iterator.next)(iterator.raw, &mut raw) != 0 {
                return cards;
            }
            Com::<DeckLink>::own(raw)
        };
        let Some(card) = next else { return cards };
        let attributes = card.cast::<Attributes>(&IID_ATTRIBUTES);
        let int = |id| {
            let a = attributes.as_ref()?;
            let mut v = 0;
            // SAFETY: objet et destination valides.
            (unsafe { (a.int)(a.raw, id, &mut v) } >= 0).then_some(v)
        };
        let mut detection: Flag = 0;
        let mut text = std::ptr::null_mut();
        // SAFETY: mêmes garanties ; chaque chaîne rendue est libérée par `take`.
        let (name, handle) = unsafe {
            (card.display_name)(card.raw, &mut text);
            let name = system::take(text);
            let mut handle = std::ptr::null_mut();
            if let Some(a) = &attributes {
                (a.flag)(a.raw, SUPPORTS_DETECTION, &mut detection);
                if (a.string)(a.raw, DEVICE_HANDLE, &mut handle) < 0 {
                    handle = std::ptr::null_mut();
                }
            }
            (name, system::take(handle))
        };
        // Une carte à plusieurs entrées en montre autant : il faut les distinguer.
        let id = match int(PERSISTENT_ID) {
            Some(v) => format!("{v:x}"),
            None if !handle.is_empty() => handle,
            None => format!("{name}#{}", cards.len()),
        };
        cards.push(Card {
            device: CaptureDevice { driver: Driver::DeckLink, id, name },
            abilities: int(IO_SUPPORT).unwrap_or(3),
            detection: detection != 0,
            card,
        });
    }
}

/// Une entrée utilisable.
struct Source {
    device: CaptureDevice,
    input: Com<Input>,
    detection: bool,
}

fn cards() -> Vec<Source> {
    let usable = all_cards().into_iter().filter(|c| c.abilities & 1 != 0);
    let source = |c: Card| {
        let input = c.card.cast::<Input>(&IID_INPUT)?;
        Some(Source { device: c.device, input, detection: c.detection })
    };
    usable.filter_map(source).collect()
}

pub(crate) fn outputs() -> Vec<Destination> {
    let usable = all_cards().into_iter().filter(|c| c.abilities & 2 != 0);
    usable.map(|c| Destination::DeckLink { id: c.device.id, name: c.device.name }).collect()
}

pub(crate) fn devices() -> Vec<CaptureDevice> {
    cards().into_iter().map(|c| c.device).collect()
}

#[derive(Clone, Copy, PartialEq)]
struct Format {
    code: u32,
    width: u32,
    height: u32,
    fps: f64,
    /// `Some(true)` : trame du haut en premier.
    top_first: Option<bool>,
}

/// # Safety
/// `mode` est un objet valide.
unsafe fn describe(mode: Raw) -> Format {
    unsafe {
        let t: &Mode = &**(mode as *const *const Mode);
        let (mut duration, mut scale) = (0, 0);
        (t.rate)(mode, &mut duration, &mut scale);
        Format {
            code: (t.code)(mode),
            width: (t.width)(mode).max(0) as u32,
            height: (t.height)(mode).max(0) as u32,
            fps: if duration > 0 { scale as f64 / duration as f64 } else { 0.0 },
            top_first: match (t.dominance)(mode) {
                UPPER_FIRST => Some(true),
                LOWER_FIRST => Some(false),
                _ => None,
            },
        }
    }
}

type ListModes = unsafe extern "system" fn(Raw, *mut Raw) -> Hr;

/// Formats d'une entrée ou d'une sortie : l'appel est le même.
fn formats(object: Raw, list: ListModes) -> Vec<Format> {
    let mut out = Vec::new();
    let mut raw = std::ptr::null_mut();
    // SAFETY: objets rendus par le pilote, chacun repris par un `Com`.
    unsafe {
        if list(object, &mut raw) < 0 {
            return out;
        }
        let Some(iterator) = Com::<Iterator_>::own(raw) else { return out };
        loop {
            let mut mode = std::ptr::null_mut();
            if (iterator.next)(iterator.raw, &mut mode) != 0 {
                return out;
            }
            let Some(mode) = Com::<Mode>::own(mode) else { return out };
            out.push(describe(mode.raw));
        }
    }
}

fn code_name(code: u32) -> String {
    String::from_utf8_lossy(&code.to_be_bytes()).into_owned()
}

/// Formats au choix, seulement si la carte ne sait pas reconnaître le signal.
pub(crate) fn modes(device: &CaptureDevice) -> Vec<CaptureMode> {
    let Some(card) = cards().into_iter().find(|c| c.device.id == device.id) else { return Vec::new() };
    if card.detection {
        return Vec::new();
    }
    let modes = formats(card.input.raw, card.input.modes).into_iter().map(|f| CaptureMode {
        width: f.width,
        height: f.height,
        fps: f.fps,
        format: code_name(f.code),
        compressed: false,
    });
    modes.collect()
}

struct Shot {
    pixels: Vec<u8>,
    format: Format,
    layout: u32,
    stride: usize,
}

/// Reçoit les appels du pilote. La disposition doit rester celle d'un objet
/// C++ : l'adresse de la table d'abord.
#[repr(C)]
struct Receiver_ {
    table: *const Table,
    count: AtomicU32,
    input: Raw,
    enable: unsafe extern "system" fn(Raw, u32, u32, u32) -> Hr,
    current: Mutex<Format>,
    frames: SyncSender<Shot>,
    /// Tampons rendus après usage, pour ne pas réallouer 4 Mo par image.
    spare: Arc<Mutex<Vec<Vec<u8>>>>,
    missed: AtomicU64,
    ear: Ear,
    /// Voies son demandées à la carte.
    channels: AtomicU32,
}

#[repr(C)]
struct Table {
    base: Unknown,
    changed: unsafe extern "system" fn(Raw, u32, Raw, u32) -> Hr,
    arrived: unsafe extern "system" fn(Raw, Raw, Raw) -> Hr,
    // Destructeurs C++ : jamais appelés par le pilote, mais présents dans la table.
    destroy: [unsafe extern "system" fn(Raw); 2],
}

static TABLE: Table =
    Table { base: Unknown { query, add_ref, release }, changed, arrived, destroy: [never, never] };

unsafe extern "system" fn query(this: Raw, id: RefIid, out: *mut Raw) -> Hr {
    // SAFETY: le pilote fournit un identifiant et une destination valides.
    unsafe {
        #[cfg(windows)]
        let id = *id;
        if id == IID_UNKNOWN || id == IID_CALLBACK {
            add_ref(this);
            *out = this;
            0
        } else {
            *out = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(this: Raw) -> c_ulong {
    let me = unsafe { &*(this as *const Receiver_) };
    (me.count.fetch_add(1, AcqRel) + 1) as c_ulong
}

unsafe extern "system" fn release(this: Raw) -> c_ulong {
    let left = unsafe { &*(this as *const Receiver_) }.count.fetch_sub(1, AcqRel) - 1;
    if left == 0 {
        // SAFETY: dernière référence ; l'objet vient de `Box::into_raw`.
        drop(unsafe { Box::from_raw(this as *mut Receiver_) });
    }
    left as c_ulong
}

unsafe extern "system" fn never(_: Raw) {}

unsafe extern "system" fn changed(this: Raw, _events: u32, mode: Raw, detected: u32) -> Hr {
    // SAFETY: appelé par le pilote pendant la capture, objets valides.
    unsafe {
        let me = &*(this as *const Receiver_);
        let format = describe(mode);
        log::info!("DeckLink : signal {}×{} {:.2} i/s", format.width, format.height, format.fps);
        let t: &Input = &**(me.input as *const *const Input);
        let layout = if detected & DETECTED_RGB != 0 { BGRA } else { UYVY };
        // Suite d'appels demandée par le SDK pour changer de format en marche.
        (t.pause)(me.input);
        (me.enable)(me.input, format.code, layout, ENABLE_DETECTION);
        (t.flush)(me.input);
        (t.start)(me.input);
        *me.current.lock().unwrap() = format;
    }
    0
}

unsafe extern "system" fn arrived(this: Raw, video: Raw, audio: Raw) -> Hr {
    if !audio.is_null() {
        // SAFETY: paquet valide jusqu'au retour, en 32 bits entrelacés comme demandé.
        unsafe { listen(&*(this as *const Receiver_), audio) };
    }
    if video.is_null() {
        return 0;
    }
    // SAFETY: l'image reste valide jusqu'au retour ; on la copie avant.
    unsafe {
        let me = &*(this as *const Receiver_);
        let t: &Frame = &**(video as *const *const Frame);
        if (t.flags)(video) & NO_SOURCE != 0 {
            return 0;
        }
        let (stride, height) = ((t.row_bytes)(video).max(0) as usize, (t.height)(video).max(0) as usize);
        let mut bytes = std::ptr::null_mut();
        if (t.bytes)(video, &mut bytes) < 0 || bytes.is_null() || stride * height == 0 {
            return 0;
        }
        let mut pixels = me.spare.lock().unwrap().pop().unwrap_or_default();
        pixels.clear();
        pixels.extend_from_slice(std::slice::from_raw_parts(bytes as *const u8, stride * height));
        let format = Format {
            width: (t.width)(video).max(0) as u32,
            height: height as u32,
            ..*me.current.lock().unwrap()
        };
        let shot = Shot { pixels, format, layout: (t.pixel_format)(video), stride };
        // Jamais d'attente ici : bloquer le pilote ferait perdre bien plus.
        if me.frames.try_send(shot).is_err() {
            me.missed.fetch_add(1, Relaxed);
        }
    }
    0
}

/// # Safety
/// `packet` est un paquet son valide, au format demandé à l'ouverture.
unsafe fn listen(me: &Receiver_, packet: Raw) {
    let t: &SoundPacket = unsafe { &**(packet as *const *const SoundPacket) };
    let channels = me.channels.load(Relaxed) as usize;
    let mut bytes = std::ptr::null_mut();
    // SAFETY: mêmes garanties.
    let data = unsafe {
        let count = (t.count)(packet).max(0) as usize;
        if (t.bytes)(packet, &mut bytes) < 0 || bytes.is_null() {
            return;
        }
        std::slice::from_raw_parts(bytes as *const i32, count * channels)
    };
    let value = |n: usize, c: usize| data[n * channels + c] as f32 / (1u32 << 31) as f32;
    me.ear.pick(SOUND_RATE, data.len() / channels.max(1), channels, value);
}

fn to_frame(shot: &Shot) -> Option<frame::Video> {
    let format = match shot.layout {
        UYVY => Pixel::UYVY422,
        // Le quatrième octet d'un signal HDMI n'est pas une transparence.
        BGRA => Pixel::BGRZ,
        _ => return None,
    };
    let Format { width, height, top_first, .. } = shot.format;
    crate::frame::from_card(format, (width, height), &shot.pixels, shot.stride, top_first)
}

pub(crate) fn read(spec: &CaptureSpec, sink: &Sink) -> Result<(), String> {
    let card = cards().into_iter().find(|c| c.device.id == spec.id).ok_or("carte introuvable")?;
    let input = card.input;
    let wanted = spec.mode.as_ref().map(|m| m.format.clone());
    let known = formats(input.raw, input.modes);
    let start = known
        .iter()
        .find(|f| wanted.as_ref().is_some_and(|w| code_name(f.code) == *w))
        .or_else(|| known.iter().find(|f| f.code == HD1080P50))
        .or(known.first())
        .copied()
        .ok_or("la carte n'annonce aucun format")?;

    let (frames, shots) = sync_channel(3);
    let spare = Arc::new(Mutex::new(Vec::new()));
    let receiver = Box::into_raw(Box::new(Receiver_ {
        table: &TABLE,
        count: AtomicU32::new(1),
        input: input.raw,
        enable: input.enable,
        current: Mutex::new(start),
        frames,
        spare: spare.clone(),
        missed: AtomicU64::new(0),
        ear: sink.ear.clone(),
        channels: AtomicU32::new(0),
    })) as Raw;
    let flags = if card.detection { ENABLE_DETECTION } else { 0 };
    // SAFETY: suite d'appels du SDK. Le pilote prend sa propre référence sur
    // le récepteur ; on rend la nôtre à la fin, une fois la capture arrêtée.
    unsafe {
        (input.callback)(input.raw, receiver);
        let mut ok = (input.enable)(input.raw, start.code, UYVY, flags) >= 0;
        if ok {
            // Toutes les voies que la carte accepte ; sans son, l'image passe quand même.
            let accepted = |n: &u32| (input.enable_audio)(input.raw, SOUND_RATE, SOUND_BITS, *n) >= 0;
            let channels = [16, 8, 2].into_iter().find(accepted).unwrap_or(0);
            (*(receiver as *const Receiver_)).channels.store(channels, Relaxed);
            ok = (input.start)(input.raw) >= 0;
        }
        let result = if ok {
            pump(&shots, &spare, sink, spec)
        } else {
            Err("carte occupée par un autre logiciel".into())
        };
        (input.stop)(input.raw);
        (input.callback)(input.raw, std::ptr::null_mut());
        (input.disable_audio)(input.raw);
        (input.disable)(input.raw);
        let missed = (*(receiver as *const Receiver_)).missed.load(Relaxed);
        if missed > 0 {
            log::warn!("{} : {missed} images non traitées à temps", spec.name);
        }
        release(receiver);
        result
    }
}

fn pump(
    shots: &Receiver<Shot>,
    spare: &Mutex<Vec<Vec<u8>>>,
    sink: &Sink,
    spec: &CaptureSpec,
) -> Result<(), String> {
    let mut intake = Intake::new(sink);
    let mut last = Instant::now();
    while !sink.stopped() {
        match shots.recv_timeout(Duration::from_millis(100)) {
            Ok(shot) => {
                last = Instant::now();
                match to_frame(&shot) {
                    Some(f) => intake.push(f),
                    None => log::warn!("{} : format d'image inattendu {}", spec.name, code_name(shot.layout)),
                }
                let mut spare = spare.lock().unwrap();
                if spare.len() < 4 {
                    spare.push(shot.pixels);
                }
            }
            // Silence : pas de signal, ou un boîtier débranché ?
            Err(RecvTimeoutError::Timeout) if last.elapsed() > Duration::from_secs(3) => {
                if !devices().iter().any(|d| d.id == spec.id) {
                    return Err("carte débranchée".into());
                }
                last = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("capture interrompue".into()),
        }
    }
    Ok(())
}

/// Son gardé d'avance dans la carte, en échantillons.
const CARD_AHEAD: u32 = SOUND_RATE / 50;
/// Écriture minimale : inutile de réveiller la carte pour presque rien.
const CARD_BLOCK: u32 = 240;

/// Envoie le son sur son propre fil : la carte a son horloge, et l'écriture peut
/// attendre sans retenir l'image.
struct Voice {
    bridge: Bridge,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Voice {
    fn start(output: Com<Playout>) -> Option<Self> {
        // SAFETY: sortie image déjà activée, comme le veut le SDK.
        if unsafe { (output.enable_audio)(output.raw, SOUND_RATE, SOUND_BITS, 2, 0) } < 0 {
            log::warn!("DeckLink : la carte refuse le son, l'image part seule");
            return None;
        }
        let (bridge, stop) = (Bridge::new(0.012), Arc::new(AtomicBool::new(false)));
        let (b, s) = (bridge.clone(), stop.clone());
        let run = move || speak(&output, &b, &s);
        let thread = std::thread::Builder::new().name("son DeckLink".into()).spawn(run).ok();
        Some(Self { bridge, stop, thread })
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn speak(output: &Com<Playout>, bridge: &Bridge, stop: &AtomicBool) {
    let mut block = Vec::new();
    while !stop.load(Relaxed) {
        let mut buffered = 0;
        // SAFETY: objet valide tant que ce fil le tient.
        unsafe { (output.buffered_audio)(output.raw, &mut buffered) };
        if buffered + CARD_BLOCK > CARD_AHEAD {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        block.resize(CARD_BLOCK as usize, SILENCE);
        bridge.pull(&mut block);
        let samples: Vec<[i32; 2]> = block.iter().map(|f| f.map(to_int)).collect();
        let mut done = 0;
        while done < samples.len() && !stop.load(Relaxed) {
            let rest = &samples[done..];
            let mut written = 0;
            // SAFETY: `rest` contient bien ce nombre d'échantillons stéréo 32 bits,
            // que la carte ne fait que lire.
            let r = unsafe {
                (output.write_audio)(output.raw, rest.as_ptr() as Raw, rest.len() as u32, &mut written)
            };
            if r < 0 {
                return;
            }
            if written == 0 {
                std::thread::sleep(Duration::from_millis(2));
            }
            done += written as usize;
        }
    }
}

/// Émission vers une carte. Le format du programme doit exister tel quel sur la
/// carte : elle ne convertit ni la taille ni la cadence.
pub(crate) struct Playback {
    /// Images prêtées par le pilote, remplies à tour de rôle.
    frames: Vec<Com<Frame>>,
    output: Com<Playout>,
    _card: Com<DeckLink>,
    format: Option<output::Format>,
    packer: Packer,
    next: usize,
    voice: Option<Voice>,
}

impl Playback {
    pub fn open(id: &str) -> Result<Self, String> {
        let card = all_cards().into_iter().find(|c| c.device.id == id).ok_or("carte introuvable")?.card;
        let output = card.cast(&IID_OUTPUT).ok_or("cette carte n'a pas de sortie")?;
        Ok(Self {
            frames: Vec::new(),
            output,
            _card: card,
            format: None,
            packer: Packer::default(),
            next: 0,
            voice: None,
        })
    }

    fn close(&mut self) {
        self.frames.clear();
        if self.format.take().is_some() {
            let spoke = self.voice.take().is_some();
            // SAFETY: sortie que l'on a activée ; plus aucun fil n'y écrit de son.
            unsafe {
                if spoke {
                    (self.output.disable_audio)(self.output.raw);
                }
                (self.output.disable)(self.output.raw);
            }
        }
    }

    fn start(&mut self, wanted: output::Format) -> Result<(), String> {
        self.close();
        let o = &self.output;
        let (width, height) = (wanted.width, wanted.height);
        let modes = formats(o.raw, o.modes);
        let same = |m: &&Format| {
            (m.width, m.height) == (width, height)
                && m.top_first.is_none()
                && (m.fps - wanted.fps()).abs() < 0.005
        };
        let refused = || format!("la carte ne sait pas sortir du {}", wanted.label());
        let mode = modes.iter().find(same).ok_or_else(refused)?;
        // SAFETY: suite d'appels du SDK ; chaque image créée est reprise par un `Com`.
        unsafe {
            let (mut actual, mut ok): (u32, Flag) = (0, 0);
            let r = (o.supports)(o.raw, 0, mode.code, UYVY, NO_CONVERSION, 0, &mut actual, &mut ok);
            if r < 0 || ok == 0 {
                return Err(refused());
            }
            if (o.enable)(o.raw, mode.code, 0) < 0 {
                return Err("carte occupée par un autre logiciel".into());
            }
            self.format = Some(wanted);
            for _ in 0..3 {
                let mut raw = std::ptr::null_mut();
                let row = width as i32 * 2;
                let r = (o.create)(o.raw, width as i32, height as i32, row, UYVY, 0, &mut raw);
                let frame = if r < 0 { None } else { Com::own(raw) };
                self.frames.push(frame.ok_or("la carte n'a plus de mémoire")?);
            }
        }
        self.voice = Voice::start(self.output.clone());
        log::info!("DeckLink : sortie {}", wanted.label());
        Ok(())
    }
}

/// `bmdNoVideoOutputConversion`.
const NO_CONVERSION: u32 = u32::from_be_bytes(*b"none");

impl Output for Playback {
    fn send(&mut self, shot: Picture) -> Result<(), String> {
        if self.format != Some(shot.format()) {
            self.start(shot.format())?;
        }
        if let Some(v) = &self.voice {
            v.bridge.push(shot.sound);
        }
        let picture = self.packer.run(&shot, Pixel::UYVY422)?;
        self.next = (self.next + 1) % self.frames.len();
        let frame = &self.frames[self.next];
        // SAFETY: image de la carte, à la taille que l'on a demandée ; elle
        // n'est plus affichée depuis deux images.
        unsafe {
            let mut bytes = std::ptr::null_mut();
            if (frame.bytes)(frame.raw, &mut bytes) < 0 || bytes.is_null() {
                return Err("image refusée par la carte".into());
            }
            let row = shot.width as usize * 2;
            let stride = ((frame.row_bytes)(frame.raw).max(0) as usize).max(row);
            let size = stride * (shot.height as usize - 1) + row;
            let to = std::slice::from_raw_parts_mut(bytes as *mut u8, size);
            copy_rows(picture.data(0), picture.stride(0), to, stride, row);
            if (self.output.display)(self.output.raw, frame.raw) < 0 {
                return Err("la carte ne répond plus".into());
            }
        }
        Ok(())
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.close();
    }
}
