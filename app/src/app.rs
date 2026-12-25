use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::settings::{Panel, Settings};
use crate::{theme, update::Updater};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui::{self, Align, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, vec2};
use eframe::wgpu;
use rl_engine::{
    Command, Engine, InputId, InputInfo, MediaInfo, MediaKind, Phase, Snapshot, SourceSpec, Status,
    VideoFormat,
};
use std::collections::HashMap;
use std::path::PathBuf;

pub struct App {
    engine: Engine,
    settings: Settings,
    panel: Panel,
    updater: Updater,
    textures: Textures,
    render_state: eframe::egui_wgpu::RenderState,
    picked: (Sender<PathBuf>, Receiver<PathBuf>),
}

/// Textures du moteur connues de l'interface ; suivies pour ne rien laisser fuir.
#[derive(Default)]
struct Textures {
    known: HashMap<wgpu::TextureView, (egui::TextureId, bool)>,
}

impl Textures {
    fn get(&mut self, rs: &eframe::egui_wgpu::RenderState, view: &wgpu::TextureView) -> egui::TextureId {
        let entry = self.known.entry(view.clone()).or_insert_with(|| {
            let filter = wgpu::FilterMode::Linear;
            (rs.renderer.write().register_native_texture(&rs.device, view, filter), true)
        });
        entry.1 = true;
        entry.0
    }

    /// Libère ce qui n'a pas servi depuis l'appel précédent.
    fn collect(&mut self, rs: &eframe::egui_wgpu::RenderState) {
        self.known.retain(|_, (id, used)| {
            if !*used {
                rs.renderer.write().free_texture(id);
            }
            std::mem::take(used)
        });
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Result<Self, String> {
        theme::apply(&cc.egui_ctx);
        let rs = cc.wgpu_render_state.clone().ok_or("aucune carte graphique compatible")?;
        let info = rs.adapter.get_info();
        log::info!("GPU : {} ({:?}, pilote {})", info.name, info.backend, info.driver_info);
        rs.device.on_uncaptured_error(std::sync::Arc::new(|e| {
            let message = e.to_string();
            // Redimensionnement pendant que le moteur dessine : wgpu refuse une
            // fois, l'affichage réessaie à l'image suivante. Sans conséquence.
            if message.contains("GPU to come idle") {
                log::debug!("GPU : {message}");
            } else {
                log::error!("GPU : {message}");
            }
        }));
        let settings = Settings::load(cc.storage);
        let ctx = cc.egui_ctx.clone();
        let engine = Engine::start(rs.device.clone(), rs.queue.clone(), settings.format, move || {
            ctx.request_repaint()
        });
        settings.apply(&engine);
        // `real-live a.mp4 b.mov`, ou « Ouvrir avec » depuis l'explorateur.
        let files: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
        if files.is_empty() {
            let bars = engine.add(SourceSpec::Bars);
            engine.send(Command::Cut(Some(bars)));
        }
        for path in files {
            engine.add(SourceSpec::File(path));
        }
        Ok(Self {
            engine,
            settings,
            panel: Panel::new(format!("{} · {:?}", info.name, info.backend)),
            updater: Updater::new(&cc.egui_ctx),
            textures: Textures::default(),
            render_state: rs,
            picked: crossbeam_channel::unbounded(),
        })
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("REAL-LIVE").strong().size(15.0));
            ui.separator();
            let format = &mut self.settings.format;
            egui::ComboBox::from_id_salt("format")
                .selected_text(format.label())
                .show_ui(ui, |ui| {
                    for f in VideoFormat::PRESETS {
                        ui.selectable_value(format, f, f.label());
                    }
                })
                .response
                .on_hover_text(t("Format du programme", "Program format"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.updater.button(ui);
                ui.separator();
                if ui.button(t("Réglages", "Settings")).clicked() {
                    self.panel.open = !self.panel.open;
                }
                self.stats(ui, snap);
            });
        });
    }

    fn stats(&self, ui: &mut egui::Ui, snap: &Snapshot) {
        let s = snap.stats;
        if !self.engine.is_alive() {
            ui.colored_label(theme::LIVE, t("MOTEUR ARRÊTÉ", "ENGINE STOPPED"));
            return;
        }
        let ram = memory_stats::memory_stats().map_or(0, |m| m.physical_mem / (1 << 20));
        ui.colored_label(theme::MUTED, format!("{ram} Mo"));
        let budget = 1000.0 / snap.format.rate.fps() as f32;
        let busy = if s.work_ms_max > budget { theme::WARN } else { theme::MUTED };
        ui.colored_label(busy, format!("{:.1} ms", s.work_ms))
            .on_hover_text(format!("max {:.1} ms / {budget:.1} ms", s.work_ms_max));
        let lost = if s.dropped > 0 { theme::WARN } else { theme::MUTED };
        ui.colored_label(lost, format!("{} {}", s.dropped, t("perdues", "dropped")));
        ui.label(format!("{:.2} {}", s.fps, t("i/s", "fps")));
    }

    fn inputs(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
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
                if ui.button(t("Mire animée", "Test bars")).clicked() {
                    self.engine.add(SourceSpec::Bars);
                }
                ui.menu_button(t("Couleur", "Color"), |ui| {
                    for (name, c) in colors() {
                        if ui.button(name).clicked() {
                            self.engine.add(SourceSpec::Color(c));
                        }
                    }
                });
            });
            if ui.button(t("Noir", "Black")).clicked() {
                self.engine.send(Command::Cut(None));
            }
        });
        egui::ScrollArea::horizontal().auto_shrink(false).show(ui, |ui| {
            ui.horizontal_top(|ui| {
                for (n, input) in snap.inputs.iter().enumerate() {
                    self.tile(ui, n + 1, input, snap.program == Some(input.id));
                }
            });
        });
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

    fn add_files(&self, ctx: &egui::Context) {
        let dropped =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>());
        for path in self.picked.1.try_iter().chain(dropped).filter(|p| p.is_file()) {
            self.engine.add(SourceSpec::File(path));
        }
    }

    /// Pied de vignette : seules les vidéos ont des commandes de lecture.
    fn footer(&self, ui: &mut egui::Ui, id: InputId, media: &Status, rect: Rect) {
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
                self.engine.send(Command::Play(id, !media.playing));
            }
            let color = if media.looping { theme::ACCENT } else { theme::MUTED };
            if icons::button(ui, Icon::Loop, color, t("Boucle", "Loop")).clicked() {
                self.engine.send(Command::Loop(id, !media.looping));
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
                        self.engine.send(Command::Seek(id, to * info.duration));
                    }
                }
            });
        });
    }

    fn tile(&mut self, ui: &mut egui::Ui, number: usize, input: &InputInfo, live: bool) {
        let image = vec2(theme::TILE_W, theme::TILE_W * 9.0 / 16.0);
        let (rect, response) =
            ui.allocate_exact_size(image + vec2(0.0, theme::TILE_FOOT + theme::TRANSPORT), Sense::click());
        let fill = if response.hovered() { theme::CARD_HOVER } else { theme::CARD };
        let p = ui.painter();
        p.rect_filled(rect, theme::RADIUS, fill);
        let texture = self.textures.get(&self.render_state, &input.thumbnail);
        let top = Rect::from_min_size(rect.min, image);
        p.image(texture, top, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
        let mut title = egui::text::LayoutJob::simple_singleline(
            format!("{number}  {}", name(&input.spec)),
            FontId::proportional(13.0),
            theme::TEXT,
        );
        title.wrap = egui::text::TextWrapping::truncate_at_width(image.x - 16.0);
        let title = ui.fonts_mut(|f| f.layout_job(title));
        p.galley(
            top.left_bottom() + vec2(8.0, (theme::TILE_FOOT - title.size().y) / 2.0),
            title,
            theme::TEXT,
        );
        if live {
            p.rect_stroke(rect, theme::RADIUS, Stroke::new(3.0, theme::LIVE), egui::StrokeKind::Inside);
        }
        if let Some(media) = &input.media {
            let bottom = Rect::from_min_max(rect.left_bottom() - vec2(0.0, theme::TRANSPORT + 2.0), rect.max);
            self.footer(ui, input.id, media, bottom);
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
        if response.clicked() {
            self.engine.send(Command::Cut(Some(input.id)));
        }
        response.context_menu(|ui| {
            if ui.button(t("Retirer", "Remove")).clicked() {
                self.engine.send(Command::Remove(input.id));
            }
        });
    }

    fn program(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let area = ui.available_rect_before_wrap();
        let aspect = snap.format.aspect();
        let size = vec2(area.width().min(area.height() * aspect), area.height().min(area.width() / aspect));
        let rect = Rect::from_center_size(area.center(), size);
        let texture = self.textures.get(&self.render_state, &snap.program_view);
        let p = ui.painter();
        let uv = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        p.image(texture, rect, uv, Color32::WHITE);
        p.rect_stroke(rect, 0, Stroke::new(2.0, theme::LIVE), egui::StrokeKind::Outside);
    }

    fn shortcuts(&self, ctx: &egui::Context, snap: &Snapshot) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // Par le texte et non la touche : sur un clavier AZERTY, les chiffres
        // demandent Maj, mais le pavé numérique passe partout.
        let digits: Vec<InputId> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(s) => s.parse::<usize>().ok().filter(|n| (1..=9).contains(n)),
                    _ => None,
                })
                .filter_map(|n| snap.inputs.get(n - 1).map(|i| i.id))
                .collect()
        });
        for id in digits {
            self.engine.send(Command::Cut(Some(id)));
        }
    }
}

fn colors() -> [(&'static str, [u8; 3]); 4] {
    [
        (t("Blanc", "White"), [255; 3]),
        (t("Vert incrustation", "Key green"), [0, 177, 64]),
        (t("Bleu", "Blue"), [0, 71, 187]),
        (t("Rouge", "Red"), [200, 16, 46]),
    ]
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

fn name(spec: &SourceSpec) -> String {
    match spec {
        SourceSpec::File(path) => path.file_stem().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        SourceSpec::Bars => t("Mire", "Bars").into(),
        SourceSpec::Color(c) => {
            colors().iter().find(|k| k.1 == *c).map_or_else(|| format!("{c:?}"), |k| k.0.into())
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = self.engine.snapshot();
        let ctx = ui.ctx().clone();
        let before = self.settings.clone();
        self.shortcuts(&ctx, &snap);
        self.add_files(&ctx);
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &snap);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("inputs").exact_size(212.0).show(ui, |ui| {
            ui.add_space(6.0);
            self.inputs(ui, &snap);
        });
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(12.0);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.program(ui, &snap));
        self.panel.record(&snap);
        self.panel.show(&ctx, &self.engine, &snap, &mut self.settings);
        if self.settings != before {
            self.settings.apply(&self.engine);
        }
        self.updater.window(&ctx);
        self.textures.collect(&self.render_state);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }
}
