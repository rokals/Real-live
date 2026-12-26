//! Toutes les images d'un coup d'œil, dans une fenêtre à part que l'on peut
//! passer en plein écran sur un second moniteur.
use crate::i18n::t;
use crate::session::Session;
use crate::textures::Textures;
use crate::theme;
use eframe::egui::{
    self, Align2, Color32, FontId, Key, Rect, Sense, Stroke, StrokeKind, ViewportBuilder, ViewportCommand,
    ViewportId, pos2, vec2,
};
use rl_engine::{InputId, Snapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arrangement {
    /// Aperçu et programme en grand, huit vignettes dessous.
    #[default]
    TwoAndEight,
    /// Programme en très grand, sept vignettes autour.
    OneAndSeven,
    Grid3,
    Grid4,
}

impl Arrangement {
    const ALL: [Self; 4] = [Self::TwoAndEight, Self::OneAndSeven, Self::Grid3, Self::Grid4];

    fn label(self) -> &'static str {
        match self {
            Self::TwoAndEight => "2 + 8",
            Self::OneAndSeven => "1 + 7",
            Self::Grid3 => "3 × 3",
            Self::Grid4 => "4 × 4",
        }
    }

    /// Cases en fraction d'un écran 16/9 ; chacune garde elle-même ce rapport.
    fn cells(self) -> Vec<Rect> {
        let grid = |n: usize| {
            let s = 1.0 / n as f32;
            (0..n * n).map(move |i| cell((i % n) as f32 * s, (i / n) as f32 * s, s)).collect::<Vec<_>>()
        };
        let q = 0.25;
        match self {
            Self::Grid3 => grid(3),
            Self::Grid4 => grid(4),
            Self::TwoAndEight => {
                let small = (0..8).map(|i| cell((i % 4) as f32 * q, 0.5 + (i / 4) as f32 * q, q));
                [cell(0.0, 0.0, 0.5), cell(0.5, 0.0, 0.5)].into_iter().chain(small).collect()
            }
            Self::OneAndSeven => {
                let right = (0..4).map(|i| cell(0.75, i as f32 * q, q));
                let below = (0..3).map(|i| cell(i as f32 * q, 0.75, q));
                [cell(0.0, 0.0, 0.75)].into_iter().chain(right).chain(below).collect()
            }
        }
    }

    fn defaults(self) -> Vec<Content> {
        let mut cells = vec![Content::Auto; self.cells().len()];
        cells[0] = if self == Self::OneAndSeven { Content::Program } else { Content::Preview };
        cells[1] = if self == Self::OneAndSeven { Content::Preview } else { Content::Program };
        cells
    }
}

fn cell(x: f32, y: f32, size: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(size, size))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Content {
    /// Les entrées dans l'ordre, sans rien avoir à choisir.
    Auto,
    Preview,
    Program,
    Preview2,
    Program2,
    Input(InputId),
    Empty,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Multiview {
    arrangement: Arrangement,
    cells: Vec<Content>,
}

impl Default for Multiview {
    fn default() -> Self {
        let arrangement = Arrangement::default();
        Self { arrangement, cells: arrangement.defaults() }
    }
}

impl Multiview {
    /// Contenu réel de chaque case, les « auto » étant distribuées dans l'ordre.
    fn resolve(&self, ids: &[InputId]) -> Vec<Content> {
        let mut next = ids.iter();
        let mut cells = self.cells.clone();
        cells.resize(self.arrangement.cells().len(), Content::Auto);
        for c in &mut cells {
            match c {
                Content::Auto => *c = next.next().map_or(Content::Empty, |id| Content::Input(*id)),
                Content::Input(id) if !ids.contains(id) => *c = Content::Empty,
                _ => {}
            }
        }
        cells
    }

    pub fn forget(&mut self, id: InputId) {
        for c in &mut self.cells {
            if *c == Content::Input(id) {
                *c = Content::Auto;
            }
        }
    }
}

/// Affiche la fenêtre ; faux quand l'utilisateur la ferme.
pub fn window(ctx: &egui::Context, session: &mut Session, snap: &Snapshot, textures: &mut Textures) -> bool {
    let builder = ViewportBuilder::default()
        .with_title("Real-Live · Multiview")
        .with_app_id(crate::APP_ID)
        .with_inner_size([960.0, 540.0])
        .with_min_inner_size([320.0, 180.0]);
    ctx.show_viewport_immediate(ViewportId::from_hash_of("multiview"), builder, |ui, _| {
        let frame = egui::Frame::new().fill(Color32::BLACK);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            show(ui, session, snap, textures);
        });
        let ctx = ui.ctx();
        let (close, toggle, leave) = ctx
            .input(|i| (i.viewport().close_requested(), i.key_pressed(Key::F11), i.key_pressed(Key::Escape)));
        let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if toggle || leave && full {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        !close
    })
}

fn show(ui: &mut egui::Ui, session: &mut Session, snap: &Snapshot, textures: &mut Textures) {
    let area = ui.available_rect_before_wrap();
    let size =
        vec2(area.width().min(area.height() * 16.0 / 9.0), area.height().min(area.width() * 9.0 / 16.0));
    let screen = Rect::from_center_size(area.center(), size);
    let ids: Vec<_> = session.items.iter().map(|i| i.id).collect();
    let contents = session.multiview.resolve(&ids);
    let cells = session.multiview.arrangement.cells();
    for (n, (place, content)) in cells.into_iter().zip(contents).enumerate() {
        let at = |p: egui::Pos2| screen.min + p.to_vec2() * screen.size();
        let rect = Rect::from_min_max(at(place.min), at(place.max)).shrink(2.0);
        paint(ui, rect, session, snap, textures, content);
        let r = ui.interact(rect, ui.scope_id().with(n), Sense::click());
        if r.double_clicked() {
            let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        r.context_menu(|ui| menu(ui, session, n));
    }
}

fn paint(
    ui: &egui::Ui,
    rect: Rect,
    session: &Session,
    snap: &Snapshot,
    textures: &mut Textures,
    content: Content,
) {
    let p = ui.painter();
    let (name, color) = match content {
        Content::Empty | Content::Auto => {
            p.rect_stroke(rect, 0, Stroke::new(1.0, theme::CARD), StrokeKind::Inside);
            return;
        }
        Content::Preview | Content::Preview2 => {
            let n = (content == Content::Preview2) as usize;
            textures.paint(p, rect, &snap.mixes[n].preview_target.view);
            (mix_name(t("APERÇU", "PREVIEW"), n, snap), Some(theme::PREVIEW))
        }
        Content::Program | Content::Program2 => {
            let n = (content == Content::Program2) as usize;
            textures.paint(p, rect, &snap.mixes[n].program_target.view);
            (mix_name(t("PROGRAMME", "PROGRAM"), n, snap), Some(theme::LIVE))
        }
        Content::Input(id) => {
            let Some(input) = snap.inputs.iter().find(|i| i.id == id) else { return };
            textures.paint(p, rect, &input.thumbnail);
            let color = if input.on_air {
                Some(theme::LIVE)
            } else {
                (snap.mixes[session.active].preview == Some(id)).then_some(theme::PREVIEW)
            };
            let number = session.items.iter().position(|i| i.id == id).map_or(0, |n| n + 1);
            (format!("{number}  {}", session.name(Some(id))), color)
        }
    };
    if let Some(c) = color {
        p.rect_stroke(rect, 0, Stroke::new((rect.height() / 60.0).clamp(2.0, 6.0), c), StrokeKind::Inside);
    }
    let font = FontId::proportional((rect.height() / 14.0).clamp(10.0, 28.0));
    let mut job = egui::text::LayoutJob::simple_singleline(name, font, theme::TEXT);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() * 0.85);
    let text = ui.fonts_mut(|f| f.layout_job(job));
    let label = Align2::CENTER_BOTTOM
        .anchor_size(rect.center_bottom() - vec2(0.0, rect.height() * 0.04), text.size() + vec2(12.0, 4.0));
    p.rect_filled(label, 3, Color32::from_black_alpha(170));
    p.galley(label.min + vec2(6.0, 2.0), text, theme::TEXT);
}

/// Le numéro n'apparaît que si les deux réals tournent.
pub fn mix_name(name: &str, n: usize, snap: &Snapshot) -> String {
    if snap.mixes[1].enabled { format!("{name} {}", n + 1) } else { name.to_string() }
}

fn menu(ui: &mut egui::Ui, session: &mut Session, n: usize) {
    ui.menu_button(t("Contenu de cette case", "Content of this cell"), |ui| {
        let mut choices = vec![
            (Content::Auto, t("Automatique", "Automatic").to_string()),
            (Content::Preview, t("Aperçu", "Preview").to_string()),
            (Content::Program, t("Programme", "Program").to_string()),
            (Content::Preview2, t("Aperçu 2", "Preview 2").to_string()),
            (Content::Program2, t("Programme 2", "Program 2").to_string()),
            (Content::Empty, t("Vide", "Empty").to_string()),
        ];
        choices.extend(session.items.iter().map(|i| (Content::Input(i.id), i.name.clone())));
        let cells = &mut session.multiview.cells;
        cells.resize(cells.len().max(n + 1), Content::Auto);
        for (value, label) in choices {
            if ui.selectable_label(cells[n] == value, label).clicked() {
                cells[n] = value;
            }
        }
    });
    ui.menu_button(t("Disposition", "Layout"), |ui| {
        for a in Arrangement::ALL {
            if ui.selectable_label(session.multiview.arrangement == a, a.label()).clicked() {
                session.multiview = Multiview { arrangement: a, cells: a.defaults() };
            }
        }
    });
    ui.label(
        egui::RichText::new(t("Double-clic ou F11 : plein écran", "Double-click or F11: full screen")).weak(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_tile_the_screen_without_overlap() {
        for a in Arrangement::ALL {
            let cells = a.cells();
            let area: f32 = cells.iter().map(|c| c.area()).sum();
            assert!((area - 1.0).abs() < 1e-4, "{a:?} {area}");
            for (i, c) in cells.iter().enumerate() {
                for d in &cells[i + 1..] {
                    assert!(!c.shrink(1e-4).intersects(d.shrink(1e-4)), "{a:?}");
                }
            }
            assert_eq!(a.defaults().len(), cells.len());
        }
    }

    #[test]
    fn automatic_cells_follow_the_inputs() {
        let ids = [InputId(4), InputId(9)];
        let mut m = Multiview::default();
        assert_eq!(m.resolve(&ids)[2..5], [Content::Input(ids[0]), Content::Input(ids[1]), Content::Empty]);
        m.cells[3] = Content::Input(InputId(99));
        assert_eq!(m.resolve(&ids)[2..5], [Content::Input(ids[0]), Content::Empty, Content::Input(ids[1])]);
    }
}
