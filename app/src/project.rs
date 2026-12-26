//! Enregistrement d'une session dans un fichier `.reallive` (JSON).
use crate::i18n::t;
use crate::multiview::Multiview;
use crate::outputs::Output;
use crate::session::{Item, MixSetup, Session, View};
use rl_engine::{
    Command, Engine, InputConfig, InputId, Mix, OVERLAYS, OverlayConfig, Snapshot, SourceSpec, Strip,
    TransitionConfig, VideoFormat,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// À augmenter si un ancien logiciel ne peut plus lire les nouveaux fichiers.
/// 2 : sources en direct et playlists (0.3). 3 : mire fixe (0.5.4). 4 : minuteurs (0.5.9).
const VERSION: u32 = 4;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct SavedInput {
    id: InputId,
    name: String,
    source: SourceSpec,
    /// Chemin depuis le projet : un dossier complet reste utilisable ailleurs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative: Option<PathBuf>,
    /// Même chose pour chaque fichier d'une playlist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    relatives: Vec<Option<PathBuf>>,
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
    /// Son de la première réal.
    #[serde(default = "Strip::master")]
    master: Strip,
    /// Seconde réal.
    #[serde(default)]
    second: MixSetup,
    #[serde(default)]
    view: View,
    #[serde(default)]
    take_fade: bool,
    #[serde(default)]
    outputs: Vec<Output>,
    /// Entrées enregistrées à part.
    #[serde(default)]
    iso: Vec<InputId>,
}

impl Project {
    pub fn capture(session: &Session, snap: &Snapshot, format: VideoFormat) -> Self {
        let looping = |id| {
            let input = snap.inputs.iter().find(|i| i.id == id);
            input.is_some_and(|i| {
                i.media.as_ref().is_some_and(|m| m.looping) || i.list.is_some_and(|l| l.looping)
            })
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
                    relatives: Vec::new(),
                    looping: looping(i.id),
                    config: i.config.clone(),
                })
                .collect(),
            transition: session.mixes[0].transition,
            overlays: session.mixes[0].overlays,
            multiview: session.multiview.clone(),
            master: session.mixes[0].master,
            second: session.mixes[1],
            view: session.view,
            take_fade: session.take_fade,
            outputs: session.outputs.clone(),
            iso: session.iso.clone(),
        }
    }

    pub fn save(mut self, path: &Path) -> Result<(), String> {
        let folder = path.parent().unwrap_or(Path::new(""));
        for i in &mut self.inputs {
            let relative = |f: &PathBuf| f.strip_prefix(folder).ok().map(Path::to_path_buf);
            i.relatives = i.source.files().iter().map(relative).collect();
            if let SourceSpec::File(_) = &i.source {
                i.relative = i.relatives.pop().flatten();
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
            let relatives = std::mem::take(&mut i.relatives).into_iter().chain([i.relative.take()]);
            for (f, relative) in i.source.files_mut().iter_mut().zip(relatives) {
                if let Some(moved) = relative.map(|r| folder.join(r)).filter(|m| !f.exists() && m.exists()) {
                    *f = moved;
                }
            }
        }
        Ok(project)
    }

    /// Fichiers introuvables sur cette machine.
    pub fn missing(&self) -> Vec<String> {
        let files = self.inputs.iter().filter(|i| i.source.files().iter().any(|f| !f.exists()));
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
        let mixes = [
            MixSetup { transition: self.transition, overlays: self.overlays, master: self.master },
            self.second,
        ];
        for (n, m) in mixes.iter().enumerate() {
            engine.mix(n, Mix::SetTransition(m.transition));
            engine.mix(n, Mix::SetMaster(m.master));
            for (i, o) in m.overlays.iter().enumerate() {
                engine.mix(n, Mix::SetOverlay(i, *o));
            }
        }
        engine.send(Command::Solo(Vec::new()));
        *session = Session {
            solo: Vec::new(),
            items: self
                .inputs
                .into_iter()
                .map(|i| Item { id: i.id, spec: i.source, name: i.name, config: i.config })
                .collect(),
            mixes,
            active: 0,
            view: self.view,
            take_fade: self.take_fade,
            outputs: self.outputs,
            multiview: self.multiview,
            iso: self.iso,
        };
        session.set_view(engine, self.view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rl_engine::{Key, KeyMode, Layer, Placement, Playlist, Route, TransitionKind};

    fn sample(file: PathBuf) -> Project {
        let input = |id, source| SavedInput {
            id: InputId(id),
            name: format!("Entrée {id}"),
            source,
            relative: None,
            relatives: Vec::new(),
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
            inputs: vec![
                input(2, SourceSpec::File(file)),
                input(7, SourceSpec::Scene),
                input(8, SourceSpec::Timer(Box::default())),
            ],
            transition: TransitionConfig { kind: TransitionKind::Push, ..Default::default() },
            overlays: Default::default(),
            multiview: Multiview::default(),
            master: Strip { gain_db: -4.5, ..Default::default() },
            second: MixSetup {
                transition: TransitionConfig { duration_ms: 1234, ..Default::default() },
                ..Default::default()
            },
            view: View::Full,
            take_fade: true,
            outputs: vec![Output::sample(Route::Input(InputId(7)))],
            iso: vec![InputId(2)],
        }
    }

    /// Un projet d'avant la double réal s'ouvre toujours.
    #[test]
    fn older_projects_still_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vieux.reallive");
        let mut json = serde_json::to_value(sample("a.mp4".into())).unwrap();
        for new in ["second", "master", "view", "take_fade", "outputs"] {
            json.as_object_mut().unwrap().remove(new).unwrap();
        }
        std::fs::write(&path, json.to_string()).unwrap();
        let p = Project::load(&path).unwrap();
        assert!(p.view == View::Single && p.outputs.is_empty() && p.transition.kind == TransitionKind::Push);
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
    fn a_moved_playlist_finds_every_file() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("ancien"), dir.path().join("nouveau"));
        std::fs::create_dir_all(&old).unwrap();
        let elsewhere = dir.path().join("reste.png");
        let files = vec![old.join("a.png"), elsewhere.clone(), old.join("b.png")];
        files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        let mut project = sample(files[0].clone());
        project.inputs[0].source = SourceSpec::List(Playlist { files, ..Default::default() });
        project.save(&old.join("show.reallive")).unwrap();
        std::fs::rename(&old, &new).unwrap();
        let p = Project::load(&new.join("show.reallive")).unwrap();
        assert_eq!(p.inputs[0].source.files(), [new.join("a.png"), elsewhere, new.join("b.png")]);
        assert!(p.missing().is_empty());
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
