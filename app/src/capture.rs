//! Choix d'une carte d'acquisition ou d'une webcam.
use crate::i18n::t;
use crate::session::Session;
use crate::theme;
use crossbeam_channel::{Receiver, unbounded};
use eframe::egui::{self, RichText};
use rl_engine::{
    CaptureDevice, CaptureMode, CaptureSpec, Command, Driver, Engine, InputId, SourceSpec, media,
};

#[derive(Default)]
pub struct CaptureDialog {
    open: bool,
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
    pub fn open(&mut self, ctx: &egui::Context, replacing: Option<InputId>) {
        *self = Self { open: true, replacing, ..Default::default() };
        self.listing = background(ctx, media::devices);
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
        egui::Window::new(t("Capture vidéo", "Video capture"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(440.0);
                self.device_list(ui, session);
                if self.chosen.is_some() {
                    ui.separator();
                    self.mode_list(ui);
                    ui.add_space(6.0);
                    let label =
                        if self.replacing.is_some() { t("Appliquer", "Apply") } else { t("Ajouter", "Add") };
                    if ui.button(RichText::new(label).strong()).clicked() {
                        self.confirm(engine, session);
                        done = true;
                    }
                }
                self.ndi_note(ui);
            });
        self.open = open && !done;
    }

    fn device_list(&mut self, ui: &mut egui::Ui, session: &Session) {
        ui.horizontal(|ui| {
            ui.label(t("Appareils et sources réseau", "Devices and network sources"));
            let busy = self.listing.is_some();
            if ui.add_enabled(!busy, egui::Button::new(t("Actualiser", "Refresh"))).clicked() {
                self.open(ui.ctx(), self.replacing);
            }
            if busy {
                ui.spinner();
            }
        });
        if self.listing.is_none() && self.devices.is_empty() {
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
                self.probing = background(ui.ctx(), move || media::modes(&device));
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
