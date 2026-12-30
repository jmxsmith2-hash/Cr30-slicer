// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calview;
mod clock;
mod device;
mod dialog;
mod http;
mod json;
mod monitor;
mod picture;
mod prepare;
mod scene;
mod theme;
mod upload;
mod viewer;

fn options(multisampling: u16) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("CR30 Slicer")
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([900.0, 600.0])
            .with_drag_and_drop(true),
        depth_buffer: 24,
        multisampling,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    }
}

fn main() -> eframe::Result {
    // Prefer 4x anti-aliasing, but some drivers (older Intel, VMs, remote
    // desktop) don't offer it: fall back instead of refusing to start.
    let first = eframe::run_native("CR30 Slicer", options(4), Box::new(|cc| Ok(Box::new(app::App::new(cc)))));
    match first {
        Err(eframe::Error::NoGlutinConfigs(..)) => {
            eframe::run_native("CR30 Slicer", options(0), Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
        }
        other => other,
    }
}
