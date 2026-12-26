//! Une réal : aperçu, programme, transition, incrustations et fondu au noir.
use crate::input::{Input, add_scene, find, placed, scene};
use crate::model::Strip;
use crate::model::{InputId, OVERLAYS, OverlayConfig, TransitionConfig};
use crate::sound::Master;
use crate::transition::Transition;
use rl_audio::{Level, Reduction};
use rl_core::VideoFormat;
use rl_gpu::{Compositor, Draw, Fill, Rect, Target};
use rl_media::Player;
use std::collections::{HashMap, HashSet};

/// Un stinger qui n'a rien montré après ce délai est abandonné.
const STINGER_TIMEOUT: f32 = 1.0;
const BLACK_SECONDS: f32 = 1.0;
/// Taille des images d'une réal éteinte.
const ASLEEP: u32 = 16;

#[derive(Clone, Debug)]
pub enum Mix {
    Preview(Option<InputId>),
    /// Met une entrée directement à l'antenne, sans passer par l'aperçu.
    CutTo(Option<InputId>),
    /// Coupe franche : aperçu et programme s'échangent.
    Cut,
    /// Même échange, avec la transition choisie.
    Auto,
    /// Envoie une entrée à l'antenne, en coupe ou avec la transition. L'aperçu
    /// garde l'ancien programme.
    Take(InputId, bool),
    SetTransition(TransitionConfig),
    /// Position de la barre de transition, 0..1.
    TBar(f32),
    FadeToBlack(bool),
    SetOverlay(usize, OverlayConfig),
    Overlay(usize, bool),
    SetMaster(Strip),
}

/// État d'une réal à une image donnée.
#[derive(Clone)]
pub struct MixInfo {
    /// Faux si elle est éteinte : ses images sont vides.
    pub enabled: bool,
    pub program: Option<InputId>,
    pub preview: Option<InputId>,
    pub program_target: Target,
    pub preview_target: Target,
    /// Avancement de la transition en cours.
    pub transition: Option<f32>,
    /// Fondu au noir demandé, et son niveau 0..1.
    pub black: (bool, f32),
    pub overlays: [bool; OVERLAYS],
    /// Niveau du son de ce programme.
    pub level: Level,
    pub reduction: Reduction,
    /// Niveau perçu des trois dernières secondes, en LUFS.
    pub loudness: Option<f32>,
}

#[derive(Clone, Copy, Default)]
struct Overlay {
    config: OverlayConfig,
    on: bool,
    level: f32,
}

struct Targets {
    program: Target,
    preview: Target,
    /// Ancienne et nouvelle image pendant une transition.
    mix: [Target; 2],
}

impl Targets {
    fn new(comp: &Compositor, (width, height): (u32, u32)) -> Self {
        let new = || comp.create_target(width, height);
        Self { program: new(), preview: new(), mix: [new(), new()] }
    }
}

pub(crate) struct Mixer {
    pub enabled: bool,
    pub program: Option<InputId>,
    pub preview: Option<InputId>,
    pub config: TransitionConfig,
    transition: Option<Transition>,
    overlays: [Overlay; OVERLAYS],
    black: bool,
    black_level: f32,
    pub master: Master,
    targets: Targets,
}

fn player(inputs: &mut [Input], id: Option<InputId>) -> Option<&mut Player> {
    inputs.iter_mut().find(|i| Some(i.id) == id)?.player.as_mut()
}

/// Existe et a une image à montrer (ou le noir).
fn showable(inputs: &[Input], id: Option<InputId>) -> bool {
    id.is_none() || find(inputs, id).is_some_and(|i| i.has_picture())
}

impl Mixer {
    pub fn new(comp: &Compositor, format: VideoFormat, enabled: bool) -> Self {
        Self {
            enabled,
            program: None,
            preview: None,
            config: TransitionConfig::default(),
            transition: None,
            overlays: Default::default(),
            black: false,
            black_level: 0.0,
            master: Master::default(),
            targets: Targets::new(comp, size(format, enabled)),
        }
    }

    pub fn clear(&mut self) {
        (self.program, self.preview, self.transition) = (None, None, None);
        self.overlays = Default::default();
        self.config = TransitionConfig::default();
        self.master.config = Strip::default();
        (self.black, self.black_level) = (false, 0.0);
    }

    pub fn enable(&mut self, comp: &Compositor, format: VideoFormat, on: bool) {
        if on != self.enabled {
            self.enabled = on;
            self.resize(comp, format);
        }
    }

    pub fn resize(&mut self, comp: &Compositor, format: VideoFormat) {
        self.targets = Targets::new(comp, size(format, self.enabled));
    }

    /// Une entrée disparaît.
    pub fn forget(&mut self, id: InputId) {
        // Retirée en pleine transition : on garde celle qui reste.
        if let Some(t) = self.transition.take_if(|t| t.from == Some(id) || t.to == Some(id)) {
            self.program = if t.to == Some(id) { t.from } else { t.to };
        }
        self.program.take_if(|p| *p == id);
        self.preview.take_if(|p| *p == id);
    }

    /// Cette entrée est finie : on passe à l'aperçu, s'il y a de quoi enchaîner.
    pub fn follow(&mut self, id: InputId, inputs: &mut [Input]) {
        let next = self.preview.is_some_and(|p| p != id);
        if self.program == Some(id) && self.transition.is_none() && next {
            self.begin(false, inputs);
        }
    }

    pub fn apply(&mut self, command: Mix, inputs: &mut [Input]) {
        match command {
            Mix::Preview(id) if showable(inputs, id) => self.preview = id,
            Mix::CutTo(id) if showable(inputs, id) => {
                self.transition = None;
                self.program = id;
            }
            Mix::Preview(_) | Mix::CutTo(_) => {}
            Mix::Cut => match self.transition.take() {
                // Pendant une transition, « couper » veut dire « finis tout de suite ».
                Some(t) => self.arrive(t),
                None => std::mem::swap(&mut self.program, &mut self.preview),
            },
            Mix::Auto => match &mut self.transition {
                // La barre est lâchée en route : la fin se fait toute seule.
                Some(t) => t.manual = false,
                None => self.begin(false, inputs),
            },
            Mix::Take(id, fade) => {
                if !showable(inputs, Some(id)) {
                    return;
                }
                if let Some(t) = self.transition.take() {
                    self.arrive(t);
                }
                if self.program == Some(id) {
                    return;
                }
                self.preview = Some(id);
                if fade {
                    self.begin(false, inputs);
                } else {
                    std::mem::swap(&mut self.program, &mut self.preview);
                }
            }
            Mix::SetMaster(config) => self.master.config = config,
            Mix::SetTransition(config) => self.config = config,
            Mix::TBar(p) => self.t_bar(p, inputs),
            Mix::FadeToBlack(on) => self.black = on,
            Mix::SetOverlay(n, config) => {
                if let Some(o) = self.overlays.get_mut(n) {
                    o.config = config;
                }
            }
            Mix::Overlay(n, on) => {
                if let Some(o) = self.overlays.get_mut(n) {
                    o.on = on;
                }
            }
        }
    }

    fn begin(&mut self, manual: bool, inputs: &mut [Input]) {
        if self.preview == self.program {
            return;
        }
        let t = Transition {
            from: self.program,
            to: self.preview,
            config: self.config,
            progress: 0.0,
            manual,
            elapsed: 0.0,
        };
        if t.is_stinger()
            && let Some(p) = player(inputs, t.config.stinger)
        {
            p.set_looping(false);
            p.rewind();
        }
        self.transition = Some(t);
    }

    fn arrive(&mut self, t: Transition) {
        self.program = t.to;
        // L'aperçu reçoit l'ancien programme, sauf si autre chose a été préparé.
        if self.preview == t.to {
            self.preview = t.from;
        }
    }

    fn t_bar(&mut self, p: f32, inputs: &mut [Input]) {
        if self.transition.is_none() && p > 0.0 {
            self.begin(true, inputs);
        }
        let Some(t) = &mut self.transition else { return };
        t.manual = true;
        t.progress = p.clamp(0.0, 1.0);
        if p >= 1.0 {
            let t = self.transition.take().unwrap();
            self.arrive(t);
        } else if p <= 0.0 {
            self.transition = None;
        }
    }

    pub fn advance(&mut self, dt: f32, inputs: &[Input]) {
        self.follow_stinger(inputs);
        if let Some(t) = self.transition.as_mut()
            && t.advance(dt)
        {
            let t = self.transition.take().unwrap();
            self.arrive(t);
        }
        let toward = |level: f32, on: bool, seconds: f32| {
            let step = if seconds > 0.0 { dt / seconds } else { 1.0 };
            (level + if on { step } else { -step }).clamp(0.0, 1.0)
        };
        self.black_level = toward(self.black_level, self.black, BLACK_SECONDS);
        for o in &mut self.overlays {
            let on = o.on && o.config.source.is_some();
            o.level = toward(o.level, on, o.config.fade_ms as f32 / 1000.0);
        }
    }

    /// Cale la transition sur la lecture réelle du stinger.
    fn follow_stinger(&mut self, inputs: &[Input]) {
        let Some(t) = self.transition.as_mut().filter(|t| t.is_stinger()) else { return };
        let status = find(inputs, t.config.stinger).and_then(|i| i.player.as_ref()).map(|p| p.status());
        let started = status.as_ref().is_some_and(|s| s.playing && s.position > 0.0);
        t.progress = match status {
            Some(s) if s.ended => 1.0,
            Some(s) if started => {
                let duration = s.info.as_ref().map_or(0.0, |i| i.duration).max(0.001);
                // Jamais 1 avant la fin réelle : la dernière image doit passer.
                (s.position / duration).min(0.999) as f32
            }
            _ if t.elapsed > STINGER_TIMEOUT => {
                log::warn!("stinger sans image : coupe franche");
                1.0
            }
            _ => 0.0,
        };
    }

    /// Tout ce que le programme montre, ou s'apprête à montrer.
    pub fn on_air(&self, inputs: &[Input]) -> HashSet<InputId> {
        let mut ids = HashSet::new();
        if !self.enabled {
            return ids;
        }
        if let Some(t) = &self.transition {
            ids.extend(t.config.stinger.filter(|_| t.is_stinger()));
            t.to.into_iter().for_each(|id| add_scene(inputs, id, &mut ids));
        }
        self.program.into_iter().for_each(|id| add_scene(inputs, id, &mut ids));
        ids.extend(self.overlays.iter().filter(|o| o.level > 0.0 || o.on).filter_map(|o| o.config.source));
        ids
    }

    /// 1 en temps normal, 0 une fois le fondu au noir fini : le son suit.
    pub fn light(&self) -> f32 {
        1.0 - self.black_level
    }

    /// Niveau de chaque entrée visible, fondus compris.
    pub fn sound_levels(&self, inputs: &[Input]) -> HashMap<InputId, f32> {
        let mut power = HashMap::new();
        if !self.enabled {
            return power;
        }
        let mut add = |root: Option<InputId>, level: f32| {
            let mut ids = HashSet::new();
            root.into_iter().for_each(|id| add_scene(inputs, id, &mut ids));
            ids.into_iter().for_each(|id| *power.entry(id).or_insert(0.0) += level * level);
        };
        match &self.transition {
            None => add(self.program, 1.0),
            Some(t) if t.is_stinger() => {
                add(if stinger_past(inputs, t) { t.to } else { t.from }, 1.0);
                add(t.config.stinger, 1.0);
            }
            Some(t) => {
                // À puissance égale : pas de creux au milieu du fondu.
                let angle = t.progress.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
                add(t.from, angle.cos());
                add(t.to, angle.sin());
            }
        }
        for o in self.overlays.iter().filter(|o| o.level > 0.0) {
            add(o.config.source, o.level);
        }
        power.values_mut().for_each(|p| *p = p.sqrt().min(1.0));
        power
    }

    pub fn draw<'a>(
        &'a self,
        inputs: &'a [Input],
        aspect: f32,
        seconds: f32,
        passes: &mut Vec<(&'a Target, Vec<Draw<'a>>)>,
    ) {
        let to = &self.targets;
        passes.push((&to.preview, scene(inputs, self.preview, aspect, seconds)));
        let mut program = match &self.transition {
            None => scene(inputs, self.program, aspect, seconds),
            Some(t) if t.is_stinger() => stinger(inputs, t, aspect, seconds),
            Some(t) => {
                // Deux images complètes d'abord : un fondu calque par calque
                // laisserait voir l'arrière-plan au travers.
                passes.push((&to.mix[0], scene(inputs, t.from, aspect, seconds)));
                passes.push((&to.mix[1], scene(inputs, t.to, aspect, seconds)));
                let (a, b) = t.pieces();
                [(a, &to.mix[0]), (b, &to.mix[1])]
                    .into_iter()
                    .map(|((rect, crop, opacity), target)| Draw {
                        crop,
                        opacity,
                        ..Draw::new(Fill::Target(target), rect)
                    })
                    .collect()
            }
        };
        for o in self.overlays.iter().filter(|o| o.level > 0.0) {
            if let Some(i) = find(inputs, o.config.source) {
                program.extend(placed(i, &o.config.placement, aspect, seconds).into_iter().map(|mut d| {
                    d.opacity *= o.level;
                    d
                }));
            }
        }
        if self.black_level > 0.0 {
            let mut d = Draw::new(Fill::Color([0.0, 0.0, 0.0, 1.0]), Rect::FULL);
            d.opacity = self.black_level;
            program.push(d);
        }
        passes.push((&to.program, program));
    }

    pub fn program_target(&self) -> &Target {
        &self.targets.program
    }

    pub fn preview_target(&self) -> &Target {
        &self.targets.preview
    }

    pub fn info(&self) -> MixInfo {
        MixInfo {
            enabled: self.enabled,
            program: self.program,
            preview: self.preview,
            program_target: self.targets.program.clone(),
            preview_target: self.targets.preview.clone(),
            transition: self.transition.map(|t| t.progress),
            black: (self.black, self.black_level),
            overlays: self.overlays.map(|o| o.on),
            level: self.master.level(),
            reduction: self.master.reduction(),
            loudness: self.master.loudness(),
        }
    }
}

fn size(format: VideoFormat, enabled: bool) -> (u32, u32) {
    if enabled { (format.width, format.height) } else { (ASLEEP, ASLEEP) }
}

/// Avancement de la vidéo du stinger, en secondes.
fn stinger_position(inputs: &[Input], t: &Transition) -> f64 {
    let status = find(inputs, t.config.stinger).and_then(|i| i.player.as_ref()).map(|p| p.status());
    status.map_or(0.0, |s| if s.playing || s.ended { s.position } else { 0.0 })
}

fn stinger_past(inputs: &[Input], t: &Transition) -> bool {
    stinger_position(inputs, t) * 1000.0 >= t.config.stinger_cut_ms as f64
}

/// La coupe se fait sous la vidéo, à l'instant choisi.
fn stinger<'a>(inputs: &'a [Input], t: &Transition, aspect: f32, seconds: f32) -> Vec<Draw<'a>> {
    let video = find(inputs, t.config.stinger);
    let position = stinger_position(inputs, t);
    let mut draws = scene(inputs, if stinger_past(inputs, t) { t.to } else { t.from }, aspect, seconds);
    // Avant la première image, la texture montre encore la fin du passage précédent.
    if position > 0.0 {
        draws.extend(video.into_iter().flat_map(|i| placed(i, &i.config.placement, aspect, seconds)));
    }
    draws
}
