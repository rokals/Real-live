use crate::adder::Adder;
use crate::capture::CaptureDialog;
use crate::console::{self, Console};
use crate::details;
use crate::files::{self, Choice, Files};
use crate::i18n::t;
use crate::inputs;
use crate::inspector::{Ask, Inspector};
use crate::loudness::Levels;
use crate::mixer::Mixer;
use crate::multiview;
use crate::outputs::{Outputs, Windows};
use crate::project::Project;
use crate::record::Recorder;
use crate::resume::{self, Keeper, Later, Show};
use crate::session::{Session, View};
use crate::settings::{Panel, Settings};
use crate::stream::Streams;
use crate::textures::Textures;
use crate::{crash, guardian, memory, record, report, theme, update::Updater};
use eframe::egui::{self, Align, Key, Layout, RichText};
use eframe::wgpu;
use rl_core::Hold;
use rl_engine::{Command, Engine, Mix, Playlist, Snapshot, SourceSpec, VideoFormat};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

/// Largeurs sous lesquelles la barre du haut se serre : les vues passent dans
/// une liste, puis le nom et les chronomètres s'effacent.
const NARROW: f32 = 1360.0;
const TIGHT: f32 = 1150.0;

/// Action qui abandonnerait la session en cours : à confirmer d'abord.
#[derive(Clone, PartialEq)]
enum Leave {
    New,
    Open(PathBuf),
    Quit,
    Restart,
}

pub struct App {
    engine: Engine,
    session: Session,
    mixer: Mixer,
    inspector: Inspector,
    adder: Adder,
    levels: Levels,
    settings: Settings,
    panel: Panel,
    updater: Updater,
    textures: Textures,
    files: Files,
    capture: CaptureDialog,
    multiview: bool,
    outputs: Outputs,
    console: Console,
    recorder: Recorder,
    streams: Streams,
    /// Fichier du projet ouvert, et son contenu tel qu'enregistré.
    path: Option<PathBuf>,
    saved: Project,
    /// Confirmation affichée.
    asking: Option<Leave>,
    /// Suite prévue une fois l'enregistrement fait.
    after_save: Option<Leave>,
    leaving: bool,
    notice: Option<String>,
    keeper: Keeper,
    /// Fin d'une reprise.
    later: Option<Later>,
    /// Show resté ouvert la dernière fois, à proposer.
    unfinished: Option<Box<Show>>,
    /// Bandeau discret après une chute.
    fell: Option<String>,
    /// Erreurs d'affilée de l'interface.
    slips: u32,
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
        rs.device.set_device_lost_callback(|reason, message| {
            // À la fermeture, c'est normal.
            if !matches!(reason, wgpu::DeviceLostReason::Destroyed) {
                log::error!("carte graphique perdue : {message}");
                std::process::exit(guardian::RESTART);
            }
        });
        let keeper = Keeper::new();
        let mut show = Show::load().filter(|_| keeper.alone()).map(Box::new);
        let resuming = guardian::resuming();
        let settings = match &show {
            // Les réglages des dernières secondes n'étaient pas encore enregistrés.
            Some(s) if resuming => s.settings.clone(),
            _ => Settings::load(cc.storage),
        };
        let ctx = cc.egui_ctx.clone();
        let windows = Windows::default();
        let to_redraw = windows.clone();
        let pulse = guardian::Pulse::start();
        let rehearsal = crash::Rehearsal::new();
        let engine = Engine::start(rs.device.clone(), rs.queue.clone(), settings.format, move |interface| {
            pulse.beat();
            rehearsal.step();
            // Les sorties passent toujours, l'interface seulement si on a le temps.
            for id in to_redraw.hold().iter() {
                ctx.request_repaint_of(*id);
            }
            if interface {
                ctx.request_repaint();
            }
        });
        settings.apply(&engine);
        let mut session = Session::default();
        // `real-live a.mp4 b.mov`, ou « Ouvrir avec » depuis l'explorateur.
        let mut project = None;
        for path in std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.is_file()) {
            // Un chemin relatif ne vaudrait plus rien dans un projet enregistré.
            let path = std::path::absolute(&path).unwrap_or(path);
            match files::sort(path) {
                Choice::Open(p) => project = Some(p),
                Choice::Add(p) => _ = session.add_file(&engine, p),
                _ => {}
            }
        }
        let resumed = show.take_if(|_| resuming);
        if session.items.is_empty() && project.is_none() && resumed.is_none() {
            let bars = session.add(&engine, SourceSpec::Bars);
            session.mix(&engine, Mix::CutTo(Some(bars)));
        }
        let saved = Project::capture(&session, &engine.snapshot(), settings.format);
        let mut app = Self {
            outputs: Outputs::new(windows, engine.viewer(), rs.clone()),
            engine,
            session,
            mixer: Mixer::default(),
            inspector: Inspector::default(),
            adder: Adder::default(),
            levels: Levels::default(),
            settings,
            panel: Panel::new(format!("{} · {:?}", info.name, info.backend)),
            updater: Updater::new(&cc.egui_ctx),
            textures: Textures::new(rs),
            files: Files::default(),
            capture: CaptureDialog::default(),
            multiview: false,
            console: Console::default(),
            recorder: Recorder::default(),
            streams: Streams::default(),
            path: None,
            saved,
            asking: None,
            after_save: None,
            leaving: false,
            notice: None,
            keeper,
            later: None,
            unfinished: show,
            fell: resume::take_fall(),
            slips: 0,
        };
        if let Some(s) = resumed {
            app.resume(*s, true);
        } else if let Some(p) = project {
            app.open(p);
        }
        Ok(app)
    }

    /// Reprend un show là où il en était. `at_once` : la chute vient d'avoir lieu,
    /// stream et enregistrement repartent aussi.
    fn resume(&mut self, show: Show, at_once: bool) {
        log::info!("reprise du show");
        self.settings = show.settings.clone();
        self.settings.apply(&self.engine);
        (self.path, self.saved) = (show.path.clone(), show.saved.clone());
        if at_once {
            self.settings.stream.restart(&show.streams);
        }
        let recording = show.recording && at_once;
        self.later = Some(show.apply(&self.engine, &mut self.session));
        if recording {
            self.recorder.start(&self.engine, self.settings.format, &self.session, &self.settings.record);
        }
    }

    /// Après une chute, sans rien bloquer : l'antenne tourne déjà.
    fn banner(&mut self, ui: &mut egui::Ui) {
        let Some(reason) = &self.fell else { return };
        let mut close = false;
        ui.horizontal(|ui| {
            let text = t(
                "Real-Live est tombé et a repris le show tout seul.",
                "Real-Live crashed and resumed the show by itself.",
            );
            ui.colored_label(theme::WARN, text).on_hover_text(reason);
            if ui.button(t("Voir le rapport", "Show the report")).clicked()
                && let Some(f) = report::folder()
            {
                record::show_folder(&f);
            }
            close = ui.button("OK").clicked();
        });
        if close {
            self.fell = None;
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.horizontal(|ui| {
            let width = ui.ctx().content_rect().width();
            let clocks = width > TIGHT;
            if clocks {
                ui.label(RichText::new("REAL-LIVE").strong().size(15.0));
                ui.separator();
            }
            self.file_menu(ui, snap);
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
            let mut view = self.session.view;
            ui.spacing_mut().item_spacing.x = 2.0;
            let views = [
                (
                    View::Single,
                    "PVW · PGM",
                    t("Une réal : aperçu et programme", "One mix: preview and program"),
                ),
                (
                    View::Programs,
                    "PGM 1 · PGM 2",
                    t(
                        "Deux réals en direct : un clic envoie à l'antenne",
                        "Two live mixes: a click goes on air",
                    ),
                ),
                (View::Full, "PVW · PGM 1 · PGM 2", t("Deux réals avec aperçu", "Two mixes with preview")),
            ];
            let choices = |ui: &mut egui::Ui, view: &mut View| {
                for (v, label, hint) in views {
                    ui.selectable_value(view, v, label).on_hover_text(hint);
                }
            };
            // Les trois côte à côte mangeraient les boutons de droite.
            if width > NARROW {
                choices(ui, &mut view);
            } else {
                let label = views.iter().find(|v| v.0 == view).map_or("", |v| v.1);
                egui::ComboBox::from_id_salt("view")
                    .width(170.0)
                    .selected_text(label)
                    .show_ui(ui, |ui| choices(ui, &mut view));
            }
            if view != self.session.view {
                self.session.set_view(&self.engine, view);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                self.updater.button(ui);
                ui.separator();
                if ui.button(t("Réglages", "Settings")).clicked() {
                    self.panel.open = !self.panel.open;
                }
                let label = egui::Button::selectable(self.multiview, "Multiview");
                if ui.add(label).clicked() {
                    self.multiview = !self.multiview;
                }
                let mut sound = egui::Button::selectable(self.console.open, t("Son", "Sound"));
                if let Some(c) = console::alert(snap) {
                    sound = sound.fill(c.gamma_multiply(0.6));
                }
                if ui.add(sound).clicked() {
                    self.console.toggle(ui.ctx());
                }
                let inspector =
                    egui::Button::selectable(self.inspector.is_open(), t("Inspecteur", "Inspector"));
                if ui.add(inspector).clicked() {
                    self.inspector.toggle(snap.mixes[self.session.active].preview);
                }
                self.outputs.button(ui, &self.session);
                self.streams.button(ui, snap, clocks);
                self.recorder.button(ui, snap, &self.settings.record, clocks);
                // Petite fenêtre : les mesures restent dans les réglages.
                let room = ui.available_width();
                if room > 150.0 {
                    self.stats(ui, snap, room > 290.0);
                }
            });
        });
    }

    fn file_menu(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        ui.menu_button(t("Projet", "Project"), |ui| {
            let item = |text, keys| egui::Button::new(text).shortcut_text(keys);
            if ui.add(item(t("Nouveau", "New"), "Ctrl+N")).clicked() {
                self.leave(Leave::New, snap);
            }
            if ui.add(item(t("Ouvrir…", "Open…"), "Ctrl+O")).clicked() {
                self.files.open(ui.ctx());
            }
            let recent: Vec<_> = self.settings.recent.iter().filter(|p| p.exists()).cloned().collect();
            if !recent.is_empty() {
                ui.menu_button(t("Récents", "Recent"), |ui| {
                    for p in recent {
                        let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                        if ui.button(name).on_hover_text(p.display().to_string()).clicked() {
                            self.leave(Leave::Open(p), snap);
                        }
                    }
                });
            }
            ui.separator();
            if ui.add(item(t("Enregistrer", "Save"), "Ctrl+S")).clicked() {
                self.save_project(ui.ctx(), snap);
            }
            if ui.button(t("Enregistrer sous…", "Save as…")).clicked() {
                self.files.save(ui.ctx());
            }
        })
        .response
        .on_hover_text(
            self.path
                .as_ref()
                .map_or(t("Pas encore enregistré", "Not saved yet").into(), |p| p.display().to_string()),
        );
    }

    fn is_dirty(&self, snap: &Snapshot) -> bool {
        Project::capture(&self.session, snap, self.settings.format) != self.saved
    }

    /// Demande confirmation si quelque chose serait perdu ou coupé.
    fn leave(&mut self, what: Leave, snap: &Snapshot) {
        let live = snap.mixes.iter().any(|m| m.program.is_some())
            || self.session.outputs.iter().any(|o| o.on)
            || matches!(what, Leave::Quit | Leave::Restart);
        if live || self.is_dirty(snap) {
            self.asking = Some(what);
        } else {
            self.proceed(what);
        }
    }

    fn proceed(&mut self, what: Leave) {
        match what {
            Leave::New => {
                self.engine.send(Command::Clear);
                self.session = Session::default();
                self.engine.send(Command::SetDual(false));
                self.path = None;
                self.saved = Project::capture(&self.session, &self.engine.snapshot(), self.settings.format);
            }
            Leave::Open(p) => self.open(p),
            Leave::Restart => {
                self.updater.relaunch(self.path.as_deref());
                self.leaving = true;
            }
            Leave::Quit => self.leaving = true,
        }
    }

    fn open(&mut self, path: PathBuf) {
        match Project::load(&path) {
            Ok(p) => {
                log::info!("projet : {}", path.display());
                let missing = p.missing();
                if !missing.is_empty() {
                    self.notice = Some(format!(
                        "{}\n\n{}\n\n{}",
                        t("Fichiers introuvables :", "Missing files:"),
                        missing.join("\n"),
                        t(
                            "Clic droit sur la vignette, puis « Changer de fichier ». Pour une playlist : « Régler », section Liste.",
                            "Right-click the tile, then “Change file”. For a playlist: “Adjust”, List section."
                        )
                    ));
                }
                self.settings.format = p.format;
                self.engine.send(Command::SetFormat(p.format));
                self.saved = p.clone();
                p.apply(&self.engine, &mut self.session);
                self.session.mix(&self.engine, Mix::Preview(self.session.items.first().map(|i| i.id)));
                self.settings.remember(&path);
                self.path = Some(path);
            }
            Err(e) => self.notice = Some(e),
        }
    }

    fn save_project(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        match self.path.clone() {
            Some(p) => self.save_to(p, snap),
            None => self.files.save(ctx),
        }
    }

    fn save_to(&mut self, path: PathBuf, snap: &Snapshot) {
        let project = Project::capture(&self.session, snap, self.settings.format);
        match project.clone().save(&path) {
            Ok(()) => {
                self.saved = project;
                self.settings.remember(&path);
                self.path = Some(path);
                if let Some(next) = self.after_save.take() {
                    self.proceed(next);
                }
            }
            Err(e) => {
                self.after_save = None;
                self.notice = Some(e);
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        if let Some(what) = self.asking.clone() {
            let dirty = self.is_dirty(snap);
            let modal = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(match what {
                    Leave::New => t("Nouveau projet", "New project"),
                    Leave::Open(_) => t("Ouvrir un autre projet", "Open another project"),
                    Leave::Quit => t("Quitter Real-Live", "Quit Real-Live"),
                    Leave::Restart => t("Redémarrer Real-Live", "Restart Real-Live"),
                });
                ui.colored_label(theme::WARN, t("L'antenne sera coupée.", "The program output will stop."));
                let stops = matches!(what, Leave::Quit | Leave::Restart);
                if stops && self.streams.is_running() {
                    let text = t("Le stream s'arrêtera.", "The stream will stop.");
                    ui.colored_label(theme::WARN, text);
                }
                if stops && self.recorder.is_running(snap) {
                    let text = t(
                        "L'enregistrement s'arrêtera ; ce qui est déjà enregistré est gardé.",
                        "Recording will stop; what is already recorded is kept.",
                    );
                    ui.colored_label(theme::WARN, text);
                }
                if dirty {
                    ui.label(t(
                        "Des changements du projet ne sont pas enregistrés.",
                        "Some project changes are not saved.",
                    ));
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if dirty && ui.button(t("Enregistrer le projet", "Save the project")).clicked() {
                        self.asking = None;
                        self.after_save = Some(what.clone());
                        self.save_project(ui.ctx(), snap);
                    }
                    let go = match (&what, dirty) {
                        (Leave::Quit, true) => t("Quitter sans enregistrer", "Quit without saving"),
                        (Leave::Quit, false) => t("Quitter", "Quit"),
                        (Leave::Restart, true) => t("Redémarrer sans enregistrer", "Restart without saving"),
                        (Leave::Restart, false) => t("Redémarrer", "Restart"),
                        (_, true) => t("Ne pas enregistrer", "Don't save"),
                        (_, false) => t("Continuer", "Continue"),
                    };
                    if ui.button(go).clicked() {
                        self.asking = None;
                        self.proceed(what);
                    }
                    if ui.button(t("Annuler", "Cancel")).clicked() {
                        self.asking = None;
                    }
                });
            });
            if modal.should_close() {
                self.asking = None;
            }
        }
        if let Some(show) = self.unfinished.take() {
            let (mut resume, mut forget) = (false, false);
            egui::Modal::new(egui::Id::unique("unfinished")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(t("Reprendre le dernier show ?", "Resume the last show?"));
                ui.label(t(
                    "Real-Live ne s'était pas fermé normalement. Entrées, antenne et sorties peuvent revenir comme elles étaient ; stream et enregistrement restent à relancer.",
                    "Real-Live did not close normally. Inputs, program and outputs can come back as they were; streaming and recording must be started again.",
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    resume = ui.button(t("Reprendre", "Resume")).clicked();
                    forget = ui.button(t("Repartir à neuf", "Start fresh")).clicked();
                });
            });
            if resume {
                self.resume(*show, false);
            } else if !forget {
                self.unfinished = Some(show);
            }
        }
        if let Some(text) = &self.notice {
            let mut close = false;
            let modal = egui::Modal::new(egui::Id::unique("notice")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(text);
                ui.add_space(8.0);
                close = ui.button("OK").clicked();
            });
            if close || modal.should_close() {
                self.notice = None;
            }
        }
    }

    fn stats(&self, ui: &mut egui::Ui, snap: &Snapshot, all: bool) {
        let s = snap.stats;
        if !self.engine.is_alive() {
            ui.colored_label(theme::LIVE, t("MOTEUR ARRÊTÉ", "ENGINE STOPPED"));
            return;
        }
        if all {
            let ram = memory::used() >> 20;
            ui.colored_label(theme::MUTED, format!("{ram} Mo"));
            let budget = 1000.0 / snap.format.rate.fps() as f32;
            let busy = if s.work_ms_max > budget { theme::WARN } else { theme::MUTED };
            ui.colored_label(busy, format!("{:.1} ms", s.work_ms))
                .on_hover_text(format!("max {:.1} ms / {budget:.1} ms", s.work_ms_max));
        }
        let lost = if s.dropped > 0 { theme::WARN } else { theme::MUTED };
        ui.colored_label(lost, format!("{} {}", s.dropped, t("perdues", "dropped")));
        ui.label(format!("{:.2} {}", s.fps, t("i/s", "fps")));
    }

    fn shortcuts(&mut self, ctx: &egui::Context, snap: &Snapshot, view: View) {
        if self.asking.is_some() || self.notice.is_some() || self.unfinished.is_some() {
            return;
        }
        let command = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key));
        if command(Key::S) {
            self.save_project(ctx, snap);
        }
        if command(Key::O) {
            self.files.open(ctx);
        }
        if command(Key::N) {
            self.leave(Leave::New, snap);
        }
        // Un champ ou un bouton choisi au clavier garde ses touches.
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(Key::Space) {
                self.session.mix(&self.engine, Mix::Cut);
            }
            if i.key_pressed(Key::Enter) {
                self.session.mix(&self.engine, Mix::Auto);
            }
            if i.key_pressed(Key::R) && self.session.view != View::Single {
                self.session.active = 1 - self.session.active;
            }
            for (n, key) in [Key::F1, Key::F2, Key::F3, Key::F4].into_iter().enumerate() {
                if i.key_pressed(key) && self.session.setup().overlays[n].source.is_some() {
                    let on = snap.mixes[self.session.active].overlays[n];
                    self.session.mix(&self.engine, Mix::Overlay(n, !on));
                }
            }
            // Par le texte et non la touche : sur un clavier AZERTY, les chiffres
            // demandent Maj, mais le pavé numérique passe partout.
            for e in &i.events {
                if let egui::Event::Text(s) = e
                    && let Some(n) = s.parse::<usize>().ok().filter(|n| (1..=9).contains(n))
                    && let Some(item) = self.session.items.get(n - 1)
                {
                    self.session.pick(&self.engine, view, item.id);
                }
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !self.engine.is_alive() {
            log::error!("le moteur s'est arrêté");
            std::process::exit(guardian::RESTART);
        }
        // Une erreur dans un panneau ne doit pas emporter l'antenne.
        let drawn = catch_unwind(AssertUnwindSafe(|| self.draw(ui, frame)));
        self.slips = if drawn.is_ok() { 0 } else { self.slips + 1 };
        if self.slips > 20 {
            std::process::exit(guardian::RESTART);
        }
    }

    fn on_exit(&mut self) {
        self.keeper.finish();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.settings.save(storage);
    }
}

impl App {
    fn draw(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let snap = self.engine.snapshot();
        let ctx = ui.ctx().clone();
        let before = self.settings.clone();
        // Régler une image demande de la voir en aperçu.
        let view = match self.session.view {
            View::Programs if self.inspector.is_busy() => View::Full,
            v => v,
        };
        self.shortcuts(&ctx, &snap, view);
        for choice in self.files.collect(&ctx) {
            match choice {
                Choice::Add(p) => {
                    self.settings.remember_media(&p);
                    let id = self.session.add_file(&self.engine, p);
                    self.inspector.follow(id);
                }
                Choice::Replace(id, p) => {
                    self.settings.remember_media(&p);
                    self.session.replace(&self.engine, id, SourceSpec::File(p));
                }
                Choice::List(Some(id), f) => self.session.extend_list(&self.engine, id, f),
                Choice::List(None, files) => {
                    let list = SourceSpec::List(Playlist { files, ..Default::default() });
                    let id = self.session.add(&self.engine, list);
                    self.session.mix(&self.engine, Mix::Preview(Some(id)));
                    self.inspector.open(id);
                }
                Choice::Open(p) => self.leave(Leave::Open(p), &snap),
                Choice::Save(p) => self.save_to(p, &snap),
                // Ne pas quitter plus tard, au prochain enregistrement.
                Choice::SaveCancelled => self.after_save = None,
                Choice::Folder(p) => self.settings.record.set_folder(p),
            }
        }
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui, &snap);
            self.banner(ui);
            ui.add_space(4.0);
        });
        if self.inspector.is_open() {
            let mut context = details::Context {
                snap: &snap,
                files: &self.files,
                settings: &mut self.settings,
                levels: &mut self.levels,
            };
            let (engine, session, inspector) = (&self.engine, &mut self.session, &mut self.inspector);
            let ask = if context.settings.inspector_apart {
                inspector.window(&ctx, engine, session, &mut context)
            } else {
                let panel = egui::Panel::right("inspector").resizable(false).exact_size(340.0);
                panel
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        inspector.show(ui, engine, session, &mut context)
                    })
                    .inner
            };
            if let Some(Ask::Replace(id)) = ask
                && let Some(item) = self.session.items.iter().find(|i| i.id == id)
            {
                inputs::replace(&ctx, item, &self.files, &mut self.capture);
            }
        }
        let inputs = egui::Panel::bottom("inputs").exact_size(212.0).show(ui, |ui| {
            ui.add_space(6.0);
            inputs::show(
                ui,
                &self.engine,
                &mut self.session,
                &snap,
                view,
                &self.files,
                &mut self.capture,
                &mut self.inspector,
                &mut self.adder,
                &mut self.textures,
            );
        });
        let above = inputs.response.rect.top();
        let recent = &self.settings.media;
        let added = self.adder.show(&ctx, above, &self.engine, &mut self.session, &self.files, recent);
        if let Some(added) = added {
            if added.tune {
                self.inspector.open(added.id);
            }
            self.inspector.follow(added.id);
            if added.microphone {
                self.console.open(&ctx);
            }
        }
        if self.console.open {
            let panel = egui::Panel::right("console").resizable(true).default_size(300.0);
            panel.size_range(160.0..=900.0).show(ui, |ui| {
                ui.add_space(6.0);
                self.console.show(ui, &self.engine, &mut self.session, &snap, &mut self.settings);
            });
        }
        let background = egui::Frame::new().fill(theme::BG).inner_margin(12.0);
        egui::CentralPanel::default().frame(background).show(ui, |ui| {
            let preview =
                self.mixer.show(ui, &self.engine, &mut self.session, &snap, view, &mut self.textures);
            if let Some(p) = preview {
                self.inspector.handles(ui, p, &self.engine, &mut self.session, &snap, &self.textures);
            }
        });
        self.panel.record(&snap);
        self.panel.show(&ctx, &self.engine, &snap, &mut self.settings);
        if self.settings != before {
            self.settings.apply(&self.engine);
        }
        self.outputs.panel(&ctx, &mut self.session, &snap);
        self.outputs.update(&ctx, frame, &self.engine, &mut self.session);
        let record = &mut self.settings.record;
        self.recorder.window(&ctx, &self.engine, &mut self.session, &snap, &self.files, record);
        let stream = &mut self.settings.stream;
        self.streams.window(&ctx, &self.engine, &self.session, &snap, stream);
        self.console.window(&ctx, &self.engine, &mut self.session, &snap);
        self.capture.show(&ctx, &self.engine, &mut self.session);
        self.levels.update(&ctx, &self.engine, &mut self.session);
        self.updater.window(&ctx);
        if self.updater.take_restart() {
            self.leave(Leave::Restart, &snap);
        }
        if self.multiview {
            self.multiview = multiview::window(&ctx, &mut self.session, &snap, &mut self.textures);
        }
        self.engine.send(Command::Monitoring(self.multiview));
        // Fermer la fenêtre couperait l'antenne : on demande toujours.
        if ctx.input(|i| i.viewport().close_requested()) && !self.leaving {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.leave(Leave::Quit, &snap);
        }
        self.dialogs(&ctx, &snap);
        if self.leaving {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.textures.collect();
        if self.later.as_ref().is_some_and(|l| l.step(&self.engine)) {
            self.later = None;
        }
        // Rien à noter tant que la réponse ou la reprise n'est pas finie.
        if self.unfinished.is_none() && self.later.is_none() && !self.leaving {
            let (settings, session, path) = (&self.settings, &self.session, self.path.as_deref());
            let (saved, recording) = (&self.saved, self.recorder.is_running(&snap));
            self.keeper.update(|| {
                let mut show = Show::capture(settings, session, &snap, path, saved);
                (show.recording, show.streams) = (recording, settings.stream.running());
                show
            });
        }
    }
}
