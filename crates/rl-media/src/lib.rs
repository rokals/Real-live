//! Lecture de fichiers vidéo avec FFmpeg.

mod aja;
mod bell;
mod broadcast;
mod camera;
mod capture;
mod convert;
mod decklink;
mod decoder;
mod deinterlace;
mod encode;
mod frame;
mod guard;
mod hardware;
mod isolated;
mod live;
mod ndi;
mod output;
mod player;
mod program;
mod record;
mod screen;
mod sound;
mod wave;
mod web;

pub use broadcast::{
    Address, Broadcast, Link, LinkState, LinkStatus, STREAM_SOUND_BITS, StreamSettings, farewell,
};
pub use capture::{CaptureDevice, CaptureMode, CaptureSpec, Driver, channels, devices, microphones, modes};
pub use encode::{Codec, Encoder, Maker, encoders, nvidia_outdated};
pub use frame::{VideoFrame, test_card};
pub use isolated::{Crash, explain, host, isolate, on_crash, readers};
pub use live::{Live, LiveStatus, Signal};
pub use ndi::available as ndi_available;
pub use output::{Destination, Output, Shot, destinations, open as open_output};
pub use player::{MediaInfo, MediaKind, Phase, Player, Range, SHORTEST, SoundInfo, Status};
pub use record::{Container, DISK_FULL, RecordSettings, Recorder, SOUND_BITS};
pub use rl_audio::Channels;
pub use screen::screens;
pub use sound::measure as measure_loudness;
pub use wave::{WAVE_BITS, WaveWriter};
pub use web::browser;

/// À appeler une fois au démarrage.
pub fn init() {
    // Pour les essais : `REAL_LIVE_HOST` désigne un programme qui appelle `host`.
    if let Some(program) = std::env::var_os("REAL_LIVE_HOST") {
        isolate(program.into(), &[]);
    }
    if let Err(e) = ffmpeg_next::init() {
        log::error!("FFmpeg : {e}");
    }
    ffmpeg_next::device::register_all();
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Fatal);
    let v = ffmpeg_next::codec::version();
    log::info!("libavcodec {}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff);
}
