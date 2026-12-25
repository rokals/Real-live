//! Journal sur disque : sous Windows, il n'y a pas de console à lire.
use std::fs::{self, File};
use std::path::PathBuf;

pub fn path() -> Option<PathBuf> {
    eframe::storage_dir(crate::APP_ID).map(|d| d.join("real-live.log"))
}

pub fn init() {
    let mut builder = env_logger::Builder::new();
    builder.filter_level(log::LevelFilter::Warn);
    for m in ["real_live", "rl_core", "rl_gpu", "rl_media", "rl_engine", "rl_update"] {
        builder.filter_module(m, log::LevelFilter::Info);
    }
    builder.parse_default_env();
    if let Some(path) = path() {
        let _ = fs::create_dir_all(path.parent().unwrap());
        // On garde le journal du lancement précédent : c'est lui qui explique un crash.
        let _ = fs::rename(&path, path.with_extension("precedent.log"));
        if let Ok(file) = File::create(&path) {
            builder.target(env_logger::Target::Pipe(Box::new(file)));
        }
    }
    let _ = builder.try_init();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("{info}\n{}", std::backtrace::Backtrace::force_capture());
        log::logger().flush();
        default(info);
    }));
    log::info!("Real-Live {} démarre", env!("CARGO_PKG_VERSION"));
}
