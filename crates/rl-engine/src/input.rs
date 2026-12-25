use rl_gpu::{Compositor, Draw, Fill, Rect, Target};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InputId(pub u32);

/// Ce que l'on ajoute comme entrée.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceSpec {
    Bars,
    Color([u8; 3]),
}

/// État d'une entrée, publié à chaque image pour l'interface.
#[derive(Clone)]
pub struct InputInfo {
    pub id: InputId,
    pub spec: SourceSpec,
    pub thumbnail: wgpu::TextureView,
}

pub const THUMB_W: u32 = 320;
pub const THUMB_H: u32 = 180;

pub(crate) struct Input {
    pub id: InputId,
    pub spec: SourceSpec,
    pub thumb: Target,
}

impl Input {
    pub fn new(id: InputId, spec: SourceSpec, comp: &Compositor) -> Self {
        Self { id, spec, thumb: comp.create_target(THUMB_W, THUMB_H) }
    }

    /// Calques de l'entrée dans une sortie au rapport `aspect`.
    pub fn draws(&self, _aspect: f32, seconds: f32) -> Vec<Draw<'_>> {
        let fill = match &self.spec {
            SourceSpec::Bars => Fill::Bars { seconds },
            SourceSpec::Color(c) => {
                let [r, g, b] = c.map(|v| v as f32 / 255.0);
                Fill::Color([r, g, b, 1.0])
            }
        };
        vec![Draw::new(fill, Rect::FULL)]
    }

    pub fn info(&self) -> InputInfo {
        InputInfo { id: self.id, spec: self.spec.clone(), thumbnail: self.thumb.view.clone() }
    }
}
