//! Interactive terminal menu for `ztwk`.
//!
//! Launched automatically when running `ztwk` with no subcommands (or by double-clicking
//! `ztwk.exe`). Keeps all user prompts cleanly separated from the core [`MemoryEngine`].

use std::io::{self, Write};
use std::time::Duration;

use ztwk::engine::MemoryEngine;
use ztwk::engine::models::{AppGroup, LimitMode, MemoryPriority, WatchPolicy};
use ztwk::error::Result;

use crate::display;

const MIB: u64 = 1024 * 1024;
const PICKER_TOP_APPS: usize = 15;

/// Starts the main interactive menu loop until the user chooses Exit (`0`) or closes stdin.
pub fn run(engine: &MemoryEngine) -> Result<()> {
    loop {
        print_header(engine);

        println!("  [1] Lihat Daftar Aplikasi & RAM");
        println!("  [2] Trim RAM Sekarang (Pilih Aplikasi)");
        println!("  [3] Pasang Limit RAM (Soft / Hard + Priority)");
        println!("  [4] Mode Smart Watch (Otomatis Hemat di Background)");
        println!("  [5] Reset Pengaturan Aplikasi ke Default");
        println!("  [0] Keluar");
        println!("{}", "-".repeat(78));

        let Some(choice) = prompt("Pilih menu [0-5]: ") else {
            // Stdin closed (EOF) — exit cleanly.
            return Ok(());
        };

        let action_result = match choice.as_str() {
            "1" => action_list(engine),
            "2" => action_trim(engine),
            "3" => action_limit(engine),
            "4" => action_watch(engine),
            "5" => action_reset(engine),
            "0" | "q" | "exit" => {
                println!("Keluar dari ztwk. Sampai jumpa!");
                return Ok(());
            }
            "" => continue,
            other => {
                println!("\nPilihan `{other}` tidak dikenal. Masukkan angka 0 sampai 5.");
                Ok(())
            }
        };

        if let Err(err) = action_result {
            eprintln!("\nError: {err}");
        }

        if !pause_for_enter() {
            return Ok(());
        }
    }
}

fn print_header(engine: &MemoryEngine) {
    println!();
    println!("{}", "=".repeat(78));
    println!("  ztwk — Smart Windows RAM Tweaker (Interactive Menu)");
    println!("{}", "=".repeat(78));

    match engine.system_memory() {
        Ok(sys) => {
            print!("  ");
            display::print_system_memory(&sys);
        }
        Err(err) => println!("  (Gagal membaca info RAM sistem: {err})"),
    }
    println!();
}

fn action_list(engine: &MemoryEngine) -> Result<()> {
    println!();
    let filter_input = prompt("Filter nama aplikasi (kosongkan untuk tampilkan Top 20): ")
        .unwrap_or_default();
    let filter = (!filter_input.is_empty()).then_some(filter_input.as_str());

    let groups = engine.list_app_groups(filter, true)?;
    println!();
    display::print_app_table(&groups, 20, false);

    if groups.len() > 20 {
        println!(
            "\nMenampilkan 20 teratas dari {} aplikasi yang berjalan.",
            groups.len()
        );
    }
    Ok(())
}

fn action_trim(engine: &MemoryEngine) -> Result<()> {
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin di-trim RAM-nya")? else {
        return Ok(());
    };

    let reports = engine.trim_target(&target)?;
    println!("\nTrim RAM selesai untuk `{target}`:");
    display::print_reports(&reports);
    Ok(())
}

fn action_limit(engine: &MemoryEngine) -> Result<()> {
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin diberi limit RAM")?
    else {
        return Ok(());
    };

    let max_mb = prompt_u64("Batas maksimum RAM dalam MiB [default: 150]: ", 150);

    println!("\nPilih mode limit:");
    println!("  [1] Soft (Direkomendasikan — aman untuk performa, dipangkas saat RAM menipis)");
    println!("  [2] Hard (Ketat — paksa RAM fisik maksimal di batas ini)");
    let mode = match prompt("Mode [default: 1]: ").as_deref() {
        Some("2") | Some("hard") => LimitMode::Hard,
        _ => LimitMode::Soft,
    };

    let priority = prompt_priority();

    let reports = engine.apply_limit_target(
        &target,
        max_mb.saturating_mul(MIB),
        mode,
        Some(priority),
    )?;
    println!("\nLimit {mode} ({max_mb} MiB, priority={priority}) diterapkan ke `{target}`:");
    display::print_reports(&reports);
    Ok(())
}

fn action_watch(engine: &MemoryEngine) -> Result<()> {
    let targets = pick_multiple_apps(
        engine,
        "Pilih 1 atau lebih aplikasi untuk Smart Watch (pisah koma, misal: 1, 3 atau discord, chrome)",
    )?;
    if targets.is_empty() {
        return Ok(());
    }

    let max_mb_input =
        prompt("Batas RAM per aplikasi dalam MiB (kosongkan = tanpa limit, default: 150): ")
            .unwrap_or_default();
    let max_working_set_bytes = if max_mb_input.is_empty() {
        Some(150 * MIB)
    } else if max_mb_input == "0" || max_mb_input.eq_ignore_ascii_case("none") {
        None
    } else {
        match max_mb_input.parse::<u64>() {
            Ok(mb) => Some(mb.saturating_mul(MIB)),
            Err(_) => {
                println!("Input tidak valid, menggunakan default 150 MiB.");
                Some(150 * MIB)
            }
        }
    };

    let idle_secs = prompt_u64("Tunggu berapa detik di background sebelum trim [default: 15]: ", 15);
    let enable_efficiency_mode = prompt_yes_no(
        "Aktifkan Windows Efficiency Mode (EcoQoS) saat di background? [Y/n]: ",
        true,
    );

    let policy = WatchPolicy {
        targets,
        interval: Duration::from_secs(5),
        max_working_set_bytes,
        limit_mode: LimitMode::Soft,
        background_priority: MemoryPriority::Low,
        enable_efficiency_mode,
        trim_idle_delay: Duration::from_secs(idle_secs),
        trim_cooldown: Duration::from_secs(60),
        ram_threshold_percent: 0,
        include_foreground: false,
    };

    display::run_watch_loop(engine, policy)
}

fn action_reset(engine: &MemoryEngine) -> Result<()> {
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin di-reset ke default")?
    else {
        return Ok(());
    };

    let reports = engine.reset_target(&target)?;
    println!("\nPengaturan default dikembalikan untuk `{target}`:");
    display::print_reports(&reports);
    Ok(())
}

/// Displays the top running applications numbered `[1..N]` and lets the user choose
/// either by list number or by typing an app name directly.
fn pick_single_app(engine: &MemoryEngine, title: &str) -> Result<Option<String>> {
    let groups = show_numbered_picker(engine, title)?;
    if groups.is_empty() {
        return Ok(None);
    }

    let Some(input) = prompt("Masukkan nomor atau nama aplikasi (0 / Enter untuk batal): ") else {
        return Ok(None);
    };

    if input.is_empty() || input == "0" {
        return Ok(None);
    }

    Ok(Some(resolve_picker_token(&input, &groups)))
}

/// Lets the user pick one or more apps separated by commas (by number or name).
fn pick_multiple_apps(engine: &MemoryEngine, title: &str) -> Result<Vec<String>> {
    let groups = show_numbered_picker(engine, title)?;
    if groups.is_empty() {
        return Ok(Vec::new());
    }

    let Some(input) =
        prompt("Masukkan nomor/nama aplikasi (contoh: 1, 2 atau discord, chrome; Enter batal): ")
    else {
        return Ok(Vec::new());
    };

    if input.is_empty() || input == "0" {
        return Ok(Vec::new());
    }

    let targets = input
        .split(',')
        .map(str::trim)
        .filter(|tok| !tok.is_empty() && *tok != "0")
        .map(|tok| resolve_picker_token(tok, &groups))
        .collect();

    Ok(targets)
}

fn show_numbered_picker(engine: &MemoryEngine, title: &str) -> Result<Vec<AppGroup>> {
    // Exclude protected Windows system processes so users can only pick safe applications.
    let groups = engine.list_app_groups(None, false)?;
    println!("\n{title} (proses sistem Windows otomatis dilindungi):");
    println!();
    display::print_app_table(&groups, PICKER_TOP_APPS, true);
    println!();
    Ok(groups.into_iter().take(PICKER_TOP_APPS).collect())
}

fn resolve_picker_token(token: &str, shown_groups: &[AppGroup]) -> String {
    if let Ok(index) = token.parse::<usize>()
        && index >= 1
        && index <= shown_groups.len()
    {
        return shown_groups[index - 1].exe_name.clone();
    }
    token.to_string()
}

fn prompt_priority() -> MemoryPriority {
    println!("\nPilih Memory Priority:");
    println!("  [1] Very Low (paling hemat RAM)");
    println!("  [2] Low      (Direkomendasikan)");
    println!("  [3] Medium");
    println!("  [4] Normal");

    match prompt("Priority [default: 2]: ").as_deref() {
        Some("1") => MemoryPriority::VeryLow,
        Some("3") => MemoryPriority::Medium,
        Some("4") => MemoryPriority::Normal,
        _ => MemoryPriority::Low,
    }
}

fn prompt_u64(message: &str, default_val: u64) -> u64 {
    match prompt(message) {
        Some(text) if !text.is_empty() => text.parse::<u64>().unwrap_or(default_val),
        _ => default_val,
    }
}

fn prompt_yes_no(message: &str, default_yes: bool) -> bool {
    match prompt(message).as_deref() {
        Some("y") | Some("Y") | Some("yes") | Some("ya") => true,
        Some("n") | Some("N") | Some("no") | Some("tidak") => false,
        _ => default_yes,
    }
}

/// Prints `message`, flushes stdout, and reads one trimmed line from stdin.
/// Returns `None` on EOF so piped/non-interactive runs never loop forever.
fn prompt(message: &str) -> Option<String> {
    print!("{message}");
    let _ = io::stdout().flush();

    let mut line = String::new();
    match io::stdin().read_line(&mut line) {
        Ok(0) => None,
        Ok(_) => Some(line.trim().to_string()),
        Err(_) => None,
    }
}

fn pause_for_enter() -> bool {
    println!();
    prompt("Tekan Enter untuk kembali ke menu utama...").is_some()
}
