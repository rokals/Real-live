use crate::model::{AtEnd, InputConfig, InputId, MAX_PICTURE_DELAY_MS, MIXES, Placement, SourceSpec};
use crate::playlist::{ListPlayer, ListStatus};
use crate::sound::Channel;
use crate::timer::{Running, TimerStatus};
use crossbeam_channel::Receiver;
use rl_audio::{Frame, Level, Reduction};
use rl_core::MemoryBudget;
use rl_gpu::{Compositor, Draw, Fill, SourceTexture, Target};
use rl_media::{Live, LiveStatus, MediaKind, Player, Range, Status, VideoFrame};
use std::collections::{HashSet, VecDeque};

/// État d'une entrée, publié à chaque image pour l'interface.
#[derive(Clone)]
pub struct InputInfo {
    pub id: InputId,
    pub spec: SourceSpec,
    pub thumbnail: wgpu::TextureView,
    /// Présent pour les fichiers.
    pub media: Option<Status>,
    /// Présent pour les sources en direct.
    pub live: Option<LiveStatus>,
    /// Présent pour les playlists.
    pub list: Option<ListStatus>,
    /// Présent pour les minuteurs.
    pub timer: Option<TimerStatus>,
    /// Visible à l'antenne, y compris comme calque ou incrustation.
    pub on_air: bool,
    /// Visible dans chacun des programmes.
    pub programs: [bool; MIXES],
    /// Niveau après réglage ; absent tant qu'elle n'a fait aucun son.
    pub level: Option<Level>,
    pub reduction: Reduction,
    /// Niveau perçu des trois dernières secondes, en LUFS ; rien dans le silence.
    pub loudness: Option<f32>,
    /// Faux pour un fichier son, un micro ou une radio.
    pub picture: bool,
    /// Rapport de l'image, une fois connu.
    pub aspect: Option<f32>,
}

pub(crate) struct Input {
    pub id: InputId,
    pub spec: SourceSpec,
    pub config: InputConfig,
    pub thumb: Target,
    pub player: Option<Player>,
    pub list: Option<ListPlayer>,
    pub timer: Option<Running>,
    live: Option<Live>,
    pub on_air: bool,
    pub programs: [bool; MIXES],
    pub channel: Channel,
    /// Image la plus récente, pas encore envoyée au GPU.
    pending: Option<VideoFrame>,
    card: Option<Receiver<VideoFrame>>,
    /// Images retenues, et l'instant où les montrer.
    delayed: VecDeque<(f64, VideoFrame)>,
    clock: f64,
    ended: bool,
    texture: Option<SourceTexture>,
}

impl Input {
    pub fn new(
        id: InputId,
        spec: SourceSpec,
        comp: &Compositor,
        thumb: (u32, u32),
        budget: &MemoryBudget,
        hardware: bool,
    ) -> Self {
        let player = match &spec {
            SourceSpec::File(path) => Some(Player::open(path.clone(), budget.clone(), hardware)),
            _ => None,
        };
        let list = match &spec {
            SourceSpec::List(l) => Some(ListPlayer::new(l.clone(), budget, hardware)),
            _ => None,
        };
        let live = match &spec {
            SourceSpec::Capture(c) => Some(Live::open(c.clone())),
            _ => None,
        };
        let timer = match &spec {
            SourceSpec::Timer(t) => Some(Running::new(*t.clone())),
            _ => None,
        };
        // Dessinée ailleurs : l'antenne n'attend pas la mire.
        let card = matches!(spec, SourceSpec::TestCard).then(|| {
            let (tx, rx) = crossbeam_channel::bounded(1);
            std::thread::spawn(move || tx.send(rl_media::test_card(1920, 1080)));
            rx
        });
        Self {
            id,
            spec,
            card,
            timer,
            list,
            live,
            config: InputConfig::default(),
            thumb: comp.create_target(thumb.0, thumb.1),
            player,
            on_air: false,
            programs: [false; MIXES],
            channel: Channel::default(),
            pending: None,
            delayed: VecDeque::new(),
            clock: 0.0,
            ended: false,
            texture: None,
        }
    }

    pub fn configure(&mut self, config: InputConfig) {
        self.config = config;
        let p = &self.config.playback;
        if let Some(player) = &mut self.player {
            player.set_reduce(p.reduce);
            player.set_range(Range::new(p.start, p.end));
        }
    }

    /// Vrai si l'entrée vient d'arriver au bout et demande la suite.
    /// `size` : dimensions du programme.
    pub fn advance(&mut self, dt: f64, size: (u32, u32)) -> bool {
        if let Some(t) = &mut self.timer {
            return t.advance(dt, size) && self.on_air;
        }
        self.clock += dt;
        let mut new = self.player.as_mut().and_then(|p| p.advance(dt));
        if let Some(card) = self.card.as_ref().and_then(|c| c.try_recv().ok()) {
            (self.card, self.pending) = (None, Some(card));
        }
        if let Some(l) = &mut self.list {
            l.advance(dt);
        }
        if let Some(frame) = self.live.as_mut().and_then(Live::advance) {
            new = Some(frame);
        }
        let delay = self.config.playback.delay_ms.clamp(0.0, MAX_PICTURE_DELAY_MS) as f64 / 1000.0;
        if delay == 0.0 {
            if let Some(frame) = new {
                self.delayed.clear();
                self.pending = Some(frame);
            } else if let Some((_, frame)) = self.delayed.pop_back() {
                // Le retard vient d'être retiré : on saute à la dernière image.
                self.delayed.clear();
                self.pending = Some(frame);
            }
        } else {
            self.delayed.extend(new.map(|f| (self.clock + delay, f)));
            // Un retard raccourci fait passer d'un coup les images dépassées.
            let limit = self.clock + dt * 0.25;
            while self.delayed.front().is_some_and(|d| d.0 <= limit || d.0 > self.clock + delay + dt) {
                self.pending = self.delayed.pop_front().map(|d| d.1);
            }
        }
        self.finish()
    }

    /// Fin de lecture.
    fn finish(&mut self) -> bool {
        let Some(p) = &mut self.player else { return false };
        let ended = p.ended();
        let now = ended && !std::mem::replace(&mut self.ended, ended);
        if !now || !self.on_air {
            return false;
        }
        match self.config.playback.at_end {
            AtEnd::Hold => {}
            AtEnd::Rewind => p.rewind(),
            AtEnd::Next => return true,
        }
        false
    }

    /// Son de l'image montrée. Rend faux si tout est silencieux.
    pub fn sound(&mut self, out: &mut [Frame]) -> bool {
        if let Some(p) = &mut self.player {
            return p.sound(out);
        }
        if let Some(l) = &self.live {
            return l.sound(out);
        }
        self.list.as_mut().is_some_and(|l| l.sound(out))
    }

    fn has_sound(&self) -> bool {
        self.player.as_ref().is_some_and(Player::has_sound) || self.live.as_ref().is_some_and(Live::has_sound)
    }

    pub fn set_tally(&self, program: bool, preview: bool) {
        if let Some(l) = &self.live {
            l.set_tally(program, preview);
        }
    }

    /// Envoie la dernière image au GPU, puis rend aussitôt sa mémoire.
    pub fn upload(&mut self, comp: &Compositor) {
        if let Some(frame) = self.pending.take() {
            SourceTexture::upload(&mut self.texture, comp, &frame.image());
        }
        if let Some(t) = &mut self.timer {
            t.upload(&mut self.texture, comp);
        }
        if let Some(l) = &mut self.list {
            l.upload(comp);
        }
    }

    /// Image propre de l'entrée et son rapport ; rien si elle n'est pas prête.
    fn picture(&self, output: f32, seconds: f32) -> Option<(Fill<'_>, f32)> {
        Some(match &self.spec {
            SourceSpec::Bars => (Fill::Bars { seconds }, output),
            SourceSpec::Color(c) => {
                let [r, g, b] = c.map(|v| v as f32 / 255.0);
                (Fill::Color([r, g, b, 1.0]), output)
            }
            SourceSpec::Scene | SourceSpec::List(_) => return None,
            SourceSpec::TestCard => {
                (Fill::Video { texture: self.texture.as_ref()?, quarter_turns: 0 }, 16.0 / 9.0)
            }
            SourceSpec::Timer(_) => {
                let aspect = self.timer.as_ref()?.aspect();
                (Fill::Video { texture: self.texture.as_ref()?, quarter_turns: 0 }, aspect)
            }
            // Signal perdu : la dernière image reste, mieux qu'un noir à l'antenne.
            SourceSpec::Capture(_) => {
                let aspect = self.live.as_ref()?.status().aspect;
                (Fill::Video { texture: self.texture.as_ref()?, quarter_turns: 0 }, aspect)
            }
            SourceSpec::File(_) => {
                let info = self.player.as_ref()?.info()?;
                let texture = self.texture.as_ref()?;
                (Fill::Video { texture, quarter_turns: info.quarter_turns }, info.aspect)
            }
        })
    }

    /// Images à empiler, du fond vers l'avant : (image, rapport, opacité).
    fn pictures(&self, output: f32, seconds: f32) -> Vec<(Fill<'_>, f32, f32)> {
        match &self.list {
            Some(l) => l.pictures(),
            None => self.picture(output, seconds).map(|(f, a)| (f, a, 1.0)).into_iter().collect(),
        }
    }

    /// Faux pour un son : il n'a rien à montrer à l'antenne.
    pub fn has_picture(&self) -> bool {
        let info = self.player.as_ref().and_then(|p| p.info());
        info.is_none_or(|i| i.kind != MediaKind::Audio) && self.live.as_ref().is_none_or(Live::has_picture)
    }

    pub fn info(&self) -> InputInfo {
        let live = self.live.as_ref().map(Live::status);
        InputInfo {
            id: self.id,
            spec: self.spec.clone(),
            thumbnail: self.thumb.view.clone(),
            media: self.player.as_ref().map(Player::status),
            on_air: self.on_air,
            programs: self.programs,
            picture: self.has_picture(),
            level: (self.channel.heard || self.has_sound()).then(|| self.channel.level()),
            reduction: self.channel.reduction(),
            loudness: self.channel.loudness(),
            aspect: match &live {
                Some(l) => Some(l.aspect),
                None if self.list.is_some() => self.list.as_ref().and_then(ListPlayer::aspect),
                None => self.player.as_ref().and_then(|p| p.info()).map(|i| i.aspect),
            },
            list: self.list.as_ref().map(ListPlayer::status),
            timer: self.timer.as_ref().map(Running::status),
            live,
        }
    }
}

pub(crate) fn find(inputs: &[Input], id: Option<InputId>) -> Option<&Input> {
    inputs.iter().find(|i| Some(i.id) == id)
}

/// Dessine l'image d'une entrée à la position voulue, avec ses couleurs et son
/// incrustation mais sans ses calques.
pub(crate) fn placed<'a>(
    input: &'a Input,
    placement: &Placement,
    output: f32,
    seconds: f32,
) -> Vec<Draw<'a>> {
    let draw = |(fill, aspect, opacity)| {
        let mut draw = placement.draw(fill, aspect, output);
        draw.adjust = input.config.adjust.gpu();
        draw.key = input.config.key.gpu();
        draw.opacity *= opacity;
        draw
    };
    input.pictures(output, seconds).into_iter().map(draw).collect()
}

/// Tous les calques d'une entrée, du fond vers l'avant.
pub(crate) fn scene(inputs: &[Input], id: Option<InputId>, output: f32, seconds: f32) -> Vec<Draw<'_>> {
    let Some(input) = find(inputs, id) else { return Vec::new() };
    let base = placed(input, &input.config.placement, output, seconds);
    let layers = input.config.layers.iter().filter(|l| l.visible).flat_map(|l| {
        let source = find(inputs, Some(l.source));
        source.map_or(Vec::new(), |s| placed(s, &l.placement, output, seconds))
    });
    base.into_iter().chain(layers).collect()
}

/// L'entrée telle qu'elle arrive, sans aucun réglage.
pub(crate) fn clean(inputs: &[Input], id: InputId, output: f32, seconds: f32) -> Vec<Draw<'_>> {
    match find(inputs, Some(id)) {
        Some(i) if i.spec != SourceSpec::Scene => {
            let whole = Placement::default();
            let draw = |(fill, aspect, opacity)| {
                let mut draw = whole.draw(fill, aspect, output);
                draw.opacity *= opacity;
                draw
            };
            i.pictures(output, seconds).into_iter().map(draw).collect()
        }
        _ => scene(inputs, Some(id), output, seconds),
    }
}

/// Ajoute une entrée et ses calques visibles.
pub(crate) fn add_scene(inputs: &[Input], id: InputId, to: &mut HashSet<InputId>) {
    to.insert(id);
    if let Some(i) = find(inputs, Some(id)) {
        to.extend(i.config.layers.iter().filter(|l| l.visible).map(|l| l.source));
    }
}
