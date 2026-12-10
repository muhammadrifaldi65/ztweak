//! Dedicated lightweight background worker thread for `ztwk-gui`.
//!
//! Decouples `SmartWatcher`, Auto Game Mode (fullscreen detection), and Game Boost
//! from the `eframe` UI paint loop so optimization continues running reliably even
//! when the GUI window is hidden in the Windows System Tray (0% GPU usage!).

use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use ztwk::engine::models::{TweakReport, WatchEvent, WatchPolicy};
use ztwk::engine::{MemoryEngine, SmartWatcher};
use ztwk::format::{format_bytes, format_delta};

const GAME_BOOST_COOLDOWN: Duration = Duration::from_secs(45);
const RAM_RELIEF_COOLDOWN: Duration = Duration::from_secs(120);
const RAM_RELIEF_CHECK_INTERVAL: Duration = Duration::from_secs(3);
const FULLSCREEN_CHECK_INTERVAL: Duration = Duration::from_secs(2);
const WAKE_GRACE_PERIOD: Duration = Duration::from_secs(45);
const LOOP_SLICE: Duration = Duration::from_millis(250);

/// Commands sent from the GUI or System Tray to the background worker.
#[derive(Debug)]
pub enum WorkerCommand {
    StartWatch(WatchPolicy),
    StopWatch,
    SetAutoGameMode(bool),
    SetAutoRamRelief { enabled: bool, threshold_percent: u32 },
    TriggerGameBoost,
    PowerResumed,
    Shutdown,
}

/// Asynchronous status updates streamed back from the worker to the GUI.
#[derive(Debug)]
pub enum WorkerUpdate {
    Log(String),
    SavedBytes(u64),
    WatchRunning(bool),
    FullscreenActive(bool),
    LeakDetected(String),
}

/// Handle to the background automation thread. Safely stops and restores all
/// tweaked processes when dropped.
pub struct BackgroundWorker {
    tx: mpsc::Sender<WorkerCommand>,
    rx: mpsc::Receiver<WorkerUpdate>,
    join_handle: Option<JoinHandle<()>>,
}

impl BackgroundWorker {
    /// Spawns the background worker thread and returns its command/update handle.
    pub fn spawn(
        initial_auto_game_mode: bool,
        initial_auto_ram_relief: bool,
        initial_ram_relief_threshold: u32,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();

        let handle = thread::Builder::new()
            .name("ztwk-worker".to_string())
            .spawn(move || {
                worker_loop(
                    cmd_rx,
                    upd_tx,
                    initial_auto_game_mode,
                    initial_auto_ram_relief,
                    initial_ram_relief_threshold,
                )
            })
            .ok();

        Self {
            tx: cmd_tx,
            rx: upd_rx,
            join_handle: handle,
        }
    }

    /// Returns a cloneable sender so other subsystems (like the System Tray) can trigger actions.
    pub fn sender(&self) -> mpsc::Sender<WorkerCommand> {
        self.tx.clone()
    }

    /// Sends a command to the background worker (non-blocking).
    pub fn send(&self, cmd: WorkerCommand) {
        let _ = self.tx.send(cmd);
    }

    /// Drains all pending updates from the worker without blocking.
    pub fn poll_updates(&self) -> Vec<WorkerUpdate> {
        let mut updates = Vec::new();
        while let Ok(upd) = self.rx.try_recv() {
            updates.push(upd);
        }
        updates
    }

    /// Explicitly stops the worker thread and waits for all process restorations to finish.
    pub fn shutdown(&mut self) {
        let _ = self.tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for BackgroundWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    cmd_rx: mpsc::Receiver<WorkerCommand>,
    upd_tx: mpsc::Sender<WorkerUpdate>,
    mut auto_game_mode: bool,
    mut auto_ram_relief: bool,
    mut ram_relief_threshold: u32,
) {
    let engine = MemoryEngine::new();
    let mut watcher: Option<SmartWatcher> = None;
    let mut last_watch_tick = Instant::now();
    let mut last_fs_check = Instant::now();
    let mut last_relief_check = Instant::now();
    let mut in_fullscreen = false;
    let mut last_game_boost: Option<Instant> = None;
    let mut last_ram_relief: Option<Instant> = None;
    let mut wake_pause_until: Option<Instant> = None;
    let mut last_wall_clock = SystemTime::now();

    loop {
        // Wait up to `LOOP_SLICE` for incoming commands so actions feel instant with ~0% CPU.
        match cmd_rx.recv_timeout(LOOP_SLICE) {
            Ok(cmd) => {
                if !handle_command(
                    cmd,
                    &engine,
                    &mut watcher,
                    &mut last_watch_tick,
                    &mut auto_game_mode,
                    &mut auto_ram_relief,
                    &mut ram_relief_threshold,
                    &mut last_game_boost,
                    &mut wake_pause_until,
                    &upd_tx,
                ) {
                    break;
                }
                // Drain any additional queued commands before ticking.
                while let Ok(extra) = cmd_rx.try_recv() {
                    if !handle_command(
                        extra,
                        &engine,
                        &mut watcher,
                        &mut last_watch_tick,
                        &mut auto_game_mode,
                        &mut auto_ram_relief,
                        &mut ram_relief_threshold,
                        &mut last_game_boost,
                        &mut wake_pause_until,
                        &upd_tx,
                    ) {
                        return;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();

        // Detect Sleep/Hibernate wake via wall-clock jump (> 30s in one 250ms tick).
        let curr_wall = SystemTime::now();
        if let Ok(wall_gap) = curr_wall.duration_since(last_wall_clock)
            && wall_gap.as_secs() >= 30
        {
            wake_pause_until = Some(now + WAKE_GRACE_PERIOD);
            let _ = upd_tx.send(WorkerUpdate::Log(format!(
                "[POWER] PC baru bangun dari Sleep — menjeda engine {} detik agar Windows pulih mulus.",
                WAKE_GRACE_PERIOD.as_secs()
            )));
        }
        last_wall_clock = curr_wall;

        // Pause background trimming temporarily during Sleep/Wake grace period.
        if let Some(until) = wake_pause_until {
            if now < until {
                continue;
            }
            wake_pause_until = None;
        }

        // 1. Tick SmartWatcher reliably (works even while GUI is hidden in System Tray!).
        if let Some(ref mut w) = watcher
            && now.duration_since(last_watch_tick) >= w.policy().interval
        {
            last_watch_tick = now;
            match w.tick(&engine, now) {
                Ok(events) => emit_watch_events(&events, &upd_tx),
                Err(err) => {
                    let _ = upd_tx.send(WorkerUpdate::Log(format!("[WATCH] Error: {err}")));
                }
            }
        }

        // 2. Check Auto Game Mode fullscreen detector.
        if now.duration_since(last_fs_check) >= FULLSCREEN_CHECK_INTERVAL {
            last_fs_check = now;
            if auto_game_mode {
                let fs_now = engine.fullscreen_foreground_pid().is_some();
                if fs_now != in_fullscreen {
                    in_fullscreen = fs_now;
                    let _ = upd_tx.send(WorkerUpdate::FullscreenActive(fs_now));

                    if fs_now {
                        let cooldown_ok = last_game_boost
                            .map(|t| now.duration_since(t) >= GAME_BOOST_COOLDOWN)
                            .unwrap_or(true);
                        if cooldown_ok {
                            let _ = upd_tx.send(WorkerUpdate::Log(
                                "[GAME MODE] Fullscreen terdeteksi — menjalankan Auto Boost..."
                                    .to_string(),
                            ));
                            run_boost(&engine, now, &mut last_game_boost, &upd_tx);
                        }
                    }
                }
            } else if in_fullscreen {
                in_fullscreen = false;
                let _ = upd_tx.send(WorkerUpdate::FullscreenActive(false));
            }
        }

        // 3. Auto RAM Pressure Relief (Anti-Freeze Guard): rescues low-RAM PCs automatically.
        if auto_ram_relief && now.duration_since(last_relief_check) >= RAM_RELIEF_CHECK_INTERVAL {
            last_relief_check = now;
            let cooldown_ok = last_ram_relief
                .map(|t| now.duration_since(t) >= RAM_RELIEF_COOLDOWN)
                .unwrap_or(true);

            if cooldown_ok
                && let Ok(mem) = engine.system_memory()
                && mem.load_percent >= ram_relief_threshold
            {
                last_ram_relief = Some(now);
                match engine.emergency_ram_relief() {
                    Ok((apps, ws_saved, standby_freed)) => {
                        let total = ws_saved.saturating_add(standby_freed);
                        if total > 0 {
                            let _ = upd_tx.send(WorkerUpdate::SavedBytes(total));
                        }
                        let cache_note = if standby_freed > 0 {
                            format!(" + {} cache Standby", format_bytes(standby_freed))
                        } else {
                            String::new()
                        };
                        let _ = upd_tx.send(WorkerUpdate::Log(format!(
                            "[ANTI-FREEZE] RAM {}% >= {}% -> meringankan {} app background ({} RAM{cache_note}).",
                            mem.load_percent,
                            ram_relief_threshold,
                            apps,
                            format_bytes(ws_saved),
                        )));
                    }
                    Err(err) => {
                        let _ = upd_tx.send(WorkerUpdate::Log(format!(
                            "[ANTI-FREEZE] Gagal: {err}"
                        )));
                    }
                }
            }
        }
    }

    // Guarantee clean restoration on shutdown.
    if let Some(mut w) = watcher.take() {
        let restored = w.restore_all();
        let _ = upd_tx.send(WorkerUpdate::Log(format!(
            "Smart Watch berhenti. {restored} proses dipulihkan ke pengaturan asli."
        )));
    }
}

/// Returns `false` when the worker loop should exit (`Shutdown`).
#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: WorkerCommand,
    engine: &MemoryEngine,
    watcher: &mut Option<SmartWatcher>,
    last_watch_tick: &mut Instant,
    auto_game_mode: &mut bool,
    auto_ram_relief: &mut bool,
    ram_relief_threshold: &mut u32,
    last_game_boost: &mut Option<Instant>,
    wake_pause_until: &mut Option<Instant>,
    upd_tx: &mpsc::Sender<WorkerUpdate>,
) -> bool {
    match cmd {
        WorkerCommand::StartWatch(policy) => {
            if let Some(mut existing) = watcher.take() {
                let _ = existing.restore_all();
            }
            let mode = policy.limit_mode;
            let targets = policy.targets.join(", ");

            match SmartWatcher::new(policy) {
                Ok(mut w) => {
                    let now = Instant::now();
                    let _ = upd_tx.send(WorkerUpdate::WatchRunning(true));
                    let _ = upd_tx.send(WorkerUpdate::Log(format!(
                        "Auto Hemat AKTIF ({mode}) untuk: {targets}"
                    )));

                    if let Ok(events) = w.tick(engine, now) {
                        emit_watch_events(&events, upd_tx);
                    }
                    *last_watch_tick = now;
                    *watcher = Some(w);
                }
                Err(err) => {
                    let _ = upd_tx.send(WorkerUpdate::WatchRunning(false));
                    let _ = upd_tx.send(WorkerUpdate::Log(format!(
                        "Gagal memulai Auto Hemat: {err}"
                    )));
                }
            }
            true
        }
        WorkerCommand::StopWatch => {
            if let Some(mut w) = watcher.take() {
                let restored = w.restore_all();
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "Auto Hemat dihentikan. {restored} proses dikembalikan ke pengaturan asli."
                )));
            }
            let _ = upd_tx.send(WorkerUpdate::WatchRunning(false));
            true
        }
        WorkerCommand::SetAutoGameMode(enabled) => {
            *auto_game_mode = enabled;
            true
        }
        WorkerCommand::SetAutoRamRelief {
            enabled,
            threshold_percent,
        } => {
            *auto_ram_relief = enabled;
            *ram_relief_threshold = threshold_percent.clamp(70, 95);
            true
        }
        WorkerCommand::TriggerGameBoost => {
            run_boost(engine, Instant::now(), last_game_boost, upd_tx);
            true
        }
        WorkerCommand::PowerResumed => {
            *wake_pause_until = Some(Instant::now() + WAKE_GRACE_PERIOD);
            let _ = upd_tx.send(WorkerUpdate::Log(format!(
                "[POWER] Windows bangun dari Sleep — menjeda engine {} detik.",
                WAKE_GRACE_PERIOD.as_secs()
            )));
            true
        }
        WorkerCommand::Shutdown => false,
    }
}

fn run_boost(
    engine: &MemoryEngine,
    now: Instant,
    last_game_boost: &mut Option<Instant>,
    upd_tx: &mpsc::Sender<WorkerUpdate>,
) {
    *last_game_boost = Some(now);
    match engine.game_boost() {
        Ok(reports) => {
            let total_saved: u64 = reports.iter().map(TweakReport::saved_bytes).sum();
            if total_saved > 0 {
                let _ = upd_tx.send(WorkerUpdate::SavedBytes(total_saved));
            }
            let _ = upd_tx.send(WorkerUpdate::Log(format!(
                "[BOOST] {} aplikasi background dioptimalkan, menghemat {} RAM.",
                reports.len(),
                format_bytes(total_saved),
            )));
        }
        Err(err) => {
            let _ = upd_tx.send(WorkerUpdate::Log(format!("[BOOST] Gagal: {err}")));
        }
    }
}

fn emit_watch_events(events: &[WatchEvent], upd_tx: &mpsc::Sender<WorkerUpdate>) {
    for event in events {
        match event {
            WatchEvent::AppliedBackgroundProfile {
                app_name,
                process_count,
                priority,
                efficiency_mode,
                max_bytes,
                limit_mode,
            } => {
                let lim = max_bytes
                    .map(|b| format!(", limit {} ({})", format_bytes(b), limit_mode))
                    .unwrap_or_default();
                let eco = if *efficiency_mode { ", EcoQoS" } else { "" };
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[AUTO] BG {app_name} ({process_count} procs) -> priority={priority}{eco}{lim}"
                )));
            }
            WatchEvent::Trimmed(report) => {
                let saved = report.saved_bytes();
                if saved > 0 {
                    let _ = upd_tx.send(WorkerUpdate::SavedBytes(saved));
                }
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[AUTO] TRIM {}: {} -> {} ({})",
                    report.app_name,
                    format_bytes(report.working_set_before),
                    format_bytes(report.working_set_after),
                    format_delta(report.working_set_before, report.working_set_after),
                )));
            }
            WatchEvent::RestoredForeground {
                app_name,
                process_count,
            } => {
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[AUTO] ACTIVE {app_name} ({process_count} procs) -> dipulihkan ke setting asli"
                )));
            }
            WatchEvent::SkippedProtected { app_name, reason } => {
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[GUARD] {app_name} dilewati: {reason}"
                )));
            }
            WatchEvent::RelaxedHardLimit { app_name, reason } => {
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[ANTI-LAG] {app_name}: Hard limit dilonggarkan ke Soft ({reason})"
                )));
            }
            WatchEvent::MemoryLeakDetected {
                app_name,
                growth_bytes,
                current_bytes,
            } => {
                let _ = upd_tx.send(WorkerUpdate::LeakDetected(app_name.clone()));
                let _ = upd_tx.send(WorkerUpdate::Log(format!(
                    "[LEAK] {app_name} naik +{} saat idle (sekarang {}) -> trim terarah.",
                    format_bytes(*growth_bytes),
                    format_bytes(*current_bytes),
                )));
            }
        }
    }
}
