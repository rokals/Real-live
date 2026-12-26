//! Mixage du son, un bloc par image : ce que l'on entend accompagne toujours
//! exactement ce que l'on voit, quelle que soit la sortie.
use crate::input::Input;
use crate::mixer::Mixer;
use crate::model::{InputId, Listen, MIXES, Route, SpeakerConfig, Strip};
use crossbeam_channel::Sender;
use rl_audio::{
    Effects, Frame, Level, Loudness, Meter, Processor, RATE, Reduction, SILENCE, Speaker, SpeakerState, gain,
};
use rl_core::FrameRate;

/// Au-delà, le moteur a été gelé : inutile de rattraper tout ce silence.
const LONGEST: usize = RATE as usize / 4;

/// Tranche d'une entrée : ses niveaux du moment, lissés d'un bloc à l'autre.
#[derive(Default)]
pub(crate) struct Channel {
    gain: f32,
    sends: [f32; MIXES],
    solo: f32,
    meter: Meter,
    effects: Processor,
    loudness: Loudness,
    /// Échantillons encore retenus par le retard quand la source se tait.
    tail: usize,
    /// A déjà fait du bruit : sa tranche mérite d'être montrée.
    pub heard: bool,
    block: Vec<Frame>,
    /// Son d'origine, pour un enregistrement à part ; vide sinon.
    clean: Vec<Frame>,
    /// Le retard d'origine, qui garde le son en face de l'image.
    clean_delay: Option<Box<Processor>>,
}

impl Channel {
    /// Prend le son tel qu'il arrive. Seul le retard est gardé : il cale le son sur
    /// l'image.
    fn keep(&mut self, block: &[Frame], sounding: bool, delay_ms: f32) {
        self.clean.clear();
        if sounding {
            self.clean.extend(block);
        } else {
            self.clean.resize(block.len(), SILENCE);
        }
        let delay = self.clean_delay.get_or_insert_default();
        delay.run(&mut self.clean, &Effects { delay_ms, ..Default::default() });
    }

    pub fn level(&self) -> Level {
        self.meter.level()
    }

    pub fn reduction(&self) -> Reduction {
        self.effects.reduction
    }

    pub fn loudness(&self) -> Option<f32> {
        self.loudness.short_term()
    }
}

/// Sortie d'une réal.
pub(crate) struct Master {
    pub config: Strip,
    gain: f32,
    effects: Processor,
    loudness: Loudness,
    meter: Meter,
    block: Vec<Frame>,
}

impl Default for Master {
    fn default() -> Self {
        let (effects, loudness, meter) = Default::default();
        Self { config: Strip::master(), gain: 0.0, effects, loudness, meter, block: Vec::new() }
    }
}

impl Master {
    pub fn reduction(&self) -> Reduction {
        self.effects.reduction
    }

    pub fn loudness(&self) -> Option<f32> {
        self.loudness.short_term()
    }

    pub fn level(&self) -> Level {
        self.meter.level()
    }

    pub fn block(&self) -> &[Frame] {
        &self.block
    }

    /// Silence de même longueur : une sortie muette garde son compte d'échantillons.
    pub fn quiet(&self) -> &[Frame] {
        static QUIET: [Frame; LONGEST] = [SILENCE; LONGEST];
        &QUIET[..self.block.len()]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeakerStatus {
    pub state: SpeakerState,
    /// Coupures depuis l'ouverture.
    pub cuts: u64,
}

#[derive(Default)]
pub(crate) struct Sound {
    /// Images écoulées et échantillons produits depuis le dernier changement de format.
    ticks: u64,
    done: u64,
    speakers: Vec<(SpeakerConfig, Speaker)>,
    /// Entrées écoutées seules, au casque.
    pub solo: Vec<InputId>,
    /// Entrées dont on veut aussi le son d'origine.
    pub clean: Vec<InputId>,
    monitor: Vec<Frame>,
    /// Part du programme dans l'écoute : zéro dès qu'une entrée est en solo.
    rest: f32,
    taps: Vec<(Listen, Sender<Vec<Frame>>)>,
}

/// Ajoute `from` à `to` en passant sans à-coup d'un niveau à l'autre.
fn add(to: &mut [Frame], from: &[Frame], (start, end): (f32, f32)) {
    if start == 0.0 && end == 0.0 {
        return;
    }
    let step = (end - start) / to.len().max(1) as f32;
    let mut level = start;
    for (t, f) in to.iter_mut().zip(from) {
        level += step;
        t[0] += f[0] * level;
        t[1] += f[1] * level;
    }
}

fn scale(block: &mut [Frame], (start, end): (f32, f32)) {
    let step = (end - start) / block.len().max(1) as f32;
    let mut level = start;
    for f in block {
        level += step;
        *f = f.map(|v| v * level);
    }
}

impl Sound {
    pub fn set_speakers(&mut self, wanted: Vec<SpeakerConfig>) {
        let mut old = std::mem::take(&mut self.speakers);
        for config in wanted {
            // Changer ce qu'écoute une carte ne la coupe pas.
            let speaker = match old.iter().position(|o| o.0.device == config.device) {
                Some(n) => old.swap_remove(n).1,
                None => Speaker::open(config.device.clone()),
            };
            self.speakers.push((config, speaker));
        }
    }

    pub fn tap(&mut self, from: Listen, to: Sender<Vec<Frame>>) {
        self.taps.push((from, to));
    }

    pub fn restart(&mut self) {
        (self.ticks, self.done) = (0, 0);
    }

    pub fn status(&self) -> Vec<SpeakerStatus> {
        self.speakers.iter().map(|(_, s)| SpeakerStatus { state: s.state(), cuts: s.cuts() }).collect()
    }

    /// Son qui accompagne l'image d'une sortie : celui de son programme, même pour
    /// un aperçu, ou celui de l'entrée fixe.
    pub fn of<'a>(route: Route, inputs: &'a [Input], mixers: &'a [Mixer; MIXES]) -> &'a [Frame] {
        match route {
            Route::Program(n) | Route::Preview(n) => mixers.get(n).map_or(&[], |m| m.master.block()),
            Route::Input(id) => match inputs.iter().find(|i| i.id == id) {
                Some(i) if !i.config.sound.mute => &i.channel.block,
                _ => mixers[0].master.quiet(),
            },
            Route::Clean(id) => match inputs.iter().find(|i| i.id == id) {
                Some(i) if !i.channel.clean.is_empty() => &i.channel.clean,
                _ => mixers[0].master.quiet(),
            },
            Route::Black => mixers[0].master.quiet(),
        }
    }

    /// Mixe le son des `ticks` images qui viennent de passer.
    pub fn run(&mut self, rate: FrameRate, ticks: u64, inputs: &mut [Input], mixers: &mut [Mixer; MIXES]) {
        self.ticks += ticks;
        // Compté depuis le début : même en 59,94, pas un échantillon ne se perd.
        let until = (self.ticks as u128 * RATE as u128 * rate.den as u128 / rate.num as u128) as u64;
        let count = ((until - self.done) as usize).min(LONGEST);
        self.done = until;
        let levels: [_; MIXES] = std::array::from_fn(|n| mixers[n].sound_levels(inputs));
        for m in mixers.iter_mut() {
            m.master.block.clear();
            m.master.block.resize(count, SILENCE);
        }
        self.monitor.clear();
        self.monitor.resize(count, SILENCE);
        let alone = inputs.iter().any(|i| self.solo.contains(&i.id));
        for i in inputs {
            let config = i.config.sound;
            let mut block = std::mem::take(&mut i.channel.block);
            block.resize(count, SILENCE);
            let mut sounding = i.sound(&mut block);
            let picture = i.has_picture();
            let c = &mut i.channel;
            c.heard |= sounding;
            if self.clean.contains(&i.id) {
                c.keep(&block, sounding, config.effects.delay_ms);
            } else if c.clean_delay.take().is_some() {
                c.clean = Vec::new();
            }
            if sounding {
                c.tail = RATE as usize / 2 + (config.effects.delay_ms * RATE as f32 / 1000.0) as usize;
            } else if c.tail > 0 {
                // La fin d'un son retardé ou en train de s'éteindre se joue aussi.
                block.fill(SILENCE);
                c.tail = c.tail.saturating_sub(count);
                sounding = true;
            }
            let target = gain(config.gain_db);
            if sounding {
                c.effects.run(&mut block, &config.effects);
                scale(&mut block, (c.gain, target));
                c.effects.limit(&mut block, &config.effects.limiter);
            }
            c.gain = target;
            c.meter.feed(&block);
            if c.heard {
                c.loudness.feed(&block);
            }
            for (n, m) in mixers.iter_mut().enumerate() {
                // Un son sans image n'est jamais « à l'antenne » : il suit ses envois.
                let level = match (config.mute, config.follow && picture) {
                    (true, _) => 0.0,
                    (_, true) => levels[n].get(&i.id).copied().unwrap_or(0.0),
                    _ => config.sends[n] as u8 as f32,
                };
                if sounding {
                    add(&mut m.master.block, &block, (c.sends[n], level));
                }
                c.sends[n] = level;
            }
            // L'écoute solo ignore le muet et l'antenne : c'est fait pour vérifier avant.
            let solo = self.solo.contains(&i.id) as u8 as f32;
            if sounding {
                add(&mut self.monitor, &block, (c.solo, solo));
            }
            c.solo = solo;
            c.block = block;
        }
        for m in mixers.iter_mut() {
            let config = m.master.config;
            let target = if config.mute { 0.0 } else { gain(config.gain_db) * m.light() };
            let Master { meter, block, effects, gain, loudness, .. } = &mut m.master;
            effects.run(block, &config.effects);
            scale(block, (*gain, target));
            effects.limit(block, &config.effects.limiter);
            *gain = target;
            meter.feed(block);
            loudness.feed(block);
        }
        let rest = if alone { 0.0 } else { 1.0 };
        add(&mut self.monitor, mixers[0].master.block(), (self.rest, rest));
        self.rest = rest;
        let monitor = &self.monitor;
        let listen = |from: Listen| match from {
            Listen::Monitor => monitor,
            Listen::Program(n) => mixers.get(n).map_or(&[][..], |m| m.master.block()),
        };
        for (config, speaker) in &self.speakers {
            speaker.push(listen(config.from));
        }
        self.taps.retain(|(from, to)| to.send(listen(*from).to_vec()).is_ok());
    }
}
