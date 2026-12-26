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
    Camera,
    Mic,
    Screen,
    Network,
    Web,
    Layers,
    List,
    Bars,
    Timer,
    Drop,
    /// Sortir un panneau dans sa propre fenêtre, ou l'y ranger.
    Detach,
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
    let at = |x: f32, y: f32| r.left_top() + vec2(x, y) * r.size();
    let line = Stroke::new(1.3, color);
    let inside = egui::StrokeKind::Inside;
    match icon {
        Icon::Camera => {
            p.rect_stroke(Rect::from_min_max(at(0.0, 0.22), at(0.68, 0.8)), 2, line, inside);
            p.add(Shape::convex_polygon(
                vec![at(0.74, 0.5), at(1.0, 0.25), at(1.0, 0.77)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Mic => {
            p.rect_filled(Rect::from_min_max(at(0.34, 0.0), at(0.66, 0.6)), 4, color);
            p.add(Shape::line(
                vec![at(0.15, 0.42), at(0.2, 0.7), at(0.5, 0.82), at(0.8, 0.7), at(0.85, 0.42)],
                line,
            ));
            p.line_segment([at(0.5, 0.82), at(0.5, 1.0)], line);
        }
        Icon::Screen => {
            p.rect_stroke(Rect::from_min_max(at(0.0, 0.08), at(1.0, 0.74)), 2, line, inside);
            p.line_segment([at(0.3, 0.95), at(0.7, 0.95)], line);
        }
        Icon::Network => {
            for radius in [0.18, 0.4] {
                for side in [-1.0f32, 1.0] {
                    let arc = (-3..=3).map(|n| {
                        let a = n as f32 * 0.25;
                        at(0.5 + side * radius * a.cos() * 1.2, 0.5 + radius * a.sin() * 1.2)
                    });
                    p.add(Shape::line(arc.collect(), line));
                }
            }
            p.circle_filled(r.center(), r.width() * 0.1, color);
        }
        Icon::Web => {
            p.circle_stroke(r.center(), r.width() * 0.46, line);
            p.line_segment([at(0.04, 0.5), at(0.96, 0.5)], line);
            p.add(Shape::ellipse_stroke(r.center(), vec2(0.2, 0.46) * r.size(), line));
        }
        Icon::Layers => {
            for y in [0.0, 0.24, 0.48] {
                let points = vec![at(0.5, y), at(1.0, y + 0.25), at(0.5, y + 0.5), at(0.0, y + 0.25)];
                if y == 0.0 {
                    p.add(Shape::convex_polygon(points, color, Stroke::NONE));
                } else {
                    p.add(Shape::line(vec![at(1.0, y + 0.25), at(0.5, y + 0.5), at(0.0, y + 0.25)], line));
                }
            }
        }
        Icon::List => {
            for y in [0.15, 0.5, 0.85] {
                p.circle_filled(at(0.08, y), 1.4, color);
                p.line_segment([at(0.28, y), at(1.0, y)], line);
            }
        }
        Icon::Timer => {
            let (c, radius) = (at(0.5, 0.56), r.width() * 0.42);
            p.circle_stroke(c, radius, line);
            p.line_segment([at(0.38, 0.0), at(0.62, 0.0)], line);
            p.line_segment([c, c + vec2(0.0, -radius * 0.6)], line);
            p.line_segment([c, c + vec2(radius * 0.45, 0.0)], line);
        }
        Icon::Bars => {
            for (n, shade) in [1.0, 0.75, 0.5, 0.3].into_iter().enumerate() {
                let x = n as f32 * 0.25;
                let bar = Rect::from_min_max(at(x, 0.08), at(x + 0.25, 0.92));
                p.rect_filled(bar, 0, color.gamma_multiply(shade));
            }
        }
        Icon::Drop => {
            p.circle_filled(at(0.5, 0.64), r.width() * 0.32, color);
            p.add(Shape::convex_polygon(
                vec![at(0.5, 0.0), at(0.8, 0.54), at(0.2, 0.54)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Detach => {
            let corner = vec![at(0.45, 0.1), at(0.05, 0.1), at(0.05, 0.95), at(0.9, 0.95), at(0.9, 0.55)];
            p.add(Shape::line(corner, line));
            p.line_segment([at(0.42, 0.58), at(0.98, 0.02)], line);
            p.add(Shape::line(vec![at(0.65, 0.02), at(0.98, 0.02), at(0.98, 0.35)], line));
        }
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
