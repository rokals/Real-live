use crate::i18n::t;
use crate::inputs::Inputs;
use crate::inspector::Inspector;
use crate::mixer::Mixer;
use crate::session::Session;
use crate::settings::{Panel, Settings};
use crate::textures::Textures;
use crate::{theme, update::Updater};
use eframe::egui::{self, Align, Key, Layout, RichText};
use rl_engine::{Command, Engine, Snapshot, SourceSpec, VideoFormat};
use std::path::PathBuf;

pub struct App {
    engine: Engine,
    session: Session,
    mixer: Mixer,
    inputs: Inputs,
    inspector: Inspector,
    settings: Settings,
    panel: Panel,
    updater: Updater,
    textures: Textures,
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
        let mut session = Session::default();
        // `real-live a.mp4 b.mov`, ou « Ouvrir avec » depuis l'explorateur.
        let files: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()).collect();
        if files.is_empty() {
            let bars = session.add(&engine, SourceSpec::Bars);
            engine.send(Command::CutTo(Some(bars)));
        }
        for path in files {
            session.add_file(&engine, path);
        }
        Ok(Self {
            engine,
            session,
            mixer: Mixer::default(),
            inputs: Inputs::default(),
            inspector: Inspector::default(),
            settings,
            panel: Panel::new(format!("{} · {:?}", info.name, info.backend)),
            updater: Updater::new(&cc.egui_ctx),
            textures: Textures::new(rs),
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

    fn shortcuts(&self, ctx: &egui::Context, snap: &Snapshot) {
        // Un champ ou un bouton choisi au clavier garde ses touches.
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(Key::Space) {
                self.engine.send(Command::Cut);
            }
            if i.key_pressed(Key::Enter) {
                self.engine.send(Command::Auto);
            }
            for (n, key) in [Key::F1, Key::F2, Key::F3, Key::F4].into_iter().enumerate() {
                if i.key_pressed(key) && self.session.overlays[n].source.is_some() {
                    self.engine.send(Command::Overlay(n, !snap.overlays[n]));
                }
            }
            // Par le texte et non la touche : sur un clavier AZERTY, les chiffres
            // demandent Maj, mais le pavé numérique passe partout.
            for e in &i.events {
                if let egui::Event::Text(s) = e
                    && let Some(n) = s.parse::<usize>().ok().filter(|n| (1..=9).contains(n))
                    && let Some(item) = self.session.items.get(n - 1)
                {
                    self.engine.send(Command::Preview(Some(item.id)));
                }
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let snap = self.engine.snapshot();
        let ctx = ui.ctx().clone();
        let before = self.settings.clone();
        self.shortcuts(&ctx, &snap);
        for path in self.inputs.collect_files(&ctx) {
            self.session.add_file(&self.engine, path);
        }
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &snap);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("inputs").exact_size(212.0).show(ui, |ui| {
            ui.add_space(6.0);
            self.inputs.show(
                ui,
                &self.engine,
                &mut self.session,
                &snap,
                &mut self.inspector,
                &mut self.textures,
            );
        });
        if self.inspector.is_open() {
            egui::Panel::right("inspector").resizable(false).exact_size(310.0).show(ui, |ui| {
                ui.add_space(6.0);
                self.inspector.show(ui, &self.engine, &mut self.session, &snap);
            });
        }
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(12.0);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let preview = self.mixer.show(ui, &self.engine, &mut self.session, &snap, &mut self.textures);
            self.inspector.handles(ui, preview, &self.engine, &mut self.session, &snap, &self.textures);
        });
        self.panel.record(&snap);
        self.panel.show(&ctx, &self.engine, &snap, &mut self.settings);
        if self.settings != before {
            self.settings.apply(&self.engine);
        }
        self.updater.window(&ctx);
        self.textures.collect();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }
}
