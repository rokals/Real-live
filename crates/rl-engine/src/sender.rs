//! Sorties réseau : un fil par sortie, pour que l'encodage ne freine jamais le moteur.
use crate::model::Route;
use crossbeam_channel::{Sender, bounded};
use rl_core::FrameRate;
use rl_gpu::{Compositor, Picture, Readback, Target};
use rl_media::NdiSender;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

/// Une sortie NDI et ce qu'elle montre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    /// Nom vu sur le réseau.
    pub name: String,
    pub route: Route,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendingStatus {
    pub name: String,
    /// Récepteurs connectés ; `None` si l'envoi n'a pas pu démarrer.
    pub viewers: Option<u32>,
}

const FAILED: i32 = -1;

pub(crate) struct Outgoing {
    pub config: Sending,
    readback: Readback,
    tx: Sender<(Picture, FrameRate)>,
    viewers: Arc<AtomicI32>,
}

impl Outgoing {
    pub fn new(config: Sending) -> Self {
        // Une image en attente au plus : la plus fraîche passe, le reste saute.
        let (tx, rx) = bounded::<(Picture, FrameRate)>(1);
        let viewers = Arc::new(AtomicI32::new(0));
        let (shared, name) = (viewers.clone(), config.name.clone());
        let run = move || {
            let sender = match NdiSender::open(&name) {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("sortie {name} : {e}");
                    return shared.store(FAILED, Relaxed);
                }
            };
            for (p, rate) in rx {
                p.read(|data| sender.send(data, (p.width, p.height), p.stride, (rate.num, rate.den)));
                shared.store(sender.viewers() as i32, Relaxed);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("sortie NDI".into()).spawn(run) {
            log::error!("fil de sortie : {e}");
            viewers.store(FAILED, Relaxed);
        }
        Self { config, readback: Readback::default(), tx, viewers }
    }

    pub fn push(&self, comp: &Compositor, target: &Target, rate: FrameRate) {
        if self.viewers.load(Relaxed) == FAILED {
            return;
        }
        let tx = self.tx.clone();
        self.readback.copy(comp, target, move |p| _ = tx.try_send((p, rate)));
    }

    pub fn status(&self) -> SendingStatus {
        let viewers = u32::try_from(self.viewers.load(Relaxed)).ok();
        SendingStatus { name: self.config.name.clone(), viewers }
    }
}
