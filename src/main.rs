//! CLI entrypoint for `ztwk`.
//!
//! - Running `ztwk` with **no arguments** launches the interactive menu ([`menu::run`]).
//! - Passing a subcommand (`list`, `trim`, `limit`, `watch`, `reset`) executes directly,
//!   making `ztwk` equally convenient for manual use and scripts/shortcuts.

mod cli;
mod display;
mod menu;

use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;

use cli::{Cli, Command};
use ztwk::engine::MemoryEngine;
use ztwk::engine::models::{LimitMode, WatchPolicy};
use ztwk::error::{Result, ZtwkError};

const MIB: u64 = 1024 * 1024;

fn main() -> ExitCode {
    let args = Cli::parse();

    if let Err(err) = run(args) {
        eprintln!("Error: {err}");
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
        Command::List { top, filter, all } => {
            let sys = engine.system_memory()?;
            let groups = engine.list_app_groups(filter.as_deref(), all)?;

            display::print_system_memory(&sys);
            println!();
            display::print_app_table(&groups, top, false);

            if groups.len() > top {
                println!(
                    "\nShowing top {top} of {} application groups. Use `--top N`, `--filter NAME`, or `--all` to inspect more.",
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

            println!("Working set trim complete:");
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

            println!("Applied {limit_mode} working set limit ({max_mb} MiB) to `{target}`:");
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
        Command::Reset { target } => {
            let reports = engine.reset_target(&target)?;
            println!("Restored default memory settings for `{target}`:");
            display::print_reports(&reports);
            Ok(())
        }
    }
}
