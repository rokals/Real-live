use crate::model::{Direction, InputId, TransitionConfig, TransitionKind};
use rl_gpu::Rect;

/// Passage en cours d'une entrée à une autre.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Transition {
    pub from: Option<InputId>,
    pub to: Option<InputId>,
    pub config: TransitionConfig,
    /// Avancement brut, 0..1.
    pub progress: f32,
    /// Tenue à la main par la barre : le temps n'avance pas.
    pub manual: bool,
    /// Temps écoulé, pour abandonner un stinger qui ne démarre pas.
    pub elapsed: f32,
}

/// Une image de la transition : (rectangle, zone lue, opacité).
pub(crate) type Piece = (Rect, Rect, f32);

impl Transition {
    pub fn is_stinger(&self) -> bool {
        self.config.kind == TransitionKind::Stinger && self.config.stinger.is_some() && !self.manual
    }

    /// Avance ; vrai quand c'est fini. Le stinger est suivi par le moteur.
    pub fn advance(&mut self, dt: f32) -> bool {
        self.elapsed += dt;
        if !self.manual && !self.is_stinger() {
            self.progress += dt * 1000.0 / self.config.duration_ms.max(1) as f32;
        }
        self.progress >= 1.0 && !self.manual
    }

    /// Ancienne image puis nouvelle, dans l'ordre où les dessiner.
    pub fn pieces(&self) -> (Piece, Piece) {
        let p = self.progress.clamp(0.0, 1.0);
        // Départ et arrivée en douceur pour les mouvements ; à la main, la
        // barre commande directement.
        let eased = if self.manual { p } else { p * p * (3.0 - 2.0 * p) };
        pieces(self.config.kind, self.config.direction, p, eased)
    }
}

fn pieces(kind: TransitionKind, direction: Direction, p: f32, eased: f32) -> (Piece, Piece) {
    let full = Rect::FULL;
    let still = (full, full, 1.0);
    let shifted = |x: f32, y: f32| (Rect { x, y, ..full }, full, 1.0);
    match kind {
        // Un stinger sans vidéo, ou à la barre, retombe sur un fondu.
        TransitionKind::Fade | TransitionKind::Stinger => (still, (full, full, p)),
        TransitionKind::Wipe => {
            let r = match direction {
                Direction::Right => Rect { w: p, ..full },
                Direction::Left => Rect { x: 1.0 - p, w: p, ..full },
                Direction::Down => Rect { h: p, ..full },
                Direction::Up => Rect { y: 1.0 - p, h: p, ..full },
            };
            (still, (r, r, 1.0))
        }
        TransitionKind::Push => {
            let e = eased;
            match direction {
                Direction::Left => (shifted(-e, 0.0), shifted(1.0 - e, 0.0)),
                Direction::Right => (shifted(e, 0.0), shifted(e - 1.0, 0.0)),
                Direction::Up => (shifted(0.0, -e), shifted(0.0, 1.0 - e)),
                Direction::Down => (shifted(0.0, e), shifted(0.0, e - 1.0)),
            }
        }
        TransitionKind::Zoom => {
            let o = (1.0 - eased) / 2.0;
            (still, (Rect { x: o, y: o, w: eased, h: eased }, full, 1.0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Toute transition part de l'ancienne image et finit sur la nouvelle.
    #[test]
    fn starts_and_ends_clean() {
        use Direction::*;
        use TransitionKind::*;
        for kind in [Fade, Wipe, Push, Zoom] {
            for d in [Left, Right, Up, Down] {
                let (a, b) = pieces(kind, d, 0.0, 0.0);
                assert_eq!(a, (Rect::FULL, Rect::FULL, 1.0), "{kind:?} {d:?}");
                let hidden = b.2 == 0.0 || b.0.w * b.0.h == 0.0 || b.0.x.abs() >= 1.0 || b.0.y.abs() >= 1.0;
                assert!(hidden, "{kind:?} {d:?} {b:?}");
                let (_, b) = pieces(kind, d, 1.0, 1.0);
                assert_eq!(b, (Rect::FULL, Rect::FULL, 1.0), "{kind:?} {d:?}");
            }
        }
    }
}
