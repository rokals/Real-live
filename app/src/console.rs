//! Console son : une tranche par entrée, un master par réal.
use crate::effects;
use crate::i18n::t;
use crate::session::{Session, View};
use crate::settings::Settings;
use crate::theme;
use eframe::egui::{self, Align, Color32, Id, Layout, Rect, RichText, Sense, Stroke, pos2, vec2};
use rl_engine::{Engine, InputId, Level, Listen, MIXES, Snapshot, SpeakerConfig, SpeakerState, Strip, audio};
use std::sync::mpsc::{Receiver, channel};

const WIDTH: f32 = 64.0;

#[derive(Default)]
pub struct Console {
    pub open: bool,
    devices: Vec<audio::Device>,
    search: Option<Receiver<Vec<audio::Device>>>,
    /// Tranche dont les traitements sont ouverts.
    effects: Option<Target>,
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Master(usize),
    Input(InputId),
}

impl Console {
    pub fn toggle(&mut self, ctx: &egui::Context) {
        if self.open { self.open = false } else { self.open(ctx) }
    }

    pub fn open(&mut self, ctx: &egui::Context) {
        if !self.open {
            self.open = true;
            self.search(ctx);
        }
    }

    fn search(&mut self, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(audio::speakers());
            ctx.request_repaint();
        });
        self.search = Some(rx);
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        settings: &mut Settings,
    ) {
        if let Some(found) = self.search.as_ref().and_then(|s| s.try_recv().ok()) {
            self.devices = found;
            self.search = None;
        }
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("Son", "Sound")).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let free = self.free_card(&settings.speakers);
                let add = egui::Button::new(t("+ Écoute", "+ Listen"));
                let r = ui.add_enabled(free.is_some(), add);
                let hint = t("Écouter sur une carte son de plus", "Listen on one more sound card");
                if let (true, Some(device)) = (r.on_hover_text(hint).clicked(), free) {
                    settings.speakers.push(SpeakerConfig { device, from: Listen::Monitor });
                }
            });
        });
        self.speakers(ui, session, snap, settings);
        ui.separator();
        let dual = snap.mixes[1].enabled;
        egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for n in 0..if dual { MIXES } else { 1 } {
                    let name = if dual { format!("MASTER {}", n + 1) } else { "MASTER".into() };
                    let mut strip = session.mixes[n].master;
                    let level = snap.mixes[n].level;
                    let shown = &mut self.effects;
                    channel_strip(
                        ui,
                        Target::Master(n),
                        &name,
                        level,
                        &mut strip,
                        None,
                        None,
                        shown,
                        snap.mixes[n].loudness,
                    );
                    session.set_master(engine, n, strip);
                }
                let sounding = |id| snap.inputs.iter().find(|i| i.id == id);
                let mut any = false;
                for index in 0..session.items.len() {
                    let item = &session.items[index];
                    let Some(info) = sounding(item.id) else { continue };
                    let Some(level) = info.level else { continue };
                    any = true;
                    let picture = info.picture;
                    let mut config = item.config.clone();
                    let (id, name) = (item.id, format!("{}  {}", index + 1, item.name));
                    let sends = Sends { dual, picture };
                    let mut solo = session.solo.contains(&id);
                    let before = solo;
                    let s = Some(&mut solo);
                    let (sound, shown) = (&mut config.sound, &mut self.effects);
                    channel_strip(ui, Target::Input(id), &name, level, sound, Some(sends), s, shown, None);
                    if solo != before {
                        session.toggle_solo(engine, id);
                    }
                    session.configure(engine, id, config);
                }
                if !any {
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        ui.add_space(12.0);
                        ui.colored_label(
                            theme::MUTED,
                            t(
                                "Les entrées qui ont du son apparaîtront ici.",
                                "Inputs with sound will show up here.",
                            ),
                        );
                    });
                }
            });
        });
    }

    /// Fenêtre des traitements ; elle reste ouverte même console fermée.
    pub fn window(&mut self, ctx: &egui::Context, engine: &Engine, session: &mut Session, snap: &Snapshot) {
        let Some(target) = self.effects else { return };
        let open = match target {
            Target::Master(n) => {
                let name = if snap.mixes[1].enabled { format!("Master {}", n + 1) } else { "Master".into() };
                let mut strip = session.mixes[n].master;
                let open = effects::window(ctx, &name, &mut strip.effects, snap.mixes[n].reduction, true);
                session.set_master(engine, n, strip);
                open
            }
            Target::Input(id) => {
                let item = session.items.iter().find(|i| i.id == id);
                let info = snap.inputs.iter().find(|i| i.id == id);
                if let (Some(item), Some(info)) = (item, info) {
                    let mut config = item.config.clone();
                    let name = item.name.clone();
                    let effects = &mut config.sound.effects;
                    let open = effects::window(ctx, &name, effects, info.reduction, false);
                    session.configure(engine, id, config);
                    open
                } else {
                    false
                }
            }
        };
        if !open {
            self.effects = None;
        }
    }

    /// Une ligne par carte son : laquelle, et ce qu'on y écoute.
    fn speakers(&mut self, ui: &mut egui::Ui, session: &Session, snap: &Snapshot, settings: &mut Settings) {
        let list = &mut settings.speakers;
        let mut removed = None;
        for n in 0..list.len() {
            ui.horizontal(|ui| {
                let status = snap.speakers.get(n);
                let (name, color, hint) = match status.map(|s| &s.state) {
                    Some(SpeakerState::Playing(name)) => (name.clone(), theme::TEXT, None),
                    Some(SpeakerState::Failed(e)) => {
                        (t("Carte son absente", "No sound card").into(), theme::WARN, Some(e.clone()))
                    }
                    _ => (t("Ouverture…", "Opening…").into(), theme::MUTED, None),
                };
                let r = ui.menu_button(RichText::new(short(&name, 20)).color(color), |ui| {
                    ui.set_min_width(220.0);
                    let system = t("Carte par défaut du système", "System default").to_string();
                    let cards = self.devices.iter().map(|d| (Some(d.id.clone()), d.name.clone()));
                    for (device, label) in std::iter::once((None, system)).chain(cards) {
                        // Une carte ne s'ouvre qu'une fois.
                        let free = list.iter().enumerate().all(|(i, c)| i == n || c.device != device);
                        let chosen = list[n].device == device;
                        if ui.add_enabled(free, egui::Button::selectable(chosen, label)).clicked() {
                            list[n].device = device;
                        }
                    }
                });
                r.response.on_hover_text(hint.unwrap_or_else(|| {
                    format!("{name}\n{} : {}", t("Coupures", "Dropouts"), status.map_or(0, |s| s.cuts))
                }));
                let dual = session.view != View::Single;
                let label = |l: Listen| match l {
                    Listen::Monitor => t("Solo ou programme", "Solo or program").to_string(),
                    Listen::Program(n) if dual => format!("{} {}", t("Programme", "Program"), n + 1),
                    Listen::Program(_) => t("Programme", "Program").to_string(),
                };
                let r = ui.menu_button(RichText::new(label(list[n].from)).color(theme::MUTED), |ui| {
                    ui.set_min_width(150.0);
                    let programs = (0..if dual { MIXES } else { 1 }).map(Listen::Program);
                    for from in std::iter::once(Listen::Monitor).chain(programs) {
                        if ui.selectable_label(list[n].from == from, label(from)).clicked() {
                            list[n].from = from;
                        }
                    }
                });
                r.response.on_hover_text(t(
                    "« Solo ou programme » : les entrées en SOLO, sinon le programme. Pour un casque.",
                    "“Solo or program”: inputs set to SOLO, otherwise the program. For headphones.",
                ));
                if ui.small_button("×").on_hover_text(t("Fermer cette écoute", "Close")).clicked() {
                    removed = Some(n);
                }
            });
        }
        if let Some(n) = removed {
            list.remove(n);
        }
    }

    /// Première carte encore libre, celle du système d'abord.
    fn free_card(&self, list: &[SpeakerConfig]) -> Option<Option<String>> {
        let cards = self.devices.iter().map(|d| Some(d.id.clone()));
        std::iter::once(None).chain(cards).find(|d| list.iter().all(|c| c.device != *d))
    }
}

/// Ce que l'on peut régler en plus sur une entrée.
struct Sends {
    dual: bool,
    /// Elle a une image, que le son peut suivre.
    picture: bool,
}

fn short(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.into();
    }
    text.chars().take(most - 1).chain(['…']).collect()
}

/// Hauteur du fader pour un gain : 0 dB aux trois quarts, plus fin autour.
fn position(db: f32) -> f32 {
    if db >= -12.0 { 0.75 + db / 48.0 } else { ((db + 60.0) / 96.0).max(0.0) }
}

fn value(position: f32) -> f32 {
    let p = position.clamp(0.0, 1.0);
    if p >= 0.5 { (p - 0.75) * 48.0 } else { p * 96.0 - 60.0 }
}

fn gain_text(db: f32) -> String {
    if db <= -60.0 {
        "-∞".into()
    } else if db.abs() < 0.05 {
        "0.0".into()
    } else {
        format!("{db:+.1}")
    }
}

#[allow(clippy::too_many_arguments)] // Une tranche, tous ses réglages.
fn channel_strip(
    ui: &mut egui::Ui,
    target: Target,
    name: &str,
    level: Level,
    strip: &mut Strip,
    sends: Option<Sends>,
    solo: Option<&mut bool>,
    shown: &mut Option<Target>,
    loudness: Option<f32>,
) {
    let id = match target {
        Target::Master(n) => Id::unique(("master", n)),
        Target::Input(id) => Id::unique(id),
    };
    ui.push_id(id, |ui| {
        ui.vertical(|ui| {
            ui.set_width(WIDTH);
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().button_padding = vec2(2.0, 2.0);
            let title = RichText::new(name).size(11.0).strong();
            ui.add_sized(vec2(WIDTH, 16.0), egui::Label::new(title).truncate()).on_hover_text(name);
            let height = (ui.available_height() - 110.0).max(90.0);
            let (area, r) = ui.allocate_exact_size(vec2(WIDTH, height), Sense::click_and_drag());
            fader(ui, area, &r, level, strip);
            let color = if strip.gain_db > 0.05 { theme::WARN } else { theme::MUTED };
            let text = RichText::new(gain_text(strip.gain_db)).monospace().size(11.0).color(color);
            ui.add_sized(vec2(WIDTH, 14.0), egui::Label::new(text));
            let button = |text: &str, on: bool, color: Color32| {
                let fill = if on { color.gamma_multiply(0.6) } else { theme::CARD };
                egui::Button::new(RichText::new(text).size(10.0)).fill(fill)
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let width = if solo.is_some() { (WIDTH - 2.0) / 2.0 } else { WIDTH };
                if ui
                    .add_sized(vec2(width, 22.0), button(t("MUET", "MUTE"), strip.mute, theme::WARN))
                    .clicked()
                {
                    strip.mute = !strip.mute;
                }
                if let Some(solo) = solo {
                    let r = ui.add_sized(vec2(width, 22.0), button("SOLO", *solo, theme::ACCENT));
                    let hint =
                        t("Au casque seulement, sans toucher à l'antenne", "Headphones only, never on air");
                    if r.on_hover_text(hint).clicked() {
                        *solo = !*solo;
                    }
                }
            });
            let open = *shown == Some(target);
            let color = if open || strip.effects.active() { theme::ACCENT } else { theme::MUTED };
            let text = RichText::new(t("EFFETS", "EFFECTS")).size(10.0).color(color);
            let fill = if open { theme::CARD_HOVER } else { theme::CARD };
            let hint =
                t("Égaliseur, compresseur, porte, limiteur, retard", "EQ, compressor, gate, limiter, delay");
            let r = ui.add_sized(vec2(WIDTH, 22.0), egui::Button::new(text).fill(fill));
            if r.on_hover_text(hint).clicked() {
                *shown = if open { None } else { Some(target) };
            }
            if let Some(s) = sends {
                follow(ui, strip, &s);
            } else {
                // Niveau perçu du programme : ce que mesurent YouTube et les chaînes.
                let text = loudness.map_or("— LUFS".to_string(), |l| format!("{l:.1} LUFS"));
                let text = RichText::new(text).size(10.5).color(theme::MUTED);
                let hint = t("Niveau perçu, sur trois secondes", "Perceived level, over three seconds");
                ui.add_sized(vec2(WIDTH, 22.0), egui::Label::new(text)).on_hover_text(hint);
            }
        });
    });
}

/// Son qui suit l'image, ou envoyé en permanence aux programmes choisis.
fn follow(ui: &mut egui::Ui, strip: &mut Strip, s: &Sends) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let on = |b: bool| if b { theme::ACCENT.gamma_multiply(0.6) } else { theme::CARD };
        let count = s.picture as usize + if s.dual { MIXES } else { 1 };
        let size = vec2((WIDTH - 2.0 * (count - 1) as f32) / count as f32, 22.0);
        let small = |text: String| RichText::new(text).size(11.0);
        if s.picture {
            let hint =
                t("Suit l'image : fondus et coupes compris", "Follows the picture, fades and cuts included");
            let b = egui::Button::new(small(t("Suit", "AFV").into())).fill(on(strip.follow));
            if ui.add_sized(size, b).on_hover_text(hint).clicked() {
                strip.follow = true;
            }
        }
        let free = !strip.follow || !s.picture;
        for n in 0..if s.dual { MIXES } else { 1 } {
            let text = if s.dual { (n + 1).to_string() } else { "ON".into() };
            let hint = t("Toujours envoyé à ce programme", "Always sent to this program");
            let b = egui::Button::new(small(text)).fill(on(free && strip.sends[n]));
            if ui.add_sized(size, b).on_hover_text(hint).clicked() {
                if free {
                    strip.sends[n] = !strip.sends[n];
                } else {
                    // Quitter le suivi : seulement ce programme, pas les deux par surprise.
                    strip.sends = std::array::from_fn(|i| i == n);
                }
                strip.follow = false;
            }
        }
    });
}

fn fader(ui: &egui::Ui, area: Rect, r: &egui::Response, level: Level, strip: &mut Strip) {
    r.widget_info(|| egui::WidgetInfo::slider(true, strip.gain_db as f64, t("Niveau", "Level")));
    let track = area.shrink2(vec2(0.0, 9.0));
    let y = |p: f32| track.bottom() - p * track.height();
    if r.double_clicked() {
        strip.gain_db = 0.0;
    } else if r.dragged() {
        // Glissement relatif : attraper le bouton de travers ne fait rien sauter,
        // et Maj affine.
        let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
        let moved = position(strip.gain_db) - r.drag_delta().y / track.height() * fine;
        strip.gain_db = value(moved);
    }
    let p = ui.painter();
    let meter =
        Rect::from_min_max(pos2(area.left() + 6.0, track.top()), pos2(area.left() + 24.0, track.bottom()));
    meter_bars(p, meter, level);
    let x = area.left() + 44.0;
    for db in [12.0, 6.0, 0.0, -6.0, -12.0, -24.0, -40.0] {
        let color = if db == 0.0 { theme::MUTED } else { theme::CARD_HOVER };
        p.line_segment(
            [pos2(x - 8.0, y(position(db))), pos2(x + 8.0, y(position(db)))],
            Stroke::new(1.0, color),
        );
    }
    p.rect_filled(Rect::from_x_y_ranges(x - 1.5..=x + 1.5, track.y_range()), 2, theme::BG);
    let knob = Rect::from_center_size(pos2(x, y(position(strip.gain_db))), vec2(24.0, 14.0));
    let fill = if r.hovered() || r.dragged() { theme::TEXT } else { theme::MUTED };
    p.rect_filled(knob, 3, fill);
    p.line_segment([knob.left_center(), knob.right_center()], Stroke::new(1.5, theme::BG));
}

/// Deux barres, de −60 à 0 dBFS : le corps est la moyenne, le trait la crête.
pub fn meter_bars(p: &egui::Painter, area: Rect, level: Level) {
    let height = |v: f32| ((audio::decibels(v) + 60.0) / 60.0).clamp(0.0, 1.0);
    let width = (area.width() - 2.0) / 2.0;
    for c in 0..2 {
        let bar =
            Rect::from_min_size(area.min + vec2(c as f32 * (width + 2.0), 0.0), vec2(width, area.height()));
        p.rect_filled(bar, 1, theme::BG);
        let y = |v: f32| bar.bottom() - v * bar.height();
        let body = height(level.rms[c]);
        // Orange au-dessus de −12 dBFS.
        let limit = 0.8f32;
        p.rect_filled(
            Rect::from_x_y_ranges(bar.x_range(), y(body.min(limit))..=bar.bottom()),
            1,
            theme::PREVIEW,
        );
        if body > limit {
            p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(body)..=y(limit)), 0, theme::WARN);
        }
        let top = height(level.peak[c]);
        if top > 0.0 {
            let color = if level.clipped {
                theme::LIVE
            } else if top > limit {
                theme::WARN
            } else {
                theme::PREVIEW
            };
            p.line_segment([pos2(bar.left(), y(top)), pos2(bar.right(), y(top))], Stroke::new(1.5, color));
        }
    }
    if level.clipped {
        p.rect_filled(
            Rect::from_min_size(area.min - vec2(0.0, 4.0), vec2(area.width(), 3.0)),
            0,
            theme::LIVE,
        );
    }
}

/// Couleur du bouton de la console : alerte si un programme sature.
pub fn alert(snap: &Snapshot) -> Option<Color32> {
    snap.mixes.iter().any(|m| m.enabled && m.level.clipped).then_some(theme::WARN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fader_scale_goes_both_ways() {
        for db in [-60.0, -45.0, -12.0, -3.0, 0.0, 6.0, 12.0] {
            assert!((value(position(db)) - db).abs() < 1e-3, "{db}");
        }
        assert!(position(0.0) == 0.75 && position(-90.0) == 0.0 && value(2.0) == 12.0);
    }
}
