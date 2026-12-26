//! Page web comme source, fond transparent compris.
//!
//! On pilote en arrière-plan le navigateur déjà installé (Edge est présent sur
//! tout Windows) par son protocole DevTools, plutôt que d'en embarquer un.
use crate::capture::CaptureSpec;
use crate::guard;
use crate::live::{Intake, Signal, Sink};
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::{Packet, codec, frame, packet};
use serde_json::{Value, json};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Once;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

const START: Duration = Duration::from_secs(20);
const RETRY: Duration = Duration::from_secs(3);

/// Navigateur utilisable, s'il y en a un.
pub fn browser() -> Option<PathBuf> {
    if let Some(forced) = std::env::var_os("REAL_LIVE_BROWSER") {
        return Some(forced.into());
    }
    let mut list = Vec::new();
    if cfg!(windows) {
        for root in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(root).map(PathBuf::from) {
                list.push(root.join(r"Microsoft\Edge\Application\msedge.exe"));
                list.push(root.join(r"Google\Chrome\Application\chrome.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        for name in ["Google Chrome", "Microsoft Edge", "Chromium"] {
            list.push(format!("/Applications/{name}.app/Contents/MacOS/{name}").into());
        }
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in
            ["google-chrome", "google-chrome-stable", "microsoft-edge", "chromium", "chromium-browser"]
        {
            list.extend(std::env::split_paths(&path).map(|p| p.join(name)));
        }
    }
    list.into_iter().find(|p| p.is_file())
}

/// Profils laissés par une fermeture brutale. Ceux du jour restent : un autre
/// Real-Live s'en sert peut-être.
fn forget_old_profiles() {
    for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let ours = e.file_name().to_string_lossy().starts_with("real-live-web-");
        let age = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
        if ours && age.is_some_and(|a| a > Duration::from_secs(24 * 3600)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Navigateur lancé pour une page, avec son profil jetable.
struct Browser {
    child: Child,
    profile: PathBuf,
    guard: guard::Guard,
}

impl Browser {
    fn launch((width, height): (u32, u32)) -> Result<Self, String> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        static CLEAN: Once = Once::new();
        CLEAN.call_once(forget_old_profiles);
        let program = browser().ok_or("aucun navigateur trouvé : installe Edge ou Chrome")?;
        let unique = format!("real-live-web-{}-{}", std::process::id(), COUNT.fetch_add(1, Relaxed));
        let profile = std::env::temp_dir().join(unique);
        let mut command = Command::new(&program);
        command
            .args(["--headless=new", "--remote-debugging-port=0", "--hide-scrollbars", "--mute-audio"])
            .args(["--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync"])
            .args(["--autoplay-policy=no-user-gesture-required", "--disable-background-networking"])
            .arg(format!("--window-size={width},{height}"))
            .arg(format!("--user-data-dir={}", profile.display()))
            .arg("about:blank")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        guard::before(&mut command);
        let child = command.spawn().map_err(|e| format!("{} : {e}", program.display()))?;
        let guard = guard::Guard::new(&child);
        Ok(Self { child, profile, guard })
    }

    /// Le navigateur écrit son adresse de pilotage dans son profil.
    fn address(&mut self, sink: &Sink) -> Result<(u16, String), String> {
        let file = self.profile.join("DevToolsActivePort");
        let start = Instant::now();
        while start.elapsed() < START && !sink.stopped() {
            if let Ok(text) = std::fs::read_to_string(&file)
                && let Some((port, path)) = text.split_once('\n')
                && let Ok(port) = port.trim().parse()
                && path.starts_with('/')
            {
                return Ok((port, path.trim().to_string()));
            }
            if let Ok(Some(status)) = self.child.try_wait() {
                return Err(format!("le navigateur s'est arrêté ({status})"));
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        Err("le navigateur ne répond pas".into())
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.guard.close();
        // Ses processus secondaires lâchent leurs fichiers un peu après.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Liaison DevTools avec l'onglet.
struct Tab {
    socket: WebSocket<TcpStream>,
    session: Option<String>,
    id: u64,
}

impl Tab {
    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.id += 1;
        let mut message = json!({ "id": self.id, "method": method, "params": params });
        if let Some(s) = &self.session {
            message["sessionId"] = json!(s);
        }
        self.socket.send(Message::text(message.to_string())).map_err(|e| e.to_string())?;
        Ok(self.id)
    }

    /// Message suivant, ou rien après un court instant.
    fn next(&mut self) -> Result<Option<Value>, String> {
        match self.socket.read() {
            Ok(Message::Text(t)) => serde_json::from_str(&t).map(Some).map_err(|e| e.to_string()),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) =>
            {
                Ok(None)
            }
            Err(e) => Err(format!("navigateur fermé : {e}")),
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params)?;
        let start = Instant::now();
        while start.elapsed() < START {
            if let Some(mut m) = self.next()?
                && m["id"] == id
            {
                return match m["error"]["message"].as_str() {
                    Some(e) => Err(format!("{method} : {e}")),
                    None => Ok(m["result"].take()),
                };
            }
        }
        Err(format!("{method} : pas de réponse"))
    }

    fn connect((port, path): (u16, String)) -> Result<Self, String> {
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let url = format!("ws://127.0.0.1:{port}{path}");
        let config = tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(256 << 20))
            .max_frame_size(Some(256 << 20));
        let (socket, _) =
            tungstenite::client::client_with_config(url, stream, Some(config)).map_err(|e| e.to_string())?;
        let _ = socket.get_ref().set_read_timeout(Some(Duration::from_millis(50)));
        let mut tab = Self { socket, session: None, id: 0 };
        let targets = tab.call("Target.getTargets", json!({}))?;
        let page = targets["targetInfos"].as_array().into_iter().flatten().find(|t| t["type"] == "page");
        let target = page.ok_or("aucun onglet")?["targetId"].clone();
        let attached = tab.call("Target.attachToTarget", json!({ "targetId": target, "flatten": true }))?;
        tab.session = attached["sessionId"].as_str().map(String::from);
        Ok(tab)
    }
}

pub(crate) fn read(spec: &CaptureSpec, sink: &Sink) -> Result<(), String> {
    let (width, height) = spec.mode.as_ref().map_or((1920, 1080), |m| (m.width, m.height));
    // Une page immobile n'envoie rien : ce n'est pas une panne.
    sink.only_changes();
    let mut browser = Browser::launch((width, height))?;
    let mut tab = Tab::connect(browser.address(sink)?)?;
    let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false });
    tab.call("Emulation.setDeviceMetricsOverride", metrics)?;
    let clear = json!({ "color": { "r": 0, "g": 0, "b": 0, "a": 0 } });
    tab.call("Emulation.setDefaultBackgroundColorOverride", clear)?;
    tab.call("Page.enable", json!({}))?;
    tab.call("Inspector.enable", json!({}))?;

    let mut decoder = Png::new()?;
    let mut intake = Intake::new(sink);
    let mut navigation = tab.send("Page.navigate", json!({ "url": spec.id }))?;
    let mut retry = None;
    while !sink.stopped() {
        if retry.is_some_and(|t| Instant::now() >= t) {
            retry = None;
            navigation = tab.send("Page.navigate", json!({ "url": spec.id }))?;
        }
        let Some(m) = tab.next()? else { continue };
        if m["id"] == navigation {
            let failure = m["result"]["errorText"].as_str().or(m["error"]["message"].as_str());
            if let Some(e) = failure {
                sink.signal(Signal::Lost(e.to_string()));
                retry = Some(Instant::now() + RETRY);
            }
        }
        let params = &m["params"];
        match m["method"].as_str() {
            Some("Page.screencastFrame") => {
                tab.send("Page.screencastFrameAck", json!({ "sessionId": params["sessionId"] }))?;
                let data = params["data"].as_str().and_then(|d| BASE64_STANDARD.decode(d).ok());
                if let Some(f) = data.filter(|_| retry.is_none()).and_then(|d| decoder.decode(&d)) {
                    intake.push(f);
                }
            }
            // Page prête, y compris après s'être rechargée d'elle-même. Pas avant :
            // ni page vide à l'antenne, ni page d'erreur du navigateur.
            Some("Page.domContentEventFired") if retry.is_none() => {
                let cast = json!({ "format": "png", "maxWidth": width, "maxHeight": height });
                tab.send("Page.startScreencast", cast)?;
            }
            // Une alerte figerait la page.
            Some("Page.javascriptDialogOpening") => {
                tab.send("Page.handleJavaScriptDialog", json!({ "accept": false }))?;
            }
            Some("Inspector.targetCrashed") => return Err("la page a planté".into()),
            _ => {}
        }
    }
    Ok(())
}

struct Png {
    decoder: ffmpeg_next::decoder::Video,
    /// Vrai dès qu'une image prouve que ses couleurs ne sont pas prémultipliées.
    straight: bool,
}

impl Png {
    fn new() -> Result<Self, String> {
        let codec = ffmpeg_next::decoder::find(codec::Id::PNG).ok_or("décodeur PNG absent")?;
        let context = codec::Context::new_with_codec(codec);
        Ok(Self { decoder: context.decoder().video().map_err(|e| e.to_string())?, straight: false })
    }

    fn decode(&mut self, data: &[u8]) -> Option<frame::Video> {
        let mut packet = Packet::copy(data);
        // Sinon FFmpeg l'additionne à l'image précédente.
        packet.set_flags(packet::Flags::KEY);
        self.decoder.send_packet(&packet).ok()?;
        let mut f = frame::Video::empty();
        self.decoder.receive_frame(&mut f).ok()?;
        if f.format() == Pixel::RGBA && !self.straight {
            self.straight = !unmultiply(&mut f);
        }
        Some(f)
    }
}

/// Chromium livre des couleurs déjà multipliées par l'alpha, contre l'usage du
/// PNG : sans ce rattrapage, un fond translucide serait trop sombre. Rend faux,
/// sans rien changer, si l'image prouve le contraire.
fn unmultiply(f: &mut frame::Video) -> bool {
    let (row, height, stride) = (f.width() as usize * 4, f.height() as usize, f.stride(0));
    let data = f.data_mut(0);
    let partial = |p: &[u8]| p[3] != 0 && p[3] != 255;
    let rows = |d: &[u8]| {
        (0..height).any(|y| {
            d[y * stride..][..row]
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| partial(p) && p[..3].iter().any(|c| *c > p[3].saturating_add(1)))
        })
    };
    if rows(data) {
        return false;
    }
    for y in 0..height {
        for p in data[y * stride..][..row].as_chunks_mut::<4>().0 {
            if partial(p) {
                let a = p[3] as u32;
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
    true
}
