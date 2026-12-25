//! Toutes les couleurs et mesures de l'interface. La phase « thème » n'aura
//! que ce fichier à retravailler.
use eframe::egui::{self, Color32, CornerRadius, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x18);
pub const PANEL: Color32 = Color32::from_rgb(0x1a, 0x1d, 0x23);
pub const CARD: Color32 = Color32::from_rgb(0x24, 0x28, 0x30);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x2e, 0x33, 0x3d);
pub const TEXT: Color32 = Color32::from_rgb(0xe4, 0xe7, 0xec);
pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0xa2, 0xb1);
/// Rouge = à l'antenne, et rien d'autre.
pub const LIVE: Color32 = Color32::from_rgb(0xe5, 0x38, 0x3b);
/// Vert = en aperçu, prêt à partir.
pub const PREVIEW: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);
pub const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x9a, 0xff);
pub const WARN: Color32 = Color32::from_rgb(0xf5, 0xb0, 0x41);

pub const RADIUS: u8 = 6;
pub const TILE_W: f32 = 192.0;
pub const TILE_FOOT: f32 = 26.0;
pub const TRANSPORT: f32 = 26.0;

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT.gamma_multiply(0.5);
        let r = CornerRadius::same(RADIUS);
        for (w, fill) in [
            (&mut v.widgets.inactive, CARD),
            (&mut v.widgets.hovered, CARD_HOVER),
            (&mut v.widgets.active, CARD_HOVER),
            (&mut v.widgets.open, CARD_HOVER),
        ] {
            w.weak_bg_fill = fill;
            w.bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.corner_radius = r;
        }
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
    });
}
