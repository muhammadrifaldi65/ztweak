//! Shared hacker-green terminal presentation and watch-loop runner.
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

use crate::term::{AMBER, BOLD_NEON, DIM_GREEN, GREEN, NEON, RED, RESET, render_bar};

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

/// Prints a hacker-green system RAM summary line with visual bar.
pub fn print_system_memory(sys: &SystemMemoryStatus) {
    let bar = render_bar(sys.load_percent as f32, 20);
    println!(
        "{GREEN}RAM{RESET} {bar} {BOLD_NEON}{:>3}%{RESET}  {NEON}{}{RESET} / {GREEN}{}{RESET} {DIM_GREEN}({} free){RESET}",
        sys.load_percent,
        format_bytes(sys.used_bytes),
        format_bytes(sys.total_bytes),
        format_bytes(sys.available_bytes),
    );
}

/// Prints a hacker-green table of grouped applications.
///
/// When `numbered` is `true`, prepends `[1]`, `[2]`, ... so users can pick apps by number.
pub fn print_app_table(groups: &[AppGroup], limit: usize, numbered: bool) {
    if groups.is_empty() {
        println!("{AMBER}Tidak ada aplikasi yang cocok ditemukan.{RESET}");
        return;
    }

    if numbered {
        println!(
            "{BOLD_NEON}{:<5} {:<28} {:>6} {:>13} {:>13}  STATE{RESET}",
            "NO", "APPLICATION", "PROCS", "WORKING SET", "PRIVATE"
        );
        println!("{DIM_GREEN}{}{RESET}", "─".repeat(78));
    } else {
        println!(
            "{BOLD_NEON}{:<30} {:>6} {:>14} {:>14}  STATE{RESET}",
            "APPLICATION", "PROCS", "WORKING SET", "PRIVATE"
        );
        println!("{DIM_GREEN}{}{RESET}", "─".repeat(78));
    }

    for (idx, group) in groups.iter().take(limit).enumerate() {
        let state = match (group.is_foreground, group.is_protected) {
            (true, true) => format!("{BOLD_NEON}[ACTIVE]{RESET}{DIM_GREEN}[SYS]{RESET}"),
            (true, false) => format!("{BOLD_NEON}[ACTIVE]{RESET}"),
            (false, true) => format!("{DIM_GREEN}[SYSTEM]{RESET}"),
            (false, false) => String::new(),
        };
        if numbered {
            println!(
                "{BOLD_NEON}{:<5}{RESET} {NEON}{:<28}{RESET} {GREEN}{:>6}{RESET} {BOLD_NEON}{:>13}{RESET} {DIM_GREEN}{:>13}{RESET}  {}",
                format!("[{}]", idx + 1),
                truncate(&group.exe_name, 28),
                group.process_count(),
                format_bytes(group.total_working_set_bytes),
                format_bytes(group.total_private_bytes),
                state,
            );
        } else {
            println!(
                "{NEON}{:<30}{RESET} {GREEN}{:>6}{RESET} {BOLD_NEON}{:>14}{RESET} {DIM_GREEN}{:>14}{RESET}  {}",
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
        "{BOLD_NEON}{:<24} {:>8} {:>12} {:>12} {:>12}{RESET}",
        "APPLICATION", "PROCS", "BEFORE", "AFTER", "DELTA"
    );
    println!("{DIM_GREEN}{}{RESET}", "─".repeat(74));

    let mut total_before = 0u64;
    let mut total_after = 0u64;
    let mut total_skipped_small = 0usize;
    let mut any_access_denied = false;

    for report in reports {
        total_before = total_before.saturating_add(report.working_set_before);
        total_after = total_after.saturating_add(report.working_set_after);
        total_skipped_small += report.skipped_small;
        any_access_denied |= report.access_denied > 0;

        let delta = format_delta(report.working_set_before, report.working_set_after);
        let delta_col = if report.working_set_after < report.working_set_before {
            BOLD_NEON
        } else {
            DIM_GREEN
        };

        println!(
            "{NEON}{:<24}{RESET} {GREEN}{:>4}/{:<3}{RESET} {GREEN}{:>12}{RESET} {NEON}{:>12}{RESET} {delta_col}{:>12}{RESET}",
            truncate(&report.app_name, 24),
            report.succeeded,
            report.total_processes,
            format_bytes(report.working_set_before),
            format_bytes(report.working_set_after),
            delta,
        );
    }

    if reports.len() > 1 {
        println!("{DIM_GREEN}{}{RESET}", "─".repeat(74));
        println!(
            "{BOLD_NEON}{:<33} {:>12} {:>12} {:>12}{RESET}",
            "TOTAL",
            format_bytes(total_before),
            format_bytes(total_after),
            format_delta(total_before, total_after),
        );
    }

    if total_skipped_small > 0 {
        println!(
            "\n{DIM_GREEN}[INFO] {total_skipped_small} proses kecil (< 8 MiB) dilewati agar tidak memicu page fault.{RESET}"
        );
    }

    if any_access_denied {
        println!(
            "\n{AMBER}[!] Sebagian proses kena Access Denied (error 5). Jalankan terminal sebagai Administrator untuk mengelola aplikasi elevated.{RESET}"
        );
    }
}

/// Prints read-only system health diagnostics (RAM, Commit/Pagefile, Drive C:, Power).
pub fn print_health(engine: &MemoryEngine) -> Result<()> {
    let sys = engine.system_memory()?;
    let health = engine.system_health();
    let power = engine.power_status();

    println!("{BOLD_NEON}>> DIAGNOSTIK KESEHATAN SISTEM (READ-ONLY){RESET}");
    println!("{DIM_GREEN}{}{RESET}", "─".repeat(78));
    print_system_memory(&sys);
    println!(
        "{GREEN}Commit Memory   :{RESET} {NEON}{}{RESET} / {GREEN}{}{RESET}",
        format_bytes(sys.commit_used_bytes),
        format_bytes(sys.commit_total_bytes),
    );

    let pf_status = if health.pagefile_too_small {
        format!("{AMBER}TERLALU KECIL / NONAKTIF{RESET}")
    } else {
        format!("{BOLD_NEON}SEHAT{RESET}")
    };
    println!(
        "{GREEN}Windows Pagefile:{RESET} {NEON}{}{RESET}  [{pf_status}]",
        format_bytes(health.pagefile_bytes),
    );

    if health.system_drive_total_bytes > 0 {
        let disk_status = if health.low_disk_space {
            format!("{RED}HAMPIR PENUH (< 5 GiB){RESET}")
        } else {
            format!("{BOLD_NEON}SEHAT{RESET}")
        };
        println!(
            "{GREEN}Drive C:        :{RESET} {NEON}{} bebas{RESET} / {GREEN}{}{RESET}  [{disk_status}]",
            format_bytes(health.system_drive_free_bytes),
            format_bytes(health.system_drive_total_bytes),
        );
    }

    let power_desc = if power.battery_saver {
        format!("{AMBER}Battery Saver ON (trim berkala ditahan demi baterai){RESET}")
    } else if power.on_battery {
        format!(
            "{GREEN}Baterai ({}%){RESET}",
            power.battery_percent.unwrap_or(0)
        )
    } else {
        format!("{NEON}AC Power (Tercolok){RESET}")
    };
    println!("{GREEN}Status Daya     :{RESET} {power_desc}");
    println!(
        "{GREEN}Hak Akses       :{RESET} {}",
        if engine.is_admin() {
            format!("{BOLD_NEON}Administrator (Semua fitur aktif){RESET}")
        } else {
            format!("{AMBER}Standar (Jalankan sbg Admin untuk Standby Cleaner){RESET}")
        }
    );
    Ok(())
}

/// Runs the blocking Smart Watch monitoring loop until the user presses `Ctrl+C`,
/// then restores all tweaked processes back to their exact original defaults.
pub fn run_watch_loop(engine: &MemoryEngine, policy: WatchPolicy) -> Result<()> {
    let mut watcher = SmartWatcher::new(policy)?;
    let stop_flag = acquire_watch_flag()?;

    let p = watcher.policy();
    println!(
        "\n{BOLD_NEON}>> ZTWK SMART WATCH AKTIF{RESET} {DIM_GREEN}(tekan Ctrl+C untuk berhenti & pulihkan semua){RESET}"
    );
    println!("{GREEN}  Target          :{RESET} {BOLD_NEON}{}{RESET}", p.targets.join(", "));
    println!("{GREEN}  Interval Cek    :{RESET} {}s", p.interval.as_secs());
    println!("{GREEN}  BG Priority     :{RESET} {} (+ CPU BelowNormal & Disk I/O Low)", p.background_priority);
    println!(
        "{GREEN}  Efficiency Mode :{RESET} {}",
        if p.enable_efficiency_mode { "ON" } else { "OFF" }
    );
    if let Some(max_bytes) = p.max_working_set_bytes {
        println!(
            "{GREEN}  Budget RAM      :{RESET} {} ({} limit)",
            format_bytes(max_bytes),
            p.limit_mode
        );
    }
    println!(
        "{GREEN}  Smart Trim      :{RESET} idle >= {}s, cooldown {}s, RAM >= {}%",
        p.trim_idle_delay.as_secs(),
        p.trim_cooldown.as_secs(),
        p.ram_threshold_percent
    );
    println!("{DIM_GREEN}{}{RESET}\n", "─".repeat(78));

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
                eprintln!("{RED}[+{elapsed:>5}s] Warning: tick gagal: {err}{RESET}");
            }
        }

        let mut slept = Duration::ZERO;
        let slice = Duration::from_millis(200);
        while slept < poll_interval && !stop_flag.load(Ordering::SeqCst) {
            let step = (poll_interval - slept).min(slice);
            thread::sleep(step);
            slept += step;
        }
    }

    let restored = watcher.restore_all();
    println!(
        "\n{BOLD_NEON}[OK] Smart Watch dihentikan. {restored} proses dikembalikan ke pengaturan asli.{RESET}"
    );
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
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {GREEN}BG MODE {RESET} | {NEON}{app_name}{RESET} ({process_count} procs) -> priority={priority}{eco_info}{limit_info}"
            );
        }
        WatchEvent::Trimmed(report) => {
            println!(
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {BOLD_NEON}TRIMMED {RESET} | {NEON}{}{RESET} ({}/{} procs) : {} -> {} ({BOLD_NEON}{}{RESET})",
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
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {NEON}ACTIVE  {RESET} | {BOLD_NEON}{app_name}{RESET} ({process_count} procs) -> dipulihkan ke setting asli"
            );
        }
        WatchEvent::SkippedProtected { app_name, reason } => {
            println!(
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {AMBER}GUARDED {RESET} | {app_name} -> dilewati: {reason}"
            );
        }
        WatchEvent::RelaxedHardLimit { app_name, reason } => {
            println!(
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {AMBER}ANTI-LAG{RESET} | {app_name} -> Hard limit dilonggarkan ke Soft ({reason})"
            );
        }
        WatchEvent::MemoryLeakDetected {
            app_name,
            growth_bytes,
            current_bytes,
        } => {
            println!(
                "{DIM_GREEN}[+{elapsed_secs:>5}s]{RESET} {AMBER}LEAK    {RESET} | {app_name} naik +{} saat idle (sekarang {}) -> trim terarah",
                format_bytes(*growth_bytes),
                format_bytes(*current_bytes),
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
