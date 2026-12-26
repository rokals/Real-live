//! Réglages conservés d'un lancement à l'autre, et panneau de mesures.
use crate::i18n::t;
use crate::theme;
use crate::{record, stream};
use eframe::egui::{self, Rect, RichText, Sense, Shape, Stroke, pos2, vec2};
use rl_engine::{Command, DEFAULT_BUDGET, Engine, Listen, Snapshot, SpeakerConfig, VideoFormat};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const KEY: &str = "settings";
/// Points gardés pour la courbe.
const HISTORY: usize = 240;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub format: VideoFormat,
    pub budget_mb: usize,
    pub hardware_decoding: bool,
    /// Projets récents, du plus neuf au plus vieux.
    pub recent: Vec<PathBuf>,
    /// Médias récents, de même.
    pub media: Vec<PathBuf>,
    /// Niveau visé pour les médias, en LUFS.
    pub loudness: f32,
    /// Inspecteur dans sa propre fenêtre.
    pub inspector_apart: bool,
    /// Cartes son : elles dépendent de la machine, pas du projet.
    pub speakers: Vec<SpeakerConfig>,
    pub record: record::Preferences,
    pub stream: stream::Preferences,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            format: VideoFormat::default(),
            budget_mb: DEFAULT_BUDGET >> 20,
            hardware_decoding: false,
            recent: Vec::new(),
            media: Vec::new(),
            loudness: -16.0,
            inspector_apart: false,
            speakers: vec![SpeakerConfig { device: None, from: Listen::Monitor }],
            record: Default::default(),
            stream: Default::default(),
        }
    }
}

impl Settings {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut s: Self = storage
            .and_then(|s| s.get_string(KEY))
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !VideoFormat::PRESETS.contains(&s.format) {
            s.format = VideoFormat::default();
        }
        s.budget_mb = s.budget_mb.clamp(64, 8192);
        s
    }

    pub fn remember(&mut self, project: &Path) {
        self.recent.retain(|p| p != project);
        self.recent.insert(0, project.to_path_buf());
        self.recent.truncate(8);
    }

    pub fn remember_media(&mut self, file: &Path) {
        self.media.retain(|p| p != file);
        self.media.insert(0, file.to_path_buf());
        self.media.truncate(40);
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        if let Ok(s) = serde_json::to_string(self) {
            storage.set_string(KEY, s);
        }
    }

    pub fn apply(&self, engine: &Engine) {
        engine.send(Command::SetFormat(self.format));
        engine.send(Command::SetBudget(self.budget_mb << 20));
        engine.send(Command::SetHardwareDecoding(self.hardware_decoding));
        engine.send(Command::SetSpeakers(self.speakers.clone()));
    }
}

pub struct Panel {
    pub open: bool,
    gpu: String,
    last_frame: u64,
    history: VecDeque<f32>,
}

impl Panel {
    pub fn new(gpu: String) -> Self {
        Self { open: false, gpu, last_frame: 0, history: VecDeque::with_capacity(HISTORY) }
    }

    /// Relève la mesure de la dernière image, panneau ouvert ou non.
    pub fn record(&mut self, snap: &Snapshot) {
        if std::mem::replace(&mut self.last_frame, snap.stats.frames) != snap.stats.frames {
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(snap.stats.last_ms);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, engine: &Engine, snap: &Snapshot, settings: &mut Settings) {
        let mut open = self.open;
        egui::Window::new(t("Réglages et mesures", "Settings and stats"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos([820.0, 60.0])
            .show(ctx, |ui| {
                ui.set_width(380.0);
                self.options(ui, settings);
                ui.separator();
                self.stats(ui, engine, snap);
            });
        self.open = open;
    }

    fn options(&self, ui: &mut egui::Ui, settings: &mut Settings) {
        ui.label(t("Mémoire pour les vidéos en avance", "Memory for buffered video"));
        ui.spacing_mut().slider_width = 270.0;
        ui.add(egui::Slider::new(&mut settings.budget_mb, 64..=4096).step_by(64.0).suffix(" Mo"));
        ui.checkbox(
            &mut settings.hardware_decoding,
            t("Décoder avec la carte graphique (expérimental)", "Decode on the graphics card (experimental)"),
        );
        ui.colored_label(
            theme::MUTED,
            t("S'applique aux vidéos ajoutées ensuite.", "Applies to videos added from now on."),
        );
    }

    fn stats(&self, ui: &mut egui::Ui, engine: &Engine, snap: &Snapshot) {
        let s = snap.stats;
        let budget = 1000.0 / snap.format.rate.fps() as f32;
        ui.label(t("Temps de travail par image", "Work time per frame"));
        self.graph(ui, budget);
        egui::Grid::new("stats").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
            let mut row = |name: &str, value: String| {
                ui.colored_label(theme::MUTED, name);
                ui.label(RichText::new(value).monospace());
                ui.end_row();
            };
            row(
                t("Travail moyen / max", "Work avg / max"),
                format!("{:.1} / {:.1} ms", s.work_ms, s.work_ms_max),
            );
            row(t("Temps disponible", "Time available"), format!("{budget:.1} ms"));
            row(t("Retard d'horloge max", "Max clock delay"), format!("{:.2} ms", s.jitter_ms));
            row(t("Cadence de l'interface", "Interface rate"), format!("1 / {}", s.ui_divider));
            row(t("Images rendues", "Frames rendered"), s.frames.to_string());
            row(t("Images perdues", "Frames dropped"), s.dropped.to_string());
            let late: u64 = snap.inputs.iter().filter_map(|i| i.media.as_ref()).map(|m| m.late).sum();
            row(t("Images vidéo en retard", "Late video frames"), late.to_string());
            row(
                t("Vidéos en avance", "Buffered video"),
                format!("{} / {} Mo", s.buffered >> 20, s.budget >> 20),
            );
            let ram = memory_stats::memory_stats().map_or(0, |m| m.physical_mem >> 20);
            row(t("RAM du logiciel", "Process RAM"), format!("{ram} Mo"));
        });
        ui.colored_label(theme::MUTED, &self.gpu);
        if ui.button(t("Remettre à zéro", "Reset")).clicked() {
            engine.send(Command::ResetStats);
        }
    }

    /// Courbe ; le trait orange est la limite à ne pas dépasser.
    fn graph(&self, ui: &mut egui::Ui, budget: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 4, theme::BG);
        let top = budget * 1.5;
        let y = |ms: f32| rect.bottom() - (ms / top).min(1.0) * rect.height();
        let step = rect.width() / (HISTORY - 1) as f32;
        let points = self.history.iter().enumerate().map(|(i, v)| pos2(rect.left() + i as f32 * step, y(*v)));
        p.add(Shape::line(points.collect(), Stroke::new(1.5, theme::ACCENT)));
        let limit = Rect::from_x_y_ranges(rect.x_range(), y(budget)..=y(budget));
        p.line_segment([limit.left_top(), limit.right_top()], Stroke::new(1.0, theme::WARN));
    }
}
