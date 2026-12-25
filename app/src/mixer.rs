//! Aperçu à gauche, programme à droite, commandes de passage au milieu.
use crate::i18n::t;
use crate::overlays::{self, Overlays};
use crate::session::Session;
use crate::textures::Textures;
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use rl_engine::{Command, Direction, Engine, MediaKind, Snapshot, TransitionConfig, TransitionKind};

const COLUMN: f32 = 132.0;
const TITLE: f32 = 24.0;

#[derive(Default)]
pub struct Mixer {
    bar: f32,
    /// La barre est arrivée au bout : on attend qu'elle soit relâchée.
    finished: bool,
    overlays: Overlays,
}

impl Mixer {
    /// Rend le rectangle de l'aperçu à l'écran.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        textures: &mut Textures,
    ) -> Rect {
        let mut area = ui.available_rect_before_wrap();
        let strip = Rect::from_min_max(pos2(area.min.x, area.max.y - overlays::HEIGHT), area.max);
        area.max.y = strip.min.y - 10.0;
        self.overlays.show(ui, strip, engine, session, snap);
        let side = ((area.width() - COLUMN) / 2.0).max(80.0);
        let left = Rect::from_min_size(area.min, vec2(side, area.height()));
        let right = Rect::from_min_size(pos2(area.max.x - side, area.min.y), left.size());
        let preview = (t("APERÇU", "PREVIEW"), session.name(snap.preview), theme::PREVIEW);
        let program = (t("PROGRAMME", "PROGRAM"), session.name(snap.program), theme::LIVE);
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
        top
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
        let auto = big(&kind_name(session.transition.kind).to_uppercase()).fill(if running {
            theme::LIVE
        } else {
            theme::CARD
        });
        if ui.add(auto).on_hover_text(t("Entrée", "Enter")).clicked() {
            engine.send(Command::Auto);
        }
        let mut config = session.transition;
        transition_options(ui, session, snap, &mut config);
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
        // `drag_stopped` compris : la dernière position compte, même si le geste
        // s'est terminé entre deux images.
        if (r.dragged() || r.drag_stopped()) && !self.finished {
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
        let shown = if r.dragged() { self.bar } else { snap.transition.unwrap_or(0.0) };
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

const KINDS: [TransitionKind; 5] = [
    TransitionKind::Fade,
    TransitionKind::Wipe,
    TransitionKind::Push,
    TransitionKind::Zoom,
    TransitionKind::Stinger,
];

fn kind_name(kind: TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Fade => t("Fondu", "Fade"),
        TransitionKind::Wipe => t("Volet", "Wipe"),
        TransitionKind::Push => t("Poussée", "Push"),
        TransitionKind::Zoom => "Zoom",
        TransitionKind::Stinger => "Stinger",
    }
}

/// Choix de la transition ; n'affiche que ce qui sert à celle choisie.
fn transition_options(ui: &mut egui::Ui, session: &Session, snap: &Snapshot, config: &mut TransitionConfig) {
    let width = ui.available_width();
    egui::ComboBox::from_id_salt("transition").width(width).selected_text(kind_name(config.kind)).show_ui(
        ui,
        |ui| {
            for k in KINDS {
                ui.selectable_value(&mut config.kind, k, kind_name(k));
            }
        },
    );
    if matches!(config.kind, TransitionKind::Wipe | TransitionKind::Push) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let size = vec2((width - 12.0) / 4.0, 22.0);
            for (d, label) in [
                (Direction::Left, t("Vers la gauche", "To the left")),
                (Direction::Right, t("Vers la droite", "To the right")),
                (Direction::Up, t("Vers le haut", "Upwards")),
                (Direction::Down, t("Vers le bas", "Downwards")),
            ] {
                if arrow(ui, size, d, config.direction == d, label) {
                    config.direction = d;
                }
            }
        });
    }
    let time = |value| egui::DragValue::new(value).range(0..=10_000).speed(10).suffix(" ms");
    if config.kind != TransitionKind::Stinger {
        ui.add_sized(vec2(width, 22.0), time(&mut config.duration_ms).range(40..=10_000))
            .on_hover_text(t("Durée de la transition", "Transition duration"));
        return;
    }
    let videos = session.items.iter().filter(|i| {
        let media = snap.inputs.iter().find(|s| s.id == i.id).and_then(|s| s.media.as_ref());
        media.and_then(|m| m.info.as_ref()).is_some_and(|i| i.kind == MediaKind::Video)
    });
    let chosen = session.items.iter().find(|i| Some(i.id) == config.stinger);
    egui::ComboBox::from_id_salt("stinger")
        .width(width)
        .truncate()
        .selected_text(chosen.map_or(t("Vidéo…", "Video…"), |i| i.name.as_str()))
        .show_ui(ui, |ui| {
            let mut any = false;
            for v in videos {
                any = true;
                ui.selectable_value(&mut config.stinger, Some(v.id), &v.name);
            }
            if !any {
                ui.label(t("Ajoute d'abord une vidéo avec alpha", "Add a video with alpha first"));
            }
        });
    ui.add_sized(vec2(width, 22.0), time(&mut config.stinger_cut_ms).prefix(t("Coupe ", "Cut ")))
        .on_hover_text(t(
            "Moment où l'image change sous la vidéo : quand elle recouvre tout l'écran",
            "When the picture changes under the video: once it covers the whole screen",
        ));
}

fn arrow(ui: &mut egui::Ui, size: egui::Vec2, d: Direction, on: bool, label: &str) -> bool {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    let fill = if r.hovered() { theme::CARD_HOVER } else { theme::CARD };
    ui.painter().rect_filled(rect, 4, fill);
    let v = match d {
        Direction::Left => vec2(-1.0, 0.0),
        Direction::Right => vec2(1.0, 0.0),
        Direction::Up => vec2(0.0, -1.0),
        Direction::Down => vec2(0.0, 1.0),
    } * 5.0;
    let (c, side) = (rect.center(), v.rot90());
    let color = if on { theme::ACCENT } else { theme::MUTED };
    let points = vec![c + v, c - v * 0.6 + side, c - v * 0.6 - side];
    ui.painter().add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
    r.on_hover_text(label).clicked()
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
