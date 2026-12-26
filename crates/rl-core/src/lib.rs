//! Briques sans dépendance GPU ni FFmpeg : temps, budget mémoire, statistiques.

mod budget;
mod clock;
mod hold;
mod stats;

pub use budget::{MemoryBudget, Permit};
pub use clock::{FrameRate, Tick, Ticker, VideoFormat};
pub use hold::Hold;
pub use stats::Rolling;
