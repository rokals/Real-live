//! Choix d'une source en direct : carte, webcam, NDI, écran, flux réseau
//! ou page web.
use crate::i18n::t;
use crate::session::Session;
use crate::theme;
use crossbeam_channel::{Receiver, unbounded};
use eframe::egui::{self, RichText};
use rl_engine::{
    CaptureDevice, CaptureMode, CaptureSpec, Command, Driver, Engine, InputId, SourceSpec, media,
};

/// Ce que propose la fenêtre.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Live {
    #[default]
    Device,
    Screen,
    Network,
    Web,
}

impl Live {
    pub const ALL: [Self; 4] = [Self::Device, Self::Screen, Self::Network, Self::Web];

    pub fn label(self) -> &'static str {
        match self {
            Self::Device => t("Capture (carte, webcam, NDI)", "Capture (card, webcam, NDI)"),
            Self::Screen => t("Écran ou fenêtre", "Screen or window"),
            Self::Network => t("Flux réseau (SRT, RTMP, RTSP)", "Network stream (SRT, RTMP, RTSP)"),
            Self::Web => t("Page web", "Web page"),
        }
    }

    pub fn of(driver: Driver) -> Self {
        match driver {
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
    // Interroger les pilotes peut prendre des secondes : toujours sur un autre fil.
    listing: Option<Receiver<Vec<CaptureDevice>>>,
    probing: Option<Receiver<Vec<CaptureMode>>>,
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
            ..Default::default()
        };
        self.listing = match kind {
            Live::Device => background(ctx, media::devices),
            Live::Screen => background(ctx, media::screens),
            Live::Network | Live::Web => None,
        };
    }

    pub fn show(&mut self, ctx: &egui::Context, engine: &Engine, session: &mut Session) {
        if !self.open {
            return;
        }
        if let Some(list) = self.listing.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.devices, self.listing) = (list, None);
        }
        if let Some(modes) = self.probing.as_ref().and_then(|r| r.try_recv().ok()) {
            (self.modes, self.probing) = (modes, None);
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
                match self.kind {
                    Live::Network => self.address(ui),
                    Live::Web => self.page(ui),
                    _ => self.device_list(ui, session),
                }
                if self.chosen.is_some() {
                    if self.kind == Live::Device {
                        ui.separator();
                        self.mode_list(ui);
                    }
                    ui.add_space(6.0);
                    let label =
                        if self.replacing.is_some() { t("Appliquer", "Apply") } else { t("Ajouter", "Add") };
                    if ui.button(RichText::new(label).strong()).clicked() {
                        self.confirm(engine, session);
                        done = true;
                    }
                }
                if self.kind == Live::Device {
                    self.ndi_note(ui);
                }
            });
        self.open = open && !done;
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
                _ => t("Appareils et sources réseau", "Devices and network sources"),
            });
            let busy = self.listing.is_some();
            if ui.add_enabled(!busy, egui::Button::new(t("Actualiser", "Refresh"))).clicked() {
                self.listing = background(ui.ctx(), media::devices);
                if self.kind == Live::Screen {
                    self.listing = background(ui.ctx(), media::screens);
                }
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
                if self.kind == Live::Device {
                    self.probing = background(ui.ctx(), move || media::modes(&device));
                }
                (self.modes, self.mode, self.chosen) = (Vec::new(), None, Some(d));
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
            egui::ComboBox::from_id_salt("capture mode").width(320.0).truncate().selected_text(text).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut self.mode, None, auto);
                    for m in &self.modes {
                        ui.selectable_value(&mut self.mode, Some(m.clone()), m.label());
                    }
                },
            );
            if self.probing.is_some() {
                ui.spinner();
            }
        });
    }

    fn confirm(&mut self, engine: &Engine, session: &mut Session) {
        let Some(device) = self.chosen.take() else { return };
        if self.kind == Live::Web {
            let (width, height) = self.size;
            self.mode =
                Some(CaptureMode { width, height, fps: 60.0, format: "page".into(), compressed: false });
        }
        let spec = SourceSpec::Capture(CaptureSpec { mode: self.mode.take(), ..device.into() });
        match self.replacing {
            Some(id) => session.replace(engine, id, spec),
            None => {
                let id = session.add(engine, spec);
                engine.send(Command::Preview(Some(id)));
            }
        }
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
