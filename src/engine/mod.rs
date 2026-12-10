//! High-level Windows memory tweaking engine.
//!
//! This module contains 100% safe Rust business logic built on top of [`win32`] and [`safety`]:
//! - Blocking accidental tweaks on critical Windows OS processes & `ztwk` itself
//! - Grouping multi-process apps (like Discord or Chrome) into [`AppGroup`]s
//! - Proportional working set budget calculation across child processes
//! - Exact original-state snapshots + PID-reuse verification + `Drop` restoration
//! - Active background CPU & page-fault anti-thrashing guards inside [`SmartWatcher`]

pub mod maintenance;
pub mod models;
pub mod safety;
pub mod win32;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use crate::engine::models::{
    AppGroup, LimitMode, MemoryPriority, PowerStatus, ProcessInfo, SafeLimitRecommendation,
    SkipReason, SystemCpuTimes, SystemHealthSummary, SystemMemoryStatus, TweakReport, WatchEvent,
    WatchPolicy, WorkingSetLimit,
};
use crate::error::{Result, ZtwkError};
use crate::format::normalize_app_name;

/// Minimum budget assigned to any individual process in Soft mode (4 MiB).
const MIN_SOFT_PROCESS_BUDGET_BYTES: u64 = 4 * 1024 * 1024;
/// Minimum budget assigned to any individual process in Hard mode (24 MiB) to prevent thrashing.
const MIN_HARD_PROCESS_BUDGET_BYTES: u64 = 24 * 1024 * 1024;
/// Minimum safe Hard limit floor for lightweight single-process apps (32 MiB).
const MIN_SINGLE_APP_HARD_BYTES: u64 = 32 * 1024 * 1024;
/// Minimum allowed user-specified limit per application (8 MiB).
const MIN_APP_LIMIT_BYTES: u64 = 8 * 1024 * 1024;
/// Processes using less than 8 MiB of physical RAM are skipped during trims (no measurable benefit).
const MIN_WORTH_TRIMMING_BYTES: u64 = 8 * 1024 * 1024;

/// Background CPU threshold (percentage of one core) above which an app is considered
/// actively working (e.g., Discord voice call, audio playback, download) and left untouched.
const ACTIVE_BG_CPU_PERCENT_THRESHOLD: u32 = 6;
/// Page-fault rate (faults/sec) above which trimming is paused to prevent disk thrashing.
const THRASH_PAGE_FAULTS_PER_SEC_THRESHOLD: u64 = 1_500;
/// Lower page-fault rate (faults/sec) at which Adaptive Hard Mode immediately relaxes to Soft.
const HARD_RELAX_PAGE_FAULTS_PER_SEC: u64 = 800;
/// Calm page-fault ceiling below which a relaxed Adaptive Hard app may safely re-engage.
const HARD_REENGAGE_CALM_FAULTS_PER_SEC: u64 = 200;
/// Minimum calm duration (seconds) before Adaptive Hard Mode re-engages after an anti-lag relax.
const HARD_REENGAGE_COOLDOWN_SECS: u64 = 90;
/// Maximum dynamic trim cooldown (5 minutes) when SSD bounce-back protection triggers.
const MAX_ADAPTIVE_TRIM_COOLDOWN_SECS: u64 = 300;
/// Consecutive idle growth ticks required (~90s) before flagging a suspected background memory leak.
const LEAK_CONSECUTIVE_GROWTH_TICKS: u32 = 18;
/// Minimum net working set growth (128 MiB) while idle to trigger a memory-leak warning.
const LEAK_MIN_GROWTH_BYTES: u64 = 128 * 1024 * 1024;
/// Number of Windows 100-nanosecond ticks in one second.
const TICKS_PER_SEC: f64 = 10_000_000.0;

/// Computes safe anti-lag RAM limits for an [`AppGroup`] based on its process count
/// and current working set footprint.
///
/// Heavy multi-process apps (Electron/Chromium such as Discord, Chrome, VS Code) need
/// a larger active working set floor than lightweight single-process utilities so they
/// do not thrash the pagefile when Hard mode is enabled.
pub fn recommend_safe_limits(group: &AppGroup) -> SafeLimitRecommendation {
    const MIB: u64 = 1024 * 1024;
    let procs = group.process_count().max(1) as u64;
    let ws = group.total_working_set_bytes;
    let is_heavy_multi_process = procs >= 3 || ws >= 256 * MIB;

    let safe_hard_raw = if is_heavy_multi_process {
        let per_proc_floor = procs.saturating_mul(MIN_HARD_PROCESS_BUDGET_BYTES);
        let ratio_floor = ((ws as f64) * 0.45).round() as u64;
        per_proc_floor.max(ratio_floor)
    } else {
        let ratio_floor = ((ws as f64) * 0.35).round() as u64;
        MIN_SINGLE_APP_HARD_BYTES.max(ratio_floor)
    };

    // Round up to clean 4 MiB steps for readable display.
    let step = 4 * MIB;
    let safe_hard_min_bytes = safe_hard_raw.div_ceil(step).saturating_mul(step);

    // Recommended Soft limit can safely be slightly lower than Hard because Soft allows bursting.
    let soft_raw = ((ws as f64) * 0.35)
        .round()
        .max((MIN_SINGLE_APP_HARD_BYTES) as f64) as u64;
    let recommended_soft_bytes = soft_raw
        .min(safe_hard_min_bytes)
        .div_ceil(step)
        .saturating_mul(step);

    SafeLimitRecommendation {
        safe_hard_min_bytes,
        recommended_soft_bytes,
        is_heavy_multi_process,
    }
}

/// Main facade for inspecting and tweaking Windows process memory safely.
#[derive(Debug, Default, Clone, Copy)]
pub struct MemoryEngine;

impl MemoryEngine {
    /// Creates a new [`MemoryEngine`] instance.
    pub fn new() -> Self {
        Self
    }

    /// Returns current system-wide physical RAM and commit statistics.
    pub fn system_memory(&self) -> Result<SystemMemoryStatus> {
        win32::query_system_memory()
    }

    /// Returns cumulative system-wide CPU ticks for real-time CPU usage calculation.
    pub fn system_cpu_times(&self) -> Result<SystemCpuTimes> {
        win32::query_system_cpu_times()
    }

    /// Returns `true` if `ztwk` is currently running with Administrator privileges.
    pub fn is_admin(&self) -> bool {
        win32::is_running_as_admin()
    }

    /// Queries AC/Battery and Windows Battery Saver state.
    pub fn power_status(&self) -> PowerStatus {
        win32::query_power_status()
    }

    /// Performs a read-only storage and Windows Pagefile health check.
    pub fn system_health(&self) -> SystemHealthSummary {
        const FIVE_GIB: u64 = 5 * 1024 * 1024 * 1024;
        const ONE_GIB: u64 = 1024 * 1024 * 1024;

        let (free_bytes, total_bytes) = win32::query_system_drive_space().unwrap_or((0, 0));
        let pagefile_bytes = self
            .system_memory()
            .map(|m| m.commit_total_bytes.saturating_sub(m.total_bytes))
            .unwrap_or(0);

        SystemHealthSummary {
            system_drive_free_bytes: free_bytes,
            system_drive_total_bytes: total_bytes,
            pagefile_bytes,
            low_disk_space: total_bytes > 0 && free_bytes < FIVE_GIB,
            pagefile_too_small: pagefile_bytes < ONE_GIB,
        }
    }

    /// Detects whether a fullscreen app/game is currently focused (excluding `ztwk` itself).
    pub fn fullscreen_foreground_pid(&self) -> Option<u32> {
        win32::foreground_fullscreen_pid().filter(|&pid| !safety::is_self_pid(pid))
    }

    /// Purges the Windows Standby Memory List (requires Administrator) and returns
    /// `(available_bytes_before, available_bytes_after)`.
    pub fn purge_standby_memory(&self) -> Result<(u64, u64)> {
        let before = self.system_memory()?.available_bytes;
        win32::purge_standby_list()?;
        let after = self.system_memory()?.available_bytes;
        Ok((before, after))
    }

    /// Automatic high-RAM anti-freeze relief: trims idle non-foreground background apps
    /// (>= 32 MiB) and, when running as Admin, clears the Windows Standby Cache.
    ///
    /// Returns `(apps_trimmed, working_set_saved_bytes, standby_freed_bytes)`.
    pub fn emergency_ram_relief(&self) -> Result<(usize, u64, u64)> {
        const MIN_RELIEF_APP_BYTES: u64 = 32 * 1024 * 1024;
        let groups = self.list_app_groups(None, false)?;
        let mut trimmed_apps = 0usize;
        let mut ws_saved = 0u64;

        for group in groups {
            if group.is_foreground || group.total_working_set_bytes < MIN_RELIEF_APP_BYTES {
                continue;
            }
            let report = self.trim_group(&group);
            if report.succeeded > 0 {
                trimmed_apps += 1;
                ws_saved = ws_saved.saturating_add(report.saved_bytes());
            }
        }

        let standby_freed = if self.is_admin() {
            self.purge_standby_memory()
                .map(|(before, after)| after.saturating_sub(before))
                .unwrap_or(0)
        } else {
            0
        };

        Ok((trimmed_apps, ws_saved, standby_freed))
    }

    /// One-click Game Boost: trims unused RAM and lowers memory priority of all
    /// non-foreground, non-protected background applications using >= 16 MiB RAM.
    pub fn game_boost(&self) -> Result<Vec<TweakReport>> {
        const MIN_BOOST_APP_BYTES: u64 = 16 * 1024 * 1024;
        let groups = self.list_app_groups(None, false)?;
        let mut reports = Vec::new();

        for group in groups {
            if group.is_foreground || group.total_working_set_bytes < MIN_BOOST_APP_BYTES {
                continue;
            }
            for proc_info in &group.processes {
                if !safety::is_protected_process(proc_info.pid, &proc_info.exe_name) {
                    let _ = win32::set_memory_priority(proc_info.pid, MemoryPriority::Low);
                }
            }
            let report = self.trim_group(&group);
            if report.succeeded > 0 {
                reports.push(report);
            }
        }

        Ok(reports)
    }

    /// Lists running applications grouped by executable name, sorted by RAM descending.
    ///
    /// - If `filter` is provided, only apps whose normalized name contains the filter are returned.
    /// - If `include_protected` is `false`, critical Windows OS processes and `ztwk` itself
    ///   are excluded from the result (recommended for app pickers).
    pub fn list_app_groups(
        &self,
        filter: Option<&str>,
        include_protected: bool,
    ) -> Result<Vec<AppGroup>> {
        let processes = win32::list_processes()?;
        let fg_pid = win32::foreground_pid();
        let visible_pids = win32::visible_window_pids();
        let normalized_filter = filter.map(normalize_app_name);

        let mut grouped: BTreeMap<String, AppGroup> = BTreeMap::new();

        for proc_info in processes {
            let key = normalize_app_name(&proc_info.exe_name);
            let protected = safety::is_protected_process(proc_info.pid, &proc_info.exe_name);

            if !include_protected && protected {
                continue;
            }

            if let Some(ref flt) = normalized_filter
                && !flt.is_empty()
                && !key.contains(flt)
            {
                continue;
            }

            let is_fg = fg_pid == Some(proc_info.pid);
            let has_window = visible_pids.contains(&proc_info.pid) || is_fg;
            let entry = grouped.entry(key).or_insert_with(|| AppGroup {
                exe_name: proc_info.exe_name.clone(),
                processes: Vec::new(),
                total_working_set_bytes: 0,
                total_private_bytes: 0,
                total_page_faults: 0,
                total_cpu_time_100ns: 0,
                is_foreground: false,
                has_visible_window: false,
                is_protected: protected,
            });

            entry.total_working_set_bytes = entry
                .total_working_set_bytes
                .saturating_add(proc_info.working_set_bytes);
            entry.total_private_bytes = entry
                .total_private_bytes
                .saturating_add(proc_info.private_bytes);
            entry.total_page_faults = entry
                .total_page_faults
                .saturating_add(proc_info.page_fault_count);
            entry.total_cpu_time_100ns = entry
                .total_cpu_time_100ns
                .saturating_add(proc_info.cpu_time_100ns);
            entry.is_foreground |= is_fg;
            entry.has_visible_window |= has_window;
            entry.is_protected |= protected;
            entry.processes.push(proc_info);
        }

        let mut groups: Vec<AppGroup> = grouped.into_values().collect();
        groups.sort_by(|a, b| {
            b.total_working_set_bytes
                .cmp(&a.total_working_set_bytes)
                .then_with(|| a.exe_name.cmp(&b.exe_name))
        });

        Ok(groups)
    }

    /// Resolves a user-supplied target name (e.g. `"discord"` or `"Discord.exe"`) into safe,
    /// tweakable [`AppGroup`]s.
    ///
    /// - Rejects critical Windows system processes with [`ZtwkError::ProtectedProcess`].
    /// - Exact normalized matches take precedence over substring matches.
    /// - Substring matches automatically exclude protected OS processes so a short query
    ///   never accidentally touches `svchost.exe` or `dwm.exe`.
    pub fn find_app_groups(&self, target: &str) -> Result<Vec<AppGroup>> {
        let normalized = normalize_app_name(target);
        if normalized.is_empty() {
            return Err(ZtwkError::InvalidConfig(
                "target application name cannot be empty".to_string(),
            ));
        }

        if safety::is_protected_app(&normalized) {
            return Err(ZtwkError::ProtectedProcess(target.to_string()));
        }

        let all_groups = self.list_app_groups(None, true)?;

        let exact: Vec<AppGroup> = all_groups
            .iter()
            .filter(|g| normalize_app_name(&g.exe_name) == normalized)
            .cloned()
            .collect();

        if !exact.is_empty() {
            if exact.iter().all(|g| g.is_protected) {
                return Err(ZtwkError::ProtectedProcess(exact[0].exe_name.clone()));
            }
            return Ok(exact.into_iter().filter(|g| !g.is_protected).collect());
        }

        let partial: Vec<AppGroup> = all_groups
            .into_iter()
            .filter(|g| !g.is_protected && normalize_app_name(&g.exe_name).contains(&normalized))
            .collect();

        if partial.is_empty() {
            return Err(ZtwkError::ProcessNotFound(target.to_string()));
        }

        Ok(partial)
    }

    /// Trims unused working set pages for every safe process matching `target`.
    pub fn trim_target(&self, target: &str) -> Result<Vec<TweakReport>> {
        let groups = self.find_app_groups(target)?;
        Ok(groups.iter().map(|group| self.trim_group(group)).collect())
    }

    /// Trims unused working set pages for a single process identified by PID,
    /// after verifying it is not a protected Windows system process or `ztwk` itself.
    pub fn trim_pid(&self, pid: u32) -> Result<TweakReport> {
        if pid <= 4 || safety::is_self_pid(pid) {
            return Err(ZtwkError::ProtectedProcess(format!("PID {pid}")));
        }

        // Verify executable name against the system blocklist.
        let processes = win32::list_processes()?;
        let proc_info = processes
            .into_iter()
            .find(|p| p.pid == pid)
            .ok_or_else(|| ZtwkError::ProcessNotFound(format!("PID {pid}")))?;

        if safety::is_protected_process(proc_info.pid, &proc_info.exe_name) {
            return Err(ZtwkError::ProtectedProcess(proc_info.exe_name));
        }

        let ws_before = proc_info.working_set_bytes;
        let mut report = TweakReport {
            app_name: format!("{} (PID {pid})", proc_info.exe_name),
            total_processes: 1,
            succeeded: 0,
            skipped_small: 0,
            access_denied: 0,
            other_errors: 0,
            working_set_before: ws_before,
            working_set_after: ws_before,
        };

        record_outcome(&mut report, win32::trim_working_set(pid));

        if let Ok(metrics) = win32::query_process_memory(pid) {
            report.working_set_after = metrics.working_set_bytes;
        }

        Ok(report)
    }

    /// Applies a working set limit (Soft or Hard) and optional memory priority to `target`.
    ///
    /// For multi-process apps (like Discord), `max_bytes` is distributed proportionally
    /// across child processes based on their current memory footprint, with safe per-process
    /// floors so heavy renderer processes don't starve or thrash the disk.
    pub fn apply_limit_target(
        &self,
        target: &str,
        max_bytes: u64,
        mode: LimitMode,
        priority: Option<MemoryPriority>,
    ) -> Result<Vec<TweakReport>> {
        if max_bytes < MIN_APP_LIMIT_BYTES {
            return Err(ZtwkError::InvalidConfig(format!(
                "maximum working set limit must be at least {} MiB",
                MIN_APP_LIMIT_BYTES / (1024 * 1024)
            )));
        }

        let sys_mem = self.system_memory()?;
        // Never allow a limit larger than 75% of physical RAM (prevents Win32 error 87 / 1450).
        let safe_ceiling = (sys_mem.total_bytes / 4).saturating_mul(3).max(MIN_APP_LIMIT_BYTES);
        let clamped_max = max_bytes.min(safe_ceiling);

        let groups = self.find_app_groups(target)?;
        Ok(groups
            .iter()
            .map(|group| self.apply_limit_group(group, clamped_max, mode, priority))
            .collect())
    }

    /// Restores default Windows memory settings (Normal priority, Efficiency Mode off,
    /// and disables any Hard working set cap without shrinking existing soft quotas).
    pub fn reset_target(&self, target: &str) -> Result<Vec<TweakReport>> {
        let groups = self.find_app_groups(target)?;
        Ok(groups.iter().map(|group| self.reset_group(group)).collect())
    }

    /// Trims every process inside an [`AppGroup`] whose working set exceeds
    /// [`MIN_WORTH_TRIMMING_BYTES`], then re-measures its combined working set.
    pub fn trim_group(&self, group: &AppGroup) -> TweakReport {
        let mut report = TweakReport {
            app_name: group.exe_name.clone(),
            total_processes: group.processes.len(),
            succeeded: 0,
            skipped_small: 0,
            access_denied: 0,
            other_errors: 0,
            working_set_before: group.total_working_set_bytes,
            working_set_after: 0,
        };

        for proc_info in &group.processes {
            if safety::is_protected_process(proc_info.pid, &proc_info.exe_name) {
                continue;
            }
            if proc_info.working_set_bytes < MIN_WORTH_TRIMMING_BYTES {
                report.skipped_small += 1;
                continue;
            }
            record_outcome(&mut report, win32::trim_working_set(proc_info.pid));
        }

        report.working_set_after = measure_group_working_set(&group.processes);
        report
    }

    /// Applies a proportional working set limit (plus optional priority) to an [`AppGroup`].
    pub fn apply_limit_group(
        &self,
        group: &AppGroup,
        max_bytes: u64,
        mode: LimitMode,
        priority: Option<MemoryPriority>,
    ) -> TweakReport {
        let mut report = TweakReport {
            app_name: group.exe_name.clone(),
            total_processes: group.processes.len(),
            succeeded: 0,
            skipped_small: 0,
            access_denied: 0,
            other_errors: 0,
            working_set_before: group.total_working_set_bytes,
            working_set_after: 0,
        };

        // Enforce safe anti-lag floor automatically in Hard mode so heavy apps never freeze/thrash.
        let effective_max = if mode == LimitMode::Hard {
            let rec = recommend_safe_limits(group);
            max_bytes.max(rec.safe_hard_min_bytes)
        } else {
            max_bytes
        };

        let budgets = distribute_budget(&group.processes, effective_max, mode);

        for (proc_info, proc_max) in group.processes.iter().zip(budgets) {
            if safety::is_protected_process(proc_info.pid, &proc_info.exe_name) {
                continue;
            }

            let proc_min = (proc_max / 4).clamp(1024 * 1024, 4 * 1024 * 1024);
            let limit_res = win32::set_working_set_limit(
                proc_info.pid,
                to_usize_clamped(proc_min),
                to_usize_clamped(proc_max),
                mode,
            );

            if let Some(prio) = priority {
                let _ = win32::set_memory_priority(proc_info.pid, prio);
            }

            // For soft limits, gently trim only processes currently above their budget
            // (and above the minimum worth-trimming floor) so relief is immediate without waste.
            if limit_res.is_ok()
                && mode == LimitMode::Soft
                && proc_info.working_set_bytes > proc_max
                && proc_info.working_set_bytes >= MIN_WORTH_TRIMMING_BYTES
            {
                let _ = win32::trim_working_set(proc_info.pid);
            }

            record_outcome(&mut report, limit_res);
        }

        report.working_set_after = measure_group_working_set(&group.processes);
        report
    }

    /// Resets Hard working set cap, memory priority, and Efficiency Mode for an [`AppGroup`].
    pub fn reset_group(&self, group: &AppGroup) -> TweakReport {
        let mut report = TweakReport {
            app_name: group.exe_name.clone(),
            total_processes: group.processes.len(),
            succeeded: 0,
            skipped_small: 0,
            access_denied: 0,
            other_errors: 0,
            working_set_before: group.total_working_set_bytes,
            working_set_after: 0,
        };

        for proc_info in &group.processes {
            if safety::is_protected_process(proc_info.pid, &proc_info.exe_name) {
                continue;
            }

            let clear_res = win32::clear_hard_working_set_limit(proc_info.pid);
            let prio_res = win32::set_memory_priority(proc_info.pid, MemoryPriority::Normal);
            let _ = win32::set_efficiency_mode(proc_info.pid, false);

            record_outcome(&mut report, clear_res.and(prio_res));
        }

        report.working_set_after = measure_group_working_set(&group.processes);
        report
    }
}

/// Snapshot of a single process's exact original OS settings before `SmartWatcher` touched it.
#[derive(Debug, Clone, Copy)]
struct ProcessSnapshot {
    /// Windows process creation timestamp (guards against PID reuse before restore!).
    creation_time_100ns: u64,
    original_priority: MemoryPriority,
    original_cpu_priority_class: Option<u32>,
    original_io_priority: Option<u32>,
    original_ws_limit: Option<WorkingSetLimit>,
    modified_ws_limit: bool,
    modified_efficiency: bool,
}

/// Per-application telemetry and state tracked across [`SmartWatcher`] ticks.
#[derive(Debug)]
struct AppWatchState {
    last_foreground_at: Instant,
    last_trimmed_at: Option<Instant>,
    /// Working set measured immediately before the last trim (for SSD bounce-back detection).
    last_trim_before_bytes: u64,
    /// Dynamic cooldown multiplier (1x -> 2x -> 4x) to protect SSD TBW if an app bounces back quickly.
    effective_trim_cooldown_secs: u64,
    last_sample_at: Instant,
    last_cpu_time_100ns: u64,
    last_page_faults: u64,
    /// Baseline working set when monotonic idle growth began (for Memory-Leak Detector).
    leak_baseline_ws: u64,
    last_observed_ws: u64,
    consecutive_growth_ticks: u32,
    leak_flagged: bool,
    is_background_throttled: bool,
    /// `true` when Adaptive Hard mode temporarily relaxed to Soft due to paging/CPU pressure.
    hard_limit_relaxed: bool,
    /// Timestamp when Adaptive Hard mode was relaxed, used to re-engage once calm.
    relaxed_at: Option<Instant>,
    last_skip_reason: Option<SkipReason>,
    /// Original OS settings indexed by PID so every modified process can be restored exactly.
    snapshots: HashMap<u32, ProcessSnapshot>,
}

/// Stateful controller that automatically optimizes target applications in the background
/// while protecting active work (foreground UI, background voice/audio, high paging activity).
///
/// Implements [`Drop`] to guarantee that all modified processes are restored to their exact
/// original Windows settings even if the caller exits early on an error.
#[derive(Debug)]
pub struct SmartWatcher {
    policy: WatchPolicy,
    normalized_targets: Vec<String>,
    states: HashMap<String, AppWatchState>,
}

impl SmartWatcher {
    /// Creates a new [`SmartWatcher`] after validating the supplied [`WatchPolicy`].
    pub fn new(policy: WatchPolicy) -> Result<Self> {
        if policy.targets.is_empty() {
            return Err(ZtwkError::InvalidConfig(
                "watch mode requires at least one target application".to_string(),
            ));
        }

        if let Some(max_bytes) = policy.max_working_set_bytes
            && max_bytes < MIN_APP_LIMIT_BYTES
        {
            return Err(ZtwkError::InvalidConfig(format!(
                "max RAM limit must be at least {} MiB",
                MIN_APP_LIMIT_BYTES / (1024 * 1024)
            )));
        }

        let mut normalized_targets = Vec::new();
        for target in &policy.targets {
            let norm = normalize_app_name(target);
            if norm.is_empty() {
                continue;
            }
            if safety::is_protected_app(&norm) {
                return Err(ZtwkError::ProtectedProcess(target.clone()));
            }
            normalized_targets.push(norm);
        }

        if normalized_targets.is_empty() {
            return Err(ZtwkError::InvalidConfig(
                "no valid target application names were provided".to_string(),
            ));
        }

        Ok(Self {
            policy,
            normalized_targets,
            states: HashMap::new(),
        })
    }

    /// Returns a read-only reference to the active watch policy.
    pub fn policy(&self) -> &WatchPolicy {
        &self.policy
    }

    /// Executes one monitoring cycle and returns any actions performed during this tick.
    pub fn tick(&mut self, engine: &MemoryEngine, now: Instant) -> Result<Vec<WatchEvent>> {
        let sys_mem = engine.system_memory()?;
        let power = engine.power_status();
        // Never include protected Windows system processes in watch mode.
        let groups = engine.list_app_groups(None, false)?;
        let mut events = Vec::new();
        let mut seen_keys = HashSet::new();

        for group in groups {
            let key = normalize_app_name(&group.exe_name);
            if !self.matches_target(&key) {
                continue;
            }
            seen_keys.insert(key.clone());
            let app_rule = self.policy.per_app_rules.get(&key).copied();

            let state = self.states.entry(key).or_insert_with(|| AppWatchState {
                last_foreground_at: if group.is_foreground {
                    now
                } else {
                    now.checked_sub(self.policy.trim_idle_delay).unwrap_or(now)
                },
                last_trimmed_at: None,
                last_trim_before_bytes: 0,
                effective_trim_cooldown_secs: self.policy.trim_cooldown.as_secs().max(15),
                last_sample_at: now,
                last_cpu_time_100ns: group.total_cpu_time_100ns,
                last_page_faults: group.total_page_faults,
                leak_baseline_ws: group.total_working_set_bytes,
                last_observed_ws: group.total_working_set_bytes,
                consecutive_growth_ticks: 0,
                leak_flagged: false,
                is_background_throttled: false,
                hard_limit_relaxed: false,
                relaxed_at: None,
                last_skip_reason: None,
                snapshots: HashMap::new(),
            });

            // Compute CPU usage & page-fault rate since the previous sample.
            let elapsed_secs = now.duration_since(state.last_sample_at).as_secs_f64();
            let (bg_cpu_percent, faults_per_sec) = compute_activity_rates(
                state.last_cpu_time_100ns,
                group.total_cpu_time_100ns,
                state.last_page_faults,
                group.total_page_faults,
                elapsed_secs,
            );
            state.last_sample_at = now;
            state.last_cpu_time_100ns = group.total_cpu_time_100ns;
            state.last_page_faults = group.total_page_faults;

            // Prune snapshots of child PIDs that have already exited.
            let live_pids: HashSet<u32> = group.processes.iter().map(|p| p.pid).collect();
            state.snapshots.retain(|pid, _| live_pids.contains(pid));

            // Resolve effective limit mode & max budget (per-app rule overrides global default).
            let (app_policy_mode, app_policy_max_bytes) = if let Some(rule) = app_rule {
                (rule.mode, Some(rule.max_mb.saturating_mul(1024 * 1024)))
            } else {
                (self.policy.limit_mode, self.policy.max_working_set_bytes)
            };

            // 1. Protect active foreground applications so UI stays 100% responsive.
            if group.is_foreground && !self.policy.include_foreground {
                state.last_foreground_at = now;
                state.last_skip_reason = None;
                state.leak_baseline_ws = group.total_working_set_bytes;
                state.last_observed_ws = group.total_working_set_bytes;
                state.consecutive_growth_ticks = 0;
                state.leak_flagged = false;

                if state.is_background_throttled {
                    restore_state_snapshots(state);
                    events.push(WatchEvent::RestoredForeground {
                        app_name: group.exe_name.clone(),
                        process_count: group.process_count(),
                    });
                }
                continue;
            }

            // 2. Active Background Work Guard (e.g. Discord voice call, Spotify music, downloads).
            if bg_cpu_percent >= ACTIVE_BG_CPU_PERCENT_THRESHOLD {
                let reason = SkipReason::ActiveBackgroundCpu {
                    cpu_percent: bg_cpu_percent,
                };
                if state.is_background_throttled {
                    lift_background_cpu_throttling(state);
                    // In Adaptive Hard mode, also relax Hard cap to Soft so voice/audio never glitches.
                    if app_policy_mode == LimitMode::Hard && !state.hard_limit_relaxed {
                        relax_hard_limit_to_soft(state, now);
                        events.push(WatchEvent::RelaxedHardLimit {
                            app_name: group.exe_name.clone(),
                            reason,
                        });
                    }
                }
                if state.last_skip_reason != Some(reason) {
                    state.last_skip_reason = Some(reason);
                    events.push(WatchEvent::SkippedProtected {
                        app_name: group.exe_name.clone(),
                        reason,
                    });
                }
                continue;
            }

            // 3. Adaptive Hard Anti-Lag Guard: if paging spikes while Hard mode is active,
            //    immediately relax to Soft mode before the user feels any stutter.
            if state.is_background_throttled
                && app_policy_mode == LimitMode::Hard
                && !state.hard_limit_relaxed
                && faults_per_sec >= HARD_RELAX_PAGE_FAULTS_PER_SEC
            {
                let reason = SkipReason::HighPageFaultRate { faults_per_sec };
                relax_hard_limit_to_soft(state, now);
                state.last_skip_reason = Some(reason);
                events.push(WatchEvent::RelaxedHardLimit {
                    app_name: group.exe_name.clone(),
                    reason,
                });
                continue;
            }

            // 3b. If Adaptive Hard previously relaxed during a temporary burst, safely re-engage
            //     once the app has been calm (low CPU & low page faults) for >= 90 seconds.
            let mut should_reapply_hard = false;
            if state.hard_limit_relaxed
                && app_policy_mode == LimitMode::Hard
                && faults_per_sec < HARD_REENGAGE_CALM_FAULTS_PER_SEC
                && state
                    .relaxed_at
                    .map(|t| now.duration_since(t).as_secs() >= HARD_REENGAGE_COOLDOWN_SECS)
                    .unwrap_or(true)
            {
                state.hard_limit_relaxed = false;
                state.relaxed_at = None;
                should_reapply_hard = true;
            }

            // 4. Wait for the idle grace period so quick Alt+Tab switching isn't penalized.
            if now.duration_since(state.last_foreground_at) < self.policy.trim_idle_delay {
                continue;
            }

            // 4b. Background Memory-Leak Detector: detect monotonic RAM creep while idle.
            let mut leak_triggered = false;
            if bg_cpu_percent < 4 {
                if group.total_working_set_bytes > state.last_observed_ws.saturating_add(1024 * 1024)
                {
                    if state.consecutive_growth_ticks == 0 {
                        state.leak_baseline_ws = state.last_observed_ws;
                    }
                    state.consecutive_growth_ticks =
                        state.consecutive_growth_ticks.saturating_add(1);

                    let net_growth = group
                        .total_working_set_bytes
                        .saturating_sub(state.leak_baseline_ws);
                    if state.consecutive_growth_ticks >= LEAK_CONSECUTIVE_GROWTH_TICKS
                        && net_growth >= LEAK_MIN_GROWTH_BYTES
                        && !state.leak_flagged
                    {
                        state.leak_flagged = true;
                        leak_triggered = true;
                        events.push(WatchEvent::MemoryLeakDetected {
                            app_name: group.exe_name.clone(),
                            growth_bytes: net_growth,
                            current_bytes: group.total_working_set_bytes,
                        });
                    }
                } else {
                    state.consecutive_growth_ticks = 0;
                    state.leak_baseline_ws = group.total_working_set_bytes;
                }
            }
            state.last_observed_ws = group.total_working_set_bytes;

            // 5. Snapshot original settings & apply background profile to any newly tracked PIDs.
            let has_new_pids = group
                .processes
                .iter()
                .any(|p| !state.snapshots.contains_key(&p.pid));

            if !state.is_background_throttled || has_new_pids || should_reapply_hard {
                let effective_mode = if state.hard_limit_relaxed {
                    LimitMode::Soft
                } else {
                    app_policy_mode
                };
                let effective_max = app_policy_max_bytes.map(|max| {
                    if effective_mode == LimitMode::Hard {
                        max.max(recommend_safe_limits(&group).safe_hard_min_bytes)
                    } else {
                        max
                    }
                });
                let budgets =
                    effective_max.map(|max| distribute_budget(&group.processes, max, effective_mode));

                for (idx, proc_info) in group.processes.iter().enumerate() {
                    let is_new = !state.snapshots.contains_key(&proc_info.pid);
                    if is_new {
                        let snap = capture_process_snapshot(proc_info);
                        state.snapshots.insert(proc_info.pid, snap);
                    }

                    let _ = win32::set_memory_priority(
                        proc_info.pid,
                        self.policy.background_priority,
                    );

                    // Gently lower Normal -> BelowNormal CPU priority & Normal -> Low Disk I/O
                    // priority while idle in background so foreground apps/games win CPU & disk first.
                    if let Some(snap) = state.snapshots.get_mut(&proc_info.pid) {
                        if snap.original_cpu_priority_class.is_none()
                            && let Ok(Some(orig_class)) =
                                win32::lower_normal_priority_class(proc_info.pid)
                        {
                            snap.original_cpu_priority_class = Some(orig_class);
                        }
                        if snap.original_io_priority.is_none()
                            && let Ok(Some(orig_io)) =
                                win32::lower_normal_io_priority(proc_info.pid)
                        {
                            snap.original_io_priority = Some(orig_io);
                        }
                    }

                    if self.policy.enable_efficiency_mode
                        && win32::set_efficiency_mode(proc_info.pid, true).is_ok()
                        && let Some(snap) = state.snapshots.get_mut(&proc_info.pid)
                    {
                        snap.modified_efficiency = true;
                    }

                    if let Some(ref proc_budgets) = budgets {
                        let proc_max = proc_budgets[idx];
                        let proc_min = (proc_max / 4).clamp(1024 * 1024, 4 * 1024 * 1024);
                        if win32::set_working_set_limit(
                            proc_info.pid,
                            to_usize_clamped(proc_min),
                            to_usize_clamped(proc_max),
                            effective_mode,
                        )
                        .is_ok()
                            && let Some(snap) = state.snapshots.get_mut(&proc_info.pid)
                        {
                            snap.modified_ws_limit = true;
                        }
                    }
                }

                if !state.is_background_throttled {
                    events.push(WatchEvent::AppliedBackgroundProfile {
                        app_name: group.exe_name.clone(),
                        process_count: group.process_count(),
                        priority: self.policy.background_priority,
                        efficiency_mode: self.policy.enable_efficiency_mode,
                        max_bytes: effective_max,
                        limit_mode: effective_mode,
                    });
                }

                state.is_background_throttled = true;
            }

            // 5b. Anti-Thrash Page-Fault Guard: back off from trimming if the app is paging heavily.
            if faults_per_sec >= THRASH_PAGE_FAULTS_PER_SEC_THRESHOLD {
                let reason = SkipReason::HighPageFaultRate { faults_per_sec };
                if state.last_skip_reason != Some(reason) {
                    state.last_skip_reason = Some(reason);
                    events.push(WatchEvent::SkippedProtected {
                        app_name: group.exe_name.clone(),
                        reason,
                    });
                }
                continue;
            }

            state.last_skip_reason = None;

            // 6. Smart Trim: skip periodic trimming during Windows Battery Saver unless RAM is
            //    actually under heavy pressure (>= 85%), preserving laptop battery life.
            let allow_trim_on_power = !power.battery_saver || sys_mem.load_percent >= 85;
            let threshold_met =
                leak_triggered || sys_mem.load_percent >= self.policy.ram_threshold_percent;
            let cooldown_elapsed = state
                .last_trimmed_at
                .map(|t| now.duration_since(t).as_secs() >= state.effective_trim_cooldown_secs)
                .unwrap_or(true);
            let exceeds_budget = leak_triggered
                || app_policy_max_bytes
                    .map(|limit| group.total_working_set_bytes > limit)
                    .unwrap_or(group.total_working_set_bytes >= MIN_WORTH_TRIMMING_BYTES);

            if allow_trim_on_power && threshold_met && cooldown_elapsed && exceeds_budget {
                // SSD Bounce-Back Guard: if the app rapidly refilled >= 80% of its pre-trim RAM,
                // back off the cooldown (up to 5 min) so we never churn disk/SSD writes in a loop.
                if state.last_trim_before_bytes > 0
                    && group.total_working_set_bytes >= (state.last_trim_before_bytes * 4) / 5
                {
                    state.effective_trim_cooldown_secs = state
                        .effective_trim_cooldown_secs
                        .saturating_mul(2)
                        .min(MAX_ADAPTIVE_TRIM_COOLDOWN_SECS);
                } else {
                    state.effective_trim_cooldown_secs = self.policy.trim_cooldown.as_secs().max(15);
                }

                let report = engine.trim_group(&group);
                state.last_trimmed_at = Some(now);
                state.last_trim_before_bytes = report.working_set_before;
                state.last_observed_ws = report.working_set_after;
                state.leak_baseline_ws = report.working_set_after;
                state.consecutive_growth_ticks = 0;
                if report.succeeded > 0 {
                    events.push(WatchEvent::Trimmed(report));
                }
            }
        }

        // Clean up state entries for apps that have exited completely.
        self.states.retain(|key, _| seen_keys.contains(key));

        Ok(events)
    }

    /// Restores every modified process back to its exact pre-watch settings,
    /// verifying creation timestamps so recycled Windows PIDs are never touched.
    pub fn restore_all(&mut self) -> usize {
        let mut restored_pids = 0usize;

        for state in self.states.values_mut() {
            if !state.is_background_throttled && state.snapshots.is_empty() {
                continue;
            }
            restored_pids += restore_state_snapshots(state);
        }

        restored_pids
    }

    fn matches_target(&self, normalized_exe: &str) -> bool {
        self.normalized_targets
            .iter()
            .any(|target| normalized_exe == target || normalized_exe.contains(target))
    }
}

impl Drop for SmartWatcher {
    fn drop(&mut self) {
        // Safety guarantee: never leave any user application throttled when watcher drops.
        let _ = self.restore_all();
    }
}

/// Captures a process's exact pre-tweak settings so restoration never guesses.
fn capture_process_snapshot(proc_info: &ProcessInfo) -> ProcessSnapshot {
    let original_priority =
        win32::query_memory_priority(proc_info.pid).unwrap_or(MemoryPriority::Normal);
    let original_ws_limit = win32::query_working_set_limit(proc_info.pid).ok();

    ProcessSnapshot {
        creation_time_100ns: proc_info.creation_time_100ns,
        original_priority,
        original_cpu_priority_class: None,
        original_io_priority: None,
        original_ws_limit,
        modified_ws_limit: false,
        modified_efficiency: false,
    }
}

/// Verifies that `pid` is still the exact same process instance (not a recycled PID).
fn verify_pid_identity(pid: u32, expected_creation_time: u64) -> bool {
    if expected_creation_time == 0 {
        // Could not query creation time initially; allow best-effort restore.
        return true;
    }

    match win32::query_process_times(pid) {
        Ok(times) => times.creation_time_100ns == expected_creation_time,
        Err(_) => false,
    }
}

/// Restores all snapshotted PIDs inside an [`AppWatchState`] to their original settings.
fn restore_state_snapshots(state: &mut AppWatchState) -> usize {
    let mut restored = 0usize;

    for (&pid, snap) in &state.snapshots {
        if !verify_pid_identity(pid, snap.creation_time_100ns) {
            continue;
        }

        let _ = win32::set_memory_priority(pid, snap.original_priority);

        if let Some(orig_cpu_class) = snap.original_cpu_priority_class {
            let _ = win32::set_priority_class(pid, orig_cpu_class);
        }

        if let Some(orig_io) = snap.original_io_priority {
            let _ = win32::set_io_priority(pid, orig_io);
        }

        if snap.modified_efficiency {
            let _ = win32::set_efficiency_mode(pid, false);
        }

        if snap.modified_ws_limit {
            if let Some(orig_ws) = snap.original_ws_limit {
                let _ = win32::restore_working_set_limit(pid, orig_ws);
            } else {
                let _ = win32::clear_hard_working_set_limit(pid);
            }
        }

        restored += 1;
    }

    state.is_background_throttled = false;
    state.hard_limit_relaxed = false;
    state.relaxed_at = None;
    state.snapshots.clear();
    restored
}

/// Immediately relaxes a Hard working set cap back to Soft mode while keeping the app tracked.
fn relax_hard_limit_to_soft(state: &mut AppWatchState, now: Instant) {
    for (&pid, snap) in &state.snapshots {
        if snap.modified_ws_limit && verify_pid_identity(pid, snap.creation_time_100ns) {
            let _ = win32::clear_hard_working_set_limit(pid);
        }
    }
    state.hard_limit_relaxed = true;
    state.relaxed_at = Some(now);
}

/// Immediately lifts EcoQoS and restores original CPU priority when a background app
/// starts active work (such as a Discord voice call or Spotify playback).
fn lift_background_cpu_throttling(state: &mut AppWatchState) {
    for (&pid, snap) in &mut state.snapshots {
        if !verify_pid_identity(pid, snap.creation_time_100ns) {
            continue;
        }
        if snap.modified_efficiency {
            let _ = win32::set_efficiency_mode(pid, false);
            snap.modified_efficiency = false;
        }
        if let Some(orig_cpu_class) = snap.original_cpu_priority_class.take() {
            let _ = win32::set_priority_class(pid, orig_cpu_class);
        }
        if let Some(orig_io) = snap.original_io_priority.take() {
            let _ = win32::set_io_priority(pid, orig_io);
        }
    }
}

/// Computes `(cpu_percent_of_one_core, page_faults_per_sec)` between two consecutive samples.
fn compute_activity_rates(
    prev_cpu: u64,
    curr_cpu: u64,
    prev_faults: u64,
    curr_faults: u64,
    elapsed_secs: f64,
) -> (u32, u64) {
    // Guard against tiny/zero elapsed intervals or counter resets (e.g., child process exited).
    if elapsed_secs < 0.25 {
        return (0, 0);
    }

    let delta_cpu = curr_cpu.saturating_sub(prev_cpu) as f64;
    let cpu_percent = ((delta_cpu / (elapsed_secs * TICKS_PER_SEC)) * 100.0)
        .clamp(0.0, 1000.0)
        .round() as u32;

    let delta_faults = curr_faults.saturating_sub(prev_faults) as f64;
    let faults_per_sec = (delta_faults / elapsed_secs).round() as u64;

    (cpu_percent, faults_per_sec)
}

/// Distributes an application-level RAM budget proportionally across its child processes.
///
/// Uses a stricter floor (`16 MiB`) in Hard mode so no process suffers severe page-fault thrashing.
fn distribute_budget(processes: &[ProcessInfo], total_budget: u64, mode: LimitMode) -> Vec<u64> {
    let floor = match mode {
        LimitMode::Soft => MIN_SOFT_PROCESS_BUDGET_BYTES,
        LimitMode::Hard => MIN_HARD_PROCESS_BUDGET_BYTES,
    };

    if processes.is_empty() {
        return Vec::new();
    }

    if processes.len() == 1 {
        return vec![total_budget.max(floor)];
    }

    let total_ws: u64 = processes
        .iter()
        .map(|p| p.working_set_bytes.max(1024 * 1024))
        .sum();

    processes
        .iter()
        .map(|p| {
            let weight = p.working_set_bytes.max(1024 * 1024) as f64 / total_ws as f64;
            let share = (total_budget as f64 * weight).round() as u64;
            share.max(floor)
        })
        .collect()
}

/// Safely converts `u64` byte counts to `usize` without truncating/wrapping on 32-bit targets.
fn to_usize_clamped(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

/// Re-measures the combined working set of the given processes after a tweak operation.
fn measure_group_working_set(processes: &[ProcessInfo]) -> u64 {
    processes
        .iter()
        .map(|p| {
            win32::query_process_memory(p.pid)
                .map(|m| m.working_set_bytes)
                .unwrap_or(p.working_set_bytes)
        })
        .sum()
}

/// Updates success/error counters on a [`TweakReport`] from a single Win32 result.
fn record_outcome(report: &mut TweakReport, outcome: Result<()>) {
    match outcome {
        Ok(()) => report.succeeded += 1,
        Err(err) if err.is_access_denied() => report.access_denied += 1,
        Err(_) => report.other_errors += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_proc(pid: u32, ws_mb: u64) -> ProcessInfo {
        ProcessInfo {
            pid,
            parent_pid: 0,
            exe_name: "Discord.exe".to_string(),
            working_set_bytes: ws_mb * 1024 * 1024,
            private_bytes: ws_mb * 1024 * 1024,
            page_fault_count: 0,
            creation_time_100ns: 12345,
            cpu_time_100ns: 0,
        }
    }

    #[test]
    fn distributes_budget_proportionally_with_mode_floors() {
        let procs = vec![mock_proc(1, 300), mock_proc(2, 100), mock_proc(3, 5)];
        let budget = 200 * 1024 * 1024;

        let soft_shares = distribute_budget(&procs, budget, LimitMode::Soft);
        assert_eq!(soft_shares.len(), 3);
        assert!(soft_shares[0] > soft_shares[1]);
        assert!(soft_shares[1] > soft_shares[2]);
        assert!(soft_shares[2] >= MIN_SOFT_PROCESS_BUDGET_BYTES);

        let hard_shares = distribute_budget(&procs, budget, LimitMode::Hard);
        assert!(hard_shares[2] >= MIN_HARD_PROCESS_BUDGET_BYTES);
    }

    #[test]
    fn single_process_gets_full_budget() {
        let procs = vec![mock_proc(1, 500)];
        let budget = 120 * 1024 * 1024;
        assert_eq!(
            distribute_budget(&procs, budget, LimitMode::Soft),
            vec![budget]
        );
    }

    #[test]
    fn computes_cpu_and_page_fault_rates_safely() {
        // 500ms of CPU time over 5 seconds = 10% of one core; 5000 faults over 5s = 1000/s.
        let (cpu, faults) = compute_activity_rates(0, 5_000_000, 1000, 6000, 5.0);
        assert_eq!(cpu, 10);
        assert_eq!(faults, 1000);

        // Counter decrease (child process exited) saturates safely at 0 instead of underflowing.
        let (cpu_zero, faults_zero) = compute_activity_rates(9_000_000, 1_000_000, 8000, 2000, 5.0);
        assert_eq!(cpu_zero, 0);
        assert_eq!(faults_zero, 0);

        // Tiny elapsed interval returns (0, 0) to avoid division spikes.
        assert_eq!(compute_activity_rates(0, 10_000_000, 0, 50_000, 0.05), (0, 0));
    }

    #[test]
    fn computes_safe_hard_limits_for_light_and_heavy_apps() {
        let light = AppGroup {
            exe_name: "notepad.exe".to_string(),
            processes: vec![mock_proc(1, 16)],
            total_working_set_bytes: 16 * 1024 * 1024,
            total_private_bytes: 16 * 1024 * 1024,
            total_page_faults: 0,
            total_cpu_time_100ns: 0,
            is_foreground: false,
            has_visible_window: true,
            is_protected: false,
        };
        let light_rec = recommend_safe_limits(&light);
        assert!(!light_rec.is_heavy_multi_process);
        assert!(light_rec.safe_hard_min_bytes >= MIN_SINGLE_APP_HARD_BYTES);

        let discord = AppGroup {
            exe_name: "Discord.exe".to_string(),
            processes: vec![
                mock_proc(1, 200),
                mock_proc(2, 120),
                mock_proc(3, 80),
                mock_proc(4, 25),
                mock_proc(5, 15),
                mock_proc(6, 10),
            ],
            total_working_set_bytes: 450 * 1024 * 1024,
            total_private_bytes: 400 * 1024 * 1024,
            total_page_faults: 0,
            total_cpu_time_100ns: 0,
            is_foreground: false,
            has_visible_window: true,
            is_protected: false,
        };
        let discord_rec = recommend_safe_limits(&discord);
        assert!(discord_rec.is_heavy_multi_process);
        // 45% of 450 MiB = 202.5 MiB -> rounded up to 204 MiB
        assert_eq!(discord_rec.safe_hard_min_bytes, 204 * 1024 * 1024);
        assert!(discord_rec.recommended_soft_bytes <= discord_rec.safe_hard_min_bytes);
    }

    #[test]
    fn computes_system_cpu_percentage_correctly() {
        let prev = SystemCpuTimes {
            idle_100ns: 1_000,
            kernel_100ns: 2_000,
            user_100ns: 1_000,
        };
        // Delta: idle=750, kernel=900 (includes 750 idle + 150 active), user=100 -> total=1000, busy=250 -> 25%
        let curr = SystemCpuTimes {
            idle_100ns: 1_750,
            kernel_100ns: 2_900,
            user_100ns: 1_100,
        };
        let pct = curr.usage_percent_since(prev);
        assert!((pct - 25.0).abs() < 0.01);
    }

    #[test]
    fn rejects_protected_targets_in_watch_policy() {
        let policy = WatchPolicy {
            targets: vec!["dwm.exe".to_string()],
            per_app_rules: HashMap::new(),
            interval: std::time::Duration::from_secs(5),
            max_working_set_bytes: None,
            limit_mode: LimitMode::Soft,
            background_priority: MemoryPriority::Low,
            enable_efficiency_mode: false,
            trim_idle_delay: std::time::Duration::from_secs(15),
            trim_cooldown: std::time::Duration::from_secs(60),
            ram_threshold_percent: 0,
            include_foreground: false,
        };

        let err = SmartWatcher::new(policy).expect_err("dwm.exe must be rejected");
        assert!(matches!(err, ZtwkError::ProtectedProcess(_)));
    }
}
