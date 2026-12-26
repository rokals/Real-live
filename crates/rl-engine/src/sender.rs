//! Sorties extérieures : un fil par sortie, pour que ni l'encodage ni une carte
//! lente ne freinent jamais le moteur.
use crate::model::Route;
use crossbeam_channel::{Sender, bounded};
use rl_audio::{Frame, RATE};
use rl_core::FrameRate;
use rl_gpu::{Compositor, Picture, Readback, Target};
use rl_media::{Destination, Shot, open_output};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Attente avant de rouvrir une sortie en panne.
const RETRY: Duration = Duration::from_secs(2);

/// Son gardé au plus pour une sortie qui ne suit pas.
const SOUND: usize = RATE as usize / 2;

/// Une sortie extérieure et ce qu'elle montre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    pub to: Destination,
    pub route: Route,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendingStatus {
    pub to: Destination,
    /// Récepteurs connectés s'ils se comptent, ou la raison de l'échec.
    pub state: Result<Option<u32>, String>,
}

pub(crate) struct Outgoing {
    pub config: Sending,
    readback: Readback,
    tx: Sender<(Picture, FrameRate)>,
    /// Son depuis la dernière image partie vers la mémoire.
    carry: Vec<Frame>,
    /// Son des images arrivées : contrairement à elles, il ne se saute pas.
    sound: Arc<Mutex<VecDeque<Frame>>>,
    state: Arc<Mutex<Result<Option<u32>, String>>>,
}

impl Outgoing {
    pub fn new(config: Sending) -> Self {
        // Une image en attente au plus : la plus fraîche passe, le reste saute.
        let (tx, rx) = bounded::<(Picture, FrameRate)>(1);
        let state = Arc::new(Mutex::new(Ok(None)));
        let (shared, to) = (state.clone(), config.to.clone());
        let sound = Arc::new(Mutex::new(VecDeque::new()));
        let heard = sound.clone();
        let run = move || {
            let mut output = None;
            let mut retry: Option<Instant> = None;
            for (p, rate) in rx {
                let sound: Vec<Frame> = heard.lock().unwrap().drain(..).collect();
                if retry.is_some_and(|t| t.elapsed() < RETRY) {
                    continue;
                }
                let sent = (|| {
                    if output.is_none() {
                        output = Some(open_output(&to)?);
                    }
                    let Some(o) = output.as_mut() else { return Ok(None) };
                    p.read(|data| {
                        let (width, height, stride) = (p.width, p.height, p.stride);
                        o.send(Shot {
                            data,
                            width,
                            height,
                            stride,
                            rate: (rate.num, rate.den),
                            sound: &sound,
                        })
                    })
                    .unwrap_or(Ok(()))?;
                    Ok(o.viewers())
                })();
                if let Err(e) = &sent {
                    output = None;
                    retry = Some(Instant::now());
                    if *shared.lock().unwrap() != sent {
                        log::warn!("sortie {to:?} : {e}");
                    }
                } else {
                    retry = None;
                }
                *shared.lock().unwrap() = sent;
            }
        };
        if let Err(e) = std::thread::Builder::new().name("sortie".into()).spawn(run) {
            log::error!("fil de sortie : {e}");
            *state.lock().unwrap() = Err(e.to_string());
        }
        Self { config, readback: Readback::default(), tx, carry: Vec::new(), sound, state }
    }

    /// Son de l'image qui vient ; même si elle est perdue, il partira avec la suivante.
    pub fn listen(&mut self, block: &[Frame]) {
        self.carry.extend(block);
        let extra = self.carry.len().saturating_sub(SOUND);
        self.carry.drain(..extra);
    }

    pub fn push(&mut self, comp: &Compositor, target: &Target, rate: FrameRate) {
        let (tx, sound, block) = (self.tx.clone(), self.sound.clone(), self.carry.clone());
        // Le son attend son image, le temps qu'elle revienne de la carte graphique.
        let sent = self.readback.copy(comp, target, move |p| {
            let mut s = sound.lock().unwrap();
            s.extend(block);
            let extra = s.len().saturating_sub(SOUND);
            s.drain(..extra);
            drop(s);
            let _ = tx.try_send((p, rate));
        });
        if sent {
            self.carry.clear();
        }
    }

    pub fn status(&self) -> SendingStatus {
        SendingStatus { to: self.config.to.clone(), state: self.state.lock().unwrap().clone() }
    }
}
