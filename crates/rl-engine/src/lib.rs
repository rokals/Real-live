//! Moteur temps réel. Il tourne sur son propre fil, cadencé par son horloge :
//! une interface lente ou figée ne ralentit jamais le programme.

mod engine;
mod input;
mod model;
mod playlist;
mod pressure;
mod transition;

pub use engine::{Command, DEFAULT_BUDGET, Engine, Snapshot, Stats};
pub use input::InputInfo;
pub use model::*;
pub use playlist::ListStatus;
pub use rl_core::{FrameRate, VideoFormat};
pub use rl_media::{
    self as media, CaptureDevice, CaptureMode, CaptureSpec, Driver, LiveStatus, MediaInfo, MediaKind, Phase,
    Signal, Status,
};
