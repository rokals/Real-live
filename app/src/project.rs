//! Enregistrement d'une session dans un fichier `.reallive` (JSON).
use crate::i18n::t;
use crate::multiview::Multiview;
use crate::session::{Item, Session};
use rl_engine::{
    Command, Engine, InputConfig, InputId, OVERLAYS, OverlayConfig, Snapshot, SourceSpec, TransitionConfig,
    VideoFormat,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// À augmenter si un ancien logiciel ne peut plus lire les nouveaux fichiers.
const VERSION: u32 = 1;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct SavedInput {
    id: InputId,
    name: String,
    source: SourceSpec,
    /// Chemin depuis le projet : un dossier complet reste utilisable ailleurs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative: Option<PathBuf>,
    #[serde(default)]
    looping: bool,
    #[serde(default)]
    config: InputConfig,
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    version: u32,
    pub format: VideoFormat,
    inputs: Vec<SavedInput>,
    #[serde(default)]
    transition: TransitionConfig,
    #[serde(default)]
    overlays: [OverlayConfig; OVERLAYS],
    #[serde(default)]
    multiview: Multiview,
}

impl Project {
    pub fn capture(session: &Session, snap: &Snapshot, format: VideoFormat) -> Self {
        let looping = |id| {
            let input = snap.inputs.iter().find(|i| i.id == id);
            input.and_then(|i| i.media.as_ref()).is_some_and(|m| m.looping)
        };
        Self {
            version: VERSION,
            format,
            inputs: session
                .items
                .iter()
                .map(|i| SavedInput {
                    id: i.id,
                    name: i.name.clone(),
                    source: i.spec.clone(),
                    relative: None,
                    looping: looping(i.id),
                    config: i.config.clone(),
                })
                .collect(),
            transition: session.transition,
            overlays: session.overlays,
            multiview: session.multiview.clone(),
        }
    }

    pub fn save(mut self, path: &Path) -> Result<(), String> {
        let folder = path.parent().unwrap_or(Path::new(""));
        for i in &mut self.inputs {
            if let SourceSpec::File(f) = &i.source {
                i.relative = f.strip_prefix(folder).ok().map(Path::to_path_buf);
            }
        }
        let json = serde_json::to_string_pretty(&self).map_err(|e| e.to_string())?;
        // Écrit à côté puis renommé : une coupure n'abîme jamais l'ancien fichier.
        let temporary = path.with_extension("reallive.tmp");
        std::fs::write(&temporary, json)
            .and_then(|()| std::fs::rename(&temporary, path))
            .map_err(|e| format!("{} : {e}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{} : {e}", path.display()))?;
        #[derive(Deserialize)]
        struct Header {
            version: u32,
        }
        let unreadable =
            |e| format!("{} ({e})", t("Ce projet est illisible.", "This project cannot be read."));
        let header: Header = serde_json::from_str(&text).map_err(unreadable)?;
        if header.version > VERSION {
            return Err(t(
                "Ce projet vient d'une version plus récente de Real-Live.",
                "This project comes from a newer version of Real-Live.",
            )
            .into());
        }
        let mut project: Self = serde_json::from_str(&text).map_err(unreadable)?;
        let mut seen = HashSet::new();
        project.inputs.retain(|i| seen.insert(i.id));
        let folder = path.parent().unwrap_or(Path::new(""));
        for i in &mut project.inputs {
            if let (SourceSpec::File(f), Some(relative)) = (&mut i.source, i.relative.take())
                && !f.exists()
                && folder.join(&relative).exists()
            {
                *f = folder.join(relative);
            }
        }
        Ok(project)
    }

    /// Fichiers introuvables sur cette machine.
    pub fn missing(&self) -> Vec<String> {
        let files = self.inputs.iter().filter(|i| matches!(&i.source, SourceSpec::File(f) if !f.exists()));
        files.map(|i| i.name.clone()).collect()
    }

    /// Remplace la session en cours.
    pub fn apply(self, engine: &Engine, session: &mut Session) {
        engine.send(Command::Clear);
        for i in &self.inputs {
            engine.restore(i.id, i.source.clone());
            engine.send(Command::Loop(i.id, i.looping));
        }
        for i in &self.inputs {
            engine.send(Command::Configure(i.id, Box::new(i.config.clone())));
        }
        engine.send(Command::SetTransition(self.transition));
        for (n, o) in self.overlays.iter().enumerate() {
            engine.send(Command::SetOverlay(n, *o));
        }
        *session = Session {
            items: self
                .inputs
                .into_iter()
                .map(|i| Item { id: i.id, spec: i.source, name: i.name, config: i.config })
                .collect(),
            transition: self.transition,
            overlays: self.overlays,
            multiview: self.multiview,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_engine::{Key, KeyMode, Layer, Placement, TransitionKind};

    fn sample(file: PathBuf) -> Project {
        let input = |id, source| SavedInput {
            id: InputId(id),
            name: format!("Entrée {id}"),
            source,
            relative: None,
            looping: id == 2,
            config: InputConfig {
                key: Key { mode: KeyMode::Chroma, ..Default::default() },
                layers: vec![Layer {
                    source: InputId(7),
                    placement: Placement::at(0.2, 0.3, 0.4),
                    visible: false,
                }],
                ..Default::default()
            },
        };
        Project {
            version: VERSION,
            format: VideoFormat::default(),
            inputs: vec![input(2, SourceSpec::File(file)), input(7, SourceSpec::Scene)],
            transition: TransitionConfig { kind: TransitionKind::Push, ..Default::default() },
            overlays: Default::default(),
            multiview: Multiview::default(),
        }
    }

    #[test]
    fn survives_a_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("a.mp4");
        std::fs::write(&media, "x").unwrap();
        let path = dir.path().join("show.reallive");
        sample(media.clone()).save(&path).unwrap();
        assert!(Project::load(&path).unwrap() == sample(media));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_moved_folder_still_finds_its_media() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("ancien"), dir.path().join("nouveau"));
        std::fs::create_dir_all(old.join("videos")).unwrap();
        std::fs::write(old.join("videos/a.mp4"), "x").unwrap();
        sample(old.join("videos/a.mp4")).save(&old.join("show.reallive")).unwrap();
        std::fs::rename(&old, &new).unwrap();
        let p = Project::load(&new.join("show.reallive")).unwrap();
        assert!(p.missing().is_empty());
        std::fs::remove_file(new.join("videos/a.mp4")).unwrap();
        assert_eq!(Project::load(&new.join("show.reallive")).unwrap().missing(), ["Entrée 2"]);
    }

    #[test]
    fn refuses_newer_or_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.reallive");
        for text in [r#"{"version":99,"tout":"différent"}"#, "pas du json", "{}"] {
            std::fs::write(&path, text).unwrap();
            assert!(Project::load(&path).is_err(), "{text}");
        }
    }
}
