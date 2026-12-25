use crate::model::{InputConfig, InputId, SourceSpec};
use rl_core::MemoryBudget;
use rl_gpu::{Compositor, Draw, Fill, SourceTexture, Target};
use rl_media::{Live, LiveStatus, MediaKind, Player, Status, VideoFrame};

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
    /// Visible à l'antenne, y compris comme calque ou incrustation.
    pub on_air: bool,
    /// Rapport de l'image, une fois connu.
    pub aspect: Option<f32>,
}

pub(crate) struct Input {
    pub id: InputId,
    pub spec: SourceSpec,
    pub config: InputConfig,
    pub thumb: Target,
    pub player: Option<Player>,
    live: Option<Live>,
    pub on_air: bool,
    /// Image la plus récente, pas encore envoyée au GPU.
    pending: Option<VideoFrame>,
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
        let live = match &spec {
            SourceSpec::Capture(c) => Some(Live::open(c.clone())),
            _ => None,
        };
        Self {
            id,
            spec,
            live,
            config: InputConfig::default(),
            thumb: comp.create_target(thumb.0, thumb.1),
            player,
            on_air: false,
            pending: None,
            texture: None,
        }
    }

    pub fn advance(&mut self, dt: f64) {
        if let Some(frame) = self.player.as_mut().and_then(|p| p.advance(dt)) {
            self.pending = Some(frame);
        }
        if let Some(frame) = self.live.as_mut().and_then(Live::advance) {
            self.pending = Some(frame);
        }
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
    }

    /// Image propre de l'entrée et son rapport ; rien si elle n'est pas prête.
    fn picture(&self, output: f32, seconds: f32) -> Option<(Fill<'_>, f32)> {
        Some(match &self.spec {
            SourceSpec::Bars => (Fill::Bars { seconds }, output),
            SourceSpec::Color(c) => {
                let [r, g, b] = c.map(|v| v as f32 / 255.0);
                (Fill::Color([r, g, b, 1.0]), output)
            }
            SourceSpec::Scene => return None,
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

    /// Faux pour un son : il n'a rien à montrer à l'antenne.
    pub fn has_picture(&self) -> bool {
        let info = self.player.as_ref().and_then(|p| p.info());
        info.is_none_or(|i| i.kind != MediaKind::Audio)
    }

    pub fn info(&self) -> InputInfo {
        let live = self.live.as_ref().map(Live::status);
        InputInfo {
            id: self.id,
            spec: self.spec.clone(),
            thumbnail: self.thumb.view.clone(),
            media: self.player.as_ref().map(Player::status),
            on_air: self.on_air,
            aspect: match &live {
                Some(l) => Some(l.aspect),
                None => self.player.as_ref().and_then(|p| p.info()).map(|i| i.aspect),
            },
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
    placement: &crate::model::Placement,
    output: f32,
    seconds: f32,
) -> Option<Draw<'a>> {
    let (fill, aspect) = input.picture(output, seconds)?;
    let mut draw = placement.draw(fill, aspect, output);
    draw.adjust = input.config.adjust.gpu();
    draw.key = input.config.key.gpu();
    Some(draw)
}

/// Tous les calques d'une entrée, du fond vers l'avant.
pub(crate) fn scene(inputs: &[Input], id: Option<InputId>, output: f32, seconds: f32) -> Vec<Draw<'_>> {
    let Some(input) = find(inputs, id) else { return Vec::new() };
    let base = placed(input, &input.config.placement, output, seconds);
    let layers = input.config.layers.iter().filter(|l| l.visible).filter_map(|l| {
        let source = find(inputs, Some(l.source))?;
        placed(source, &l.placement, output, seconds)
    });
    base.into_iter().chain(layers).collect()
}
