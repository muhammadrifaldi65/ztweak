//! CLI entrypoint for `ztwk` (Hacker-Green Edition by: Frd).
//!
//! - Running `ztwk` with **no arguments** launches the interactive hacker-green menu ([`menu::run`]).
//! - Passing a subcommand (`list`, `trim`, `limit`, `watch`, `boost`, `clean`, `startup`,
//!   `health`, `reset`) executes directly for scripts and quick terminal workflows.

mod cli;
mod display;
mod menu;
mod term;

use std::collections::HashMap;
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

use cli::{Cli, Command};
use ztwk::engine::models::{AppGroup, LimitMode, TweakReport, WatchPolicy};
use ztwk::engine::{MemoryEngine, maintenance, win32};
use ztwk::error::{Result, ZtwkError};
use ztwk::format::format_bytes;

use crate::term::{AMBER, BOLD_NEON, DIM_GREEN, NEON, RED, RESET};

const MIB: u64 = 1024 * 1024;

fn main() -> ExitCode {
    win32::enable_windows_console_ansi();
    let args = Cli::parse();

    if let Err(err) = run(args) {
        eprintln!("{RED}[ERROR] {err}{RESET}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

fn run(args: Cli) -> Result<()> {
    let engine = MemoryEngine::new();

    match args.command {
        None => menu::run(&engine),
        Some(command) => run_command(&engine, command),
    }
}

fn run_command(engine: &MemoryEngine, command: Command) -> Result<()> {
    match command {
        Command::List {
            top,
            filter,
            bg,
            all,
        } => {
            let sys = engine.system_memory()?;
            let raw = engine.list_app_groups(filter.as_deref(), all)?;
            let groups: Vec<AppGroup> = if bg || all || filter.is_some() {
                raw
            } else {
                let open: Vec<AppGroup> =
                    raw.iter().filter(|g| g.has_visible_window).cloned().collect();
                if open.is_empty() { raw } else { open }
            };

            display::print_system_memory(&sys);
            println!();
            display::print_app_table(&groups, top, false);

            if groups.len() > top {
                println!(
                    "\n{DIM_GREEN}Menampilkan top {top} dari {} aplikasi. Gunakan `--top N`, `--bg`, atau `--all`.{RESET}",
                    groups.len()
                );
            }
            Ok(())
        }
        Command::Trim { target, pid } => {
            let reports = match (target.as_deref(), pid) {
                (Some(name), None) => engine.trim_target(name)?,
                (None, Some(id)) => vec![engine.trim_pid(id)?],
                _ => {
                    return Err(ZtwkError::InvalidConfig(
                        "specify either an application name or `--pid <PID>`".to_string(),
                    ));
                }
            };

            println!("{BOLD_NEON}[OK] Working set trim selesai:{RESET}");
            display::print_reports(&reports);
            Ok(())
        }
        Command::Limit {
            target,
            max_mb,
            mode,
            priority,
        } => {
            let limit_mode = LimitMode::from(mode);
            let reports = engine.apply_limit_target(
                &target,
                max_mb.saturating_mul(MIB),
                limit_mode,
                priority.map(Into::into),
            )?;

            println!(
                "{BOLD_NEON}[OK] Limit {limit_mode} ({max_mb} MiB) diterapkan ke `{target}`:{RESET}"
            );
            display::print_reports(&reports);
            Ok(())
        }
        Command::Watch {
            targets,
            max_mb,
            mode,
            priority,
            efficiency,
            interval,
            trim_idle_secs,
            trim_cooldown_secs,
            ram_threshold,
            include_foreground,
        } => {
            if ram_threshold > 100 {
                return Err(ZtwkError::InvalidConfig(
                    "--ram-threshold must be between 0 and 100".to_string(),
                ));
            }

            let policy = WatchPolicy {
                targets,
                per_app_rules: HashMap::new(),
                interval: Duration::from_secs(interval.max(1)),
                max_working_set_bytes: max_mb.map(|mb| mb.saturating_mul(MIB)),
                limit_mode: mode.into(),
                background_priority: priority.into(),
                enable_efficiency_mode: efficiency,
                trim_idle_delay: Duration::from_secs(trim_idle_secs),
                trim_cooldown: Duration::from_secs(trim_cooldown_secs),
                ram_threshold_percent: ram_threshold,
                include_foreground,
            };

            display::run_watch_loop(engine, policy)
        }
        Command::Boost => {
            let reports = engine.game_boost()?;
            let total_saved: u64 = reports.iter().map(TweakReport::saved_bytes).sum();
            println!(
                "{BOLD_NEON}[BOOST] {} aplikasi background dioptimalkan, menghemat {} RAM!{RESET}",
                reports.len(),
                format_bytes(total_saved)
            );
            if !reports.is_empty() {
                display::print_reports(&reports);
            }
            Ok(())
        }
        Command::Clean { temp, standby } => {
            let do_temp = temp || !standby;
            let do_standby = standby || !temp;

            if do_temp {
                let r = maintenance::clean_old_temp_files();
                println!(
                    "{BOLD_NEON}[TEMP]{RESET} {NEON}{} file lama (>24j) dibersihkan ({} bebas, {} aktif dilewati).{RESET}",
                    r.deleted_files,
                    format_bytes(r.freed_bytes),
                    r.skipped_in_use
                );
            }
            if do_standby {
                match engine.purge_standby_memory() {
                    Ok((before, after)) => {
                        let gained = after.saturating_sub(before);
                        println!(
                            "{BOLD_NEON}[CACHE RAM]{RESET} {NEON}Standby dibersihkan: {} -> {} (+{} bebas).{RESET}",
                            format_bytes(before),
                            format_bytes(after),
                            format_bytes(gained)
                        );
                    }
                    Err(err) if err.is_access_denied() => {
                        println!(
                            "{AMBER}[CACHE RAM] Dilewati: butuh Administrator untuk membersihkan Standby Cache.{RESET}"
                        );
                    }
                    Err(err) => return Err(err),
                }
            }
            Ok(())
        }
        Command::Startup => {
            let entries = maintenance::list_startup_entries();
            if entries.is_empty() {
                println!("{DIM_GREEN}Tidak ada aplikasi startup user ditemukan.{RESET}");
                return Ok(());
            }
            println!("{BOLD_NEON}>> STARTUP APPS (HKCU\\...\\Run){RESET}");
            println!("{DIM_GREEN}{}{RESET}", "─".repeat(78));
            for e in entries {
                let tag = if e.enabled {
                    format!("{BOLD_NEON}[AKTIF]   {RESET}")
                } else {
                    format!("{DIM_GREEN}[NONAKTIF]{RESET}")
                };
                println!(
                    "  {tag} {NEON}{:<24}{RESET} {DIM_GREEN}{}{RESET}",
                    display::truncate(&e.name, 24),
                    display::truncate(&e.command, 42)
                );
            }
            Ok(())
        }
        Command::Health => display::print_health(engine),
        Command::Reset { target } => {
            let reports = engine.reset_target(&target)?;
            println!("{BOLD_NEON}[OK] Pengaturan default dikembalikan untuk `{target}`:{RESET}");
            display::print_reports(&reports);
            Ok(())
        }
    }
}
