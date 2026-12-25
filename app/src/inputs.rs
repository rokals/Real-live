//! La rangée d'entrées : vignettes, commandes de lecture, ajout de fichiers.
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::inspector::Inspector;
use crate::session::{Session, colors};
use crate::textures::Textures;
use crate::theme;
use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{self, Align, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, vec2};
use rl_engine::{
    Command, Engine, InputId, InputInfo, MediaInfo, MediaKind, Phase, Snapshot, SourceSpec, Status,
};
use std::path::PathBuf;

pub struct Inputs {
    picked: (Sender<PathBuf>, Receiver<PathBuf>),
}

/// Ce que l'utilisateur demande depuis une vignette.
enum Action {
    Select,
    Tune,
    Remove,
}

impl Default for Inputs {
    fn default() -> Self {
        Self { picked: crossbeam_channel::unbounded() }
    }
}

impl Inputs {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        session: &mut Session,
        snap: &Snapshot,
        inspector: &mut Inspector,
        textures: &mut Textures,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(t("Entrées", "Inputs")).strong());
            ui.menu_button(t("+ Ajouter", "+ Add"), |ui| {
                for (label, extensions) in [
                    (t("Vidéo…", "Video…"), VIDEO_EXTENSIONS),
                    (t("Image…", "Image…"), IMAGE_EXTENSIONS),
                    (t("Son…", "Sound…"), SOUND_EXTENSIONS),
                ] {
                    if ui.button(label).clicked() {
                        self.pick_files(ui.ctx(), label.trim_end_matches('…'), extensions);
                    }
                }
                ui.separator();
                let scene = ui.button(t("Composition", "Scene"));
                let hint = t("Fond noir pour assembler des calques", "Black base to stack layers on");
                if scene.on_hover_text(hint).clicked() {
                    let id = session.add(engine, SourceSpec::Scene);
                    engine.send(Command::Preview(Some(id)));
                    inspector.open(id);
                }
                if ui.button(t("Mire animée", "Test bars")).clicked() {
                    session.add(engine, SourceSpec::Bars);
                }
                ui.menu_button(t("Couleur", "Color"), |ui| {
                    for (name, c) in colors() {
                        if ui.button(name).clicked() {
                            session.add(engine, SourceSpec::Color(c));
                        }
                    }
                });
            });
            ui.colored_label(
                theme::MUTED,
                t("Clic : aperçu · double-clic : à l'antenne", "Click: preview · double-click: on air"),
            );
        });
        let mut removed = None;
        egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (n, item) in session.items.iter().enumerate() {
                    // Le moteur le découvre à l'image suivante.
                    let Some(info) = snap.inputs.iter().find(|i| i.id == item.id) else { continue };
                    match self.tile(ui, engine, n + 1, &item.name, info, snap, textures) {
                        Some(Action::Remove) => removed = Some(item.id),
                        Some(Action::Tune) => {
                            engine.send(Command::Preview(Some(item.id)));
                            inspector.open(item.id);
                        }
                        Some(Action::Select) => inspector.follow(item.id),
                        None => {}
                    }
                }
            });
        });
        if let Some(id) = removed {
            session.remove(engine, id);
        }
    }

    /// Fichiers choisis dans le sélecteur ou déposés sur la fenêtre.
    pub fn collect_files(&self, ctx: &egui::Context) -> Vec<PathBuf> {
        let dropped =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>());
        self.picked.1.try_iter().chain(dropped).filter(|p| p.is_file()).collect()
    }

    /// Le sélecteur s'ouvre sur son propre fil : l'affichage continue derrière.
    fn pick_files(&self, ctx: &egui::Context, kind: &'static str, extensions: &'static [&'static str]) {
        let (tx, ctx) = (self.picked.0.clone(), ctx.clone());
        let pick = move || {
            let files = rfd::FileDialog::new()
                .add_filter(kind, extensions)
                .add_filter(t("Tous les fichiers", "All files"), &["*"])
                .pick_files();
            for f in files.unwrap_or_default() {
                let _ = tx.send(f);
            }
            ctx.request_repaint();
        };
        // macOS impose ses fenêtres système sur le fil principal.
        if cfg!(target_os = "macos") {
            pick();
        } else {
            std::thread::spawn(pick);
        }
    }

    /// Pied de vignette : seules les vidéos ont des commandes de lecture.
    fn footer(&self, ui: &mut egui::Ui, engine: &Engine, id: InputId, media: &Status, rect: Rect) {
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 2.0))).id_salt(id));
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let info = match (&media.phase, &media.info) {
                (Phase::Failed(e), _) => {
                    ui.colored_label(theme::WARN, t("Illisible", "Unreadable")).on_hover_text(e);
                    return;
                }
                (_, Some(info)) => info,
                _ => {
                    ui.colored_label(theme::MUTED, t("Ouverture…", "Opening…"));
                    return;
                }
            };
            if info.kind != MediaKind::Video {
                still_footer(ui, info);
                return;
            }
            let (icon, label) = if media.playing {
                (Icon::Pause, t("Pause", "Pause"))
            } else {
                (Icon::Play, t("Lecture", "Play"))
            };
            if icons::button(ui, icon, theme::TEXT, label).clicked() {
                engine.send(Command::Play(id, !media.playing));
            }
            let color = if media.looping { theme::ACCENT } else { theme::MUTED };
            if icons::button(ui, Icon::Loop, color, t("Boucle", "Loop")).clicked() {
                engine.send(Command::Loop(id, !media.looping));
            }
            let left = (info.duration - media.position).max(0.0);
            let color =
                if media.playing && !media.looping && left < 10.0 { theme::WARN } else { theme::MUTED };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("-{}", clock(left))).color(color).monospace().size(11.0));
                let (bar, r) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::click_and_drag());
                let line = Rect::from_center_size(bar.center(), vec2(bar.width(), 4.0));
                ui.painter().rect_filled(line, 2, theme::BG);
                if info.duration > 0.0 {
                    let done = (media.position / info.duration).clamp(0.0, 1.0) as f32;
                    let filled = Rect::from_min_size(line.min, vec2(line.width() * done, line.height()));
                    ui.painter().rect_filled(filled, 2, theme::ACCENT);
                    if let Some(p) = r.interact_pointer_pos().filter(|_| r.is_pointer_button_down_on()) {
                        let to = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0) as f64;
                        engine.send(Command::Seek(id, to * info.duration));
                    }
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(
        &mut self,
        ui: &mut egui::Ui,
        engine: &Engine,
        number: usize,
        name: &str,
        input: &InputInfo,
        snap: &Snapshot,
        textures: &mut Textures,
    ) -> Option<Action> {
        let image = vec2(theme::TILE_W, theme::TILE_W * 9.0 / 16.0);
        let (rect, response) =
            ui.allocate_exact_size(image + vec2(0.0, theme::TILE_FOOT + theme::TRANSPORT), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let fill = if response.hovered() { theme::CARD_HOVER } else { theme::CARD };
        let p = ui.painter();
        p.rect_filled(rect, theme::RADIUS, fill);
        let top = Rect::from_min_size(rect.min, image);
        textures.paint(p, top, &input.thumbnail);
        let mut title = egui::text::LayoutJob::simple_singleline(
            format!("{number}  {name}"),
            FontId::proportional(13.0),
            theme::TEXT,
        );
        title.wrap = egui::text::TextWrapping::truncate_at_width(image.x - 16.0);
        let title = ui.fonts_mut(|f| f.layout_job(title));
        let at = top.left_bottom() + vec2(8.0, (theme::TILE_FOOT - title.size().y) / 2.0);
        p.galley(at, title, theme::TEXT);
        let tally = if input.on_air {
            Some(theme::LIVE)
        } else {
            (snap.preview == Some(input.id)).then_some(theme::PREVIEW)
        };
        if let Some(color) = tally {
            p.rect_stroke(rect, theme::RADIUS, Stroke::new(3.0, color), StrokeKind::Inside);
        }
        if let Some(media) = &input.media {
            let bottom = Rect::from_min_max(rect.left_bottom() - vec2(0.0, theme::TRANSPORT + 2.0), rect.max);
            self.footer(ui, engine, input.id, media, bottom);
            if media.info.as_ref().is_some_and(|i| i.kind == MediaKind::Audio) {
                let area = Rect::from_center_size(top.center(), vec2(56.0, 40.0));
                icons::draw(ui.painter(), area, Icon::Sound, theme::MUTED);
            }
            if let Some(info) = media.info.as_ref().filter(|i| i.kind == MediaKind::Video) {
                response.clone().on_hover_text(format!(
                    "{}×{} · {:.2} {} · {} · {}",
                    info.width,
                    info.height,
                    info.fps,
                    t("i/s", "fps"),
                    if info.hardware { format!("{} GPU", info.codec) } else { info.codec.clone() },
                    clock(info.duration)
                ));
            }
        }
        let mut action = None;
        let hovered = ui.rect_contains_pointer(rect);
        if hovered {
            let corner = Rect::from_min_size(top.right_top() + vec2(-26.0, 4.0), vec2(22.0, 22.0));
            ui.painter().rect_filled(corner, 4, theme::PANEL.gamma_multiply(0.85));
            let mut ui =
                ui.new_child(egui::UiBuilder::new().max_rect(corner.shrink(1.0)).id_salt((input.id, "tune")));
            if icons::button(&mut ui, Icon::Tune, theme::TEXT, t("Régler", "Adjust")).clicked() {
                action = Some(Action::Tune);
            }
        }
        if response.clicked() {
            action = Some(Action::Select);
            engine.send(Command::Preview(Some(input.id)));
        }
        if response.double_clicked() {
            engine.send(Command::Cut);
        }
        response.context_menu(|ui| {
            if ui.button(t("Régler", "Adjust")).clicked() {
                action = Some(Action::Tune);
            }
            // Retirer ce qui est à l'antenne donnerait du noir : jamais par mégarde.
            let button = egui::Button::new(t("Retirer", "Remove"));
            let r = ui.add_enabled(!input.on_air, button);
            if r.on_disabled_hover_text(t("À l'antenne", "On air")).clicked() {
                action = Some(Action::Remove);
            }
        });
        action
    }
}

/// Pied d'une image ou d'un son : sa nature et ce qu'il y a à en savoir.
fn still_footer(ui: &mut egui::Ui, info: &MediaInfo) {
    let (icon, text) = match info.kind {
        MediaKind::Audio => (Icon::Sound, format!("{}  {}", t("Son", "Sound"), clock(info.duration))),
        _ => (Icon::Image, format!("Image  {}×{}", info.width, info.height)),
    };
    let (rect, _) = ui.allocate_exact_size(vec2(14.0, 12.0), Sense::hover());
    icons::draw(ui.painter(), rect, icon, theme::MUTED);
    let label = ui.label(RichText::new(text).color(theme::MUTED).size(11.0));
    if info.kind == MediaKind::Audio {
        label.on_hover_text(t("La lecture du son arrive en 0.4.0", "Sound playback comes in 0.4.0"));
    }
}

const IMAGE_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "tga", "gif", "psd", "avif", "jxl", "exr"];
const SOUND_EXTENSIONS: &[&str] = &["wav", "mp3", "flac", "ogg", "opus", "m4a", "aac", "aif", "aiff", "wma"];
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "mkv", "avi", "webm", "m4v", "mxf", "mts", "m2ts", "ts", "mpg", "mpeg", "wmv", "flv", "vob",
];

/// `1:05` ou `1:02:03`.
fn clock(seconds: f64) -> String {
    let s = seconds.round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
