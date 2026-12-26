//! Sélecteurs de fichiers. Ils s'ouvrent sur leur propre fil : l'affichage
//! continue derrière, l'antenne aussi.
use crate::i18n::t;
use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use rl_engine::InputId;
use std::path::{Path, PathBuf};

pub const PROJECT_EXTENSION: &str = "reallive";

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Video,
    Image,
    Sound,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => t("Vidéo", "Video"),
            Self::Image => t("Image", "Image"),
            Self::Sound => t("Fichier son", "Sound file"),
        }
    }

    pub fn accepts(self, path: &Path) -> bool {
        let e = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        self.extensions().contains(&e.as_str())
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Video => &[
                "mp4", "mov", "mkv", "avi", "webm", "m4v", "mxf", "mts", "m2ts", "ts", "mpg", "mpeg", "wmv",
                "flv", "vob",
            ],
            Self::Image => &[
                "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "tga", "gif", "psd", "avif", "jxl", "exr",
            ],
            Self::Sound => &["wav", "mp3", "flac", "ogg", "opus", "m4a", "aac", "aif", "aiff", "wma"],
        }
    }
}

/// Ce que l'utilisateur vient de choisir.
pub enum Choice {
    Add(PathBuf),
    Replace(InputId, PathBuf),
    /// Nouvelle playlist, ou suite de celle désignée.
    List(Option<InputId>, Vec<PathBuf>),
    Open(PathBuf),
    Save(PathBuf),
    /// Sélecteur d'enregistrement refermé sans rien choisir.
    SaveCancelled,
    /// Dossier des enregistrements.
    Folder(PathBuf),
}

pub struct Files {
    channel: (Sender<Choice>, Receiver<Choice>),
}

impl Default for Files {
    fn default() -> Self {
        Self { channel: crossbeam_channel::unbounded() }
    }
}

impl Files {
    fn run(&self, ctx: &egui::Context, pick: impl FnOnce(&Sender<Choice>) + Send + 'static) {
        let (tx, ctx) = (self.channel.0.clone(), ctx.clone());
        let work = move || {
            pick(&tx);
            ctx.request_repaint();
        };
        // macOS impose ses fenêtres système sur le fil principal.
        if cfg!(target_os = "macos") {
            work();
        } else {
            std::thread::spawn(work);
        }
    }

    pub fn add(&self, ctx: &egui::Context, kind: Kind) {
        self.run(ctx, move |tx| {
            let files = rfd::FileDialog::new()
                .add_filter(kind.label(), kind.extensions())
                .add_filter(t("Tous les fichiers", "All files"), &["*"])
                .pick_files();
            for f in files.unwrap_or_default() {
                let _ = tx.send(Choice::Add(f));
            }
        });
    }

    pub fn list(&self, ctx: &egui::Context, to: Option<InputId>) {
        self.run(ctx, move |tx| {
            let extensions = [Kind::Image.extensions(), Kind::Video.extensions()].concat();
            let files = rfd::FileDialog::new()
                .add_filter(t("Images et vidéos", "Images and videos"), &extensions)
                .add_filter(t("Tous les fichiers", "All files"), &["*"])
                .pick_files();
            if let Some(f) = files.filter(|f| !f.is_empty()) {
                let _ = tx.send(Choice::List(to, f));
            }
        });
    }

    pub fn replace(&self, ctx: &egui::Context, id: InputId) {
        self.run(ctx, move |tx| {
            if let Some(f) = rfd::FileDialog::new().pick_file() {
                let _ = tx.send(Choice::Replace(id, f));
            }
        });
    }

    pub fn folder(&self, ctx: &egui::Context) {
        self.run(ctx, |tx| {
            if let Some(f) = rfd::FileDialog::new().pick_folder() {
                let _ = tx.send(Choice::Folder(f));
            }
        });
    }

    fn project() -> rfd::FileDialog {
        rfd::FileDialog::new().add_filter(t("Projet Real-Live", "Real-Live project"), &[PROJECT_EXTENSION])
    }

    pub fn open(&self, ctx: &egui::Context) {
        self.run(ctx, |tx| {
            if let Some(f) = Self::project().pick_file() {
                let _ = tx.send(Choice::Open(f));
            }
        });
    }

    pub fn save(&self, ctx: &egui::Context) {
        self.run(ctx, |tx| {
            let name = format!("{}.{PROJECT_EXTENSION}", t("Mon show", "My show"));
            let chosen = Self::project().set_file_name(name).save_file();
            let _ = tx.send(
                chosen.map_or(Choice::SaveCancelled, |f| Choice::Save(f.with_extension(PROJECT_EXTENSION))),
            );
        });
    }

    /// Choix faits depuis la dernière fois, et fichiers déposés sur la fenêtre.
    pub fn collect(&self, ctx: &egui::Context) -> Vec<Choice> {
        let dropped =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>());
        self.channel.1.try_iter().chain(dropped.into_iter().filter(|p| p.is_file()).map(sort)).collect()
    }
}

/// Un projet s'ouvre, le reste s'ajoute.
pub fn sort(path: PathBuf) -> Choice {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(PROJECT_EXTENSION)) {
        Choice::Open(path)
    } else {
        Choice::Add(path)
    }
}
