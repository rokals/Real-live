//! Mise à jour côté interface. Tout le travail se fait hors du fil d'affichage.
use crate::i18n::t;
use crate::theme;
use eframe::egui;
use rl_update::Release;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
enum State {
    Idle,
    Available(Release),
    Downloading(f32),
    Installed(String),
    Failed(Release, String),
}

pub struct Updater {
    state: Arc<Mutex<State>>,
    /// Chemin noté au départ : après l'échange des fichiers, le système
    /// désigne l'ancien exécutable.
    exe: Option<PathBuf>,
    open: bool,
    restart: bool,
}

impl Updater {
    pub fn new(ctx: &egui::Context) -> Self {
        let state = Arc::new(Mutex::new(State::Idle));
        if let Ok(dir) = rl_update::install_dir() {
            rl_update::cleanup(&dir);
        }
        let (shared, ctx) = (state.clone(), ctx.clone());
        std::thread::spawn(move || match rl_update::check(env!("CARGO_PKG_VERSION")) {
            Ok(Some(r)) => {
                log::info!("version {} disponible", r.version);
                *shared.lock().unwrap() = State::Available(r);
                ctx.request_repaint();
            }
            Ok(None) => log::info!("à jour"),
            Err(e) => log::warn!("recherche de mise à jour : {e}"),
        });
        Self { state, exe: std::env::current_exe().ok(), open: false, restart: false }
    }

    fn start(&self, release: Release, ctx: &egui::Context) {
        *self.state.lock().unwrap() = State::Downloading(0.0);
        let (state, ctx) = (self.state.clone(), ctx.clone());
        std::thread::spawn(move || {
            let progress = |p| {
                *state.lock().unwrap() = State::Downloading(p);
                ctx.request_repaint();
            };
            let result = rl_update::download(&release, progress)
                .and_then(|data| rl_update::install(&data, &rl_update::install_dir()?));
            *state.lock().unwrap() = match result {
                Ok(()) => {
                    log::info!("version {} installée", release.version);
                    State::Installed(release.version)
                }
                Err(e) => {
                    log::error!("mise à jour : {e}");
                    State::Failed(release, e)
                }
            };
            ctx.request_repaint();
        });
    }

    /// Vrai une fois, quand l'utilisateur a demandé le redémarrage.
    pub fn take_restart(&mut self) -> bool {
        std::mem::take(&mut self.restart)
    }

    /// Lance la nouvelle version, sur le même projet.
    pub fn relaunch(&self, project: Option<&Path>) {
        if let Some(exe) = &self.exe
            && let Err(e) = std::process::Command::new(exe).args(project).spawn()
        {
            log::error!("redémarrage : {e}");
        }
    }

    /// Bouton de la barre du haut ; discret tant qu'il n'y a rien de nouveau.
    pub fn button(&mut self, ui: &mut egui::Ui) {
        let state = self.state.lock().unwrap().clone();
        let version = concat!("v", env!("CARGO_PKG_VERSION"));
        match state {
            State::Idle => {
                ui.colored_label(theme::MUTED, version);
            }
            State::Downloading(p) => {
                ui.add(egui::ProgressBar::new(p).desired_width(120.0).show_percentage());
            }
            State::Available(_) | State::Installed(_) | State::Failed(..) => {
                let text = t("Mise à jour", "Update");
                if ui.button(egui::RichText::new(text).color(theme::ACCENT)).clicked() {
                    self.open = !self.open;
                }
            }
        }
    }

    pub fn window(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let state = self.state.lock().unwrap().clone();
        let mut open = true;
        egui::Window::new(t("Mise à jour", "Update"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(440.0);
                match state {
                    State::Available(r) => {
                        ui.heading(format!("Real-Live {}", r.version));
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            ui.label(&r.notes);
                        });
                        if ui.button(t("Télécharger et installer", "Download and install")).clicked() {
                            self.start(r, ctx);
                        }
                    }
                    State::Installed(v) => {
                        ui.label(format!("Real-Live {v} {}", t("est installé.", "is installed.")));
                        ui.colored_label(
                            theme::WARN,
                            t("Redémarrer coupe la sortie en cours.", "Restarting cuts the current output."),
                        );
                        if ui.button(t("Redémarrer maintenant", "Restart now")).clicked() {
                            self.restart = true;
                        }
                    }
                    State::Failed(r, e) => {
                        ui.colored_label(theme::WARN, e);
                        ui.label(t("Ta version actuelle est intacte.", "Your current version is untouched."));
                        ui.horizontal(|ui| {
                            ui.hyperlink_to(t("Télécharger à la main", "Download manually"), &r.page);
                            if ui.button(t("Réessayer", "Retry")).clicked() {
                                self.start(r, ctx);
                            }
                        });
                    }
                    State::Idle | State::Downloading(_) => {
                        ui.label(t("Téléchargement…", "Downloading…"));
                    }
                }
            });
        self.open = open;
    }
}
