//! Moteur temps réel. Il tourne sur son propre fil, cadencé par son horloge :
//! une interface lente ou figée ne ralentit jamais le programme.

mod engine;
mod input;

pub use engine::{Command, Engine, Snapshot, Stats};
pub use input::{InputId, InputInfo, SourceSpec};
pub use rl_core::{FrameRate, VideoFormat};
pub use rl_media::{Phase, Status};
