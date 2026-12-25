//! Aperçu à gauche, programme à droite, commandes de passage au milieu.
use crate::i18n::t;
use crate::session::Session;
use crate::textures::Textures;
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use rl_engine::{Command, Engine, InputId, Snapshot};

const COLUMN: f32 = 132.0;
const TITLE: f32 = 24.0;

#[derive(Default)]
pub struct Mixer {
    bar: f32,
    /// La barre est arrivée au bout : on attend qu'elle soit relâchée.
    finished: bool,
}

impl Mixer {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        textures: &mut Textures,
    ) {
        let area = ui.available_rect_before_wrap();
        let side = ((area.width() - COLUMN) / 2.0).max(80.0);
        let left = Rect::from_min_size(area.min, vec2(side, area.height()));
        let right = Rect::from_min_size(pos2(area.max.x - side, area.min.y), left.size());
        let name = |id: Option<InputId>| {
            let item = session.items.iter().find(|i| Some(i.id) == id);
            item.map_or_else(|| t("Noir", "Black").to_string(), |i| i.name.clone())
        };
        let preview = (t("APERÇU", "PREVIEW"), name(snap.preview), theme::PREVIEW);
        let program = (t("PROGRAMME", "PROGRAM"), name(snap.program), theme::LIVE);
        let aspect = snap.format.aspect();
        let top = monitor(ui, textures, left, aspect, preview, &snap.preview_target.view);
        monitor(ui, textures, right, aspect, program, &snap.program_target.view);

        let column = Rect::from_min_max(
            pos2(left.max.x + 12.0, top.min.y),
            pos2(right.min.x - 12.0, area.max.y.min(top.min.y + 420.0)),
        );
        let layout = egui::Layout::top_down_justified(egui::Align::Center);
        ui.scope_builder(egui::UiBuilder::new().max_rect(column).layout(layout), |ui| {
            self.controls(ui, engine, session, snap);
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui, engine: &Engine, session: &mut Session, snap: &Snapshot) {
        ui.spacing_mut().item_spacing.y = 8.0;
        let full = vec2(ui.available_width(), 34.0);
        let big = |text: &str| egui::Button::new(RichText::new(text).strong()).min_size(full);
        let hint = t("Barre d'espace", "Space bar");
        if ui.add(big(t("COUPE", "CUT"))).on_hover_text(hint).clicked() {
            engine.send(Command::Cut);
        }
        let running = snap.transition.is_some();
        let auto = big(t("FONDU", "FADE")).fill(if running { theme::LIVE } else { theme::CARD });
        if ui.add(auto).on_hover_text(t("Entrée", "Enter")).clicked() {
            engine.send(Command::Auto);
        }
        let mut config = session.transition;
        ui.add_sized(
            vec2(full.x, 22.0),
            egui::DragValue::new(&mut config.duration_ms).range(40..=10_000).speed(10).suffix(" ms"),
        )
        .on_hover_text(t("Durée de la transition", "Transition duration"));
        session.set_transition(engine, config);
        self.t_bar(ui, engine, snap);
        let (on, level) = snap.black;
        let fill = if on || level > 0.0 { theme::LIVE } else { theme::CARD };
        let black = big(t("FONDU NOIR", "TO BLACK")).fill(fill);
        if ui.add(black).on_hover_text(t("Tout éteindre ou rallumer", "Fade everything out or in")).clicked()
        {
            engine.send(Command::FadeToBlack(!on));
        }
    }

    fn t_bar(&mut self, ui: &mut egui::Ui, engine: &Engine, snap: &Snapshot) {
        let height = (ui.available_height() - 46.0).clamp(60.0, 170.0);
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
        r.widget_info(|| {
            egui::WidgetInfo::slider(true, self.bar as f64, t("Barre de transition", "Transition bar"))
        });
        let track = rect.shrink2(vec2(rect.width() / 2.0 - 3.0, 10.0));
        if r.dragged() && !self.finished {
            // De haut en bas, comme sur un pupitre.
            let y = r.interact_pointer_pos().map_or(track.top(), |p| p.y);
            let value = ((y - track.top()) / track.height()).clamp(0.0, 1.0);
            // Rien à faire passer : la barre ne bouge pas.
            if snap.preview != snap.program || snap.transition.is_some() {
                self.bar = value;
                self.finished = value >= 1.0;
                engine.send(Command::TBar(value));
            }
        } else if !r.dragged() {
            if self.bar > 0.0 && snap.transition.is_none() {
                self.bar = 0.0;
            }
            self.finished = false;
        }
        let shown = if self.finished { 1.0 } else { snap.transition.unwrap_or(0.0) };
        let p = ui.painter();
        p.rect_filled(track, 3, theme::CARD);
        let y = track.top() + track.height() * shown;
        p.rect_filled(Rect::from_min_max(track.min, pos2(track.max.x, y)), 3, theme::LIVE);
        let handle = Rect::from_center_size(pos2(rect.center().x, y), vec2(rect.width() * 0.6, 18.0));
        let fill = if r.hovered() || r.dragged() { theme::MUTED } else { theme::CARD_HOVER };
        p.rect_filled(handle, 4, fill);
        p.line_segment([handle.left_center(), handle.right_center()], Stroke::new(1.0, theme::BG));
    }
}

/// Un écran avec son titre ; rend le rectangle de l'image.
fn monitor(
    ui: &egui::Ui,
    textures: &mut Textures,
    area: Rect,
    aspect: f32,
    (title, name, color): (&str, String, Color32),
    view: &eframe::wgpu::TextureView,
) -> Rect {
    let room = Rect::from_min_max(area.min + vec2(0.0, TITLE), area.max);
    let size = vec2(room.width().min(room.height() * aspect), room.height().min(room.width() / aspect));
    let rect = Rect::from_min_size(pos2(room.center().x - size.x / 2.0, room.min.y), size);
    let p = ui.painter();
    textures.paint(p, rect, view);
    p.rect_stroke(rect, 0, Stroke::new(2.0, color), StrokeKind::Outside);
    let y = rect.min.y - TITLE / 2.0;
    let label = p.text(pos2(rect.min.x, y), Align2::LEFT_CENTER, title, FontId::proportional(13.0), color);
    let mut job = egui::text::LayoutJob::simple_singleline(name, FontId::proportional(13.0), theme::MUTED);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.max.x - label.max.x - 12.0).max(0.0));
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    p.galley(pos2(label.max.x + 10.0, y - galley.size().y / 2.0), galley, theme::MUTED);
    rect
}
