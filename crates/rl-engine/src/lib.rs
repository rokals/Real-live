//! Moteur temps réel. Il tourne sur son propre fil, cadencé par son horloge :
//! une interface lente ou figée ne ralentit jamais le programme.

mod engine;
mod input;
mod pressure;

pub use engine::{Command, DEFAULT_BUDGET, Engine, Snapshot, Stats};
pub use input::{InputId, InputInfo, SourceSpec};
pub use rl_core::{FrameRate, VideoFormat};
pub use rl_media::{MediaInfo, MediaKind, Phase, Status};
