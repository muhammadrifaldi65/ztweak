//! Shared terminal presentation and watch-loop runner.
//!
//! Used by both direct CLI subcommands (`ztwk trim discord`) and the interactive
//! menu (`menu.rs`) so output formatting and signal handling are never duplicated.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use ztwk::engine::models::{AppGroup, SystemMemoryStatus, TweakReport, WatchEvent, WatchPolicy};
use ztwk::engine::{MemoryEngine, SmartWatcher};
use ztwk::error::{Result, ZtwkError};
use ztwk::format::{format_bytes, format_delta};

/// Global Ctrl+C flag registered at most once per process so interactive mode can
/// enter and exit Smart Watch multiple times without re-registering OS signal handlers.
static STOP_WATCH: OnceLock<Arc<AtomicBool>> = OnceLock::new();

fn acquire_watch_flag() -> Result<Arc<AtomicBool>> {
    if let Some(flag) = STOP_WATCH.get() {
        flag.store(false, Ordering::SeqCst);
        return Ok(Arc::clone(flag));
    }

    let flag = Arc::new(AtomicBool::new(false));
    let handler_flag = Arc::clone(&flag);

    ctrlc::set_handler(move || {
        handler_flag.store(true, Ordering::SeqCst);
    })
    .map_err(|err| ZtwkError::SignalHandler(err.to_string()))?;

    let _ = STOP_WATCH.set(Arc::clone(&flag));
    Ok(flag)
}

/// Prints a single-line system RAM summary.
pub fn print_system_memory(sys: &SystemMemoryStatus) {
    println!(
        "System RAM: {} / {} used ({}% load, {} available)",
        format_bytes(sys.used_bytes),
        format_bytes(sys.total_bytes),
        sys.load_percent,
        format_bytes(sys.available_bytes),
    );
}

/// Prints a table of grouped applications.
///
/// When `numbered` is `true`, prepends `[1]`, `[2]`, ... so users can pick apps by number.
pub fn print_app_table(groups: &[AppGroup], limit: usize, numbered: bool) {
    if groups.is_empty() {
        println!("Tidak ada aplikasi yang cocok ditemukan.");
        return;
    }

    if numbered {
        println!(
            "{:<5} {:<28} {:>6} {:>13} {:>13}  STATE",
            "NO", "APPLICATION", "PROCS", "WORKING SET", "PRIVATE"
        );
        println!("{}", "-".repeat(78));
    } else {
        println!(
            "{:<30} {:>6} {:>14} {:>14}  STATE",
            "APPLICATION", "PROCS", "WORKING SET", "PRIVATE"
        );
        println!("{}", "-".repeat(78));
    }

    for (idx, group) in groups.iter().take(limit).enumerate() {
        let state = match (group.is_foreground, group.is_protected) {
            (true, true) => "[ACTIVE][SYSTEM]",
            (true, false) => "[ACTIVE]",
            (false, true) => "[SYSTEM]",
            (false, false) => "",
        };
        if numbered {
            println!(
                "{:<5} {:<28} {:>6} {:>13} {:>13}  {}",
                format!("[{}]", idx + 1),
                truncate(&group.exe_name, 28),
                group.process_count(),
                format_bytes(group.total_working_set_bytes),
                format_bytes(group.total_private_bytes),
                state,
            );
        } else {
            println!(
                "{:<30} {:>6} {:>14} {:>14}  {}",
                truncate(&group.exe_name, 30),
                group.process_count(),
                format_bytes(group.total_working_set_bytes),
                format_bytes(group.total_private_bytes),
                state,
            );
        }
    }
}

/// Prints a Before vs After summary table for one or more [`TweakReport`]s.
pub fn print_reports(reports: &[TweakReport]) {
    println!();
    println!(
        "{:<24} {:>8} {:>12} {:>12} {:>12}",
        "APPLICATION", "PROCS", "BEFORE", "AFTER", "DELTA"
    );
    println!("{}", "-".repeat(74));

    let mut total_before = 0u64;
    let mut total_after = 0u64;
    let mut total_skipped_small = 0usize;
    let mut any_access_denied = false;

    for report in reports {
        total_before = total_before.saturating_add(report.working_set_before);
        total_after = total_after.saturating_add(report.working_set_after);
        total_skipped_small += report.skipped_small;
        any_access_denied |= report.access_denied > 0;

        println!(
            "{:<24} {:>4}/{:<3} {:>12} {:>12} {:>12}",
            truncate(&report.app_name, 24),
            report.succeeded,
            report.total_processes,
            format_bytes(report.working_set_before),
            format_bytes(report.working_set_after),
            format_delta(report.working_set_before, report.working_set_after),
        );
    }

    if reports.len() > 1 {
        println!("{}", "-".repeat(74));
        println!(
            "{:<33} {:>12} {:>12} {:>12}",
            "TOTAL",
            format_bytes(total_before),
            format_bytes(total_after),
            format_delta(total_before, total_after),
        );
    }

    if total_skipped_small > 0 {
        println!(
            "\nInfo: {total_skipped_small} proses kecil (< 8 MiB) dilewati agar tidak memicu page fault yang tidak perlu."
        );
    }

    if any_access_denied {
        println!(
            "\nCatatan: Beberapa proses kena Access Denied (error 5). Jalankan terminal sebagai Administrator untuk mengelola aplikasi elevated."
        );
    }
}

/// Runs the blocking Smart Watch monitoring loop until the user presses `Ctrl+C`,
/// then restores all tweaked processes back to Normal defaults.
pub fn run_watch_loop(engine: &MemoryEngine, policy: WatchPolicy) -> Result<()> {
    let mut watcher = SmartWatcher::new(policy)?;
    let stop_flag = acquire_watch_flag()?;

    let p = watcher.policy();
    println!("\nztwk Smart Watch aktif (tekan Ctrl+C untuk berhenti & kembalikan default)");
    println!("  Target          : {}", p.targets.join(", "));
    println!("  Interval Cek    : {}s", p.interval.as_secs());
    println!("  BG Priority     : {}", p.background_priority);
    println!(
        "  Efficiency Mode : {}",
        if p.enable_efficiency_mode { "ON" } else { "OFF" }
    );
    if let Some(max_bytes) = p.max_working_set_bytes {
        println!(
            "  Budget RAM      : {} ({} limit)",
            format_bytes(max_bytes),
            p.limit_mode
        );
    }
    println!(
        "  Smart Trim      : idle >= {}s, cooldown {}s, RAM threshold >= {}%",
        p.trim_idle_delay.as_secs(),
        p.trim_cooldown.as_secs(),
        p.ram_threshold_percent
    );
    println!(
        "  Foreground Guard: {}",
        if p.include_foreground {
            "OFF (aplikasi aktif ikut di-tweak)"
        } else {
            "ON (aplikasi aktif tetap lancar)"
        }
    );
    println!();

    let started_at = Instant::now();
    let poll_interval = p.interval;

    while !stop_flag.load(Ordering::SeqCst) {
        let now = Instant::now();
        let elapsed = now.duration_since(started_at).as_secs();

        match watcher.tick(engine, now) {
            Ok(events) => {
                for event in events {
                    print_watch_event(elapsed, &event);
                }
            }
            Err(err) => {
                eprintln!("[+{elapsed:>5}s] Warning: tick gagal: {err}");
            }
        }

        // Sleep in short slices so Ctrl+C reacts immediately even on long poll intervals.
        let mut slept = Duration::ZERO;
        let slice = Duration::from_millis(200);
        while slept < poll_interval && !stop_flag.load(Ordering::SeqCst) {
            let step = (poll_interval - slept).min(slice);
            thread::sleep(step);
            slept += step;
        }
    }

    let restored = watcher.restore_all();
    println!("\nSmart Watch dihentikan. {restored} proses dikembalikan ke Normal.");
    Ok(())
}

fn print_watch_event(elapsed_secs: u64, event: &WatchEvent) {
    match event {
        WatchEvent::AppliedBackgroundProfile {
            app_name,
            process_count,
            priority,
            efficiency_mode,
            max_bytes,
            limit_mode,
        } => {
            let limit_info = match max_bytes {
                Some(bytes) => format!(", limit {} ({})", format_bytes(*bytes), limit_mode),
                None => String::new(),
            };
            let eco_info = if *efficiency_mode { ", EcoQoS ON" } else { "" };
            println!(
                "[+{elapsed_secs:>5}s] BG MODE  | {app_name} ({process_count} procs) -> priority={priority}{eco_info}{limit_info}"
            );
        }
        WatchEvent::Trimmed(report) => {
            println!(
                "[+{elapsed_secs:>5}s] TRIMMED  | {} ({}/{} procs) : {} -> {} ({})",
                report.app_name,
                report.succeeded,
                report.total_processes,
                format_bytes(report.working_set_before),
                format_bytes(report.working_set_after),
                format_delta(report.working_set_before, report.working_set_after),
            );
        }
        WatchEvent::RestoredForeground {
            app_name,
            process_count,
        } => {
            println!(
                "[+{elapsed_secs:>5}s] ACTIVE   | {app_name} ({process_count} procs) -> restored exact original settings"
            );
        }
        WatchEvent::SkippedProtected { app_name, reason } => {
            println!("[+{elapsed_secs:>5}s] GUARDED  | {app_name} -> skipped: {reason}");
        }
        WatchEvent::RelaxedHardLimit { app_name, reason } => {
            println!(
                "[+{elapsed_secs:>5}s] RELAXED  | {app_name} -> Hard limit relaxed to Soft ({reason})"
            );
        }
    }
}

/// Truncates a string to fit cleanly in fixed-width terminal columns.
pub fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('~');
        s
    }
}
