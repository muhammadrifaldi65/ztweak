//! Domain models shared between the Win32 layer, the memory engine, and frontends (CLI/GUI).

use std::fmt;
use std::time::Duration;

/// Read-only Windows storage and pagefile health snapshot for user diagnostics.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemHealthSummary {
    pub system_drive_free_bytes: u64,
    pub system_drive_total_bytes: u64,
    pub pagefile_bytes: u64,
    pub low_disk_space: bool,
    pub pagefile_too_small: bool,
}

/// Optional per-application custom budget and limit mode used by [`crate::engine::SmartWatcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppRule {
    pub max_mb: u64,
    pub mode: LimitMode,
}

/// Laptop / desktop power state queried from Windows (`GetSystemPowerStatus`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PowerStatus {
    pub on_battery: bool,
    pub battery_percent: Option<u8>,
    pub battery_saver: bool,
}

/// One current-user Windows login startup entry (`HKCU\...\CurrentVersion\Run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupEntry {
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

/// Result of scanning or safely cleaning old (>24h) user temporary files (`%TEMP%`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TempCleanReport {
    pub eligible_files: usize,
    pub total_bytes: u64,
    pub deleted_files: usize,
    pub freed_bytes: u64,
    pub skipped_in_use: usize,
}

/// Snapshot of overall physical RAM and commit/pagefile usage on the machine.
#[derive(Debug, Clone, Copy)]
pub struct SystemMemoryStatus {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub load_percent: u32,
    /// Total virtual commit limit (physical RAM + pagefile).
    pub commit_total_bytes: u64,
    /// Currently committed virtual memory across the system.
    pub commit_used_bytes: u64,
}

/// Cumulative system-wide CPU ticks (100-nanosecond units) from `GetSystemTimes`.
///
/// Compare two consecutive snapshots via [`SystemCpuTimes::usage_percent_since`]
/// to obtain accurate real-time CPU utilization (`0.0..=100.0`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemCpuTimes {
    pub idle_100ns: u64,
    pub kernel_100ns: u64,
    pub user_100ns: u64,
}

impl SystemCpuTimes {
    /// Calculates overall system CPU utilization percentage between `previous` and `self`.
    ///
    /// Note: Windows `GetSystemTimes` includes `idle` inside `kernel`, so total elapsed
    /// CPU time is `delta_kernel + delta_user` and active time is `total - delta_idle`.
    pub fn usage_percent_since(self, previous: Self) -> f32 {
        let delta_idle = self.idle_100ns.saturating_sub(previous.idle_100ns);
        let delta_kernel = self.kernel_100ns.saturating_sub(previous.kernel_100ns);
        let delta_user = self.user_100ns.saturating_sub(previous.user_100ns);

        let total = delta_kernel.saturating_add(delta_user);
        if total == 0 {
            return 0.0;
        }

        let busy = total.saturating_sub(delta_idle);
        ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
    }
}

/// Raw memory counters queried from a Windows process.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemoryMetrics {
    /// Physical RAM currently resident in this process's working set.
    pub working_set_bytes: u64,
    /// Private virtual memory committed by this process.
    pub private_bytes: u64,
    /// Cumulative page fault count (used to detect disk/paging thrashing).
    pub page_fault_count: u64,
}

/// Process creation timestamp and cumulative CPU time (in 100-nanosecond ticks).
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessTimes {
    /// Unique Windows `FILETIME` when this PID was created (prevents PID-reuse races).
    pub creation_time_100ns: u64,
    /// Cumulative `KernelTime + UserTime` in 100-nanosecond ticks.
    pub cpu_time_100ns: u64,
}

/// Snapshot of a process's Win32 working set limit configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkingSetLimit {
    pub min_bytes: usize,
    pub max_bytes: usize,
    pub flags: u32,
}

/// Memory and identity metrics for a single Windows process.
#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub exe_name: String,
    /// Physical RAM currently resident in this process's working set.
    pub working_set_bytes: u64,
    /// Private virtual memory committed by this process.
    pub private_bytes: u64,
    /// Cumulative page fault counter for thrashing detection.
    pub page_fault_count: u64,
    /// Process creation timestamp (0 if inaccessible).
    pub creation_time_100ns: u64,
    /// Cumulative CPU time in 100ns ticks (0 if inaccessible).
    pub cpu_time_100ns: u64,
}

/// Logical grouping of all processes belonging to the same application executable.
///
/// Modern desktop apps (Discord, Chrome, VS Code, Spotify) spawn multiple child
/// processes under the same `.exe` name. Grouping them lets users manage an app
/// as a single unit instead of hunting down individual PIDs.
#[derive(Debug, Clone)]
pub struct AppGroup {
    pub exe_name: String,
    pub processes: Vec<ProcessInfo>,
    pub total_working_set_bytes: u64,
    pub total_private_bytes: u64,
    pub total_page_faults: u64,
    pub total_cpu_time_100ns: u64,
    /// `true` if the currently focused Windows foreground window belongs to this app.
    pub is_foreground: bool,
    /// `true` if this app currently has at least one visible top-level desktop window
    /// (distinguishes apps the user actually opened from silent background helpers).
    pub has_visible_window: bool,
    /// `true` if this app is a critical Windows system component or `ztwk` itself.
    pub is_protected: bool,
}

impl AppGroup {
    /// Returns the number of processes belonging to this application group.
    pub fn process_count(&self) -> usize {
        self.processes.len()
    }
}

/// Recommended RAM thresholds computed for a specific [`AppGroup`] to prevent lag
/// and disk/pagefile thrashing.
#[derive(Debug, Clone, Copy)]
pub struct SafeLimitRecommendation {
    /// Lowest Hard Working Set limit considered safe without causing severe stutter.
    pub safe_hard_min_bytes: u64,
    /// Ideal Soft Working Set limit for smooth everyday operation.
    pub recommended_soft_bytes: u64,
    /// `true` when the app looks like a heavy multi-process app (e.g. Electron/Chromium).
    pub is_heavy_multi_process: bool,
}

/// Strategy used when configuring a Windows working set limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitMode {
    /// Advises Windows to trim this process first when RAM gets tight, while still
    /// allowing burst allocation if system RAM is plentiful. Best for performance.
    Soft,
    /// Enforces a strict physical RAM ceiling on the working set. In [`crate::engine::SmartWatcher`],
    /// Hard mode is **Adaptive**: enforced with a safe floor while idle in the background,
    /// automatically relaxed to Soft if paging spikes, and fully lifted when focused.
    Hard,
}

impl fmt::Display for LimitMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Soft => write!(f, "soft"),
            Self::Hard => write!(f, "hard"),
        }
    }
}

/// Windows process memory priority (1 = lowest, 5 = normal default).
///
/// Lowering memory priority tells the Windows Memory Manager to reclaim pages
/// from this process before higher-priority foreground apps when RAM is scarce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MemoryPriority {
    VeryLow = 1,
    Low = 2,
    Medium = 3,
    BelowNormal = 4,
    Normal = 5,
}

impl MemoryPriority {
    /// Converts the priority enum to the raw Win32 `MEMORY_PRIORITY_*` value.
    pub fn as_win32(self) -> u32 {
        self as u32
    }

    /// Converts a raw Win32 `MEMORY_PRIORITY_*` value back into [`MemoryPriority`].
    pub fn from_win32(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::VeryLow),
            2 => Some(Self::Low),
            3 => Some(Self::Medium),
            4 => Some(Self::BelowNormal),
            5 => Some(Self::Normal),
            _ => None,
        }
    }
}

impl fmt::Display for MemoryPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VeryLow => write!(f, "very-low"),
            Self::Low => write!(f, "low"),
            Self::Medium => write!(f, "medium"),
            Self::BelowNormal => write!(f, "below-normal"),
            Self::Normal => write!(f, "normal"),
        }
    }
}

/// Summary report produced after tweaking an application group or single process.
#[derive(Debug, Clone)]
pub struct TweakReport {
    pub app_name: String,
    pub total_processes: usize,
    pub succeeded: usize,
    pub skipped_small: usize,
    pub access_denied: usize,
    pub other_errors: usize,
    pub working_set_before: u64,
    pub working_set_after: u64,
}

impl TweakReport {
    /// Returns how many bytes of working set RAM were freed (saturates at 0).
    pub fn saved_bytes(&self) -> u64 {
        self.working_set_before
            .saturating_sub(self.working_set_after)
    }
}

/// Policy configuration for the background [`crate::engine::SmartWatcher`] loop.
#[derive(Debug, Clone)]
pub struct WatchPolicy {
    /// List of target application names (e.g. `["discord", "chrome"]`).
    pub targets: Vec<String>,
    /// Optional per-application custom RAM budget & mode overrides (normalized app name -> [`AppRule`]).
    pub per_app_rules: std::collections::HashMap<String, AppRule>,
    /// Polling interval between engine ticks.
    pub interval: Duration,
    /// Optional working set budget per application group (in bytes).
    pub max_working_set_bytes: Option<u64>,
    /// Whether `max_working_set_bytes` is applied as a Soft or Hard limit.
    pub limit_mode: LimitMode,
    /// Memory priority applied while a target app is in the background.
    pub background_priority: MemoryPriority,
    /// Whether to toggle Windows Efficiency Mode (EcoQoS) while in the background.
    pub enable_efficiency_mode: bool,
    /// Minimum time an app must remain in the background before being trimmed.
    /// Prevents stutter during quick Alt+Tab switching.
    pub trim_idle_delay: Duration,
    /// Minimum cooldown between consecutive trims for the same app.
    pub trim_cooldown: Duration,
    /// Only trigger trims when overall system RAM load is at or above this percentage (0-100).
    pub ram_threshold_percent: u32,
    /// If `true`, applies tweaks even while the app is focused in the foreground.
    pub include_foreground: bool,
}

/// Reason why [`crate::engine::SmartWatcher`] intentionally skipped tweaking a background app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// App is doing active background CPU work (e.g. Discord voice call, Spotify audio, download).
    ActiveBackgroundCpu { cpu_percent: u32 },
    /// App is currently paging heavily; trimming now would cause disk thrashing / stutter.
    HighPageFaultRate { faults_per_sec: u64 },
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActiveBackgroundCpu { cpu_percent } => {
                write!(f, "active background work ({cpu_percent}% CPU)")
            }
            Self::HighPageFaultRate { faults_per_sec } => {
                write!(f, "anti-thrash guard ({faults_per_sec} page faults/s)")
            }
        }
    }
}

/// Events emitted by [`crate::engine::SmartWatcher::tick`] so any frontend
/// (CLI logger, GUI event feed, etc.) can display what the engine did.
#[derive(Debug, Clone)]
pub enum WatchEvent {
    /// A target app was placed into background-saving mode (priority / efficiency / limit).
    AppliedBackgroundProfile {
        app_name: String,
        process_count: usize,
        priority: MemoryPriority,
        efficiency_mode: bool,
        max_bytes: Option<u64>,
        limit_mode: LimitMode,
    },
    /// A target app's unused working set pages were trimmed.
    Trimmed(TweakReport),
    /// A target app returned to the foreground and had its original priority/limits restored.
    RestoredForeground {
        app_name: String,
        process_count: usize,
    },
    /// A background app was intentionally left alone to protect active work or prevent thrashing.
    SkippedProtected {
        app_name: String,
        reason: SkipReason,
    },
    /// Adaptive Hard mode detected paging/activity pressure and automatically relaxed
    /// the app's cap to Soft mode to prevent lag.
    RelaxedHardLimit {
        app_name: String,
        reason: SkipReason,
    },
    /// Sustained monotonic RAM growth was detected while an app sat idle in the background.
    MemoryLeakDetected {
        app_name: String,
        growth_bytes: u64,
        current_bytes: u64,
    },
}
