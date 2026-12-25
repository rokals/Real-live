//! Ce que l'utilisateur a préparé : entrées et réglages. L'interface en est la
//! seule autrice ; chaque changement est aussitôt transmis au moteur.
use crate::i18n::t;
use crate::multiview::Multiview;
use rl_engine::{
    Command, Engine, InputConfig, InputId, OVERLAYS, OverlayConfig, Playlist, SourceSpec, TransitionConfig,
};
use std::path::PathBuf;

pub struct Item {
    pub id: InputId,
    pub spec: SourceSpec,
    pub name: String,
    pub config: InputConfig,
}

#[derive(Default)]
pub struct Session {
    pub items: Vec<Item>,
    pub transition: TransitionConfig,
    pub overlays: [OverlayConfig; OVERLAYS],
    pub multiview: Multiview,
}

impl Session {
    pub fn add(&mut self, engine: &Engine, spec: SourceSpec) -> InputId {
        let id = engine.add(spec.clone());
        self.items.push(Item { id, name: default_name(&spec), spec, config: InputConfig::default() });
        id
    }

    pub fn add_file(&mut self, engine: &Engine, path: PathBuf) -> InputId {
        self.add(engine, SourceSpec::File(path))
    }

    /// Change la source d'une entrée. Un nom resté automatique suit la source.
    pub fn replace(&mut self, engine: &Engine, id: InputId, spec: SourceSpec) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            if item.name == default_name(&item.spec) {
                item.name = default_name(&spec);
            }
            item.spec = spec.clone();
            engine.send(Command::Replace(id, spec));
        }
    }

    pub fn edit_list(&mut self, engine: &Engine, id: InputId, list: Playlist) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.spec = SourceSpec::List(list.clone());
            engine.send(Command::Edit(id, list));
        }
    }

    /// Ajoute des fichiers au bout d'une playlist.
    pub fn extend_list(&mut self, engine: &Engine, id: InputId, files: Vec<PathBuf>) {
        let item = self.items.iter().find(|i| i.id == id);
        if let Some(SourceSpec::List(mut list)) = item.map(|i| i.spec.clone()) {
            list.files.extend(files);
            self.edit_list(engine, id, list);
        }
    }

    pub fn name(&self, id: Option<InputId>) -> String {
        let item = self.items.iter().find(|i| Some(i.id) == id);
        item.map_or_else(|| t("Noir", "Black").to_string(), |i| i.name.clone())
    }

    pub fn configure(&mut self, engine: &Engine, id: InputId, config: InputConfig) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id && i.config != config) {
            item.config = config.clone();
            engine.send(Command::Configure(id, Box::new(config)));
        }
    }

    /// Renvoie au moteur les réglages mémorisés, après un essai temporaire.
    pub fn restore(&self, engine: &Engine, id: InputId) {
        if let Some(item) = self.items.iter().find(|i| i.id == id) {
            engine.send(Command::Configure(id, Box::new(item.config.clone())));
        }
    }

    pub fn remove(&mut self, engine: &Engine, id: InputId) {
        self.items.retain(|i| i.id != id);
        // Les compositions qui l'utilisaient perdent ce calque.
        let users: Vec<_> = self.items.iter().map(|i| (i.id, i.config.clone())).collect();
        for (user, mut config) in users {
            config.layers.retain(|l| l.source != id);
            self.configure(engine, user, config);
        }
        let mut transition = self.transition;
        transition.stinger.take_if(|s| *s == id);
        self.set_transition(engine, transition);
        for n in 0..OVERLAYS {
            let mut config = self.overlays[n];
            config.source.take_if(|s| *s == id);
            self.set_overlay(engine, n, config);
        }
        self.multiview.forget(id);
        engine.send(Command::Remove(id));
    }

    pub fn set_overlay(&mut self, engine: &Engine, n: usize, config: OverlayConfig) {
        if config != self.overlays[n] {
            // Sans source, il n'y a plus rien à afficher : le bouton s'éteint.
            if config.source.is_none() {
                engine.send(Command::Overlay(n, false));
            }
            self.overlays[n] = config;
            engine.send(Command::SetOverlay(n, config));
        }
    }

    pub fn set_transition(&mut self, engine: &Engine, config: TransitionConfig) {
        if config != self.transition {
            self.transition = config;
            engine.send(Command::SetTransition(config));
        }
    }
}

pub fn colors() -> [(&'static str, [u8; 3]); 5] {
    [
        (t("Noir", "Black"), [0; 3]),
        (t("Blanc", "White"), [255; 3]),
        (t("Vert incrustation", "Key green"), [0, 177, 64]),
        (t("Bleu", "Blue"), [0, 71, 187]),
        (t("Rouge", "Red"), [200, 16, 46]),
    ]
}

fn default_name(spec: &SourceSpec) -> String {
    match spec {
        SourceSpec::File(path) => path.file_stem().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        SourceSpec::Capture(c) => c.name.clone(),
        SourceSpec::List(_) => t("Playlist", "Playlist").into(),
        SourceSpec::Bars => t("Mire", "Bars").into(),
        SourceSpec::Scene => t("Composition", "Scene").into(),
        SourceSpec::Color(c) => {
            colors().iter().find(|k| k.1 == *c).map_or_else(|| format!("{c:?}"), |k| k.0.into())
        }
    }
}
