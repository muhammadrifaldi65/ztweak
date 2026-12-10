//! Native, lightweight Windows GUI for `ztwk` built with `eframe`/`egui`.
//!
//! Enforces a single running instance via a Windows named mutex: if the user launches
//! `ztwk-gui.exe` while another instance is already running (even minimized in Tray),
//! the existing window is brought cleanly to the front instead of spawning a duplicate.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod icon;
mod tray;
mod widgets;
mod worker;

use app::ZtwkGuiApp;
use eframe::egui;
use ztwk::engine::win32::{self, SingleInstanceGuard};

const SINGLE_INSTANCE_MUTEX: &str = "Local\\ZtwkGuiSingleInstanceMutex";
pub const WINDOW_TITLE: &str = "ztwk — Smart RAM Tweaker";

fn main() -> eframe::Result {
    // Prevent duplicate instances and fighting SmartWatchers.
    let _instance_guard = match SingleInstanceGuard::acquire(SINGLE_INSTANCE_MUTEX) {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => {
            // Another instance is already active — wake its window and exit cleanly.
            let _ = win32::notify_existing_window(tray::TRAY_WINDOW_CLASS, tray::WM_SHOW_EXISTING);
            return Ok(());
        }
        Err(_) => None,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_icon(icon::build_egui_icon())
            .with_inner_size([1080.0, 660.0])
            .with_min_inner_size([860.0, 540.0]),
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(|cc| Ok(Box::new(ZtwkGuiApp::new(cc)))),
    )
}
