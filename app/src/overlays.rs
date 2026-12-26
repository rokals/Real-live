//! Quatre incrustations posées au-dessus du programme de la réal choisie : logo, bandeau, score…
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::inspector::placement_editor;
use crate::session::Session;
use crate::theme;
use eframe::egui::{self, Rect, RichText, vec2};
use rl_engine::{Engine, Mix, OVERLAYS, Snapshot};

pub const HEIGHT: f32 = 58.0;

#[derive(Default)]
pub struct Overlays {
    editing: Option<usize>,
}

impl Overlays {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        area: Rect,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
    ) {
        let width = ((area.width() - 8.0 * (OVERLAYS - 1) as f32) / OVERLAYS as f32).min(300.0);
        for n in 0..OVERLAYS {
            let x = area.min.x + n as f32 * (width + 8.0);
            let card = Rect::from_min_size(egui::pos2(x, area.min.y), vec2(width, area.height()));
            ui.painter().rect_filled(card, theme::RADIUS, theme::PANEL);
            let builder = egui::UiBuilder::new()
                .max_rect(card.shrink(8.0))
                .id_salt(("overlay", n))
                .layout(egui::Layout::left_to_right(egui::Align::Center));
            ui.scope_builder(builder, |ui| self.card(ui, n, engine, session, snap));
        }
        self.editor(ui.ctx(), engine, session);
    }

    fn card(&mut self, ui: &mut egui::Ui, n: usize, engine: &Engine, session: &mut Session, snap: &Snapshot) {
        ui.spacing_mut().item_spacing.x = 6.0;
        let on = snap.mixes[session.active].overlays[n];
        let mut config = session.setup().overlays[n];
        let button = egui::Button::new(RichText::new((n + 1).to_string()).strong().size(16.0))
            .fill(if on { theme::LIVE } else { theme::CARD })
            .min_size(vec2(38.0, 38.0));
        let r = ui.add_enabled(config.source.is_some(), button).on_hover_text(format!(
            "{} (F{})",
            t("Afficher ou retirer l'incrustation", "Show or hide the overlay"),
            n + 1
        ));
        if r.on_disabled_hover_text(t("Choisis d'abord une entrée", "Pick an input first")).clicked() {
            session.mix(engine, Mix::Overlay(n, !on));
        }
        let name =
            config.source.map_or(t("Incrustation…", "Overlay…").to_string(), |id| session.name(Some(id)));
        egui::ComboBox::from_id_salt(("overlay source", n))
            .width((ui.available_width() - 30.0).max(40.0))
            .truncate()
            .selected_text(name)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut config.source, None, t("Aucune", "None"));
                for item in &session.items {
                    ui.selectable_value(&mut config.source, Some(item.id), &item.name);
                }
            });
        let label = t("Régler l'incrustation", "Adjust the overlay");
        if icons::button(ui, Icon::Tune, theme::MUTED, label).clicked() {
            self.editing = if self.editing == Some(n) { None } else { Some(n) };
        }
        session.set_overlay(engine, session.active, n, config);
    }

    fn editor(&mut self, ctx: &egui::Context, engine: &Engine, session: &mut Session) {
        let Some(n) = self.editing else { return };
        let mut open = true;
        let mut config = session.setup().overlays[n];
        egui::Window::new(format!("{} {}", t("Incrustation", "Overlay"), n + 1))
            .id(egui::Id::unique("overlay editor"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos([120.0, 90.0])
            .show(ctx, |ui| {
                ui.set_width(300.0);
                placement_editor(ui, &mut config.placement);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(t("Fondu d'apparition", "Fade"));
                    ui.add(egui::DragValue::new(&mut config.fade_ms).range(0..=5000).speed(10).suffix(" ms"));
                });
            });
        session.set_overlay(engine, session.active, n, config);
        if !open {
            self.editing = None;
        }
    }
}
