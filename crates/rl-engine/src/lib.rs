//! Moteur temps réel. Il tourne sur son propre fil, cadencé par son horloge :
//! une interface lente ou figée ne ralentit jamais le programme.

mod engine;
mod face;
mod feed;
mod input;
mod mixer;
mod model;
mod playlist;
mod pressure;
mod recording;
mod sender;
mod sound;
mod streaming;
mod timer;
mod transition;

pub use engine::{Command, DEFAULT_BUDGET, Engine, Snapshot, Stats, Viewer};
pub use input::InputInfo;
pub use mixer::{Mix, MixInfo};
pub use model::*;
pub use playlist::ListStatus;
pub use recording::{Recording, RecordingState, RecordingStatus};
pub use rl_audio::{self as audio, Level, SpeakerState};
pub use rl_core::{FrameRate, VideoFormat};
pub use rl_media::{
    self as media, CaptureDevice, CaptureMode, CaptureSpec, Channels, Destination, Driver, LiveStatus,
    MediaInfo, MediaKind, Phase, Signal, Status,
};
pub use sender::{Sending, SendingStatus};
pub use sound::SpeakerStatus;
pub use streaming::{Streaming, StreamingStatus};
pub use timer::{
    Backdrop, Face, Paint, Sign, Stage, Timer, TimerFormat, TimerKind, TimerOrder, TimerState, TimerStatus,
};
