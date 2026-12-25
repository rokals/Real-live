use crate::i18n::t;
use crate::{theme, update::Updater};
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, vec2};
use eframe::wgpu;
use rl_engine::{Command, Engine, InputId, InputInfo, Snapshot, SourceSpec, VideoFormat};
use std::collections::HashMap;

pub struct App {
    engine: Engine,
    updater: Updater,
    textures: Textures,
    render_state: eframe::egui_wgpu::RenderState,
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
        let format = cc
            .storage
            .and_then(|s| s.get_string("format"))
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|f| VideoFormat::PRESETS.contains(f))
            .unwrap_or_default();
        let ctx = cc.egui_ctx.clone();
        let engine =
            Engine::start(rs.device.clone(), rs.queue.clone(), format, move || ctx.request_repaint());
        let first = engine.add(SourceSpec::Bars);
        engine.send(Command::Cut(Some(first)));
        Ok(Self {
            engine,
            updater: Updater::new(&cc.egui_ctx),
            textures: Textures::default(),
            render_state: rs,
        })
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("REAL-LIVE").strong().size(15.0));
            ui.separator();
            let mut format = snap.format;
            egui::ComboBox::from_id_salt("format")
                .selected_text(format.label())
                .show_ui(ui, |ui| {
                    for f in VideoFormat::PRESETS {
                        ui.selectable_value(&mut format, f, f.label());
                    }
                })
                .response
                .on_hover_text(t("Format du programme", "Program format"));
            if format != snap.format {
                self.engine.send(Command::SetFormat(format));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.updater.button(ui);
                ui.separator();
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

    fn tile(&mut self, ui: &mut egui::Ui, number: usize, input: &InputInfo, live: bool) {
        let image = vec2(theme::TILE_W, theme::TILE_W * 9.0 / 16.0);
        let (rect, response) = ui.allocate_exact_size(image + vec2(0.0, 26.0), Sense::click());
        let fill = if response.hovered() { theme::CARD_HOVER } else { theme::CARD };
        let p = ui.painter();
        p.rect_filled(rect, theme::RADIUS, fill);
        let texture = self.textures.get(&self.render_state, &input.thumbnail);
        let top = Rect::from_min_size(rect.min, image);
        p.image(texture, top, Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
        p.text(
            rect.left_bottom() + vec2(8.0, -13.0),
            Align2::LEFT_CENTER,
            format!("{number}  {}", name(&input.spec)),
            FontId::proportional(13.0),
            theme::TEXT,
        );
        if live {
            p.rect_stroke(rect, theme::RADIUS, Stroke::new(3.0, theme::LIVE), egui::StrokeKind::Inside);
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

fn name(spec: &SourceSpec) -> String {
    match spec {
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
        self.shortcuts(&ctx, &snap);
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &snap);
            ui.add_space(4.0);
        });
        egui::Panel::bottom("inputs").exact_size(190.0).show(ui, |ui| {
            ui.add_space(6.0);
            self.inputs(ui, &snap);
        });
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(12.0);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| self.program(ui, &snap));
        self.updater.window(&ctx);
        self.textures.collect(&self.render_state);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        if let Ok(s) = serde_json::to_string(&self.engine.snapshot().format) {
            storage.set_string("format", s);
        }
    }
}
