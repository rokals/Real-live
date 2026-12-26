#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adder;
mod app;
mod capture;
mod console;
mod details;
mod disk;
mod effects;
mod files;
mod i18n;
mod icons;
mod inputs;
mod inspector;
mod logs;
mod loudness;
mod mixer;
mod multiview;
mod outputs;
mod overlays;
mod project;
mod record;
mod session;
mod settings;
mod stream;
mod textures;
mod theme;
mod update;

pub const APP_ID: &str = "real-live";

fn main() -> eframe::Result {
    logs::init();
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
    result
}
