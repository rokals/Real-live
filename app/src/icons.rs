//! Icônes dessinées : aucune dépendance à une police.
use crate::theme;
use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Loop,
}

pub fn button(ui: &mut egui::Ui, icon: Icon, color: Color32, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 4, theme::CARD_HOVER);
    }
    draw(ui.painter(), rect.shrink(5.0), icon, color);
    response.on_hover_text(label)
}

fn draw(p: &egui::Painter, r: Rect, icon: Icon, color: Color32) {
    match icon {
        Icon::Play => {
            let points = vec![r.left_top(), pos2(r.right(), r.center().y), r.left_bottom()];
            p.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
        Icon::Pause => {
            for x in [r.left() + 0.5, r.right() - 3.5] {
                p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(3.0, r.height())), 0, color);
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
