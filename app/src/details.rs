//! Sections « Infos », « Lecture » et « Son » de l'inspecteur.
use crate::effects;
use crate::files::Files;
use crate::i18n::t;
use crate::inputs::clock;
use crate::loudness::{Levels, Measure, gain_for};
use crate::session::Session;
use crate::settings::Settings;
use crate::theme;
use eframe::egui::{self, DragValue, Rect, RichText, Sense, Stroke, Ui, vec2};
use rl_engine::{
    AtEnd, Command, Driver, Engine, InputConfig, InputInfo, MAX_PICTURE_DELAY_MS, MIXES, MediaInfo,
    MediaKind, Phase, Playback, Signal, Snapshot, SourceSpec, Status, audio, media::SHORTEST,
};
use std::path::Path;

/// Ce dont le panneau a besoin autour de lui.
pub struct Context<'a> {
    pub snap: &'a Snapshot,
    pub files: &'a Files,
    pub settings: &'a mut Settings,
    pub levels: &'a mut Levels,
}

fn row(ui: &mut Ui, name: &str, value: impl Into<String>) {
    let value = value.into();
    if value.is_empty() {
        return;
    }
    ui.colored_label(theme::MUTED, name);
    ui.add(egui::Label::new(&value).truncate()).on_hover_text(value);
    ui.end_row();
}

fn grid(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new("info").num_columns(2).min_col_width(92.0).spacing(vec2(8.0, 3.0)).show(ui, add);
}

/// Rend vrai si l'on demande une autre source.
pub fn info(ui: &mut Ui, engine: &Engine, session: &mut Session, input: &InputInfo) -> bool {
    match &input.spec {
        SourceSpec::File(path) => {
            let Some(media) = &input.media else { return false };
            if let Phase::Failed(e) = &media.phase {
                ui.colored_label(
                    theme::WARN,
                    t("Fichier illisible ou introuvable.", "Unreadable or missing file."),
                );
                ui.colored_label(theme::MUTED, e);
            }
            grid(ui, |ui| {
                if let Some(i) = &media.info {
                    file(ui, i, media);
                }
                row(ui, t("Fichier", "File"), path.file_name().unwrap_or_default().to_string_lossy());
                row(ui, t("Dossier", "Folder"), path.parent().unwrap_or(path).to_string_lossy());
            });
            ui.horizontal(|ui| {
                let change = ui.button(t("Changer de fichier…", "Change file…")).clicked();
                if ui.button(t("Copier le chemin", "Copy path")).clicked() {
                    ui.ctx().copy_text(path.display().to_string());
                }
                change
            })
            .inner
        }
        SourceSpec::Capture(c) => {
            grid(ui, |ui| {
                row(ui, t("Type", "Type"), driver(c.driver));
                row(ui, "Source", &c.name);
                let Some(live) = &input.live else { return };
                let signal = match &live.signal {
                    Signal::Connecting => t("Connexion…", "Connecting…").to_string(),
                    Signal::Live => t("Reçu", "Receiving").into(),
                    Signal::Silent => t("Aucun", "None").into(),
                    Signal::Lost(e) => format!("{} : {e}", t("Perdu", "Lost")),
                };
                row(ui, "Signal", signal);
                if live.width > 0 {
                    row(ui, t("Définition", "Size"), format!("{} × {}", live.width, live.height));
                }
                if live.fps > 0.0 {
                    let note = if live.interlaced { t(", entrelacé", ", interlaced") } else { "" };
                    row(ui, t("Cadence", "Rate"), format!("{:.2} {}{note}", live.fps, t("i/s", "fps")));
                }
                if let Some(s) = &c.sound {
                    row(ui, t("Carte son", "Sound card"), &s.name);
                }
                if c.channels.mono || c.channels.first > 0 {
                    let first = c.channels.first + 1;
                    let text =
                        if c.channels.mono { format!("{first}") } else { format!("{first}-{}", first + 1) };
                    row(ui, t("Voies", "Channels"), text);
                }
            });
            ui.button(t("Changer de source ou de format…", "Change source or format…")).clicked()
        }
        SourceSpec::Color(color) => {
            let mut new = *color;
            ui.horizontal(|ui| {
                ui.label(t("Couleur", "Color"));
                ui.color_edit_button_srgb(&mut new);
            });
            if new != *color {
                session.replace(engine, input.id, SourceSpec::Color(new));
            }
            false
        }
        SourceSpec::List(l) => {
            let playing = input.list.filter(|s| s.count > 0).and_then(|s| l.files.get(s.index));
            grid(ui, |ui| {
                row(ui, t("Fichiers", "Files"), l.files.len().to_string());
                if let Some(f) = playing {
                    let name = f.file_name().unwrap_or_default().to_string_lossy();
                    row(ui, t("En cours", "Current"), name);
                }
            });
            false
        }
        SourceSpec::Scene => {
            let text =
                t("Composition : tout se passe dans ses calques.", "Scene: everything is in its layers.");
            ui.colored_label(theme::MUTED, text);
            false
        }
        // Ses propres sections disent tout.
        SourceSpec::Timer(_) => false,
        SourceSpec::Bars | SourceSpec::TestCard => {
            ui.colored_label(theme::MUTED, t("Mire créée par Real-Live.", "Bars made by Real-Live."));
            false
        }
    }
}

fn driver(d: Driver) -> &'static str {
    match d {
        Driver::System => t("Webcam ou clé d'acquisition", "Webcam or capture stick"),
        Driver::DeckLink => "Blackmagic DeckLink",
        Driver::Aja => "AJA",
        Driver::Ndi => "NDI®",
        Driver::Network => t("Flux réseau", "Network stream"),
        Driver::Screen => t("Écran ou fenêtre", "Screen or window"),
        Driver::Web => t("Page web", "Web page"),
        Driver::Sound => t("Entrée son", "Sound input"),
        Driver::Test => "Test",
    }
}

fn file(ui: &mut Ui, i: &MediaInfo, media: &Status) {
    let kind = match i.kind {
        MediaKind::Video => t("Vidéo", "Video"),
        MediaKind::Image => "Image",
        MediaKind::Audio => t("Son", "Sound"),
    };
    row(ui, "Type", kind);
    if i.kind != MediaKind::Audio {
        row(ui, t("Définition", "Size"), format!("{} × {}", i.width, i.height));
    }
    if i.kind == MediaKind::Video {
        row(ui, t("Cadence", "Rate"), format!("{:.2} {}", i.fps, t("i/s", "fps")));
    }
    if i.duration > 0.0 {
        row(ui, t("Durée", "Duration"), precise(i.duration));
    }
    let by = if i.hardware { t(" · carte graphique", " · graphics card") } else { "" };
    row(ui, "Codec", format!("{}{by}", i.codec));
    row(ui, "Pixels", &i.pixels);
    if let Some(s) = &i.sound {
        let channels = match s.channels {
            1 => "mono".to_string(),
            2 => t("stéréo", "stereo").into(),
            n => format!("{n} {}", t("voies", "channels")),
        };
        let codec = if i.kind == MediaKind::Audio { String::new() } else { format!("{} · ", s.codec) };
        let rate = s.rate as f32 / 1000.0;
        row(ui, t("Son", "Sound"), format!("{codec}{rate} kHz · {channels}"));
        if s.tracks > 1 {
            let text = t("la principale est jouée", "the main one is played");
            row(ui, t("Pistes son", "Sound tracks"), format!("{} · {text}", s.tracks));
        }
    } else if i.kind == MediaKind::Video {
        row(ui, t("Son", "Sound"), t("aucun", "none"));
    }
    row(ui, "Format", i.container.trim_end_matches("_pipe"));
    if i.bitrate > 0 {
        let mega = i.bitrate as f64 / 1e6;
        let text =
            if mega >= 1.0 { format!("{mega:.1} Mbit/s") } else { format!("{:.0} kbit/s", mega * 1000.0) };
        row(ui, t("Débit", "Bit rate"), text);
    }
    row(ui, t("Poids", "File size"), weight(i.bytes));
    if media.late > 0 {
        let text = format!("{}", media.late);
        row(ui, t("Images en retard", "Late frames"), text);
    }
}

fn weight(bytes: u64) -> String {
    let units = if crate::i18n::french() { ["o", "ko", "Mo", "Go"] } else { ["B", "kB", "MB", "GB"] };
    let (mut value, mut n) = (bytes as f64, 0);
    while value >= 1000.0 && n < 3 {
        (value, n) = (value / 1000.0, n + 1);
    }
    let digits = if n > 0 && value < 100.0 { 1 } else { 0 };
    format!("{value:.digits$} {}", units[n])
}

/// `1:05.32` : les centièmes comptent pour caler un point.
fn precise(seconds: f64) -> String {
    let cents = (seconds.max(0.0) * 100.0).round() as u64;
    format!("{}.{:02}", clock((cents / 100) as f64), cents % 100)
}

fn parse(text: &str) -> Option<f64> {
    let parts: Option<Vec<f64>> =
        text.trim().replace(',', ".").split(':').map(|p| p.trim().parse().ok()).collect();
    Some(parts?.into_iter().fold(0.0, |total, p| total * 60.0 + p))
}

pub fn playback(ui: &mut Ui, engine: &Engine, input: &InputInfo, p: &mut Playback) {
    if let Some((media, info)) = input.media.as_ref().and_then(|m| m.info.as_ref().map(|i| (m, i))) {
        timeline(ui, engine, input, media, info.duration, p);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let mut looping = media.looping;
            if ui.checkbox(&mut looping, t("En boucle", "Loop")).changed() {
                engine.send(Command::Loop(input.id, looping));
            }
            ui.add_space(8.0);
            if info.kind == MediaKind::Audio {
                return;
            }
            ui.add_enabled_ui(!media.looping, |ui| {
                ui.label(t("À la fin", "At the end"));
                let label = |e| match e {
                    AtEnd::Hold => t("garder l'image", "hold the picture"),
                    AtEnd::Rewind => t("revenir au début", "go back to start"),
                    AtEnd::Next => t("passer à l'aperçu", "go to preview"),
                };
                egui::ComboBox::from_id_salt("end").width(128.0).selected_text(label(p.at_end)).show_ui(
                    ui,
                    |ui| {
                        for e in [AtEnd::Hold, AtEnd::Rewind, AtEnd::Next] {
                            ui.selectable_value(&mut p.at_end, e, label(e));
                        }
                    },
                );
            });
        });
        if info.kind == MediaKind::Video {
            ui.checkbox(&mut p.auto, t("Démarrer en arrivant à l'antenne", "Start when going on air"));
            ui.checkbox(
                &mut p.rewind,
                t("Revenir au début en la quittant", "Go back to start when leaving air"),
            );
            ui.add_space(4.0);
            quality(ui, info, p);
        }
    }
    if input.picture {
        ui.horizontal(|ui| {
            ui.label(t("Retard de l'image", "Picture delay"));
            let delay = DragValue::new(&mut p.delay_ms).range(0.0..=MAX_PICTURE_DELAY_MS).speed(1.0);
            ui.add(delay.max_decimals(0).suffix(" ms")).on_hover_text(t(
                "Si l'image arrive avant le son. Celui du son se règle dans « Son ».",
                "If the picture comes before the sound. Sound delay is under “Sound”.",
            ));
        });
    }
}

fn quality(ui: &mut Ui, info: &MediaInfo, p: &mut Playback) {
    ui.horizontal(|ui| {
        ui.label(t("Qualité", "Quality"));
        for (by, name) in [(1, t("Pleine", "Full")), (2, t("Moitié", "Half")), (4, t("Quart", "Quarter"))] {
            let size = format!("{} × {}", info.width / by, info.height / by);
            let hint = t(
                "Économise la mémoire et la carte graphique, utile pour la 4K. Le processeur, lui, travaille autant.",
                "Saves memory and graphics power, useful for 4K. The processor works just as much.",
            );
            let r = ui.selectable_label(p.reduce == by, name);
            if r.on_hover_text(format!("{size}\n{hint}")).clicked() {
                p.reduce = by;
            }
        }
    });
}

/// Ligne de temps : lecture, points de début et de fin à glisser.
fn timeline(
    ui: &mut Ui,
    engine: &Engine,
    input: &InputInfo,
    media: &Status,
    duration: f64,
    p: &mut Playback,
) {
    if duration <= 0.0 {
        return;
    }
    let end = |p: &Playback| if p.end > 0.0 { p.end.min(duration) } else { duration };
    // On ne peut pas rapprocher les deux points plus que cela.
    let gap = SHORTEST.min(duration);
    let (area, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
    let line = Rect::from_min_max(area.min + vec2(6.0, 11.0), area.max - vec2(6.0, 11.0));
    let x = |time: f64| line.left() + line.width() * (time / duration).clamp(0.0, 1.0) as f32;
    let time = |x: f32| ((x - line.left()) / line.width()).clamp(0.0, 1.0) as f64 * duration;
    let handle = |ui: &mut Ui, at: f64, name: &str| {
        let rect = Rect::from_center_size(egui::pos2(x(at), area.center().y), vec2(11.0, 26.0));
        ui.interact(rect, ui.scope_id().with(name), Sense::drag())
    };
    let (first, last) = (handle(ui, p.start, "start"), handle(ui, end(p), "end"));
    if let Some(at) = first.interact_pointer_pos().filter(|_| first.dragged()) {
        p.start = time(at.x).min(end(p) - gap).max(0.0);
    }
    if let Some(at) = last.interact_pointer_pos().filter(|_| last.dragged()) {
        let to = time(at.x).max(p.start + gap);
        p.end = if to >= duration - 0.01 { 0.0 } else { to };
    }
    if let Some(at) = r.interact_pointer_pos().filter(|_| r.is_pointer_button_down_on()) {
        engine.send(Command::Seek(input.id, time(at.x)));
    }
    let paint = ui.painter();
    paint.rect_filled(line, 3, theme::BG);
    let part = Rect::from_x_y_ranges(x(p.start)..=x(end(p)), line.y_range());
    paint.rect_filled(part, 3, theme::ACCENT.gamma_multiply(0.45));
    paint.vline(x(media.position), area.shrink(3.0).y_range(), Stroke::new(2.0, theme::TEXT));
    for (at, r) in [(p.start, &first), (end(p), &last)] {
        let color = if r.hovered() || r.dragged() { theme::TEXT } else { theme::WARN };
        let grip = Rect::from_center_size(egui::pos2(x(at), area.center().y), vec2(5.0, 20.0));
        paint.rect_filled(grip, 2, color);
    }
    if first.hovered() || last.hovered() || first.dragged() || last.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let field = |ui: &mut Ui, value: &mut f64, range: std::ops::RangeInclusive<f64>| {
        let drag = DragValue::new(value).range(range).speed(0.02);
        ui.add(drag.custom_formatter(|v, _| precise(v)).custom_parser(parse)).changed()
    };
    let here = t("ici", "here");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(t("Début", "Start"));
        let most = end(p) - gap;
        field(ui, &mut p.start, 0.0..=most.max(0.0));
        let hint = t("Commencer à la position actuelle", "Start at the current position");
        if ui.button(here).on_hover_text(hint).clicked() {
            p.start = media.position.min(most).max(0.0);
        }
        ui.add_space(6.0);
        ui.label(t("Fin", "End"));
        let mut to = end(p);
        let mut changed = field(ui, &mut to, p.start + gap..=duration);
        let hint = t("Finir à la position actuelle", "End at the current position");
        if ui.button(here).on_hover_text(hint).clicked() {
            (to, changed) = (media.position.max(p.start + gap), true);
        }
        if changed {
            p.end = if to >= duration - 0.01 { 0.0 } else { to };
        }
    });
    ui.horizontal(|ui| {
        let text = format!(
            "{} {}  ·  {} {}",
            t("Position", "Position"),
            precise(media.position),
            t("Durée jouée", "Played length"),
            precise(end(p) - p.start)
        );
        ui.label(RichText::new(text).color(theme::MUTED).size(11.0));
        if (p.start > 0.0 || p.end > 0.0) && ui.small_button(t("Tout", "All")).clicked() {
            (p.start, p.end) = (0.0, 0.0);
        }
    });
}

/// Rend vrai si l'on demande le même niveau pour tous les médias.
#[allow(clippy::too_many_arguments)] // Une tranche, tous ses réglages.
pub fn sound(
    ui: &mut Ui,
    input: &InputInfo,
    path: Option<&Path>,
    config: &mut InputConfig,
    solo: &mut bool,
    dual: bool,
    levels: &mut Levels,
    target: &mut f32,
) -> bool {
    let strip = &mut config.sound;
    let mut all = false;
    ui.horizontal(|ui| {
        ui.label("Volume");
        ui.spacing_mut().slider_width = (ui.available_width() - 78.0).max(80.0);
        let slider = egui::Slider::new(&mut strip.gain_db, -60.0..=12.0).suffix(" dB").fixed_decimals(1);
        if ui.add(slider).double_clicked() {
            strip.gain_db = 0.0;
        }
    });
    ui.horizontal(|ui| {
        let mute = egui::Button::selectable(strip.mute, t("Muet", "Mute"));
        if ui.add(mute).clicked() {
            strip.mute = !strip.mute;
        }
        let hint = t("Au casque seulement, sans toucher à l'antenne", "Headphones only, never on air");
        if ui.selectable_label(*solo, "Solo").on_hover_text(hint).clicked() {
            *solo = !*solo;
        }
        ui.add_space(6.0);
        if input.picture {
            ui.checkbox(&mut strip.follow, t("Suit l'image", "Follows picture"));
        }
        if !strip.follow || !input.picture {
            for (n, send) in strip.sends.iter_mut().enumerate().take(if dual { MIXES } else { 1 }) {
                let name = if dual { format!("P{}", n + 1) } else { t("À l'antenne", "On air").into() };
                // Régler l'envoi à la main, c'est quitter le suivi de l'image.
                if ui.checkbox(send, name).changed() {
                    strip.follow = false;
                }
            }
        }
    });
    ui.add_space(4.0);
    if let Some(path) = path {
        let duration = input.media.as_ref().and_then(|m| m.info.as_ref()).map_or(0.0, |i| i.duration);
        let found = levels.get(ui.ctx(), path, &config.playback, duration);
        ui.horizontal(|ui| {
            ui.colored_label(theme::MUTED, t("Niveau du fichier", "File level"));
            match found {
                Measure::Running(part) => {
                    let text = format!("{} {:.0} %", t("mesure…", "measuring…"), part * 100.0);
                    ui.label(text);
                }
                Measure::Done(None) => _ = ui.label(t("silencieux", "silent")),
                Measure::Done(Some((lufs, peak))) => {
                    let text =
                        format!("{lufs:.1} LUFS · {} {:.1} dB", t("crête", "peak"), audio::decibels(peak));
                    ui.label(text);
                }
            }
        });
        ui.horizontal(|ui| {
            ui.colored_label(theme::MUTED, t("Amener à", "Bring to"));
            let drag = DragValue::new(target).range(-40.0..=-5.0).speed(0.05).fixed_decimals(1);
            ui.add(drag.suffix(" LUFS")).on_hover_text(t(
                "−14 pour YouTube, −16 passe partout, −23 pour la télévision.",
                "−14 for YouTube, −16 works everywhere, −23 for television.",
            ));
            let level = match found {
                Measure::Done(Some((lufs, _))) => Some(lufs),
                _ => None,
            };
            let one = ui.add_enabled(level.is_some(), egui::Button::new(t("Ce média", "This one")));
            if let (true, Some(lufs)) = (one.clicked(), level) {
                config.sound.gain_db = gain_for(*target, lufs);
            }
            let waiting = levels.leveling();
            let hint = t(
                "Règle le volume de tous les fichiers du projet",
                "Sets the volume of every file in the project",
            );
            if waiting > 0 {
                ui.spinner();
                ui.label(waiting.to_string());
            } else if ui.button(t("Tous", "All")).on_hover_text(hint).clicked() {
                all = true;
            }
        });
    }
    ui.horizontal(|ui| {
        ui.colored_label(theme::MUTED, t("En ce moment", "Right now"));
        let now = input.loudness.map_or("—".to_string(), |l| format!("{l:.1} LUFS"));
        ui.label(now).on_hover_text(t(
            "Sur trois secondes, volume et traitements compris",
            "Over three seconds, volume and effects included",
        ));
    });
    let effects = &mut config.sound.effects;
    ui.horizontal(|ui| {
        ui.label(t("Retard du son", "Sound delay"));
        effects::sound_delay(ui, effects);
    });
    let mut title = RichText::new(t("Traitements", "Effects"));
    if effects.active() {
        title = title.color(theme::ACCENT);
    }
    egui::CollapsingHeader::new(title).id_salt("effects").show_unindented(ui, |ui| {
        effects::editor(ui, effects, input.reduction, false);
    });
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_as_they_are_written() {
        for v in [0.0, 5.25, 65.32, 3725.5] {
            assert_eq!(parse(&precise(v)), Some(v));
        }
        assert_eq!((parse("1:30"), parse("12,5"), parse("oups")), (Some(90.0), Some(12.5), None));
        assert_eq!(precise(59.999), "1:00.00");
    }
}
