use crate::bell::Bell;
use crate::decoder;
use crate::frame::VideoFrame;
use crate::isolated::{self, Outlet};
use crate::sound::{self, Track};
use rl_audio::Frame;
use rl_core::Hold;
use rl_core::{MemoryBudget, Permit};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

/// Nature réelle du fichier, d'après son contenu et non son extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    /// Image fixe : ni lecture, ni durée.
    Image,
    Video,
    /// Son seul, pochette éventuelle ignorée.
    Audio,
}

/// Piste son d'un fichier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SoundInfo {
    pub codec: String,
    pub rate: u32,
    pub channels: u32,
    /// Pistes son du fichier ; seule la principale est jouée.
    pub tracks: usize,
}

/// Morceau du fichier à jouer, en secondes.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Range {
    pub start: f64,
    /// Infini : jusqu'au bout.
    pub end: f64,
}

/// Plus court morceau que l'on peut lire en boucle.
pub const SHORTEST: f64 = 0.2;

impl Default for Range {
    fn default() -> Self {
        Self { start: 0.0, end: f64::INFINITY }
    }
}

impl Range {
    /// Zéro à la fin veut dire « jusqu'au bout ».
    pub fn new(start: f64, end: f64) -> Self {
        let start = if start.is_finite() { start.max(0.0) } else { 0.0 };
        let end = if end > 0.0 { end.max(start + SHORTEST) } else { f64::INFINITY };
        Self { start, end }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub kind: MediaKind,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    /// En secondes ; 0 si inconnue.
    pub duration: f64,
    /// Rapport d'affichage, rotation et pixels non carrés compris.
    pub aspect: f32,
    /// Quarts de tour horaires à appliquer à l'affichage.
    pub quarter_turns: u8,
    pub codec: String,
    /// Décodage confié à la carte graphique (demandé et accepté).
    pub hardware: bool,
    /// Format du fichier, comme « mov » ou « matroska ».
    pub container: String,
    /// Débit total, en bits par seconde ; 0 si inconnu.
    pub bitrate: u64,
    /// Poids du fichier, en octets.
    pub bytes: u64,
    /// Format des pixels, comme « yuv420p10le ».
    pub pixels: String,
    pub sound: Option<SoundInfo>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Opening,
    Ready,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Status {
    pub phase: Phase,
    pub playing: bool,
    pub looping: bool,
    pub ended: bool,
    /// Position dans le média, en secondes.
    pub position: f64,
    pub range: Range,
    /// Fois où une image attendue n'était pas prête.
    pub late: u64,
    pub info: Option<Arc<MediaInfo>>,
}

pub(crate) struct Queued {
    pub frame: VideoFrame,
    /// Instant dans le média.
    pub time: f64,
    /// Début et fin sur la ligne de temps de sortie, continue à travers les boucles.
    pub start: f64,
    pub end: f64,
    pub _permit: Permit,
}

pub(crate) struct State {
    pub queue: VecDeque<Queued>,
    pub phase: Phase,
    pub info: Option<MediaInfo>,
    /// Change à chaque recherche : les images de l'ancienne sont jetées.
    pub generation: u64,
    pub seek_to: f64,
    pub range: Range,
    /// Diviseur de définition : 1, 2 ou 4.
    pub reduce: u32,
    pub playing: bool,
    pub looping: bool,
    pub eof: bool,
    pub stop: bool,
    /// Le décodeur a dû repartir : se recaler sur la prochaine image.
    pub resync: bool,
    /// `info` a été corrigée après l'ouverture.
    pub info_changed: bool,
    /// Instant montré : où reprendre si le décodeur tombe.
    pub at: f64,
}

impl State {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            phase: Phase::Opening,
            info: None,
            generation: 0,
            seek_to: 0.0,
            range: Range::default(),
            reduce: 1,
            playing: false,
            looping: false,
            eof: false,
            stop: false,
            resync: false,
            info_changed: false,
            at: 0.0,
        }
    }
}

pub(crate) struct Shared {
    pub state: Mutex<State>,
    pub wake: Condvar,
    pub budget: MemoryBudget,
    /// Pour le fil qui fait le lien avec un processus de lecture.
    pub bell: Arc<Bell>,
    /// Présent dans ce processus-là : les images partent par ici.
    pub outlet: Option<Arc<Outlet>>,
}

impl Shared {
    fn new(budget: MemoryBudget) -> Self {
        let (state, wake) = (Mutex::new(State::new()), Condvar::new());
        Self { state, wake, budget, bell: Arc::default(), outlet: None }
    }

    /// Côté processus de lecture : la mémoire se compte chez celui qui affiche.
    pub fn remote(outlet: Arc<Outlet>) -> Self {
        Self { outlet: Some(outlet), ..Self::new(MemoryBudget::new(0)) }
    }

    pub fn notify(&self) {
        self.wake.notify_all();
        self.bell.ring();
    }
}

/// Lecteur piloté image par image par l'horloge du moteur. Aucun appel ne
/// bloque sur le disque ni sur le décodage.
pub struct Player {
    shared: Arc<Shared>,
    info: Option<Arc<MediaInfo>>,
    playing: bool,
    looping: bool,
    range: Range,
    ended: bool,
    /// La prochaine image s'affiche dès qu'elle arrive, même à l'arrêt.
    waiting_first: bool,
    next_seek: Option<f64>,
    clock: f64,
    position: f64,
    shown_start: f64,
    shown_end: f64,
    late: u64,
    sound: Track,
}

impl Player {
    pub fn open(path: PathBuf, budget: MemoryBudget, hardware: bool) -> Self {
        let shared = Arc::new(Shared::new(budget));
        let voice = Arc::new(sound::Shared::new(shared.bell.clone()));
        let (worker, v) = (shared.clone(), voice.clone());
        let run = move || {
            if isolated::file(&path, hardware, &worker, &v).is_err() {
                sound::spawn(path.clone(), v);
                decoder::run(&path, hardware, &worker);
            }
        };
        if let Err(e) = std::thread::Builder::new().name("décodage".into()).spawn(run) {
            shared.state.hold().phase = Phase::Failed(e.to_string());
        }
        let sound = Track::new(voice);
        Self {
            shared,
            info: None,
            playing: false,
            looping: false,
            range: Range::default(),
            ended: false,
            waiting_first: true,
            next_seek: None,
            clock: 0.0,
            position: 0.0,
            shown_start: 0.0,
            shown_end: 0.0,
            late: 0,
            sound,
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        if playing && self.ended {
            self.rewind();
        }
        self.playing = playing;
        self.shared.state.hold().playing = playing;
        self.shared.notify();
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
        self.sound.set_looping(looping);
        self.shared.state.hold().looping = looping;
        self.shared.notify();
    }

    /// Retour au point de départ.
    pub fn rewind(&mut self) {
        self.seek(self.range.start);
    }

    /// Ne joue que ce morceau. La position reste, si elle est dedans.
    pub fn set_range(&mut self, range: Range) {
        if range == self.range {
            return;
        }
        let at_start = self.position <= self.range.start + 1e-3;
        self.range = range;
        self.sound.set_range(range);
        self.shared.state.hold().range = range;
        self.seek(if at_start { range.start } else { self.position });
    }

    /// Définition réduite pour économiser la mémoire et la carte graphique.
    pub fn set_reduce(&mut self, by: u32) {
        let mut s = self.shared.state.hold();
        if std::mem::replace(&mut s.reduce, by) != by {
            drop(s);
            if self.info.as_ref().is_some_and(|i| i.kind == MediaKind::Video) {
                self.seek(self.position);
            }
        }
    }

    pub fn seek(&mut self, to: f64) {
        if !self.is_video() && !self.is_sound() {
            return;
        }
        let to = to.max(self.range.start);
        // Au point de fin, on montre la dernière image du morceau.
        let to = if to >= self.range.end { (self.range.end - 0.04).max(self.range.start) } else { to };
        self.ended = false;
        self.position = to;
        self.sound.cue(to);
        if self.is_sound() || self.info.is_none() {
            self.clock = to;
        }
        if self.is_sound() {
            return;
        }
        if self.waiting_first && self.info.is_some() {
            // Une recherche est en cours : on la laisse aboutir. Pendant un
            // glissement rapide, l'image suit au lieu de rester figée.
            self.next_seek = Some(to);
        } else {
            self.seek_now(to);
        }
    }

    fn seek_now(&mut self, to: f64) {
        self.waiting_first = true;
        let mut s = self.shared.state.hold();
        s.generation += 1;
        (s.seek_to, s.at) = (to, to);
        s.eof = false;
        let old = std::mem::take(&mut s.queue);
        drop(s);
        self.shared.notify();
        drop(old);
    }

    /// Avance de `dt` secondes et rend l'image à montrer si elle change.
    pub fn advance(&mut self, dt: f64) -> Option<VideoFrame> {
        let mut s = self.shared.state.hold();
        if self.info.is_none() || s.resync || std::mem::take(&mut s.info_changed) {
            self.info = s.info.clone().map(Arc::new);
            if !self.is_video() {
                // Prise un instant pour une vidéo : ses « retards » n'en étaient pas.
                self.late = 0;
            }
        }
        self.waiting_first |= std::mem::take(&mut s.resync);
        if self.is_sound() {
            drop(s);
            self.advance_sound(dt);
            return None;
        }
        if !self.waiting_first && !self.is_video() {
            return None;
        }
        let mut shown = None;
        if self.waiting_first {
            let q = s.queue.pop_front()?;
            self.waiting_first = false;
            self.clock = q.start;
            shown = Some(q);
        } else if self.playing {
            self.clock += dt;
            // Un quart d'image de tolérance : certains fichiers arrondissent
            // leurs horodatages à la milliseconde, ce qui ferait sauter et
            // doubler des images à cadence pourtant identique.
            let due = self.clock + dt * 0.25;
            while s.queue.front().is_some_and(|q| q.start <= due) {
                shown = s.queue.pop_front();
            }
            let end = shown.as_ref().map_or(self.shown_end, |q| q.end);
            if s.queue.is_empty() && due >= end {
                if s.eof {
                    self.ended = true;
                    self.playing = false;
                    s.playing = false;
                } else if shown.is_none() {
                    self.late += 1;
                    self.clock -= dt;
                }
            }
        }
        if let Some(q) = &shown {
            s.at = q.time;
        }
        drop(s);
        let q = shown?;
        self.shared.notify();
        self.position = q.time;
        (self.shown_start, self.shown_end) = (q.start, q.end);
        if let Some(to) = self.next_seek.take() {
            self.position = to;
            self.seek_now(to);
        }
        Some(q.frame)
    }

    /// Un fichier son n'a pas d'image pour donner le temps : il compte lui-même.
    fn advance_sound(&mut self, dt: f64) {
        if self.playing {
            self.clock += dt;
        }
        let duration = self.info.as_ref().map_or(0.0, |i| i.duration);
        let (start, end) = (self.range.start, self.range.end.min(duration));
        if self.playing && duration > 0.0 && self.clock >= end {
            if self.looping && end > start {
                self.clock -= end - start;
            } else {
                self.clock = end;
                (self.playing, self.ended) = (false, true);
            }
        }
        self.position = self.clock;
        self.shared.state.hold().at = self.position;
    }

    /// Son qui accompagne l'image montrée. Rend faux si tout est silencieux.
    pub fn sound(&mut self, out: &mut [Frame]) -> bool {
        let at = if self.is_sound() {
            self.clock
        } else {
            self.position + (self.clock - self.shown_start).max(0.0)
        };
        let playing = self.playing && (self.is_sound() || !self.waiting_first);
        self.sound.read(playing.then_some(at), out)
    }

    pub fn has_sound(&self) -> bool {
        self.sound.present()
    }

    fn is_sound(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.kind == MediaKind::Audio)
    }

    /// Vrai aussi tant que le fichier n'est pas encore ouvert.
    fn is_video(&self) -> bool {
        self.info.as_ref().is_none_or(|i| i.kind == MediaKind::Video)
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn info(&self) -> Option<&Arc<MediaInfo>> {
        self.info.as_ref()
    }

    pub fn status(&self) -> Status {
        Status {
            phase: self.shared.state.hold().phase.clone(),
            playing: self.playing && (self.is_video() || self.is_sound()),
            looping: self.looping,
            ended: self.ended,
            position: self.position,
            range: self.range,
            late: self.late,
            info: self.info.clone(),
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Le fil s'arrête de lui-même : l'attendre ici pourrait coûter une image.
        self.shared.state.hold().stop = true;
        self.shared.notify();
    }
}
