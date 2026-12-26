//! Lecture des médias et des appareils dans des processus à part. FFmpeg et les
//! pilotes de cartes peuvent planter : ils n'emportent alors que leur propre
//! processus, la dernière image reste à l'antenne, et la lecture reprend.
//!
//! Tant que `isolate` n'a pas été appelé, tout se fait dans le processus courant.
mod host;
mod process;
mod relay;
mod shm;
mod slots;
mod wire;

pub(crate) use host::Outlet;
pub use host::run as host;
pub use process::{Crash, explain, isolate, on_crash, readers};
pub(crate) use relay::{ask, file, live, measure};
pub(crate) use slots::Slot;
pub(crate) use wire::{Answer, Question, Shape, Wanted};
