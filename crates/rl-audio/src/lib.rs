//! Son : passage d'une horloge à une autre, vumètres, cartes son.
//!
//! Tout le logiciel travaille en 48 kHz, stéréo, en flottants.

mod bridge;
mod device;
mod effects;
mod loudness;
mod meter;

pub use bridge::Bridge;
pub use device::{Channels, Device, Microphone, Speaker, SpeakerState, channels, microphones, speakers};
pub use effects::{Band, Compressor, Effects, Gate, Limiter, MAX_DELAY_MS, Processor, Reduction};
pub use loudness::Loudness;
pub use meter::{Declick, Level, Meter};

pub const RATE: u32 = 48_000;

/// Un échantillon, gauche et droite.
pub type Frame = [f32; 2];

pub const SILENCE: Frame = [0.0; 2];

/// Décibels vers facteur ; très bas, c'est le silence.
pub fn gain(db: f32) -> f32 {
    if db <= -60.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}

pub fn decibels(level: f32) -> f32 {
    20.0 * level.max(1e-6).log10()
}
