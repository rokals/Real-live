use rl_core::MemoryBudget;
use rl_gpu::{Compositor, Draw, Fill, Rect, SourceTexture, Target, fit};
use rl_media::{MediaKind, Player, Status, VideoFrame};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputId(pub u32);

/// Ce que l'on ajoute comme entrée.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceSpec {
    Bars,
    Color([u8; 3]),
    File(PathBuf),
}

/// État d'une entrée, publié à chaque image pour l'interface.
#[derive(Clone)]
pub struct InputInfo {
    pub id: InputId,
    pub spec: SourceSpec,
    pub thumbnail: wgpu::TextureView,
    /// Présent pour les fichiers vidéo.
    pub media: Option<Status>,
}

pub const THUMB_W: u32 = 320;
pub const THUMB_H: u32 = 180;

pub(crate) struct Input {
    pub id: InputId,
    pub spec: SourceSpec,
    pub thumb: Target,
    pub player: Option<Player>,
    /// Image la plus récente, pas encore envoyée au GPU.
    pending: Option<VideoFrame>,
    texture: Option<SourceTexture>,
}

impl Input {
    pub fn new(
        id: InputId,
        spec: SourceSpec,
        comp: &Compositor,
        budget: &MemoryBudget,
        hardware: bool,
    ) -> Self {
        let player = match &spec {
            SourceSpec::File(path) => Some(Player::open(path.clone(), budget.clone(), hardware)),
            _ => None,
        };
        let thumb = comp.create_target(THUMB_W, THUMB_H);
        Self { id, spec, thumb, player, pending: None, texture: None }
    }

    pub fn advance(&mut self, dt: f64) {
        if let Some(frame) = self.player.as_mut().and_then(|p| p.advance(dt)) {
            self.pending = Some(frame);
        }
    }

    /// Envoie la dernière image au GPU, puis rend aussitôt sa mémoire.
    pub fn upload(&mut self, comp: &Compositor) {
        if let Some(frame) = self.pending.take() {
            SourceTexture::upload(&mut self.texture, comp, &frame.image());
        }
    }

    /// Calques de l'entrée dans une sortie au rapport `aspect`.
    pub fn draws(&self, aspect: f32, seconds: f32) -> Vec<Draw<'_>> {
        let fill = match &self.spec {
            SourceSpec::Bars => Fill::Bars { seconds },
            SourceSpec::Color(c) => {
                let [r, g, b] = c.map(|v| v as f32 / 255.0);
                Fill::Color([r, g, b, 1.0])
            }
            SourceSpec::File(_) => {
                let info = self.player.as_ref().and_then(|p| p.info());
                let (Some(texture), Some(info)) = (&self.texture, info) else { return Vec::new() };
                let fill = Fill::Video { texture, quarter_turns: info.quarter_turns };
                return vec![Draw::new(fill, fit(info.aspect, aspect))];
            }
        };
        vec![Draw::new(fill, Rect::FULL)]
    }

    /// Faux pour un son : il n'a rien à montrer à l'antenne.
    pub fn has_picture(&self) -> bool {
        let info = self.player.as_ref().and_then(|p| p.info());
        info.is_none_or(|i| i.kind != MediaKind::Audio)
    }

    pub fn info(&self) -> InputInfo {
        InputInfo {
            id: self.id,
            spec: self.spec.clone(),
            thumbnail: self.thumb.view.clone(),
            media: self.player.as_ref().map(Player::status),
        }
    }
}
