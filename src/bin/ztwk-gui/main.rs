//! Native, lightweight Windows GUI for `ztwk` built with `eframe`/`egui`.
//!
//! Shares 100% of its memory tweaking and safety logic with the `ztwk` library crate.
//! In release builds, `#![windows_subsystem = "windows"]` hides the console window so
//! double-clicking `ztwk-gui.exe` opens a clean desktop application.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod tray;
mod widgets;
mod worker;

use app::ZtwkGuiApp;
use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ztwk — Smart RAM Tweaker")
            .with_inner_size([1040.0, 650.0])
            .with_min_inner_size([840.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        "ztwk — Smart RAM Tweaker",
        options,
        Box::new(|cc| Ok(Box::new(ZtwkGuiApp::new(cc)))),
    )
}
