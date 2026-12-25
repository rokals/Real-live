//! Lecture de fichiers vidéo avec FFmpeg.

mod convert;
mod decoder;
mod frame;
mod hardware;
mod player;

pub use frame::VideoFrame;
pub use player::{MediaInfo, MediaKind, Phase, Player, Status};

/// À appeler une fois au démarrage.
pub fn init() {
    if let Err(e) = ffmpeg_next::init() {
        log::error!("FFmpeg : {e}");
    }
    ffmpeg_next::log::set_level(ffmpeg_next::log::Level::Fatal);
    let v = ffmpeg_next::codec::version();
    log::info!("libavcodec {}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff);
}
