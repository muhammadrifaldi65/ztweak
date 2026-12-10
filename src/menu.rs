//! Interactive hacker-green terminal menu for `ztwk`.
//!
//! Launched automatically when running `ztwk.exe` with no arguments (or by double-clicking).
//! Designed like a sleek modern developer CLI (`ZTWK by: Frd`) with a compact 2-column
//! menu, live telemetry box, open-apps-first picker, and built-in help guide.

use std::collections::HashMap;
use std::io::{self, Write};
use std::time::Duration;

use ztwk::engine::models::{AppGroup, LimitMode, MemoryPriority, TweakReport, WatchPolicy};
use ztwk::engine::{MemoryEngine, maintenance, recommend_safe_limits};
use ztwk::error::Result;
use ztwk::format::format_bytes;

use crate::display;
use crate::term::{self, AMBER, BOLD_NEON, DIM_GREEN, GREEN, NEON, RED, RESET};

const MIB: u64 = 1024 * 1024;
const PICKER_TOP_APPS: usize = 15;

/// Starts the main interactive hacker-green menu loop until the user exits (`0`/`q`).
pub fn run(engine: &MemoryEngine) -> Result<()> {
    // Enter Alternate Screen Buffer so every view renders cleanly at top-left without scrolling down.
    let _alt_screen = term::AltScreenGuard::enter();

    loop {
        term::clear_screen();
        term::print_banner();
        term::print_telemetry_box(engine);
        println!();
        print_menu_box();

        let Some(choice) = prompt(&format!("{BOLD_NEON}ztwk>{RESET} ")) else {
            return Ok(());
        };

        let action_result = match choice.trim().to_ascii_lowercase().as_str() {
            "1" | "list" => action_list(engine),
            "2" | "trim" => action_trim(engine),
            "3" | "limit" => action_limit(engine),
            "4" | "watch" => action_watch(engine),
            "5" | "boost" => action_boost(engine),
            "6" | "clean" => action_clean(engine),
            "7" | "startup" => action_startup(),
            "8" | "health" => {
                term::print_section("DIAGNOSTIK KESEHATAN SISTEM (READ-ONLY)");
                display::print_health(engine)
            }
            "9" | "reset" => action_reset(engine),
            "?" | "help" | "h" => {
                action_help();
                Ok(())
            }
            "0" | "q" | "exit" | "quit" => {
                drop(_alt_screen);
                println!(
                    "{BOLD_NEON}[ZTWK]{RESET} {GREEN}Keluar dengan aman. Terima kasih telah menggunakan ZTWK by: Frd!{RESET}"
                );
                return Ok(());
            }
            "" => continue,
            other => {
                println!(
                    "\n{AMBER}[!] Perintah `{other}` tidak dikenal. Ketik angka 0-9 atau `?` untuk panduan.{RESET}"
                );
                Ok(())
            }
        };

        if let Err(err) = action_result {
            eprintln!("\n{RED}[ERROR] {err}{RESET}");
        }

        if !pause_for_enter() {
            return Ok(());
        }
    }
}

fn print_menu_box() {
    println!(
        "{GREEN}┌─ COMMAND MENU ─────────────────────────────────────────────────────────────┐{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}[1]{RESET} {NEON}Lihat Aplikasi Terbuka & RAM  {RESET}    {BOLD_NEON}[6]{RESET} {NEON}Bersihkan Cache & Temp Aman  {RESET}   {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}[2]{RESET} {NEON}Trim RAM Sekarang             {RESET}    {BOLD_NEON}[7]{RESET} {NEON}Kelola Startup Windows       {RESET}   {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}[3]{RESET} {NEON}Pasang Limit (Soft / Hard)    {RESET}    {BOLD_NEON}[8]{RESET} {NEON}Cek Kesehatan Sistem & RAM   {RESET}   {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}[4]{RESET} {NEON}Auto Hemat (Smart Watch)      {RESET}    {BOLD_NEON}[9]{RESET} {NEON}Reset Aplikasi ke Default    {RESET}   {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}[5]{RESET} {NEON}Game Boost 1-Klik (Background){RESET}    {BOLD_NEON}[?]{RESET} {NEON}Panduan & Kredit (by: Frd)   {RESET}   {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {DIM_GREEN}[0] Keluar                                                               {RESET} {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}└────────────────────────────────────────────────────────────────────────────┘{RESET}"
    );
    println!(
        "{DIM_GREEN}  Tip: ketik nomor [1-9], `?`, atau nama perintah (misal: trim / boost / watch){RESET}"
    );
}

fn action_list(engine: &MemoryEngine) -> Result<()> {
    term::print_section("DAFTAR APLIKASI & PEMAKAIAN RAM");
    let filter_input =
        prompt(&format!("{GREEN}Filter nama (Enter = semua aplikasi terbuka): {RESET}"))
            .unwrap_or_default();
    let filter = (!filter_input.is_empty()).then_some(filter_input.as_str());
    let include_bg = prompt_yes_no(
        &format!("{GREEN}Tampilkan juga proses background tersembunyi? [y/N]: {RESET}"),
        false,
    );

    let all = engine.list_app_groups(filter, false)?;
    let groups: Vec<AppGroup> = if include_bg || filter.is_some() {
        all
    } else {
        all.into_iter().filter(|g| g.has_visible_window).collect()
    };

    println!();
    display::print_app_table(&groups, 20, false);

    if groups.len() > 20 {
        println!(
            "\n{DIM_GREEN}Menampilkan 20 teratas dari {} aplikasi.{RESET}",
            groups.len()
        );
    }
    Ok(())
}

fn action_trim(engine: &MemoryEngine) -> Result<()> {
    term::print_section("TRIM RAM SEKARANG");
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin di-trim RAM-nya")? else {
        return Ok(());
    };

    let reports = engine.trim_target(&target)?;
    println!("\n{BOLD_NEON}[OK] Trim RAM selesai untuk `{target}`:{RESET}");
    display::print_reports(&reports);
    Ok(())
}

fn action_limit(engine: &MemoryEngine) -> Result<()> {
    term::print_section("PASANG LIMIT RAM (SOFT / HARD ANTI-LAG)");
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin diberi limit RAM")?
    else {
        return Ok(());
    };

    let mut default_soft = 150u64;
    let mut default_hard = 180u64;
    if let Ok(groups) = engine.find_app_groups(&target)
        && let Some(first) = groups.first()
    {
        let rec = recommend_safe_limits(first);
        default_soft = rec.recommended_soft_bytes / MIB;
        default_hard = rec.safe_hard_min_bytes / MIB;
        println!(
            "\n{BOLD_NEON}[SAFE FLOOR]{RESET} {GREEN}Rekomendasi untuk `{}`: Soft ~{} MiB • Hard >= {} MiB{RESET}",
            first.exe_name, default_soft, default_hard
        );
    }

    println!("\n{GREEN}Pilih mode limit:{RESET}");
    println!("  {BOLD_NEON}[1]{RESET} Soft (Direkomendasikan — paling aman & 0 lag)");
    println!("  {BOLD_NEON}[2]{RESET} Hard (Anti-Lag — batas aman otomatis dijaga engine)");
    let mode = match prompt(&format!("{GREEN}Mode [default: 1]: {RESET}")).as_deref() {
        Some("2") | Some("hard") => LimitMode::Hard,
        _ => LimitMode::Soft,
    };

    let suggested = match mode {
        LimitMode::Soft => default_soft,
        LimitMode::Hard => default_hard,
    };
    let max_mb = prompt_u64(
        &format!("{GREEN}Batas maksimum RAM dalam MiB [default: {suggested}]: {RESET}"),
        suggested,
    );
    let priority = prompt_priority();

    let reports = engine.apply_limit_target(
        &target,
        max_mb.saturating_mul(MIB),
        mode,
        Some(priority),
    )?;
    println!(
        "\n{BOLD_NEON}[OK] Limit {mode} ({max_mb} MiB, priority={priority}) diterapkan ke `{target}`:{RESET}"
    );
    display::print_reports(&reports);
    Ok(())
}

fn action_watch(engine: &MemoryEngine) -> Result<()> {
    term::print_section("AUTO HEMAT (SMART WATCH)");
    let targets = pick_multiple_apps(
        engine,
        "Pilih 1 atau lebih aplikasi (pisah koma, misal: 1, 2 atau discord, chrome)",
    )?;
    if targets.is_empty() {
        return Ok(());
    }

    println!("\n{GREEN}Pilih profil cepat:{RESET}");
    println!("  {BOLD_NEON}[1]{RESET} Hemat Aman     (Soft 180 MiB • EcoQoS ON • Idle 15 dtk)");
    println!("  {BOLD_NEON}[2]{RESET} Hemat Maks     (Adaptive Hard 180 MiB • Anti-Lag • Idle 10 dtk)");
    println!("  {BOLD_NEON}[3]{RESET} Custom Manual");

    let (limit_mode, max_mb, idle_secs, enable_efficiency_mode) =
        match prompt(&format!("{GREEN}Pilih profil [default: 1]: {RESET}")).as_deref() {
            Some("2") => (LimitMode::Hard, Some(180u64), 10u64, true),
            Some("3") => {
                let mode = match prompt(&format!(
                    "{GREEN}Mode (1=Soft, 2=Adaptive Hard) [default: 1]: {RESET}"
                ))
                .as_deref()
                {
                    Some("2") => LimitMode::Hard,
                    _ => LimitMode::Soft,
                };
                let mb = prompt_u64(
                    &format!("{GREEN}Limit MiB (0 = Trim saja) [default: 180]: {RESET}"),
                    180,
                );
                let idle = prompt_u64(
                    &format!("{GREEN}Tunggu idle di background (detik) [default: 15]: {RESET}"),
                    15,
                );
                let eco = prompt_yes_no(
                    &format!("{GREEN}Aktifkan Efficiency Mode (EcoQoS)? [Y/n]: {RESET}"),
                    true,
                );
                (mode, (mb > 0).then_some(mb), idle, eco)
            }
            _ => (LimitMode::Soft, Some(180u64), 15u64, true),
        };

    let policy = WatchPolicy {
        targets,
        per_app_rules: HashMap::new(),
        interval: Duration::from_secs(5),
        max_working_set_bytes: max_mb.map(|mb| mb.saturating_mul(MIB)),
        limit_mode,
        background_priority: MemoryPriority::Low,
        enable_efficiency_mode,
        trim_idle_delay: Duration::from_secs(idle_secs),
        trim_cooldown: Duration::from_secs(60),
        ram_threshold_percent: 0,
        include_foreground: false,
    };

    display::run_watch_loop(engine, policy)
}

fn action_boost(engine: &MemoryEngine) -> Result<()> {
    term::print_section("GAME BOOST 1-KLIK");
    let reports = engine.game_boost()?;
    if reports.is_empty() {
        println!("{DIM_GREEN}Semua aplikasi background sudah ringan.{RESET}");
        return Ok(());
    }
    let total_saved: u64 = reports.iter().map(TweakReport::saved_bytes).sum();
    println!(
        "{BOLD_NEON}[OK] {} aplikasi background dioptimalkan, menghemat {} RAM!{RESET}",
        reports.len(),
        format_bytes(total_saved)
    );
    display::print_reports(&reports);
    Ok(())
}

fn action_clean(engine: &MemoryEngine) -> Result<()> {
    term::print_section("PERAWATAN AMAN (CACHE RAM & %TEMP% > 24 JAM)");
    let scan = maintenance::scan_old_temp_files();
    println!(
        "{GREEN}Preview %TEMP% lama (>24 jam):{RESET} {BOLD_NEON}{}{RESET} ({} file aman dibersihkan)",
        format_bytes(scan.total_bytes),
        scan.eligible_files,
    );
    println!();
    println!("  {BOLD_NEON}[1]{RESET} Bersihkan %TEMP% lama (>24 jam)");
    println!("  {BOLD_NEON}[2]{RESET} Bersihkan Standby RAM Cache (butuh Admin)");
    println!("  {BOLD_NEON}[3]{RESET} Bersihkan Keduanya");
    println!("  {DIM_GREEN}[0] Batal{RESET}");

    match prompt(&format!("{GREEN}Pilih [0-3]: {RESET}")).as_deref() {
        Some("1") => run_temp_clean(),
        Some("2") => run_standby_clean(engine),
        Some("3") => {
            run_temp_clean();
            run_standby_clean(engine);
        }
        _ => {}
    }
    Ok(())
}

fn run_temp_clean() {
    let report = maintenance::clean_old_temp_files();
    println!(
        "{BOLD_NEON}[TEMP]{RESET} {NEON}{} file dibersihkan ({} ruang bebas, {} file aktif dilewati).{RESET}",
        report.deleted_files,
        format_bytes(report.freed_bytes),
        report.skipped_in_use,
    );
}

fn run_standby_clean(engine: &MemoryEngine) {
    match engine.purge_standby_memory() {
        Ok((before, after)) => {
            let gained = after.saturating_sub(before);
            println!(
                "{BOLD_NEON}[CACHE RAM]{RESET} {NEON}Standby List dibersihkan: {} -> {} (+{} bebas).{RESET}",
                format_bytes(before),
                format_bytes(after),
                format_bytes(gained),
            );
        }
        Err(err) if err.is_access_denied() => {
            println!(
                "{AMBER}[CACHE RAM] Butuh Administrator — jalankan terminal sebagai Administrator.{RESET}"
            );
        }
        Err(err) => println!("{RED}[CACHE RAM] Gagal: {err}{RESET}"),
    }
}

fn action_startup() -> Result<()> {
    term::print_section("STARTUP APPS WINDOWS (100% REVERSIBLE)");
    let entries = maintenance::list_startup_entries();
    if entries.is_empty() {
        println!("{DIM_GREEN}Tidak ada aplikasi startup user yang ditemukan.{RESET}");
        return Ok(());
    }

    for (idx, entry) in entries.iter().enumerate() {
        let badge = if entry.enabled {
            format!("{BOLD_NEON}[AKTIF]   {RESET}")
        } else {
            format!("{DIM_GREEN}[NONAKTIF]{RESET}")
        };
        println!(
            "  {BOLD_NEON}[{}]{RESET} {badge} {NEON}{:<24}{RESET} {DIM_GREEN}{}{RESET}",
            idx + 1,
            display::truncate(&entry.name, 24),
            display::truncate(&entry.command, 36),
        );
    }

    println!();
    let Some(input) =
        prompt(&format!("{GREEN}Masukkan nomor untuk toggle ON/OFF (Enter batal): {RESET}"))
    else {
        return Ok(());
    };

    if let Ok(num) = input.parse::<usize>()
        && num >= 1
        && num <= entries.len()
    {
        let entry = &entries[num - 1];
        let next_state = !entry.enabled;
        maintenance::set_startup_entry_enabled(entry, next_state)?;
        println!(
            "{BOLD_NEON}[OK]{RESET} {NEON}`{}` berhasil {}. (Backup aman tersimpan){RESET}",
            entry.name,
            if next_state { "diaktifkan" } else { "dinonaktifkan" }
        );
    }
    Ok(())
}

fn action_reset(engine: &MemoryEngine) -> Result<()> {
    term::print_section("RESET PENGATURAN APLIKASI KE DEFAULT");
    let Some(target) = pick_single_app(engine, "Pilih aplikasi yang ingin di-reset ke default")?
    else {
        return Ok(());
    };

    let reports = engine.reset_target(&target)?;
    println!("\n{BOLD_NEON}[OK] Pengaturan default dikembalikan untuk `{target}`:{RESET}");
    display::print_reports(&reports);
    Ok(())
}

fn action_help() {
    term::print_section("PANDUAN PEMAKAIAN & TENTANG ZTWK");
    println!(
        "{NEON}ZTWK{RESET} adalah engine penghemat RAM ringan berbasis Rust + Win32 API resmi."
    );
    println!();
    println!("{BOLD_NEON}• Trim RAM{RESET}          : Memindahkan halaman memori tak terpakai ke Standby List (aman, tidak bikin crash).");
    println!("{BOLD_NEON}• Soft Mode{RESET}         : Menyarankan Windows memangkas aplikasi saat RAM menipis (paling aman & 0 lag).");
    println!("{BOLD_NEON}• Adaptive Hard{RESET}     : Kunci RAM di background dgn batas aman otomatis; lepas saat dipakai & auto-relax jika paging naik.");
    println!("{BOLD_NEON}• Auto Hemat{RESET}        : Menjaga aplikasi target otomatis + turunkan prioritas CPU/Disk I/O saat idle, pulih penuh saat aktif.");
    println!("{BOLD_NEON}• Keamanan Hardware{RESET} : Proteksi proses inti Windows (dwm, audiodg, svchost), SSD Bounce-Back Guard, & Battery Saver Guard.");
    println!();
    println!(
        "{GREEN}┌────────────────────────────────────────────────────────────────────────────┐{RESET}"
    );
    println!(
        "{GREEN}│{RESET}  {BOLD_NEON}ZTWK Smart RAM Engine{RESET}  {DIM_GREEN}•{RESET}  {GREEN}Credit:{RESET} {BOLD_NEON}Frd{RESET}                                      {GREEN}│{RESET}"
    );
    println!(
        "{GREEN}└────────────────────────────────────────────────────────────────────────────┘{RESET}"
    );
}

fn pick_single_app(engine: &MemoryEngine, title: &str) -> Result<Option<String>> {
    let groups = show_numbered_picker(engine, title)?;
    if groups.is_empty() {
        return Ok(None);
    }

    let Some(input) = prompt(&format!(
        "{GREEN}Masukkan nomor atau nama aplikasi (0 / Enter batal): {RESET}"
    )) else {
        return Ok(None);
    };

    if input.is_empty() || input == "0" {
        return Ok(None);
    }

    Ok(Some(resolve_picker_token(&input, &groups)))
}

fn pick_multiple_apps(engine: &MemoryEngine, title: &str) -> Result<Vec<String>> {
    let groups = show_numbered_picker(engine, title)?;
    if groups.is_empty() {
        return Ok(Vec::new());
    }

    let Some(input) = prompt(&format!(
        "{GREEN}Masukkan nomor/nama (contoh: 1, 2 atau discord, chrome; Enter batal): {RESET}"
    )) else {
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
    let all = engine.list_app_groups(None, false)?;
    let open_only: Vec<AppGroup> = all
        .iter()
        .filter(|g| g.has_visible_window)
        .cloned()
        .collect();
    // Show only open desktop apps if any exist; fall back to all user processes in headless shells.
    let shown = if open_only.is_empty() { all } else { open_only };

    println!("\n{NEON}{title}{RESET} {DIM_GREEN}(proses sistem Windows otomatis dilindungi){RESET}:");
    println!();
    display::print_app_table(&shown, PICKER_TOP_APPS, true);
    println!();
    Ok(shown.into_iter().take(PICKER_TOP_APPS).collect())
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
    println!("\n{GREEN}Pilih Memory Priority:{RESET}");
    println!("  {BOLD_NEON}[1]{RESET} Very Low (paling hemat RAM)");
    println!("  {BOLD_NEON}[2]{RESET} Low      (Direkomendasikan)");
    println!("  {BOLD_NEON}[3]{RESET} Medium");
    println!("  {BOLD_NEON}[4]{RESET} Normal");

    match prompt(&format!("{GREEN}Priority [default: 2]: {RESET}")).as_deref() {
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
    prompt(&format!("{DIM_GREEN}Tekan Enter untuk kembali ke menu utama...{RESET}")).is_some()
}
