#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

const WINDOW_ICON: &[u8] = include_bytes!("../assets/icon_256.rgba");

fn main() -> eframe::Result {
    let icon = eframe::egui::IconData {
        rgba: WINDOW_ICON.to_vec(),
        width: 256,
        height: 256,
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([800.0, 500.0])
            .with_icon(icon),
        ..Default::default()
    };

    eframe::run_native(
        "ext4reader",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
