//! Mesure du niveau des fichiers, un à la fois, sans ralentir le reste.
use crate::session::Session;
use crossbeam_channel::Receiver;
use eframe::egui;
use rl_engine::{Engine, InputId, Playback, SourceSpec, media};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

/// Fichier et morceau mesurés ; les bornes en millisecondes.
type Key = (PathBuf, u64, u64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Measure {
    /// Part déjà lue, si la durée est connue.
    Running(f32),
    /// (LUFS, crête en facteur) ; rien si le fichier est muet ou illisible.
    Done(Option<(f32, f32)>),
}

struct Job {
    key: Key,
    done: Receiver<Option<(f32, f32)>>,
    /// Instant atteint, en millisecondes.
    at: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Levels {
    known: HashMap<Key, Option<(f32, f32)>>,
    job: Option<Job>,
    asked: HashSet<Key>,
    /// Médias à amener à ce niveau, l'un après l'autre.
    queue: Vec<(InputId, f32)>,
}

/// Gain qui amène un son à ce niveau, dans les limites du fader.
pub fn gain_for(target: f32, lufs: f32) -> f32 {
    (target - lufs).clamp(-60.0, 12.0)
}

impl Levels {
    pub fn get(&mut self, ctx: &egui::Context, path: &Path, p: &Playback, duration: f64) -> Measure {
        let ms = |s: f64| (s.max(0.0) * 1000.0).round() as u64;
        let key = (path.to_path_buf(), ms(p.start), ms(p.end));
        if let Some(found) = self.known.get(&key) {
            return Measure::Done(*found);
        }
        self.asked.insert(key.clone());
        match &self.job {
            Some(j) if j.key == key => {
                let end = if p.end > 0.0 { p.end } else { duration };
                let part = (j.at.load(Relaxed) as f64 / 1000.0 - p.start) / (end - p.start).max(0.1);
                Measure::Running(part.clamp(0.0, 1.0) as f32)
            }
            // Bornes en train de bouger : on attend la souris.
            None if !ctx.input(|i| i.pointer.any_down()) => {
                self.start(ctx, key, media::Range::new(p.start, p.end));
                Measure::Running(0.0)
            }
            _ => Measure::Running(0.0),
        }
    }

    fn start(&mut self, ctx: &egui::Context, key: Key, range: media::Range) {
        let (tx, done) = crossbeam_channel::bounded(1);
        let (at, cancel) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicBool::new(false)));
        let (path, a, c, ctx) = (key.0.clone(), at.clone(), cancel.clone(), ctx.clone());
        std::thread::spawn(move || {
            let progress = |t: f64| {
                a.store((t * 1000.0) as u32, Relaxed);
                !c.load(Relaxed)
            };
            let found = media::measure_loudness(&path, range, progress);
            if let Err(e) = &found {
                log::warn!("niveau de {} : {e}", path.display());
            }
            if !c.load(Relaxed) {
                let _ = tx.send(found.ok().flatten());
                ctx.request_repaint();
            }
        });
        self.job = Some(Job { key, done, at, cancel });
    }

    /// Amène ces médias au même niveau, dès qu'ils sont mesurés.
    pub fn level_all(&mut self, session: &Session, target: f32) {
        let files = session.items.iter().filter(|i| matches!(i.spec, SourceSpec::File(_)));
        self.queue = files.map(|i| (i.id, target)).collect();
    }

    pub fn leveling(&self) -> usize {
        self.queue.len()
    }

    /// Une fois par image, après l'affichage.
    pub fn update(&mut self, ctx: &egui::Context, engine: &Engine, session: &mut Session) {
        while let Some((id, target)) = self.queue.first().copied() {
            let item = session.items.iter().find(|i| i.id == id);
            let Some((SourceSpec::File(path), config)) = item.map(|i| (&i.spec, &i.config)) else {
                self.queue.remove(0);
                continue;
            };
            let (path, mut config) = (path.clone(), config.clone());
            match self.get(ctx, &path, &config.playback, 0.0) {
                Measure::Running(_) => break,
                Measure::Done(found) => {
                    if let Some((lufs, _)) = found {
                        config.sound.gain_db = gain_for(target, lufs);
                        session.configure(engine, id, config);
                    }
                    self.queue.remove(0);
                }
            }
        }
        let asked = std::mem::take(&mut self.asked);
        let Some(job) = &self.job else { return };
        if let Ok(found) = job.done.try_recv() {
            self.known.insert(job.key.clone(), found);
            self.job = None;
        } else if !asked.contains(&job.key) {
            // Plus personne n'attend cette mesure.
            job.cancel.store(true, Relaxed);
            self.job = None;
        }
    }
}
