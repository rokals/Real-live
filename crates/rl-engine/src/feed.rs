//! Images et sons d'un programme, sans trou entre les deux, vers un encodeur.
use rl_audio::Frame;
use rl_core::FrameRate;
use rl_core::Hold;
use rl_gpu::{Compositor, Picture, Readback, Target};
use std::sync::{Arc, Mutex};

/// Images en attente au plus : de quoi absorber une hésitation.
const WAITING: usize = 10;

pub(crate) struct Shot {
    pub picture: Picture,
    /// Images écoulées depuis le début, manquantes comprises.
    pub index: u64,
    pub rate: FrameRate,
    pub sound: Vec<Frame>,
}

pub(crate) struct Feed {
    readback: Readback,
    /// Son depuis la dernière image partie vers la mémoire.
    carry: Vec<Frame>,
    index: u64,
}

impl Default for Feed {
    fn default() -> Self {
        Self { readback: Readback::new(WAITING), carry: Vec::new(), index: 0 }
    }
}

impl Feed {
    /// Le temps passe : `elapsed` images, et leur son.
    pub fn listen(&mut self, block: &[Frame], elapsed: u64) {
        self.carry.extend(block);
        self.index += elapsed;
    }

    pub fn push(
        &mut self,
        comp: &Compositor,
        target: &Target,
        rate: FrameRate,
        send: impl FnOnce(Shot) + Send + 'static,
    ) {
        let Some(index) = self.index.checked_sub(1) else { return };
        let sound = Arc::new(Mutex::new(std::mem::take(&mut self.carry)));
        let taken = sound.clone();
        let sent = self.readback.copy_nv12(comp, target, move |picture| {
            let sound = std::mem::take(&mut *taken.hold());
            send(Shot { picture, index, rate, sound });
        });
        if !sent {
            // Rien n'est parti : ce son ira avec l'image suivante.
            self.carry = std::mem::take(&mut *sound.hold());
        }
    }
}
