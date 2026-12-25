//! Icônes dessinées : aucune dépendance à une police.
use crate::theme;
use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Loop,
    Previous,
    Next,
    Image,
    Sound,
    Cross,
    Up,
    Down,
    Shown,
    Hidden,
    Tune,
}

pub fn button(ui: &mut egui::Ui, icon: Icon, color: Color32, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 4, theme::CARD_HOVER);
    }
    draw(ui.painter(), rect.shrink(5.0), icon, color);
    response.on_hover_text(label)
}

pub fn draw(p: &egui::Painter, r: Rect, icon: Icon, color: Color32) {
    match icon {
        Icon::Play => {
            let points = vec![r.left_top(), pos2(r.right(), r.center().y), r.left_bottom()];
            p.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
        Icon::Previous | Icon::Next => {
            let next = matches!(icon, Icon::Next);
            let (from, to) = if next { (r.left(), r.right() - 2.0) } else { (r.right(), r.left() + 2.0) };
            let points = vec![pos2(from, r.top()), pos2(to, r.center().y), pos2(from, r.bottom())];
            p.add(Shape::convex_polygon(points, color, Stroke::NONE));
            let x = if next { r.right() - 2.0 } else { r.left() };
            p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(2.0, r.height())), 0, color);
        }
        Icon::Pause => {
            for x in [r.left() + 0.5, r.right() - 3.5] {
                p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(3.0, r.height())), 0, color);
            }
        }
        Icon::Image => {
            let s = Stroke::new(1.3, color);
            p.rect_stroke(r, 2, s, egui::StrokeKind::Inside);
            p.circle_filled(r.left_top() + vec2(0.3, 0.32) * r.size(), r.width() * 0.09, color);
            let at = |x: f32, y: f32| r.left_top() + vec2(x, y) * r.size();
            p.add(Shape::line(
                vec![at(0.1, 0.85), at(0.42, 0.48), at(0.6, 0.68), at(0.72, 0.55), at(0.9, 0.8)],
                s,
            ));
        }
        Icon::Sound => {
            // Petite forme d'onde.
            for (i, h) in [0.3, 0.7, 1.0, 0.5, 0.8, 0.35].into_iter().enumerate() {
                let x = r.left() + r.width() * (i as f32 + 0.5) / 6.0;
                let half = r.height() * h / 2.0;
                let y = r.center().y;
                p.line_segment([pos2(x, y - half), pos2(x, y + half)], Stroke::new(r.width() / 10.0, color));
            }
        }
        Icon::Cross => {
            let s = Stroke::new(1.5, color);
            p.line_segment([r.left_top(), r.right_bottom()], s);
            p.line_segment([r.right_top(), r.left_bottom()], s);
        }
        Icon::Up | Icon::Down => {
            let d = if matches!(icon, Icon::Up) { -1.0 } else { 1.0 };
            let (c, w) = (r.center(), r.width() / 2.0);
            let points = vec![c + vec2(-w, -d * 2.5), c + vec2(0.0, d * 2.5), c + vec2(w, -d * 2.5)];
            p.add(Shape::line(points, Stroke::new(1.6, color)));
        }
        Icon::Shown => {
            p.circle_filled(r.center(), 3.5, color);
            p.circle_stroke(r.center(), 5.0, Stroke::new(1.0, color));
        }
        Icon::Hidden => {
            p.circle_stroke(r.center(), 5.0, Stroke::new(1.0, color));
        }
        Icon::Tune => {
            for (i, knob) in [0.3, 0.7, 0.45].into_iter().enumerate() {
                let y = r.top() + r.height() * (i as f32 + 0.5) / 3.0;
                p.line_segment([pos2(r.left(), y), pos2(r.right(), y)], Stroke::new(1.2, color));
                p.circle_filled(pos2(r.left() + r.width() * knob, y), 1.9, color);
            }
        }
        Icon::Loop => {
            // Cercle ouvert terminé par une flèche.
            let (c, radius) = (r.center(), r.width() / 2.0);
            let at = |a: f32| c + radius * vec2(a.cos(), a.sin());
            let end = 1.6 * std::f32::consts::PI;
            let arc: Vec<Pos2> = (0..=16).map(|i| at(end * i as f32 / 16.0)).collect();
            p.add(Shape::line(arc, Stroke::new(1.6, color)));
            let tip = at(end);
            let head = vec![tip + vec2(4.0, 1.0), tip + vec2(-1.0, -3.2), tip + vec2(-1.0, 3.6)];
            p.add(Shape::convex_polygon(head, color, Stroke::NONE));
        }
    }
}
