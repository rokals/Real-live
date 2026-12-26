//! Choix d'une source en direct : carte, webcam, NDI, micro, écran, flux
//! réseau ou page web.
use crate::i18n::t;
use crate::icons::Icon;
use crate::session::Session;
use crate::theme;
use crossbeam_channel::{Receiver, unbounded};
use eframe::egui::{self, RichText};
use rl_engine::{
    CaptureDevice, CaptureMode, CaptureSpec, Channels, Driver, Engine, InputConfig, InputId, Mix, SourceSpec,
    Strip, media,
};

/// Ce que propose la fenêtre.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Live {
    #[default]
    Device,
    Sound,
    Screen,
    Network,
    Web,
}

impl Live {
    pub fn label(self) -> &'static str {
        match self {
            Self::Device => t("Capture (carte, webcam, NDI)", "Capture (card, webcam, NDI)"),
            Self::Sound => t("Micro, entrée son", "Microphone, sound input"),
            Self::Screen => t("Écran ou fenêtre", "Screen or window"),
            Self::Network => t("Flux réseau (SRT, RTMP, RTSP)", "Network stream (SRT, RTMP, RTSP)"),
            Self::Web => t("Page web", "Web page"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Device => Icon::Camera,
            Self::Sound => Icon::Mic,
            Self::Screen => Icon::Screen,
            Self::Network => Icon::Network,
            Self::Web => Icon::Web,
        }
    }

    pub fn of(driver: Driver) -> Self {
        match driver {
            Driver::Sound => Self::Sound,
            Driver::Screen => Self::Screen,
            Driver::Network => Self::Network,
            Driver::Web => Self::Web,
            _ => Self::Device,
        }
    }
}

const SCHEMES: [&str; 9] = ["srt", "rtmp", "rtmps", "rtsp", "rtsps", "http", "https", "udp", "rtp"];

fn is_stream(url: &str) -> bool {
    url.split_once("://").is_some_and(|(s, rest)| SCHEMES.contains(&s) && !rest.is_empty())
}

/// Adresse complète d'une page, d'après ce qui est tapé ou un fichier local.
fn page_url(text: &str) -> Option<String> {
    let path = std::path::Path::new(text);
    if path.is_absolute() && path.is_file() {
        let mut url = String::from(if text.starts_with('/') { "file://" } else { "file:///" });
        for c in text.replace('\\', "/").chars() {
            match c {
                ' ' | '#' | '%' | '?' => url += &format!("%{:02X}", c as u32),
                c => url.push(c),
            }
        }
        return Some(url);
    }
    match text.split_once("://") {
        Some(("http" | "https" | "file", rest)) => (!rest.is_empty()).then(|| text.to_string()),
        Some(_) => None,
        // « exemple.fr/page » tapé à la main.
        None => (text.contains('.') && !text.contains([' ', '\\'])).then(|| format!("https://{text}")),
    }
}

/// Nom court d'un flux ou d'une page. Jamais l'adresse entière : elle porte souvent une clé.
fn stream_name(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    if scheme == "file" {
        return rest.rsplit('/').next().unwrap_or(rest).replace("%20", " ");
    }
    let host = rest.split(['/', '?']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{} {host}", scheme.to_uppercase()).trim().to_string()
}

fn channels_label(c: Channels) -> String {
    let first = c.first + 1;
    if c.mono {
        format!("{first} · mono")
    } else {
        format!("{first}-{} · {}", first + 1, t("stéréo", "stereo"))
    }
}

#[derive(Default)]
pub struct CaptureDialog {
    open: bool,
    kind: Live,
    url: String,
    /// Taille de la page web.
    size: (u32, u32),
    /// Entrée dont on change la source ; sinon on en ajoute une.
    replacing: Option<InputId>,
    devices: Vec<CaptureDevice>,
    chosen: Option<CaptureDevice>,
    modes: Vec<CaptureMode>,
    mode: Option<CaptureMode>,
    /// Entrées son, pour accompagner une image qui n'en a pas.
    microphones: Vec<CaptureDevice>,
    sound: Option<CaptureDevice>,
    /// Voies de la source choisie, et celles qu'on écoute.
    voices: u16,
    channels: Channels,
    // Interroger les pilotes peut prendre des secondes : toujours sur un autre fil.
    listing: Option<Receiver<Vec<CaptureDevice>>>,
    probing: Option<Receiver<(Vec<CaptureMode>, u16)>>,
    hearing: Option<Receiver<Vec<CaptureDevice>>>,
}

fn background<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<Receiver<T>> {
    let (tx, rx) = unbounded();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    Some(rx)
}

impl CaptureDialog {
    pub fn open(&mut self, ctx: &egui::Context, kind: Live, replacing: Option<(InputId, &CaptureSpec)>) {
        let old = replacing.map(|r| r.1);
        let size = old.and_then(|o| o.mode.as_ref()).map_or((1920, 1080), |m| (m.width, m.height));
        let url = old.filter(|_| matches!(kind, Live::Network | Live::Web)).map(|o| o.id.clone());
        *self = Self {
            open: true,
            kind,
            size,
            replacing: replacing.map(|r| r.0),
            url: url.unwrap_or_default(),
            sound: old.and_then(|o| o.sound.clone()),
            channels: old.map(|o| o.channels).unwrap_or_default(),
            ..Default::default()
        };
        self.listing = match kind {
            Live::Device => background(ctx, media::devices),
            Live::Screen => background(ctx, media::screens),
            Live::Sound => background(ctx, media::microphones),
            Live::Network | Live::Web => None,
        };
        if matches!(kind, Live::Device | Live::Screen) {
            self.hearing = background(ctx, media::microphones);
        }
    }

    /// Fenêtre pour changer la source d'une entrée.
    pub fn show(&mut self, ctx: &egui::Context, engine: &Engine, session: &mut Session) {
        if !self.open {
            return;
        }
        let mut open = true;
        let mut done = false;
        egui::Window::new(self.kind.label())
            .id(egui::Id::unique("live source"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(440.0);
                done = self.content(ui, engine, session).is_some();
            });
        self.open = open && !done;
    }

    /// Choix d'une source. Rend l'entrée une fois la source validée.
    pub fn content(&mut self, ui: &mut egui::Ui, engine: &Engine, session: &mut Session) -> Option<InputId> {
        if let Some(list) = self.listing.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.devices, self.listing) = (list, None);
        }
        if let Some((modes, voices)) = self.probing.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.modes, self.voices, self.probing) = (modes, voices, None);
        }
        if let Some(list) = self.hearing.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.microphones, self.hearing) = (list, None);
            self.guess_sound();
        }
        let mut done = None;
        match self.kind {
            Live::Network => self.address(ui),
            Live::Web => self.page(ui),
            _ => self.device_list(ui, session),
        }
        if self.chosen.is_some() {
            if self.kind != Live::Network && self.kind != Live::Web {
                ui.separator();
            }
            if self.kind == Live::Device {
                self.mode_list(ui);
            }
            self.sound_choice(ui);
            ui.add_space(6.0);
            let label = if self.replacing.is_some() { t("Appliquer", "Apply") } else { t("Ajouter", "Add") };
            if ui.button(RichText::new(label).strong()).clicked() {
                done = self.confirm(engine, session);
            }
        }
        if self.kind == Live::Device {
            self.ndi_note(ui);
        }
        done
    }

    fn page(&mut self, ui: &mut egui::Ui) {
        if media::browser().is_none() {
            let missing = t(
                "Il faut Edge, Chrome ou Chromium sur cette machine.",
                "This needs Edge, Chrome or Chromium on this machine.",
            );
            ui.colored_label(theme::WARN, missing);
            return;
        }
        ui.label(t("Adresse de la page, ou fichier .html", "Page address, or .html file"));
        let hint = "https://exemple.fr/score";
        let r =
            ui.add(egui::TextEdit::singleline(&mut self.url).desired_width(f32::INFINITY).hint_text(hint));
        if self.url.is_empty() && !r.has_focus() {
            r.request_focus();
        }
        ui.horizontal(|ui| {
            ui.label(t("Taille", "Size"));
            ui.add(egui::DragValue::new(&mut self.size.0).range(16..=3840));
            ui.label("×");
            ui.add(egui::DragValue::new(&mut self.size.1).range(16..=2160));
            for (label, size) in [("1080p", (1920, 1080)), ("720p", (1280, 720))] {
                if ui.selectable_label(self.size == size, label).clicked() {
                    self.size = size;
                }
            }
        });
        let url = page_url(self.url.trim());
        if url.is_none() && !self.url.trim().is_empty() {
            ui.colored_label(
                theme::WARN,
                t("Adresse incomplète ou non reconnue.", "Incomplete or unknown address."),
            );
        }
        self.chosen = url.map(|url| CaptureDevice { driver: Driver::Web, name: stream_name(&url), id: url });
        ui.colored_label(
            theme::MUTED,
            t(
                "Un fond transparent le reste : idéal pour un score, des alertes ou un chat. Sans le son pour l'instant.",
                "A transparent background stays transparent: great for scores, alerts or chat. No sound for now.",
            ),
        );
    }

    fn address(&mut self, ui: &mut egui::Ui) {
        ui.label(t("Adresse du flux", "Stream address"));
        let edit = egui::TextEdit::singleline(&mut self.url)
            .desired_width(f32::INFINITY)
            .hint_text("srt://192.168.1.20:9000");
        let r = ui.add(edit);
        if self.url.is_empty() && !r.has_focus() {
            r.request_focus();
        }
        let url = self.url.trim();
        self.chosen = is_stream(url).then(|| CaptureDevice {
            driver: Driver::Network,
            id: url.to_string(),
            name: stream_name(url),
        });
        if !url.is_empty() && self.chosen.is_none() {
            ui.colored_label(
                theme::WARN,
                t("Adresse incomplète ou non reconnue.", "Incomplete or unknown address."),
            );
        }
        ui.colored_label(
            theme::MUTED,
            t(
                "srt, rtmp, rtsp, http (HLS), udp, rtp. Pour recevoir un envoi SRT : srt://0.0.0.0:9000?mode=listener",
                "srt, rtmp, rtsp, http (HLS), udp, rtp. To receive an SRT push: srt://0.0.0.0:9000?mode=listener",
            ),
        );
    }

    fn device_list(&mut self, ui: &mut egui::Ui, session: &Session) {
        ui.horizontal(|ui| {
            ui.label(match self.kind {
                Live::Screen => t("Écrans et fenêtres ouvertes", "Screens and open windows"),
                Live::Sound => t("Entrées son", "Sound inputs"),
                _ => t("Appareils et sources réseau", "Devices and network sources"),
            });
            let busy = self.listing.is_some();
            if ui.add_enabled(!busy, egui::Button::new(t("Actualiser", "Refresh"))).clicked() {
                self.listing = background(
                    ui.ctx(),
                    match self.kind {
                        Live::Screen => media::screens,
                        Live::Sound => media::microphones,
                        _ => media::devices,
                    },
                );
                (self.devices, self.chosen) = (Vec::new(), None);
            }
            if busy {
                ui.spinner();
            }
        });
        if self.listing.is_none() && self.devices.is_empty() && self.kind == Live::Screen {
            let none = t(
                "Capture d'écran indisponible sur ce système.",
                "Screen capture is not available on this system.",
            );
            ui.colored_label(theme::WARN, none);
        } else if self.listing.is_none() && self.devices.is_empty() {
            ui.colored_label(theme::WARN, t("Aucun appareil trouvé.", "No device found."));
            ui.colored_label(
                theme::MUTED,
                t(
                    "Vérifie le câble et le pilote. Un appareil déjà pris par un autre logiciel peut rester invisible.",
                    "Check the cable and driver. A device used by other software may stay hidden.",
                ),
            );
        }
        for d in self.devices.clone() {
            // Un appareil ne s'ouvre qu'une fois ; son image, elle, sert partout.
            let user = session.items.iter().find(|i| {
                Some(i.id) != self.replacing
                    // Une carte son s'écoute à plusieurs : une entrée par micro.
                    && d.driver != Driver::Sound
                    && matches!(&i.spec, SourceSpec::Capture(c) if c.driver == d.driver && c.id == d.id)
            });
            let on = self.chosen.as_ref() == Some(&d);
            let prefix = if d.driver == Driver::Ndi { "NDI · " } else { "" };
            let r =
                ui.add_enabled(user.is_none(), egui::Button::selectable(on, format!("{prefix}{}", d.name)));
            let r = r.on_disabled_hover_text(user.map_or(String::new(), |i| {
                format!("{} « {} »", t("Déjà utilisé par l'entrée", "Already used by input"), i.name)
            }));
            if r.clicked() {
                let device = d.clone();
                if self.kind != Live::Screen {
                    self.probing =
                        background(ui.ctx(), move || (media::modes(&device), media::channels(&device)));
                }
                (self.modes, self.mode, self.voices, self.chosen) = (Vec::new(), None, 0, Some(d));
                if self.replacing.is_none() {
                    (self.sound, self.channels) = (None, Channels::default());
                }
                self.guess_sound();
            }
        }
    }

    /// Mentions demandées par NDI partout où l'on choisit une source.
    fn ndi_note(&self, ui: &mut egui::Ui) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if self.listing.is_none() && !media::ndi_available() {
                ui.colored_label(
                    theme::MUTED,
                    t("Pour les sources NDI®, installe NDI Tools :", "For NDI® sources, install NDI Tools:"),
                );
            } else {
                ui.colored_label(
                    theme::MUTED,
                    t("Sources NDI® du réseau incluses.", "NDI® network sources included."),
                );
            }
            ui.hyperlink_to("ndi.video", "https://ndi.video");
        });
        ui.label(RichText::new("NDI® is a registered trademark of Vizrt NDI AB.").weak().size(10.0));
    }

    fn mode_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Format");
            let best = self.modes.first().map(CaptureMode::label);
            let auto = match best {
                Some(b) => format!("{} ({b})", t("Automatique", "Automatic")),
                None => t("Automatique", "Automatic").to_string(),
            };
            let text = self.mode.as_ref().map_or(auto.clone(), CaptureMode::label);
            egui::ComboBox::from_id_salt("capture mode")
                .width(ui.available_width().min(320.0))
                .truncate()
                .selected_text(text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.mode, None, auto);
                    for m in &self.modes {
                        ui.selectable_value(&mut self.mode, Some(m.clone()), m.label());
                    }
                });
            if self.probing.is_some() {
                ui.spinner();
            }
        });
    }

    /// Une clé USB HDMI ou une webcam a son propre micro, qui porte son nom.
    fn guess_sound(&mut self) {
        let Some(d) = self.chosen.as_ref().filter(|d| d.driver == Driver::System) else { return };
        if self.sound.is_none() && self.replacing.is_none() {
            let name = d.name.to_lowercase();
            self.sound = self.microphones.iter().find(|m| m.name.to_lowercase().contains(&name)).cloned();
        }
    }

    /// Son d'accompagnement, et voies à écouter quand il y en a plusieurs.
    fn sound_choice(&mut self, ui: &mut egui::Ui) {
        let Some(device) = &self.chosen else { return };
        if matches!(device.driver, Driver::System | Driver::Screen) {
            ui.horizontal(|ui| {
                ui.label(t("Son", "Sound"));
                let none = t("Aucun", "None");
                let text = self.sound.as_ref().map_or(none, |s| &s.name).to_string();
                egui::ComboBox::from_id_salt("capture sound")
                    .width(ui.available_width().min(320.0))
                    .truncate()
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.sound, None, none);
                        for m in &self.microphones {
                            ui.selectable_value(&mut self.sound, Some(m.clone()), &m.name);
                        }
                    });
                if self.hearing.is_some() {
                    ui.spinner();
                }
            });
        }
        if self.voices > 1 {
            ui.horizontal(|ui| {
                ui.label(t("Voies", "Channels"));
                egui::ComboBox::from_id_salt("capture channels")
                    .width(180.0)
                    .selected_text(channels_label(self.channels))
                    .show_ui(ui, |ui| {
                        for mono in [false, true] {
                            for first in (0..self.voices).step_by(if mono { 1 } else { 2 }) {
                                let c = Channels { first, mono };
                                ui.selectable_value(&mut self.channels, c, channels_label(c));
                            }
                        }
                    });
            });
        }
        if self.kind == Live::Sound && self.replacing.is_none() {
            ui.colored_label(
                theme::MUTED,
                t(
                    "Ajouté sans être à l'antenne : appuie sur ON dans la console pour l'envoyer.",
                    "Added off air: press ON in the sound panel to send it.",
                ),
            );
        }
    }

    fn confirm(&mut self, engine: &Engine, session: &mut Session) -> Option<InputId> {
        let device = self.chosen.take()?;
        let alone = device.driver == Driver::Sound;
        if self.kind == Live::Web {
            let (width, height) = self.size;
            self.mode =
                Some(CaptureMode { width, height, fps: 60.0, format: "page".into(), compressed: false });
        }
        let spec = SourceSpec::Capture(CaptureSpec {
            mode: self.mode.take(),
            sound: self.sound.take(),
            channels: self.channels,
            ..device.into()
        });
        if let Some(id) = self.replacing {
            session.replace(engine, id, spec);
            return Some(id);
        }
        let id = session.add(engine, spec);
        if alone {
            // Un micro ouvert sans prévenir sifflerait dans les enceintes.
            let sound = Strip { follow: false, sends: [false; 2], ..Default::default() };
            session.configure(engine, id, InputConfig { sound, ..Default::default() });
        } else {
            session.mix(engine, Mix::Preview(Some(id)));
        }
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_names_never_leak_keys() {
        assert_eq!(stream_name("rtmp://a.tv/live/cle-secrete"), "RTMP a.tv");
        assert_eq!(stream_name("rtsp://moi:motdepasse@10.0.0.4:554/cam"), "RTSP 10.0.0.4:554");
        assert_eq!(stream_name("srt://10.0.0.4:9000?passphrase=secret"), "SRT 10.0.0.4:9000");
    }

    #[test]
    fn page_addresses_are_completed() {
        assert_eq!(page_url("exemple.fr/score").as_deref(), Some("https://exemple.fr/score"));
        assert_eq!(page_url("http://10.0.0.4:3000").as_deref(), Some("http://10.0.0.4:3000"));
        assert!(page_url("bonjour").is_none() && page_url("chrome://settings").is_none());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mon score #1.html");
        std::fs::write(&file, "x").unwrap();
        let url = page_url(file.to_str().unwrap()).unwrap();
        assert!(url.starts_with("file:///") && url.ends_with("/mon%20score%20%231.html"), "{url}");
        assert_eq!(stream_name("file:///C:/titres/mon%20score.html"), "mon score.html");
    }

    #[test]
    fn only_network_addresses_are_accepted() {
        assert!(is_stream("srt://0.0.0.0:9000?mode=listener") && is_stream("https://a.tv/x.m3u8"));
        // Ni fichier local, ni pilote FFmpeg détourné.
        assert!(!is_stream("file:///etc/passwd") && !is_stream("concat:a|b") && !is_stream("srt://"));
    }
}
