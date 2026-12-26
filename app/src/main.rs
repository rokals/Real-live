#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adder;
mod app;
mod capture;
mod console;
mod crash;
mod details;
mod disk;
mod effects;
mod files;
mod guardian;
mod i18n;
mod icons;
mod inputs;
mod inspector;
mod logs;
mod loudness;
mod memory;
mod mixer;
mod multiview;
mod outputs;
mod overlays;
mod project;
mod record;
mod report;
mod resume;
mod session;
mod settings;
mod stream;
mod textures;
mod theme;
mod timer;
mod update;

use rl_engine::media;
use std::process::ExitCode;

pub const APP_ID: &str = "real-live";

fn main() -> ExitCode {
    let first = std::env::args_os().nth(1);
    if first.as_ref().is_some_and(|a| a == guardian::READER) {
        crash::watch();
        rl_engine::media::host();
    }
    // Pour nos essais : sans gardien, sous un débogueur.
    let alone = cfg!(target_os = "macos") || std::env::var_os("REAL_LIVE_SEUL").is_some();
    if !alone && first.is_none_or(|a| a != guardian::SHOW) {
        return guardian::run();
    }
    show()
}

fn show() -> ExitCode {
    logs::init();
    crash::watch();
    media::on_crash(report::reader);
    if let Ok(exe) = std::env::current_exe() {
        media::isolate(exe, &[guardian::READER]);
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).ok();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([960.0, 520.0])
        .with_drag_and_drop(true);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let result = eframe::run_native(APP_ID, options, Box::new(|cc| Ok(Box::new(app::App::new(cc)?))));
    if let Err(e) = &result {
        log::error!("arrêt : {e}");
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
