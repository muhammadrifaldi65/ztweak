//! Command-line interface definitions for `ztwk`.

use clap::{Parser, Subcommand, ValueEnum};

use ztwk::engine::models::{LimitMode, MemoryPriority};

/// `ztwk` — Smart Windows RAM tweaking engine & CLI.
///
/// Run without arguments to launch the interactive menu.
#[derive(Debug, Parser)]
#[command(name = "ztwk", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List running applications grouped by executable name and RAM usage.
    List {
        /// Maximum number of application groups to display.
        #[arg(long, default_value_t = 20)]
        top: usize,

        /// Filter applications by name (case-insensitive, e.g. `discord`).
        #[arg(short, long)]
        filter: Option<String>,

        /// Include protected Windows system processes (marked `[SYSTEM]`).
        #[arg(long, default_value_t = false)]
        all: bool,
    },

    /// Immediately trim unused working set RAM for a target application or PID.
    Trim {
        /// Target application name (e.g. `discord`, `chrome`, `notepad`).
        #[arg(required_unless_present = "pid")]
        target: Option<String>,

        /// Target a specific process ID instead of an application name.
        #[arg(long, conflicts_with = "target")]
        pid: Option<u32>,
    },

    /// Apply a Soft or Hard working set limit (and optional memory priority) to an app.
    Limit {
        /// Target application name (e.g. `discord`).
        target: String,

        /// Maximum working set RAM budget in MiB (minimum 8 MiB).
        #[arg(long = "max-mb")]
        max_mb: u64,

        /// Limit strategy: `soft` (recommended, safe for performance) or `hard` (strict cap).
        #[arg(long, value_enum, default_value_t = CliLimitMode::Soft)]
        mode: CliLimitMode,

        /// Optional Windows memory priority to apply alongside the limit.
        #[arg(long, value_enum)]
        priority: Option<CliMemoryPriority>,
    },

    /// Smart background watcher: automatically lowers RAM usage when target apps are
    /// idle in the background, and restores Normal priority the moment you switch back.
    Watch {
        /// One or more target application names (e.g. `discord chrome spotify`).
        #[arg(required = true)]
        targets: Vec<String>,

        /// Optional working set RAM budget per application in MiB.
        #[arg(long = "max-mb")]
        max_mb: Option<u64>,

        /// Limit strategy when `--max-mb` is set (`soft` recommended).
        #[arg(long, value_enum, default_value_t = CliLimitMode::Soft)]
        mode: CliLimitMode,

        /// Memory priority while the app is in the background.
        #[arg(long, value_enum, default_value_t = CliMemoryPriority::Low)]
        priority: CliMemoryPriority,

        /// Enable Windows Efficiency Mode (EcoQoS) while the app is in the background.
        #[arg(long, default_value_t = false)]
        efficiency: bool,

        /// Polling interval in seconds.
        #[arg(long, default_value_t = 5)]
        interval: u64,

        /// Wait this many seconds after an app leaves foreground before trimming.
        #[arg(long = "trim-idle-secs", default_value_t = 15)]
        trim_idle_secs: u64,

        /// Minimum cooldown in seconds between trims for the same app.
        #[arg(long = "trim-cooldown-secs", default_value_t = 60)]
        trim_cooldown_secs: u64,

        /// Only trim when total system RAM usage is at or above this percentage (0-100).
        #[arg(long = "ram-threshold", default_value_t = 0)]
        ram_threshold: u32,

        /// Also tweak apps while they are focused in the foreground (not recommended).
        #[arg(long = "include-foreground", default_value_t = false)]
        include_foreground: bool,
    },

    /// Restore Normal memory priority, disable Efficiency Mode, and remove Hard limits.
    Reset {
        /// Target application name to restore (e.g. `discord`).
        target: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliLimitMode {
    Soft,
    Hard,
}

impl From<CliLimitMode> for LimitMode {
    fn from(value: CliLimitMode) -> Self {
        match value {
            CliLimitMode::Soft => Self::Soft,
            CliLimitMode::Hard => Self::Hard,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMemoryPriority {
    VeryLow,
    Low,
    Medium,
    BelowNormal,
    Normal,
}

impl From<CliMemoryPriority> for MemoryPriority {
    fn from(value: CliMemoryPriority) -> Self {
        match value {
            CliMemoryPriority::VeryLow => Self::VeryLow,
            CliMemoryPriority::Low => Self::Low,
            CliMemoryPriority::Medium => Self::Medium,
            CliMemoryPriority::BelowNormal => Self::BelowNormal,
            CliMemoryPriority::Normal => Self::Normal,
        }
    }
}
