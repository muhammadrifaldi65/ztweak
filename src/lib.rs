//! `ztwk` — A lightweight, safe Windows memory tweaking engine written in Rust.
//!
//! The library is intentionally decoupled from the CLI so that future UI frontends
//! (e.g. `egui`, `Tauri`, or a Windows System Tray daemon) can reuse [`engine::MemoryEngine`]
//! and [`engine::SmartWatcher`] directly without duplicating any OS logic.

pub mod config;
pub mod engine;
pub mod error;
pub mod format;
