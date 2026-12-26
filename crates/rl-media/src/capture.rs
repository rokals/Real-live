//! Appareils de capture du système : DirectShow sous Windows, V4L2 sous Linux.
//! Couvre les clés et boîtiers USB, les webcams et toute carte dont le pilote
//! s'annonce comme une source vidéo ordinaire.
#![allow(clippy::unnecessary_cast)] // Le type des constantes de FFmpeg change selon le système.
use crate::isolated::{Answer, Question, ask};
use crate::live::{Intake, Sink};
use crate::sound::Resampler;
use crate::{aja, decklink, ndi, screen, web};
use ffmpeg_next::{Dictionary, Packet, codec, ffi, format, frame, media};
use rl_audio::{Channels, Frame, RATE};
use rl_core::Hold;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Driver {
    /// Source vidéo ordinaire du système.
    System,
    /// Carte Blackmagic, par son interface native.
    DeckLink,
    /// Carte AJA, par son SDK.
    Aja,
    /// Source NDI du réseau.
    Ndi,
    /// Adresse SRT, RTMP, RTSP, HTTP…
    Network,
    /// Écran ou fenêtre de cette machine.
    Screen,
    /// Page web, à la taille donnée par `mode`.
    Web,
    /// Micro, entrée ligne ou son de l'ordinateur.
    Sound,
    /// Générateur interne, pour les tests.
    Test,
}

/// Format proposé par un appareil.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureMode {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// Nom FFmpeg du format de pixels ou du codec.
    pub format: String,
    /// Image compressée par l'appareil (MJPEG, H.264).
    pub compressed: bool,
}

impl CaptureMode {
    pub fn label(&self) -> String {
        let fps =
            if self.fps.fract() < 0.005 { format!("{:.0}", self.fps) } else { format!("{:.2}", self.fps) };
        format!("{}×{} · {fps} i/s · {}", self.width, self.height, self.format)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CaptureDevice {
    pub driver: Driver,
    /// Identifiant unique : deux clés identiques restent distinctes.
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureSpec {
    pub driver: Driver,
    pub id: String,
    pub name: String,
    /// `None` : le meilleur format trouvé.
    #[serde(default)]
    pub mode: Option<CaptureMode>,
    /// Carte son qui accompagne l'image : une clé USB HDMI, une webcam ou un écran
    /// n'ont pas de son dans leur image.
    #[serde(default)]
    pub sound: Option<CaptureDevice>,
    /// Voies écoutées, si la source en a plusieurs.
    #[serde(default)]
    pub channels: Channels,
}

/// Sert au journal : l'adresse d'un flux ou d'une page contient souvent une clé ou un mot de
/// passe, elle n'y figure donc jamais.
impl std::fmt::Debug for CaptureSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let id = if matches!(self.driver, Driver::Network | Driver::Web) { "…" } else { &self.id };
        write!(f, "{:?} « {} » ({id}) {:?}", self.driver, self.name, self.mode)
    }
}

impl From<CaptureDevice> for CaptureSpec {
    fn from(d: CaptureDevice) -> Self {
        Self {
            driver: d.driver,
            id: d.id,
            name: d.name,
            mode: None,
            sound: None,
            channels: Channels::default(),
        }
    }
}

const SYSTEM: &CStr = if cfg!(windows) {
    c"dshow"
} else if cfg!(target_os = "macos") {
    c"avfoundation"
} else {
    c"video4linux2"
};

/// Appareils branchés. Bloquant (jusqu'à quelques secondes) : hors de l'interface.
pub fn devices() -> Vec<CaptureDevice> {
    match ask(Question::Devices, |_| true) {
        Ok(Answer::Devices(list)) => list,
        Err(true) => devices_here(),
        _ => Vec::new(),
    }
}

pub(crate) fn devices_here() -> Vec<CaptureDevice> {
    let mut list = decklink::devices();
    let native = !list.is_empty();
    list.extend(aja::devices());
    // SAFETY: FFmpeg alloue la liste, on la lit puis on la lui rend.
    unsafe {
        let format = ffi::av_find_input_format(SYSTEM.as_ptr());
        let mut found: *mut ffi::AVDeviceInfoList = ptr::null_mut();
        if format.is_null()
            || ffi::avdevice_list_input_sources(format, ptr::null(), ptr::null_mut(), &mut found) < 0
        {
            list.extend(ndi::devices());
            return list;
        }
        for i in 0..(*found).nb_devices as usize {
            let d = *(*found).devices.add(i);
            let types = std::slice::from_raw_parts((*d).media_types, (*d).nb_media_types.max(0) as usize);
            // Les micros sont listés aussi. Sans indication, on garde.
            if !types.is_empty() && !types.contains(&ffi::AVMediaType::AVMEDIA_TYPE_VIDEO) {
                continue;
            }
            let text = |p: *const c_char| CStr::from_ptr(p).to_string_lossy().into_owned();
            let (id, name) = (text((*d).device_name), text((*d).device_description));
            // Le pilote Blackmagic s'annonce aussi ici : son accès direct est meilleur.
            let lower = name.to_lowercase();
            if native && (lower.contains("decklink") || lower.contains("blackmagic")) {
                continue;
            }
            list.push(CaptureDevice { driver: Driver::System, name, id });
        }
        ffi::avdevice_free_list_devices(&mut found);
    }
    list.extend(ndi::devices());
    list
}

/// Entrées son. Bloquant : hors de l'interface.
pub fn microphones() -> Vec<CaptureDevice> {
    let device = |d: rl_audio::Device| CaptureDevice { driver: Driver::Sound, id: d.id, name: d.name };
    rl_audio::microphones().into_iter().map(device).collect()
}

/// Voies son au choix dans une source ; zéro si ce n'est pas un choix à faire. Bloquant.
pub fn channels(device: &CaptureDevice) -> u16 {
    match device.driver {
        Driver::Sound => rl_audio::channels(&device.id),
        Driver::DeckLink | Driver::Aja | Driver::Ndi => 16,
        _ => 0,
    }
}

/// Un seul appel à la fois : le journal de FFmpeg est commun à tout le processus.
static LISTING: Mutex<()> = Mutex::new(());
static LINES: Mutex<String> = Mutex::new(String::new());

/// Formats annoncés par l'appareil, du plus intéressant au moins intéressant.
/// Vide si l'appareil est déjà utilisé ou ne dit rien. Bloquant.
pub fn modes(device: &CaptureDevice) -> Vec<CaptureMode> {
    if !matches!(device.driver, Driver::System | Driver::DeckLink) {
        // Ici le format est toujours celui du signal.
        return Vec::new();
    }
    match ask(Question::Modes(device.clone()), |_| true) {
        Ok(Answer::Modes(list)) => list,
        Err(true) => modes_here(device),
        _ => Vec::new(),
    }
}

pub(crate) fn modes_here(device: &CaptureDevice) -> Vec<CaptureMode> {
    match device.driver {
        Driver::System => {}
        Driver::DeckLink => return decklink::modes(device),
        _ => return Vec::new(),
    }
    let _one = LISTING.hold();
    LINES.hold().clear();
    let mut options = Dictionary::new();
    options.set(
        if cfg!(windows) { "list_options" } else { "list_formats" },
        if cfg!(windows) { "true" } else { "all" },
    );
    // FFmpeg ne donne cette liste que dans son journal : on l'y lit.
    // SAFETY: la fonction de rappel est remise à celle d'origine juste après.
    unsafe {
        let level = ffi::av_log_get_level();
        ffi::av_log_set_level(ffi::AV_LOG_INFO as c_int);
        ffi::av_log_set_callback(Some(collect));
        let _ = open(Some(SYSTEM), &url(&device.id), options, None);
        ffi::av_log_set_callback(Some(ffi::av_log_default_callback));
        ffi::av_log_set_level(level);
    }
    let text = std::mem::take(&mut *LINES.hold());
    let mut modes = parse_modes(&text);
    modes.sort_by(|a, b| score(b).total_cmp(&score(a)));
    modes
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
type VaList = *mut ffi::__va_list_tag;
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
type VaList = ffi::va_list;

unsafe extern "C" fn collect(source: *mut c_void, level: c_int, format: *const c_char, args: VaList) {
    if level > ffi::AV_LOG_INFO as c_int {
        return;
    }
    let mut line = [0 as c_char; 1024];
    let mut prefix = 0;
    // SAFETY: `line` est bornée et toujours terminée par un zéro.
    let text = unsafe {
        ffi::av_log_format_line(
            source,
            level,
            format,
            args,
            line.as_mut_ptr(),
            line.len() as c_int,
            &mut prefix,
        );
        CStr::from_ptr(line.as_ptr()).to_string_lossy()
    };
    if let Ok(mut l) = LINES.lock() {
        l.push_str(&text);
    }
}

/// Lit les lignes de DirectShow (`… min s=1280x720 fps=5 max s=1920x1080 fps=60.0002`)
/// et de V4L2 (`Compressed: mjpeg : Motion-JPEG : 1920x1080 1280x720`).
fn parse_modes(text: &str) -> Vec<CaptureMode> {
    let mut modes: Vec<CaptureMode> = Vec::new();
    let mut add = |m: CaptureMode| {
        if m.width > 0 && m.height > 0 && !modes.contains(&m) {
            modes.push(m);
        }
    };
    let size = |s: &str| {
        let (w, h) = s.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    };
    for line in text.lines() {
        if let Some(best) = line.split(" max s=").nth(1) {
            let field = |key| line.split_whitespace().find_map(|w| w.strip_prefix(key));
            let (format, compressed) = match (field("vcodec="), field("pixel_format=")) {
                (Some(c), _) => (c, true),
                (_, Some(p)) => (p, false),
                _ => continue,
            };
            let mut words = best.split_whitespace();
            let Some((width, height)) = words.next().and_then(size) else { continue };
            let fps = words.find_map(|w| w.strip_prefix("fps=")).and_then(|f| f.parse().ok()).unwrap_or(0.0);
            add(CaptureMode { width, height, fps: tidy(fps), format: format.into(), compressed });
        } else if let Some((kind, rest)) = line.split_once(':')
            && (kind.contains("Raw") || kind.contains("Compressed"))
        {
            let mut parts = rest.splitn(3, ':').map(str::trim);
            let (Some(format), _, Some(sizes)) = (parts.next(), parts.next(), parts.next()) else { continue };
            for (width, height) in sizes.split_whitespace().filter_map(size) {
                let compressed = kind.contains("Compressed");
                add(CaptureMode { width, height, fps: 0.0, format: format.into(), compressed });
            }
        }
    }
    modes
}

/// DirectShow compte en pas de 100 ns : 60 i/s devient 60,0002.
fn tidy(fps: f64) -> f64 {
    [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0, 100.0, 119.88, 120.0]
        .into_iter()
        .find(|f| (fps - f).abs() < 0.02)
        .unwrap_or(fps)
}

/// La HD fluide d'abord : au-delà de 1080p, la définition ne vaut pas une
/// cadence divisée par deux ; à égalité, le non compressé est plus net.
fn score(m: &CaptureMode) -> f64 {
    let pixels = (m.width * m.height) as f64;
    let hd = (pixels / (1920.0 * 1080.0)).min(1.0);
    let smooth = (m.fps / 50.0).min(1.0);
    hd * 100.0 * (0.5 + 0.5 * smooth) + if m.compressed { 0.0 } else { 1.0 } - pixels / 1e8 + m.fps / 1e4
}

fn url(id: &str) -> String {
    if cfg!(windows) { format!("video={id}") } else { id.to_string() }
}

/// Interrompt un appel réseau bloquant dès qu'on ferme la source.
unsafe extern "C" fn interrupted(sink: *mut c_void) -> c_int {
    // SAFETY: le puits vit plus longtemps que toute lecture (voir `read`).
    unsafe { &*(sink as *const Sink) }.stopped() as c_int
}

/// `kind` : pilote FFmpeg imposé, sinon reconnu d'après l'adresse.
fn open(
    kind: Option<&CStr>,
    url: &str,
    options: Dictionary,
    sink: Option<&Sink>,
) -> Result<format::context::Input, ffmpeg_next::Error> {
    let url = CString::new(url).map_err(|_| ffmpeg_next::Error::InvalidData)?;
    // SAFETY: séquence documentée de FFmpeg ; en cas d'échec il libère lui-même
    // le contexte, sinon `Input` en devient propriétaire.
    unsafe {
        let format = kind.map_or(ptr::null(), |k| ffi::av_find_input_format(k.as_ptr()));
        if kind.is_some() && format.is_null() {
            return Err(ffmpeg_next::Error::DemuxerNotFound);
        }
        let mut context = ffi::avformat_alloc_context();
        if kind.is_some() {
            (*context).flags |= ffi::AVFMT_FLAG_NOBUFFER as c_int;
            // Lecture sans blocage : le fil doit pouvoir s'arrêter même si la carte se tait.
            (*context).flags |= ffi::AVFMT_FLAG_NONBLOCK as c_int;
        }
        if let Some(s) = sink {
            (*context).interrupt_callback =
                ffi::AVIOInterruptCB { callback: Some(interrupted), opaque: s as *const Sink as *mut c_void };
        }
        let mut options = options.disown();
        let r = ffi::avformat_open_input(&mut context, url.as_ptr(), format, &mut options);
        ffi::av_dict_free(&mut options);
        if r < 0 {
            return Err(ffmpeg_next::Error::from(r));
        }
        let input = format::context::Input::wrap(context);
        // Un flux n'annonce souvent ses pistes qu'en route (RTMP, MPEG-TS). Ce qui
        // est lu ici n'est pas perdu : l'image de départ en fait partie.
        if kind.is_none() {
            let r = ffi::avformat_find_stream_info(context, ptr::null_mut());
            if r < 0 {
                return Err(ffmpeg_next::Error::from(r));
            }
        }
        Ok(input)
    }
}

fn options(mode: Option<&CaptureMode>) -> Dictionary<'static> {
    let mut o = Dictionary::new();
    if let Some(m) = mode {
        o.set("video_size", &format!("{}x{}", m.width, m.height));
        if m.fps > 0.0 {
            o.set("framerate", &m.fps.to_string());
        }
        let key = match (cfg!(windows), m.compressed) {
            (true, true) => "vcodec",
            (true, false) => "pixel_format",
            (false, _) => "input_format",
        };
        o.set(key, &m.format);
    }
    if cfg!(windows) {
        // De quoi encaisser un pic sans que le pilote jette des images.
        o.set("rtbufsize", "268435456");
    }
    o
}

fn network_options(url: &str) -> Dictionary<'static> {
    let mut o = Dictionary::new();
    // Reconnaître le flux vite : moins d'attente, moins de retard accumulé.
    o.set("analyzeduration", "1000000");
    o.set("fpsprobesize", "0");
    if url.starts_with("rtsp") {
        // Par UDP, la moindre perte abîme l'image.
        o.set("rtsp_transport", "tcp");
        o.set("timeout", "5000000");
    } else if url.starts_with("http") {
        o.set("rw_timeout", "5000000");
    }
    o
}

/// Certains flux arrivent par paquets de plusieurs secondes (HLS) : on les
/// étale à leur vraie cadence. Un flux régulier passe sans attendre. L'image et
/// le son partagent la même horloge, donc restent ensemble même si l'un arrive
/// après l'autre.
struct Pace {
    /// Faux pour un appareil branché ici : tout passe dès l'arrivée.
    active: bool,
    /// Instant réel et horodatage de référence.
    anchor: Option<(Instant, f64)>,
    /// Jusqu'à cet instant, ce qui arrive en avance est du retard à rattraper :
    /// le flux a été analysé avant d'être lu.
    settling: Option<Instant>,
}

/// Durée de ce rattrapage, à la connexion.
const SETTLE: Duration = Duration::from_millis(400);

impl Pace {
    fn new(spec: &CaptureSpec) -> Self {
        let active = spec.driver == Driver::Network;
        // Un flux HTTP garde exprès plusieurs secondes d'avance.
        let settling = (active && !spec.id.starts_with("http")).then(|| Instant::now() + SETTLE);
        Self { active, anchor: None, settling }
    }

    fn arrived(&mut self, time: Option<f64>) {
        let (Some(until), Some(time)) = (self.settling, time) else { return };
        let now = Instant::now();
        if now > until {
            self.settling = None;
        } else if self.anchor.is_none_or(|(start, first)| time - first > (now - start).as_secs_f64()) {
            self.anchor = Some((now, time));
        }
    }

    /// Quand montrer ou faire entendre ce qui porte cet horodatage.
    fn due(&mut self, time: Option<f64>) -> Instant {
        let now = Instant::now();
        let (true, Some(time)) = (self.active, time) else { return now };
        let (start, first) = *self.anchor.get_or_insert((now, time));
        let ahead = time - first - (now - start).as_secs_f64();
        // Retard, ou horloge de l'émetteur qui a sauté : on repart d'ici.
        if !(-0.04..10.0).contains(&ahead) {
            self.anchor = Some((now, time));
            return now;
        }
        now + Duration::from_secs_f64(ahead.max(0.0))
    }
}

/// Ce que le lecteur du flux donne au décodage.
enum Fed {
    Video(Packet),
    Sound(Packet),
    End(String),
}

/// Images compressées gardées d'avance ; au-delà, on laisse le réseau attendre.
const BACKLOG: usize = 900;

/// Lit les paquets sans jamais attendre l'affichage.
fn feed(
    mut input: format::context::Input,
    (video, sound): (Option<usize>, Option<usize>),
    sink: &Sink,
    to: SyncSender<Fed>,
) {
    while !sink.stopped() {
        let mut packet = Packet::empty();
        let fed = match packet.read(&mut input) {
            Ok(()) if Some(packet.stream()) == video => Fed::Video(packet),
            Ok(()) if Some(packet.stream()) == sound => Fed::Sound(packet),
            Ok(()) => continue,
            Err(ffmpeg_next::Error::Other { errno }) if errno == ffmpeg_next::error::EAGAIN => {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(e) => Fed::End(e.to_string()),
        };
        let last = matches!(fed, Fed::End(_));
        if to.send(fed).is_err() || last {
            return;
        }
    }
}

struct Picture {
    decoder: codec::decoder::Video,
    base: f64,
    packets: VecDeque<Packet>,
    ready: VecDeque<(Option<f64>, frame::Video)>,
}

impl Picture {
    /// Décode juste ce qu'il faut pour connaître la prochaine image.
    fn prepare(&mut self) {
        while self.ready.is_empty() {
            let Some(packet) = self.packets.pop_front() else { return };
            if let Err(e) = self.decoder.send_packet(&packet) {
                log::debug!("image ignorée ({e})");
            }
            let mut raw = frame::Video::empty();
            while self.decoder.receive_frame(&mut raw).is_ok() {
                let time = raw.timestamp().map(|t| t as f64 * self.base);
                self.ready.push_back((time, std::mem::replace(&mut raw, frame::Video::empty())));
            }
        }
    }
}

struct SoundTrack {
    decoder: codec::decoder::Audio,
    base: f64,
    resampler: Resampler,
    ready: VecDeque<(Option<f64>, Vec<Frame>)>,
}

impl SoundTrack {
    fn decode(&mut self, packet: &Packet) {
        if let Err(e) = self.decoder.send_packet(packet) {
            log::debug!("son ignoré ({e})");
        }
        let mut raw = frame::Audio::empty();
        while self.decoder.receive_frame(&mut raw).is_ok() {
            let time = raw.timestamp().map(|t| t as f64 * self.base);
            match self.resampler.run(&mut raw) {
                Ok(frames) => self.ready.push_back((time, frames)),
                Err(e) => log::debug!("son ignoré ({e})"),
            }
        }
    }
}

fn play(
    fed: Receiver<Fed>,
    mut picture: Option<Picture>,
    mut sound: Option<SoundTrack>,
    spec: &CaptureSpec,
    sink: &Sink,
) -> Result<(), String> {
    let mut intake = Intake::new(sink);
    let mut pace = Pace::new(spec);
    let mut ended = None;
    while !sink.stopped() {
        let mut next = Instant::now() + Duration::from_millis(100);
        let mut waiting = false;
        if let Some(s) = &mut sound {
            while let Some((time, _)) = s.ready.front() {
                let due = pace.due(*time);
                if due > Instant::now() {
                    (next, waiting) = (next.min(due), true);
                    break;
                }
                let (_, frames) = s.ready.pop_front().unwrap_or_default();
                sink.ear.push(RATE, &frames);
            }
        }
        let mut full = false;
        if let Some(p) = &mut picture {
            p.prepare();
            if let Some((time, _)) = p.ready.front() {
                let due = pace.due(*time);
                if due <= Instant::now() {
                    if let Some((_, mut raw)) = p.ready.pop_front() {
                        if spec.driver == Driver::Screen {
                            screen::drop_alpha(&mut raw);
                        }
                        intake.push(raw);
                    }
                    continue;
                }
                (next, waiting) = (next.min(due), true);
            }
            full = p.packets.len() > BACKLOG;
        }
        full |= sound.as_ref().is_some_and(|s| s.ready.len() > BACKLOG * 2);
        let wait = next.saturating_duration_since(Instant::now());
        if full || ended.is_some() {
            // Plus rien à lire, ou bien assez : on écoule ce qui reste.
            if let (Some(e), false) = (&ended, waiting) {
                return Err(String::clone(e));
            }
            std::thread::sleep(wait);
            continue;
        }
        match (fed.recv_timeout(wait), &mut picture, &mut sound) {
            (Ok(Fed::Video(packet)), Some(p), _) => {
                pace.arrived(packet.dts().map(|t| t as f64 * p.base));
                p.packets.push_back(packet);
            }
            (Ok(Fed::Sound(packet)), _, Some(s)) => {
                pace.arrived(packet.dts().map(|t| t as f64 * s.base));
                s.decode(&packet);
            }
            (Ok(Fed::End(e)), ..) => ended = Some(e),
            (Err(RecvTimeoutError::Disconnected), ..) => ended = Some("flux interrompu".into()),
            _ => {}
        }
    }
    Ok(())
}

/// Lit l'appareil jusqu'à l'arrêt demandé (`Ok`) ou une erreur.
pub(crate) fn read(spec: &CaptureSpec, sink: &Sink) -> Result<(), String> {
    let error = |e: ffmpeg_next::Error| e.to_string();
    let input = match spec.driver {
        Driver::DeckLink => return decklink::read(spec, sink),
        Driver::Aja => return aja::read(spec, sink),
        Driver::Ndi => return ndi::read(spec, sink),
        Driver::Web => return web::read(spec, sink),
        Driver::Sound => return Err("une carte son n'a pas d'image".into()),
        Driver::Test => open(Some(c"lavfi"), &spec.id, Dictionary::new(), None),
        Driver::Screen => {
            let (kind, url, options) = screen::source(&spec.id)?;
            open(Some(kind), &url, options, None)
        }
        Driver::Network => open(None, &spec.id, network_options(&spec.id), Some(sink)),
        Driver::System => {
            let device = CaptureDevice { driver: spec.driver, id: spec.id.clone(), name: spec.name.clone() };
            let mode = spec.mode.clone().or_else(|| modes(&device).into_iter().next());
            open(Some(SYSTEM), &url(&spec.id), options(mode.as_ref()), None).or_else(|e| {
                // Format refusé (appareil remplacé, port USB plus lent) : celui par défaut.
                if mode.is_none() {
                    return Err(e);
                }
                log::warn!("{} : format refusé ({e}), essai par défaut", spec.name);
                open(Some(SYSTEM), &url(&spec.id), options(None), None)
            })
        }
    };
    let input = input.map_err(error)?;
    let picture = match input.streams().best(media::Type::Video) {
        Some(stream) => {
            let mut context = codec::context::Context::from_parameters(stream.parameters()).map_err(error)?;
            // Découper chaque image entre les fils n'ajoute aucun retard, alors que
            // décoder plusieurs images à la fois en coûte une par fil.
            context.set_threading(codec::threading::Config { kind: codec::threading::Type::Slice, count: 4 });
            // SAFETY: contexte valide, pas encore ouvert.
            unsafe { (*context.as_mut_ptr()).flags |= ffi::AV_CODEC_FLAG_LOW_DELAY as c_int };
            let decoder = context.decoder().video().map_err(error)?;
            log::info!("{} : {}x{} {:?}", spec.name, decoder.width(), decoder.height(), decoder.format());
            let base = f64::from(stream.time_base());
            let queues = (VecDeque::new(), VecDeque::new());
            Some((stream.index(), Picture { decoder, base, packets: queues.0, ready: queues.1 }))
        }
        None => None,
    };
    let track = input.streams().best(media::Type::Audio).and_then(|stream| {
        let context = codec::context::Context::from_parameters(stream.parameters()).ok()?;
        // Un son illisible ne doit pas priver de l'image.
        let decoder =
            context.decoder().audio().inspect_err(|e| log::warn!("{} : son : {e}", spec.name)).ok()?;
        let base = f64::from(stream.time_base());
        let track = SoundTrack { decoder, base, resampler: Resampler::default(), ready: VecDeque::new() };
        Some((stream.index(), track))
    });
    if picture.is_none() {
        if track.is_none() {
            return Err("ni image ni son dans cette source".into());
        }
        sink.only_sound();
    }
    let (video, picture) = picture.unzip();
    let (audio, track) = track.unzip();
    std::thread::scope(|s| {
        let (tx, rx) = sync_channel(64);
        let feeder = std::thread::Builder::new().name("flux".into());
        feeder.spawn_scoped(s, move || feed(input, (video, audio), sink, tx)).map_err(|e| e.to_string())?;
        play(rx, picture, track, spec, sink)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_directshow_listing() {
        let text = "\
[dshow @ 0001] DirectShow video device options (from video devices)
[dshow @ 0001]  Pin \"Capture\" (alternative pin name \"0\")
[dshow @ 0001]   vcodec=mjpeg  min s=1920x1080 fps=5 max s=1920x1080 fps=60.0002
[dshow @ 0001]   vcodec=mjpeg  min s=1920x1080 fps=5 max s=1920x1080 fps=60.0002 (pc, bt470bg/bt709/unknown, center)
[dshow @ 0001]   vcodec=mjpeg  min s=3840x2160 fps=5 max s=3840x2160 fps=30
[dshow @ 0001]   pixel_format=yuyv422  min s=1920x1080 fps=5 max s=1920x1080 fps=5
[dshow @ 0001]   pixel_format=nv12  min s=1280x720 fps=5 max s=1280x720 fps=60.0002
[dshow @ 0001]   unknown compression type 0x34363248  min s=1x1 fps=5 max s=1x1 fps=30
";
        let mut m = parse_modes(text);
        assert_eq!(m.len(), 4);
        m.sort_by(|a, b| score(b).total_cmp(&score(a)));
        // 1080p60 compressé avant la 4K à 30 et avant le 1080p brut à 5 i/s.
        assert_eq!((m[0].width, m[0].fps, m[0].format.as_str()), (1920, 60.0, "mjpeg"));
        assert_eq!(m[0].label(), "1920×1080 · 60 i/s · mjpeg");
    }

    #[test]
    fn raw_wins_at_equal_quality() {
        let m = |format: &str, compressed| CaptureMode {
            width: 1920,
            height: 1080,
            fps: 50.0,
            format: format.into(),
            compressed,
        };
        assert!(score(&m("yuyv422", false)) > score(&m("mjpeg", true)));
    }

    #[test]
    fn reads_a_v4l2_listing() {
        let text =
            "[video4linux2,v4l2 @ 0x5] Raw       :     yuyv422 :           YUYV 4:2:2 : 640x480 1280x720
[video4linux2,v4l2 @ 0x5] Compressed:       mjpeg :          Motion-JPEG : 1920x1080 1280x720\n";
        let m = parse_modes(text);
        assert_eq!(m.len(), 4);
        assert!(m.iter().any(|m| m.width == 1920 && m.compressed && m.format == "mjpeg"));
    }
}
