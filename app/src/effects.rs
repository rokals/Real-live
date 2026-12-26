//! Réglages des traitements d'une tranche.
use crate::i18n::t;
use crate::theme;
use eframe::egui::{self, Color32, DragValue, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use rl_engine::audio::{Effects, MAX_DELAY_MS, Reduction};

const LOW: f32 = 20.0;
const HIGH: f32 = 20_000.0;
const RANGE: f32 = 18.0;

/// Fenêtre ouverte sur une tranche ; rend faux quand on la ferme.
pub fn window(ctx: &egui::Context, name: &str, e: &mut Effects, reduction: Reduction, master: bool) -> bool {
    let mut open = true;
    egui::Window::new(format!("{} · {name}", t("Traitements", "Effects")))
        .id(egui::Id::unique("effects"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| {
            ui.set_width(330.0);
            editor(ui, e, reduction, master);
        });
    open
}

/// Tous les traitements, dans une colonne d'au moins 300 points.
pub fn editor(ui: &mut Ui, e: &mut Effects, reduction: Reduction, master: bool) {
    ui.horizontal(|ui| {
        let hint = t("Point de départ pour un micro", "Starting point for a microphone");
        if !master && ui.button(t("Voix", "Voice")).on_hover_text(hint).clicked() {
            *e = e.voice();
        }
        if ui.button(t("Remettre à zéro", "Reset")).clicked() {
            *e = if master { rl_engine::Strip::master().effects } else { Effects::default() };
        }
    });
    equalizer(ui, e);
    ui.separator();
    gate(ui, e, reduction.gate);
    compressor(ui, e, reduction.compressor);
    ui.horizontal(|ui| {
        section(ui, &mut e.limiter.on, t("Limiteur", "Limiter"));
        ui.add_enabled(e.limiter.on, decibels(&mut e.limiter.ceiling_db, -24.0..=0.0))
            .on_hover_text(t("Plafond", "Ceiling"));
        bar(ui, reduction.limiter);
    });
    ui.horizontal(|ui| {
        label(ui, |ui| _ = ui.label(RichText::new(t("Retard", "Delay")).strong()));
        sound_delay(ui, e);
    });
}

pub fn sound_delay(ui: &mut Ui, e: &mut Effects) {
    let delay = DragValue::new(&mut e.delay_ms).range(0.0..=MAX_DELAY_MS).speed(1.0).suffix(" ms");
    ui.add(delay.max_decimals(0))
        .on_hover_text(t("Si le son arrive avant l'image", "If the sound comes before the picture"));
}

/// Première colonne, de largeur fixe.
fn label(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(112.0, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(112.0);
        add(ui);
    });
}

fn section(ui: &mut Ui, on: &mut bool, name: &str) {
    label(ui, |ui| _ = ui.checkbox(on, RichText::new(name).strong()));
}

fn decibels(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> DragValue<'_> {
    DragValue::new(value).range(range).speed(0.1).fixed_decimals(1).suffix(" dB")
}

fn milliseconds(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> DragValue<'_> {
    DragValue::new(value).range(range).speed(1.0).max_decimals(0).suffix(" ms")
}

fn hertz(value: &mut f32) -> DragValue<'_> {
    let speed = *value as f64 * 0.01;
    DragValue::new(value).range(LOW..=HIGH).speed(speed).max_decimals(0).suffix(" Hz")
}

/// Ce qui est retiré en ce moment, sur 20 dB.
fn bar(ui: &mut Ui, db: f32) {
    let right = egui::Layout::right_to_left(egui::Align::Center);
    let bar = |ui: &mut Ui| ui.allocate_exact_size(vec2(70.0, 8.0), Sense::hover());
    let (rect, r) = ui.with_layout(right, bar).inner;
    let p = ui.painter();
    p.rect_filled(rect, 2, theme::BG);
    let width = (db / 20.0).clamp(0.0, 1.0) * rect.width();
    p.rect_filled(Rect::from_min_size(rect.min, vec2(width, rect.height())), 2, theme::WARN);
    r.on_hover_text(format!("−{:.1} dB", db.max(0.0)));
}

/// Réglages décalés sous le nom de leur traitement.
fn details(ui: &mut Ui, on: bool, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_space(14.0);
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.add_enabled_ui(on, add);
    });
}

fn gate(ui: &mut Ui, e: &mut Effects, reduction: f32) {
    let g = &mut e.gate;
    ui.horizontal(|ui| {
        section(ui, &mut g.on, t("Porte", "Gate"));
        bar(ui, reduction);
    });
    details(ui, g.on, |ui| {
        ui.label(t("seuil", "threshold"));
        ui.add(decibels(&mut g.threshold_db, -80.0..=0.0));
        ui.label(t("fermeture", "release"));
        ui.add(milliseconds(&mut g.release_ms, 10.0..=2000.0));
    });
}

fn compressor(ui: &mut Ui, e: &mut Effects, reduction: f32) {
    let c = &mut e.compressor;
    ui.horizontal(|ui| {
        section(ui, &mut c.on, t("Compresseur", "Compressor"));
        bar(ui, reduction);
    });
    details(ui, c.on, |ui| {
        ui.label(t("seuil", "threshold"));
        ui.add(decibels(&mut c.threshold_db, -60.0..=0.0));
        ui.add(DragValue::new(&mut c.ratio).range(1.0..=20.0).speed(0.05).fixed_decimals(1).suffix(":1"));
        ui.label("gain");
        ui.add(decibels(&mut c.makeup_db, 0.0..=24.0));
    });
    details(ui, c.on, |ui| {
        ui.label(t("attaque", "attack"));
        ui.add(milliseconds(&mut c.attack_ms, 1.0..=200.0));
        ui.label(t("retour", "release"));
        ui.add(milliseconds(&mut c.release_ms, 10.0..=2000.0));
    });
}

fn equalizer(ui: &mut Ui, e: &mut Effects) {
    curve(ui, e);
    ui.horizontal(|ui| {
        section(ui, &mut e.low_cut, t("Coupe-bas", "Low cut"));
        ui.add_enabled(e.low_cut, hertz(&mut e.low_cut_hz).range(20.0..=400.0));
    });
    section(ui, &mut e.eq, t("Égaliseur", "Equalizer"));
    ui.add_enabled_ui(e.eq, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding.x = 5.0;
        ui.columns(4, |columns| {
            let names =
                [t("Grave", "Low"), t("Bas-méd.", "Low mid"), t("Haut-méd.", "High mid"), t("Aigu", "High")];
            for (n, (ui, band)) in columns.iter_mut().zip(&mut e.bands).enumerate() {
                ui.colored_label(COLORS[n], names[n]);
                ui.add(hertz(&mut band.hz));
                ui.add(decibels(&mut band.db, -RANGE..=RANGE));
                if n == 1 || n == 2 {
                    ui.add(
                        DragValue::new(&mut band.q)
                            .range(0.1..=12.0)
                            .speed(0.02)
                            .fixed_decimals(1)
                            .prefix("Q "),
                    )
                    .on_hover_text(t("Finesse de la bande", "Band width"));
                }
            }
        });
    });
}

const COLORS: [Color32; 4] = [
    Color32::from_rgb(120, 170, 255),
    Color32::from_rgb(120, 220, 200),
    Color32::from_rgb(230, 200, 110),
    Color32::from_rgb(230, 150, 200),
];

/// Courbe de réponse ; chaque bande s'y attrape à la souris.
fn curve(ui: &mut Ui, e: &mut Effects) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 150.0), Sense::hover());
    let span = (HIGH / LOW).ln();
    let x = |hz: f32| area.left() + (hz / LOW).ln() / span * area.width();
    let y = |db: f32| area.center().y - db / RANGE * area.height() / 2.0;
    // Les poignées d'abord : la courbe dessinée suit la souris sans une image de retard.
    let mut handles = Vec::new();
    for (n, band) in e.bands.iter_mut().enumerate() {
        let at = pos2(x(band.hz), y(band.db));
        let r = ui.interact(
            Rect::from_center_size(at, vec2(20.0, 20.0)),
            ui.scope_id().with(("band", n)),
            Sense::drag(),
        );
        if let Some(to) = r.interact_pointer_pos().filter(|_| r.dragged()) {
            e.eq = true;
            band.hz = (LOW * ((to.x - area.left()) / area.width() * span).exp()).clamp(LOW, HIGH);
            band.db = ((area.center().y - to.y) / (area.height() / 2.0) * RANGE).clamp(-RANGE, RANGE);
        }
        if r.double_clicked() {
            band.db = 0.0;
        }
        handles.push((pos2(x(band.hz), y(band.db)), r.hovered() || r.dragged()));
    }
    let p = ui.painter().with_clip_rect(area);
    p.rect_filled(area, 4, theme::BG);
    let grid = Stroke::new(1.0, theme::CARD);
    for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0] {
        p.line_segment([pos2(x(hz), area.top()), pos2(x(hz), area.bottom())], grid);
    }
    for (hz, text) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        let font = egui::FontId::proportional(9.0);
        p.text(pos2(x(hz) + 3.0, area.bottom() - 2.0), egui::Align2::LEFT_BOTTOM, text, font, theme::MUTED);
    }
    for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let color = if db == 0.0 { theme::CARD_HOVER } else { theme::CARD };
        p.line_segment([pos2(area.left(), y(db)), pos2(area.right(), y(db))], Stroke::new(1.0, color));
    }
    let steps = area.width() as usize / 2;
    let hz = |n: usize| LOW * (n as f32 / steps as f32 * span).exp();
    let line = e.response((0..=steps).map(hz));
    let points = line.iter().enumerate().map(|(n, db)| pos2(x(hz(n)), y(*db))).collect();
    let color = if e.eq || e.low_cut { theme::ACCENT } else { theme::MUTED };
    p.add(egui::Shape::line(points, Stroke::new(2.0, color)));
    for (n, (at, hot)) in handles.into_iter().enumerate() {
        let color = if e.eq { COLORS[n] } else { theme::MUTED };
        p.circle_filled(at, if hot { 7.0 } else { 5.0 }, color);
    }
    ui.painter().rect_stroke(area, 4, Stroke::new(1.0, theme::CARD_HOVER), StrokeKind::Inside);
}
