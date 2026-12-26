//! Ce que l'utilisateur a préparé : entrées et réglages. L'interface en est la
//! seule autrice ; chaque changement est aussitôt transmis au moteur.
use crate::i18n::t;
use crate::multiview::Multiview;
use crate::outputs::Output;
use crate::timer;
use rl_engine::{
    Command, Engine, InputConfig, InputId, MIXES, Mix, OVERLAYS, OverlayConfig, Playlist, Route, SourceSpec,
    Strip, Timer, TransitionConfig,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub struct Item {
    pub id: InputId,
    pub spec: SourceSpec,
    pub name: String,
    pub config: InputConfig,
}

/// Écrans montrés au milieu de l'interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum View {
    /// Aperçu et programme : une seule réal.
    #[default]
    Single,
    /// Les deux programmes, sans aperçu : un clic envoie à l'antenne.
    Programs,
    /// Aperçu de la réal aux commandes, et les deux programmes réduits.
    Full,
}

/// Réglages d'une réal.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixSetup {
    pub transition: TransitionConfig,
    pub overlays: [OverlayConfig; OVERLAYS],
    pub master: Strip,
}

impl Default for MixSetup {
    fn default() -> Self {
        let (transition, overlays) = Default::default();
        Self { transition, overlays, master: Strip::master() }
    }
}

#[derive(Default)]
pub struct Session {
    pub items: Vec<Item>,
    pub mixes: [MixSetup; MIXES],
    /// Réal aux commandes.
    pub active: usize,
    pub view: View,
    /// En vue directe, un clic part avec la transition plutôt qu'en coupe.
    pub take_fade: bool,
    pub outputs: Vec<Output>,
    pub multiview: Multiview,
    /// Entrées écoutées seules ; le temps d'une vérification, jamais enregistré.
    pub solo: Vec<InputId>,
    /// Entrées enregistrées chacune dans son fichier.
    pub iso: Vec<InputId>,
}

impl Session {
    pub fn toggle_solo(&mut self, engine: &Engine, id: InputId) {
        match self.solo.iter().position(|s| *s == id) {
            Some(n) => _ = self.solo.remove(n),
            None => self.solo.push(id),
        }
        engine.send(Command::Solo(self.solo.clone()));
    }

    pub fn setup(&self) -> &MixSetup {
        &self.mixes[self.active]
    }

    /// Commande de la réal aux commandes.
    pub fn mix(&self, engine: &Engine, command: Mix) {
        engine.mix(self.active, command);
    }

    /// Choix d'une entrée : en aperçu, ou droit à l'antenne en vue directe.
    pub fn pick(&self, engine: &Engine, view: View, id: InputId) {
        self.mix(
            engine,
            match view {
                View::Programs => Mix::Take(id, self.take_fade),
                _ => Mix::Preview(Some(id)),
            },
        );
    }

    pub fn set_view(&mut self, engine: &Engine, view: View) {
        self.view = view;
        if view == View::Single {
            self.active = 0;
        }
        engine.send(Command::SetDual(view != View::Single));
    }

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

    pub fn timer(&self, id: InputId) -> Option<Timer> {
        match self.items.iter().find(|i| i.id == id).map(|i| &i.spec) {
            Some(SourceSpec::Timer(t)) => Some(*t.clone()),
            _ => None,
        }
    }

    /// Change un minuteur sans l'arrêter.
    pub fn edit_timer(&mut self, engine: &Engine, id: InputId, timer: Timer) {
        let new = SourceSpec::Timer(Box::new(timer.clone()));
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id && i.spec != new) {
            if item.name == default_name(&item.spec) {
                item.name = default_name(&new);
            }
            item.spec = new;
            engine.send(Command::SetTimer(id, Box::new(timer)));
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
        for mix in 0..MIXES {
            let mut transition = self.mixes[mix].transition;
            transition.stinger.take_if(|s| *s == id);
            self.set_transition(engine, mix, transition);
            for n in 0..OVERLAYS {
                let mut config = self.mixes[mix].overlays[n];
                config.source.take_if(|s| *s == id);
                self.set_overlay(engine, mix, n, config);
            }
        }
        for o in self.outputs.iter_mut().filter(|o| o.route == Route::Input(id)) {
            o.route = Route::Black;
        }
        self.multiview.forget(id);
        self.iso.retain(|i| *i != id);
        engine.send(Command::Remove(id));
    }

    pub fn set_overlay(&mut self, engine: &Engine, mix: usize, n: usize, config: OverlayConfig) {
        if config != self.mixes[mix].overlays[n] {
            // Sans source, il n'y a plus rien à afficher : le bouton s'éteint.
            if config.source.is_none() {
                engine.mix(mix, Mix::Overlay(n, false));
            }
            self.mixes[mix].overlays[n] = config;
            engine.mix(mix, Mix::SetOverlay(n, config));
        }
    }

    pub fn set_master(&mut self, engine: &Engine, mix: usize, config: Strip) {
        if config != self.mixes[mix].master {
            self.mixes[mix].master = config;
            engine.mix(mix, Mix::SetMaster(config));
        }
    }

    pub fn set_transition(&mut self, engine: &Engine, mix: usize, config: TransitionConfig) {
        if config != self.mixes[mix].transition {
            self.mixes[mix].transition = config;
            engine.mix(mix, Mix::SetTransition(config));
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
        SourceSpec::Bars | SourceSpec::TestCard => t("Mire", "Bars").into(),
        SourceSpec::Timer(timer) => timer::name(timer),
        SourceSpec::Scene => t("Composition", "Scene").into(),
        SourceSpec::Color(c) => {
            colors().iter().find(|k| k.1 == *c).map_or_else(|| t("Couleur", "Color").into(), |k| k.0.into())
        }
    }
}
