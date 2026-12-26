//! Aperçu et programmes, avec les commandes de passage au milieu.
use crate::i18n::t;
use crate::multiview::mix_name;
use crate::overlays::{self, Overlays};
use crate::session::{Session, View};
use crate::textures::Textures;
use crate::theme;
use eframe::egui::{self, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, StrokeKind, pos2, vec2};
use rl_engine::{Direction, Engine, MediaKind, Mix, MixInfo, Snapshot, TransitionConfig, TransitionKind};

const COLUMN: f32 = 132.0;
const TITLE: f32 = 24.0;

#[derive(Default)]
pub struct Mixer {
    bar: f32,
    /// La barre est arrivée au bout : on attend qu'elle soit relâchée.
    finished: bool,
    /// Réal à laquelle appartient la position de la barre.
    owner: usize,
    overlays: Overlays,
}

impl Mixer {
    /// Rend le rectangle de l'aperçu à l'écran, s'il y est.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        view: View,
        textures: &mut Textures,
    ) -> Option<Rect> {
        let mut area = ui.available_rect_before_wrap();
        let strip = Rect::from_min_max(pos2(area.min.x, area.max.y - overlays::HEIGHT), area.max);
        area.max.y = strip.min.y - 10.0;
        self.overlays.show(ui, strip, engine, session, snap);
        let aspect = snap.format.aspect();
        let (left, right) = split(area, view, aspect);
        let mut preview = None;
        let mut top = area.min.y + TITLE;
        if view == View::Programs {
            top = self.program(ui, textures, left[0], 0, engine, session, snap).min.y;
        } else {
            let n = session.active;
            let title = mix_name(t("APERÇU", "PREVIEW"), n, snap);
            let mix = &snap.mixes[n];
            let label = (title.as_str(), session.name(mix.preview), theme::PREVIEW);
            let rect = monitor(ui, textures, left[0], aspect, label, &mix.preview_target.view);
            top = top.max(rect.min.y);
            preview = Some(rect);
        }
        for (n, area) in right.iter().enumerate() {
            let n = if view == View::Programs { 1 } else { n };
            self.program(ui, textures, *area, n, engine, session, snap);
        }
        let column = Rect::from_min_max(
            pos2(left[0].max.x + 12.0, top),
            pos2(right[0].min.x - 12.0, area.max.y.min(top + 460.0)),
        );
        let layout = egui::Layout::top_down_justified(egui::Align::Center);
        ui.scope_builder(egui::UiBuilder::new().max_rect(column).layout(layout), |ui| {
            self.controls(ui, engine, session, snap, view);
        });
        preview
    }

    /// Un programme ; en double réal, un clic dessus en prend les commandes.
    #[allow(clippy::too_many_arguments)]
    fn program(
        &mut self,
        ui: &mut egui::Ui,
        textures: &mut Textures,
        area: Rect,
        n: usize,
        _engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
    ) -> Rect {
        let mix = &snap.mixes[n];
        let title = mix_name(t("PROGRAMME", "PROGRAM"), n, snap);
        let label = (title.as_str(), session.name(mix.program), theme::LIVE);
        let rect = monitor(ui, textures, area, snap.format.aspect(), label, &mix.program_target.view);
        if session.view == View::Single {
            return rect;
        }
        if session.active == n {
            let text = t("AUX COMMANDES", "IN CONTROL");
            let font = FontId::proportional(11.0);
            let size = ui.fonts_mut(|f| f.layout_no_wrap(text.into(), font.clone(), theme::TEXT)).size();
            let pill = Rect::from_min_size(rect.min + vec2(8.0, 8.0), size + vec2(12.0, 6.0));
            ui.painter().rect_filled(pill, 4, theme::ACCENT.gamma_multiply(0.9));
            ui.painter().text(pill.center(), Align2::CENTER_CENTER, text, font, theme::BG);
        }
        let hint = format!("{} {}", t("Prendre les commandes de la réal", "Take control of mix"), n + 1);
        let r = ui.interact(rect, ui.scope_id().with(("program", n)), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, session.active == n, &hint));
        if r.clicked() {
            session.active = n;
        }
        rect
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        view: View,
    ) {
        ui.spacing_mut().item_spacing.y = 8.0;
        if session.active != self.owner {
            (self.bar, self.finished, self.owner) = (0.0, false, session.active);
        }
        if view != View::Single {
            segments(
                ui,
                &mut session.active,
                &[(0, t("Réal 1", "Mix 1")), (1, t("Réal 2", "Mix 2"))],
                theme::ACCENT,
            );
        }
        if view == View::Programs {
            let choices = [(false, t("Coupe", "Cut")), (true, kind_name(session.setup().transition.kind))];
            ui.label(RichText::new(t("Au clic", "On click")).color(theme::MUTED).size(11.0));
            segments(ui, &mut session.take_fade, &choices, theme::ACCENT);
        }
        let mix = &snap.mixes[session.active];
        let full = vec2(ui.available_width(), 34.0);
        let big = |text: &str| egui::Button::new(RichText::new(text).strong()).min_size(full);
        let hint = t("Barre d'espace", "Space bar");
        if ui.add(big(t("COUPE", "CUT"))).on_hover_text(hint).clicked() {
            session.mix(engine, Mix::Cut);
        }
        let running = mix.transition.is_some();
        let auto = big(&kind_name(session.setup().transition.kind).to_uppercase()).fill(if running {
            theme::LIVE
        } else {
            theme::CARD
        });
        if ui.add(auto).on_hover_text(t("Entrée", "Enter")).clicked() {
            session.mix(engine, Mix::Auto);
        }
        let mut config = session.setup().transition;
        transition_options(ui, session, snap, &mut config);
        session.set_transition(engine, session.active, config);
        self.t_bar(ui, engine, session, mix);
        let (on, level) = mix.black;
        let fill = if on || level > 0.0 { theme::LIVE } else { theme::CARD };
        let black = big(t("FONDU NOIR", "TO BLACK")).fill(fill);
        if ui.add(black).on_hover_text(t("Tout éteindre ou rallumer", "Fade everything out or in")).clicked()
        {
            session.mix(engine, Mix::FadeToBlack(!on));
        }
    }

    fn t_bar(&mut self, ui: &mut egui::Ui, engine: &Engine, session: &Session, mix: &MixInfo) {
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
            if mix.preview != mix.program || mix.transition.is_some() {
                self.bar = value;
                self.finished = value >= 1.0;
                session.mix(engine, Mix::TBar(value));
            }
        } else if !r.dragged() {
            if self.bar > 0.0 && mix.transition.is_none() {
                self.bar = 0.0;
            }
            self.finished = false;
        }
        let shown = if r.dragged() { self.bar } else { mix.transition.unwrap_or(0.0) };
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

/// Place des écrans de part et d'autre de la colonne de commandes.
fn split(area: Rect, view: View, aspect: f32) -> ([Rect; 1], Vec<Rect>) {
    let full = |x: f32, w: f32| Rect::from_min_size(pos2(x, area.min.y), vec2(w, area.height()));
    if view != View::Full {
        let side = ((area.width() - COLUMN) / 2.0).max(80.0);
        return ([full(area.min.x, side)], vec![full(area.max.x - side, side)]);
    }
    // Les deux programmes l'un sur l'autre : l'aperçu garde le plus de place.
    let half = (area.height() - 8.0) / 2.0;
    let small = ((half - TITLE) * aspect).min((area.width() - COLUMN) * 0.5).max(80.0);
    let left = (area.width() - COLUMN - small).max(80.0).min((area.height() - TITLE) * aspect);
    // Le tout centré s'il reste de la largeur.
    let x = area.min.x + ((area.width() - COLUMN - small - left) / 2.0).max(0.0);
    let x2 = x + left + COLUMN;
    let height = small / aspect + TITLE;
    let stack = |n: f32| Rect::from_min_size(pos2(x2, area.min.y + n * (height + 8.0)), vec2(small, height));
    ([full(x, left)], vec![stack(0.0), stack(1.0)])
}

/// Choix exclusif entre deux boutons accolés.
fn segments<T: Copy + PartialEq>(ui: &mut egui::Ui, value: &mut T, choices: &[(T, &str); 2], color: Color32) {
    let width = (ui.available_width() - 2.0) / 2.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().button_padding.x = 2.0;
        for (v, label) in choices {
            let on = value == v;
            let text = RichText::new(*label).size(12.0).color(if on { theme::BG } else { theme::TEXT });
            let button = egui::Button::new(text).truncate().fill(if on { color } else { theme::CARD });
            if ui.add_sized(vec2(width, 24.0), button).clicked() {
                *value = *v;
            }
        }
    });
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
