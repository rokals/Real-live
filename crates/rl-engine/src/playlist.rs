//! Playlist et diaporama : le fichier suivant est ouvert d'avance, puis fondu
//! dans le précédent. Jamais plus de deux fichiers ouverts à la fois.
use crate::model::Playlist;
use rl_audio::{Frame, SILENCE};
use rl_core::MemoryBudget;
use rl_gpu::{Compositor, Fill, SourceTexture};
use rl_media::{MediaKind, Phase, Player, VideoFrame};

/// Avance prise pour ouvrir le fichier suivant, en secondes.
const PRELOAD: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListStatus {
    pub index: usize,
    pub count: usize,
    pub playing: bool,
    pub looping: bool,
    /// Secondes avant le fichier suivant ; `None` si inconnu.
    pub left: Option<f64>,
    /// Fichiers passés parce qu'illisibles ou sans image.
    pub skipped: usize,
}

/// Un fichier de la liste et son image courante.
struct Reel {
    index: usize,
    player: Player,
    pending: Option<VideoFrame>,
    texture: Option<SourceTexture>,
}

impl Reel {
    fn advance(&mut self, dt: f64) {
        if let Some(f) = self.player.advance(dt) {
            self.pending = Some(f);
        }
    }

    fn upload(&mut self, comp: &Compositor) {
        if let Some(f) = self.pending.take() {
            SourceTexture::upload(&mut self.texture, comp, &f.image());
        }
    }

    fn kind(&self) -> Option<MediaKind> {
        self.player.info().map(|i| i.kind)
    }

    fn ready(&self) -> bool {
        self.pending.is_some() || self.texture.is_some()
    }

    fn broken(&self) -> bool {
        self.kind() == Some(MediaKind::Audio) || matches!(self.player.status().phase, Phase::Failed(_))
    }

    fn picture(&self) -> Option<(Fill<'_>, f32)> {
        let info = self.player.info()?;
        let texture = self.texture.as_ref()?;
        Some((Fill::Video { texture, quarter_turns: info.quarter_turns }, info.aspect))
    }
}

pub(crate) struct ListPlayer {
    config: Playlist,
    budget: MemoryBudget,
    hardware: bool,
    current: Option<Reel>,
    next: Option<Reel>,
    /// Temps passé dans le fondu en cours.
    fade: Option<f64>,
    /// Temps d'affichage de l'image fixe courante.
    shown: f64,
    /// Fichier demandé à la main.
    wanted: Option<usize>,
    bad: Vec<bool>,
    playing: bool,
    looping: bool,
    finished: bool,
}

impl ListPlayer {
    pub fn new(config: Playlist, budget: &MemoryBudget, hardware: bool) -> Self {
        let mut list = Self {
            bad: vec![false; config.files.len()],
            config,
            budget: budget.clone(),
            hardware,
            current: None,
            next: None,
            fade: None,
            shown: 0.0,
            wanted: None,
            playing: false,
            looping: false,
            finished: false,
        };
        list.current = list.open(0);
        list
    }

    fn open(&self, index: usize) -> Option<Reel> {
        let path = self.config.files.get(index)?.clone();
        let player = Player::open(path, self.budget.clone(), self.hardware);
        Some(Reel { index, player, pending: None, texture: None })
    }

    pub fn set_playing(&mut self, playing: bool) {
        if playing && self.finished {
            self.go_to(0);
        }
        self.playing = playing;
        for r in self.current.iter_mut().chain(self.next.iter_mut().filter(|_| self.fade.is_some())) {
            // Une vidéo finie, relancée, repartirait du début sous le fondu.
            if !(playing && r.player.status().ended) {
                r.player.set_playing(playing);
            }
        }
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub fn go_to(&mut self, index: usize) {
        if index >= self.config.files.len() {
            return;
        }
        self.settle();
        self.finished = false;
        self.bad[index] = false;
        self.wanted = Some(index);
        self.next = None;
    }

    /// Change la liste sans interrompre ce qui passe.
    pub fn edit(&mut self, config: Playlist) {
        self.settle();
        let old = std::mem::replace(&mut self.config, config);
        self.next = None;
        self.wanted = None;
        self.finished = false;
        let count = self.config.files.len();
        self.bad = vec![false; count];
        let Some(c) = &mut self.current else {
            self.current = self.open(0);
            return;
        };
        let path = &old.files[c.index];
        if self.config.files.get(c.index) == Some(path) {
            return;
        }
        match self.config.files.iter().position(|f| f == path) {
            Some(n) => c.index = n,
            None if count == 0 => self.current = None,
            None => {
                // Retiré de la liste : on passe à celui qui a pris sa place.
                c.index = c.index.min(count - 1);
                self.wanted = Some(c.index);
            }
        }
    }

    /// Termine tout de suite un fondu en cours.
    fn settle(&mut self) {
        if let Some(t) = self.fade.take()
            && let Some(next) = self.next.take()
        {
            self.current = Some(next);
            self.shown = t;
        }
    }

    /// Fichier qui vient après `index`, sans ceux qu'on ne sait pas montrer.
    fn following(&self, index: usize) -> Option<usize> {
        let count = self.config.files.len();
        let last = if self.looping { index + count } else { count.saturating_sub(1) };
        (index + 1..=last).map(|n| n % count).find(|n| !self.bad[*n])
    }

    fn left(&self) -> Option<f64> {
        let c = self.current.as_ref()?;
        if c.broken() {
            return Some(0.0);
        }
        let status = c.player.status();
        let info = status.info?;
        match info.kind {
            MediaKind::Image => Some((self.config.image_ms as f64 / 1000.0 - self.shown).max(0.0)),
            _ if status.ended => Some(0.0),
            _ => (info.duration > 0.0).then(|| (info.duration - status.position).max(0.0)),
        }
    }

    pub fn advance(&mut self, dt: f64) {
        for r in self.current.iter_mut().chain(&mut self.next) {
            r.advance(dt);
        }
        let length = self.config.fade_ms as f64 / 1000.0;
        if let Some(t) = &mut self.fade {
            *t += dt;
            if *t >= length {
                self.settle();
            }
            return;
        }
        let Some(current) = &self.current else { return };
        let (index, broken, kind) = (current.index, current.broken(), current.kind());
        if broken {
            self.bad[index] = true;
        }
        if self.playing && kind == Some(MediaKind::Image) {
            self.shown += dt;
        }
        // Une image seule en boucle n'a pas à se fondre dans elle-même.
        let alone = kind == Some(MediaKind::Image);
        let target = self.wanted.or_else(|| self.following(index).filter(|n| !(alone && *n == index)));
        let left = self.left();
        let Some(target) = target else {
            if left == Some(0.0) && !(self.looping && alone) {
                self.finished = true;
                self.playing = false;
            }
            return;
        };
        let due = self.wanted.is_some() || broken || self.playing && left.is_some_and(|l| l <= length);
        if self.next.as_ref().is_none_or(|n| n.index != target) {
            let soon = self.playing && left.is_some_and(|l| l <= length + PRELOAD);
            self.next = if due || soon { self.open(target) } else { None };
            return;
        }
        let next = self.next.as_mut().unwrap();
        if next.broken() {
            self.bad[target] = true;
            self.wanted = None;
            self.next = None;
        } else if due && next.ready() {
            next.player.set_playing(self.playing);
            self.wanted = None;
            self.fade = Some(0.0);
            if length == 0.0 || broken {
                self.settle();
            }
        }
    }

    /// Mélange le fichier courant et, pendant le fondu, le suivant.
    pub fn sound(&mut self, out: &mut [Frame]) -> bool {
        let length = (self.config.fade_ms as f64 / 1000.0).max(0.001);
        let angle = self.fade.map(|t| (t / length).min(1.0) as f32 * std::f32::consts::FRAC_PI_2);
        let mut any = self.current.as_mut().is_some_and(|r| r.player.sound(out));
        if let Some(angle) = angle
            && let Some(next) = &mut self.next
        {
            let mut other = vec![SILENCE; out.len()];
            any |= next.player.sound(&mut other);
            for (a, b) in out.iter_mut().zip(other) {
                *a = [0, 1].map(|c| a[c] * angle.cos() + b[c] * angle.sin());
            }
        }
        any
    }

    pub fn upload(&mut self, comp: &Compositor) {
        for r in self.current.iter_mut().chain(&mut self.next) {
            r.upload(comp);
        }
    }

    /// Images à empiler : (image, rapport, opacité).
    pub fn pictures(&self) -> Vec<(Fill<'_>, f32, f32)> {
        let old = self.current.as_ref().and_then(Reel::picture);
        let new = self.next.as_ref().filter(|_| self.fade.is_some()).and_then(Reel::picture);
        let t = (self.fade.unwrap_or(0.0) / (self.config.fade_ms as f64 / 1000.0).max(0.001)) as f32;
        let (from, to) = match (&old, &new) {
            (_, None) => (1.0, 0.0),
            // Même forme : la nouvelle recouvre simplement l'ancienne.
            (Some(a), Some(b)) if (a.1 - b.1).abs() < 0.01 => (1.0, t),
            // Sinon ce qui dépasse s'efface ensuite, sans creux de lumière.
            _ => ((2.0 - 2.0 * t).min(1.0), (2.0 * t).min(1.0)),
        };
        let old = old.map(|(f, a)| (f, a, from));
        old.into_iter().chain(new.map(|(f, a)| (f, a, to))).collect()
    }

    pub fn aspect(&self) -> Option<f32> {
        self.current.as_ref()?.player.info().map(|i| i.aspect)
    }

    pub fn status(&self) -> ListStatus {
        let shown = if self.fade.is_some() { self.next.as_ref() } else { self.current.as_ref() };
        ListStatus {
            index: shown.map_or(0, |r| r.index),
            count: self.config.files.len(),
            playing: self.playing,
            looping: self.looping,
            left: self.left(),
            skipped: self.bad.iter().filter(|b| **b).count(),
        }
    }
}
