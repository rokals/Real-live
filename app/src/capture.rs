//! Choix d'une source en direct : carte, webcam, NDI, écran ou flux réseau.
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
}

impl Live {
    pub const ALL: [Self; 3] = [Self::Device, Self::Screen, Self::Network];

    pub fn label(self) -> &'static str {
        match self {
            Self::Device => t("Capture (carte, webcam, NDI)", "Capture (card, webcam, NDI)"),
            Self::Screen => t("Écran ou fenêtre", "Screen or window"),
            Self::Network => t("Flux réseau (SRT, RTMP, RTSP)", "Network stream (SRT, RTMP, RTSP)"),
        }
    }

    pub fn of(driver: Driver) -> Self {
        match driver {
            Driver::Screen => Self::Screen,
            Driver::Network => Self::Network,
            _ => Self::Device,
        }
    }
}

const SCHEMES: [&str; 9] = ["srt", "rtmp", "rtmps", "rtsp", "rtsps", "http", "https", "udp", "rtp"];

fn is_stream(url: &str) -> bool {
    url.split_once("://").is_some_and(|(s, rest)| SCHEMES.contains(&s) && !rest.is_empty())
}

/// Nom court d'un flux. Jamais l'adresse entière : elle porte souvent une clé.
fn stream_name(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?']).next().unwrap_or(rest);
    let host = host.rsplit('@').next().unwrap_or(host);
    format!("{} {host}", scheme.to_uppercase()).trim().to_string()
}

#[derive(Default)]
pub struct CaptureDialog {
    open: bool,
    kind: Live,
    url: String,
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
    pub fn open(&mut self, ctx: &egui::Context, kind: Live, replacing: Option<InputId>) {
        *self = Self { open: true, kind, replacing, ..Default::default() };
        self.listing = match kind {
            Live::Device => background(ctx, media::devices),
            Live::Screen => background(ctx, media::screens),
            Live::Network => None,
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
                self.open(ui.ctx(), self.kind, self.replacing);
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
    fn only_network_addresses_are_accepted() {
        assert!(is_stream("srt://0.0.0.0:9000?mode=listener") && is_stream("https://a.tv/x.m3u8"));
        // Ni fichier local, ni pilote FFmpeg détourné.
        assert!(!is_stream("file:///etc/passwd") && !is_stream("concat:a|b") && !is_stream("srt://"));
    }
}
