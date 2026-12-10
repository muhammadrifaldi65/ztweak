//! Hacker-green ANSI styling, ASCII banner (`ZTWK by: Frd`), and visual telemetry bars
//! for the `ztwk` CLI. Zero external dependencies.

use std::io::{self, Write};

use ztwk::engine::MemoryEngine;
use ztwk::format::format_bytes;

pub const RESET: &str = "\x1b[0m";
pub const BOLD_NEON: &str = "\x1b[1;92m";
pub const NEON: &str = "\x1b[92m";
pub const GREEN: &str = "\x1b[32m";
pub const DIM_GREEN: &str = "\x1b[2;32m";
pub const AMBER: &str = "\x1b[93m";
pub const RED: &str = "\x1b[91m";

/// RAII guard that switches the terminal into the Alternate Screen Buffer (`\x1b[?1049h`)
/// so interactive menus stay pinned cleanly at row 1 with zero downward scrollback clutter,
/// and restores the user's original PowerShell screen cleanly when dropped.
pub struct AltScreenGuard;

impl AltScreenGuard {
    pub fn enter() -> Self {
        print!("\x1b[?1049h\x1b[2J\x1b[H");
        let _ = io::stdout().flush();
        Self
    }
}

impl Drop for AltScreenGuard {
    fn drop(&mut self) {
        print!("\x1b[?1049l");
        let _ = io::stdout().flush();
    }
}

/// Clears the entire viewport (plus scrollback) and moves the cursor to top-left `(1, 1)`.
pub fn clear_screen() {
    print!("\x1b[2J\x1b[3J\x1b[H");
    let _ = io::stdout().flush();
}

/// Prints a compact 1-line top bar for sub-pages so every screen feels unified and crisp.
pub fn print_subpage_header(page_title: &str) {
    clear_screen();
    println!(
        "{BOLD_NEON}  ZTWK{RESET} {DIM_GREEN}by: Frd{RESET}  {GREEN}│{RESET}  {BOLD_NEON}{page_title}{RESET}"
    );
    println!("{GREEN}{}{RESET}", "─".repeat(78));
}

/// Prints the signature big hacker-green `ZTWK` ASCII banner with `by: Frd` credit.
pub fn print_banner() {
    println!();
    println!("{BOLD_NEON}  ███████╗████████╗██╗    ██╗██╗  ██╗{RESET}");
    println!("{BOLD_NEON}  ╚══███╔╝╚══██╔══╝██║    ██║██║ ██╔╝{RESET}");
    println!("{NEON}    ███╔╝    ██║   ██║ █╗ ██║█████╔╝ {RESET}");
    println!("{NEON}   ███╔╝     ██║   ██║███╗██║██╔═██╗ {RESET}");
    println!("{GREEN}  ███████╗   ██║   ╚███╔███╔╝██║  ██╗{RESET}");
    println!("{GREEN}  ╚══════╝   ╚═╝    ╚══╝╚══╝ ╚═╝  ╚═╝{RESET}");
    println!(
        "{DIM_GREEN}  ──────────────────────────────────────────────────────────────{RESET}"
    );
    println!(
        "  {BOLD_NEON}[ ZTWK Smart RAM Engine ]{RESET}  {GREEN}•{RESET}  {BOLD_NEON}by: Frd{RESET}  {DIM_GREEN}(Rust Native • Safe Win32){RESET}"
    );
    println!();
}

/// Prints a crisp hacker-green boxed live telemetry panel (RAM bar, Disk C:, Admin, Power).
pub fn print_telemetry_box(engine: &MemoryEngine) {
    let admin_tag = if engine.is_admin() {
        format!("{BOLD_NEON}ADMIN{RESET}")
    } else {
        format!("{AMBER}STANDAR{RESET}")
    };

    let power = engine.power_status();
    let power_tag = if power.battery_saver {
        format!("{AMBER}BATTERY SAVER{RESET}")
    } else if power.on_battery {
        match power.battery_percent {
            Some(p) => format!("{GREEN}BAT {p}%{RESET}"),
            None => format!("{GREEN}BATTERY{RESET}"),
        }
    } else {
        format!("{NEON}AC POWER{RESET}")
    };

    let health = engine.system_health();
    let disk_tag = if health.system_drive_total_bytes > 0 {
        let col = if health.low_disk_space { AMBER } else { NEON };
        format!(
            "{col}C: {} free{RESET}",
            format_bytes(health.system_drive_free_bytes)
        )
    } else {
        format!("{DIM_GREEN}C: N/A{RESET}")
    };

    println!(
        "{GREEN}┌─ SYSTEM TELEMETRY ─────────────────────────────────────────────────────────┐{RESET}"
    );

    match engine.system_memory() {
        Ok(sys) => {
            let bar = render_bar(sys.load_percent as f32, 22);
            let pct_col = if sys.load_percent >= 85 {
                RED
            } else if sys.load_percent >= 70 {
                AMBER
            } else {
                BOLD_NEON
            };
            println!(
                "{GREEN}│{RESET}  {GREEN}RAM  {RESET} {bar} {pct_col}{:>3}%{RESET}  {NEON}{}{RESET} / {GREEN}{}{RESET} {DIM_GREEN}({} free){RESET}",
                sys.load_percent,
                format_bytes(sys.used_bytes),
                format_bytes(sys.total_bytes),
                format_bytes(sys.available_bytes),
            );
        }
        Err(err) => {
            println!("{GREEN}│{RESET}  {AMBER}RAM   Gagal membaca status memori: {err}{RESET}");
        }
    }

    println!(
        "{GREEN}│{RESET}  {GREEN}INFO {RESET} {disk_tag}  {DIM_GREEN}•{RESET}  {GREEN}MODE:{RESET} {admin_tag}  {DIM_GREEN}•{RESET}  {GREEN}POWER:{RESET} {power_tag}"
    );
    println!(
        "{GREEN}└────────────────────────────────────────────────────────────────────────────┘{RESET}"
    );
}

/// Renders a green hacker-style block progress bar (`[██████████░░░░░░░░░░░░]`).
pub fn render_bar(percent: f32, width: usize) -> String {
    let clamped = percent.clamp(0.0, 100.0);
    let filled = ((clamped / 100.0) * width as f32).round() as usize;
    let filled = filled.min(width);
    let empty = width.saturating_sub(filled);

    let fill_col = if clamped >= 85.0 {
        RED
    } else if clamped >= 70.0 {
        AMBER
    } else {
        BOLD_NEON
    };

    format!(
        "{DIM_GREEN}[{RESET}{fill_col}{}{RESET}{DIM_GREEN}{}]{RESET}",
        "█".repeat(filled),
        "░".repeat(empty),
    )
}

/// Prints a hacker-green section title bar (starts from a clean top screen).
pub fn print_section(title: &str) {
    print_subpage_header(title);
}
