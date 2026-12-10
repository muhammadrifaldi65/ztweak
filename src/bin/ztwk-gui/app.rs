//! Sharp, minimalist 3-tab GUI for `ztwk-gui`:
//! - **Monitor**: Real-time CPU/RAM telemetry, open-apps-first table (hides silent background
//!   helpers like closed Chrome by default!), and focused single-app inspector
//! - **Auto Hemat**: 1-click preset cards (`Hemat Aman`, `Hemat Maks`, `Mode Gaming`),
//!   target chips, and background worker that keeps running safely in System Tray
//! - **Pengaturan**: Anti-Freeze relief, Safe Temp Cleaner, Reversible Startup Manager, & Log
//! - **`?` Panduan**: Beginner-friendly guide explaining every feature + credit ("Frd")

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Ui};
use ztwk::config::UserConfig;
use ztwk::engine::models::{
    AppGroup, AppRule, LimitMode, MemoryPriority, PowerStatus, StartupEntry, SystemCpuTimes,
    SystemHealthSummary, SystemMemoryStatus, TempCleanReport, TweakReport, WatchPolicy,
};
use ztwk::engine::{MemoryEngine, maintenance, recommend_safe_limits, win32};
use ztwk::format::{format_bytes, format_delta, normalize_app_name};

use crate::tray::{TrayCommand, TrayController};
use crate::widgets::{self, Palette};
use crate::worker::{BackgroundWorker, WorkerCommand, WorkerUpdate};

const MIB: u64 = 1024 * 1024;
const REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const HISTORY_LEN: usize = 60;
const MAX_LOG_ENTRIES: usize = 120;
const TICKS_PER_SEC: f64 = 10_000_000.0;
const AUTOSTART_REG_KEY: &str = "ZtwkRamTweaker";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Monitor,
    AutoHemat,
    Pengaturan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Ram,
    Cpu,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchPreset {
    Safe,
    AdaptiveHard,
    Gaming,
    Custom,
}

struct AppRow {
    group: AppGroup,
    cpu_percent: f32,
}

/// Top-level `eframe` application state.
pub struct ZtwkGuiApp {
    engine: MemoryEngine,
    is_admin: bool,
    logical_cores: usize,

    // Background worker (keeps Smart Watch, Auto Game Mode & Anti-Freeze alive in System Tray)
    worker: BackgroundWorker,
    watch_running: bool,
    in_fullscreen_game: bool,

    // Native Windows System Tray
    tray: Option<TrayController>,
    main_hwnd_registered: bool,
    allow_exit: Arc<AtomicBool>,
    autostart_enabled: bool,

    // Navigation, filters & help modal
    active_tab: ActiveTab,
    show_help_modal: bool,
    search_query: String,
    /// When `false` (default), hides silent background apps that have no open window
    /// (e.g., Chrome left running silently in background or `backgroundTaskHost.exe`).
    show_background_apps: bool,
    show_system_apps: bool,
    sort_by: SortColumn,
    selected_app: Option<String>,

    // Real-time system telemetry
    last_refresh: Instant,
    prev_sys_cpu: Option<SystemCpuTimes>,
    sys_cpu_percent: f32,
    sys_mem: Option<SystemMemoryStatus>,
    power_status: PowerStatus,
    system_health: SystemHealthSummary,
    leaked_apps: HashSet<String>,
    cpu_history: VecDeque<f32>,
    ram_history: VecDeque<f32>,
    total_process_count: usize,
    total_apps_ws_bytes: u64,

    // Safe maintenance tools state
    temp_scan: Option<TempCleanReport>,
    startup_entries: Vec<StartupEntry>,

    // Grouped running apps + per-app CPU tracking
    prev_app_cpu: HashMap<String, u64>,
    rows: Vec<AppRow>,

    // Selected-app direct tweak controls
    limit_max_mb: u64,
    limit_mode: LimitMode,
    limit_priority: MemoryPriority,

    // Persistent user profile
    config: UserConfig,

    // Session metrics & activity log
    session_saved_bytes: u64,
    logs: VecDeque<String>,
    started_at: Instant,
}

impl ZtwkGuiApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        widgets::apply_theme(&cc.egui_ctx);

        let engine = MemoryEngine::new();
        let is_admin = engine.is_admin();
        let logical_cores = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1);
        let config = UserConfig::load_default();
        let autostart_enabled = win32::is_autostart_enabled(AUTOSTART_REG_KEY);

        let worker = BackgroundWorker::spawn(
            config.auto_game_mode,
            config.auto_ram_relief,
            config.auto_ram_relief_threshold,
        );
        let allow_exit = Arc::new(AtomicBool::new(false));
        let tray = Some(TrayController::start(
            cc.egui_ctx.clone(),
            worker.sender(),
            Arc::clone(&allow_exit),
        ));
        let startup_entries = maintenance::list_startup_entries();
        let power_status = engine.power_status();
        let system_health = engine.system_health();

        let now = Instant::now();
        let mut app = Self {
            engine,
            is_admin,
            logical_cores,
            worker,
            watch_running: false,
            in_fullscreen_game: false,
            tray,
            main_hwnd_registered: false,
            allow_exit,
            autostart_enabled,
            active_tab: ActiveTab::Monitor,
            show_help_modal: false,
            search_query: String::new(),
            show_background_apps: false,
            show_system_apps: false,
            sort_by: SortColumn::Ram,
            selected_app: None,
            last_refresh: now.checked_sub(REFRESH_INTERVAL).unwrap_or(now),
            prev_sys_cpu: None,
            sys_cpu_percent: 0.0,
            sys_mem: None,
            power_status,
            system_health,
            leaked_apps: HashSet::new(),
            cpu_history: VecDeque::with_capacity(HISTORY_LEN),
            ram_history: VecDeque::with_capacity(HISTORY_LEN),
            total_process_count: 0,
            total_apps_ws_bytes: 0,
            temp_scan: None,
            startup_entries,
            prev_app_cpu: HashMap::new(),
            rows: Vec::new(),
            limit_max_mb: 180,
            limit_mode: LimitMode::Soft,
            limit_priority: MemoryPriority::Low,
            config,
            session_saved_bytes: 0,
            logs: VecDeque::with_capacity(MAX_LOG_ENTRIES),
            started_at: now,
        };

        app.push_log(if is_admin {
            "ztwk siap (Mode Administrator). Klik tombol `?` di kanan atas untuk panduan pemakaian."
        } else {
            "ztwk siap. Menampilkan hanya aplikasi yang sedang kamu buka. Klik `?` untuk panduan."
        });

        app.refresh_metrics(now);

        // Prefer selecting the heaviest currently open desktop app so the inspector is immediately useful.
        if let Some(first) = app
            .rows
            .iter()
            .find(|r| !r.group.is_protected && r.group.has_visible_window)
            .or_else(|| app.rows.iter().find(|r| !r.group.is_protected))
        {
            let exe = first.group.exe_name.clone();
            app.select_app(&exe);
        }

        if app.config.auto_start_watch && !app.config.watch_targets.is_empty() {
            app.start_watch();
        }

        app
    }

    fn select_app(&mut self, exe_name: &str) {
        self.selected_app = Some(exe_name.to_string());
        let norm = normalize_app_name(exe_name);
        if let Some(rule) = self.config.app_rules.get(&norm) {
            self.limit_mode = rule.mode;
            self.limit_max_mb = rule.max_mb;
            return;
        }
        if let Some(row) = self.rows.iter().find(|r| r.group.exe_name == exe_name) {
            let rec = recommend_safe_limits(&row.group);
            self.limit_max_mb = match self.limit_mode {
                LimitMode::Hard => rec.safe_hard_min_bytes / MIB,
                LimitMode::Soft => rec.recommended_soft_bytes / MIB,
            };
        }
    }

    fn save_config(&mut self) {
        if let Err(err) = self.config.save_default() {
            self.push_log(format!("Gagal menyimpan profil: {err}"));
        }
    }

    fn current_preset(&self) -> WatchPreset {
        if self.config.watch_use_limit
            && self.config.watch_limit_mode == LimitMode::Soft
            && self.config.watch_max_mb == 180
            && self.config.watch_idle_secs == 15
            && !self.config.auto_game_mode
        {
            WatchPreset::Safe
        } else if self.config.watch_use_limit
            && self.config.watch_limit_mode == LimitMode::Hard
            && self.config.watch_max_mb == 180
            && self.config.watch_idle_secs == 10
            && !self.config.auto_game_mode
        {
            WatchPreset::AdaptiveHard
        } else if self.config.watch_use_limit
            && self.config.watch_limit_mode == LimitMode::Hard
            && self.config.watch_max_mb == 160
            && self.config.watch_idle_secs == 5
            && self.config.auto_game_mode
        {
            WatchPreset::Gaming
        } else {
            WatchPreset::Custom
        }
    }

    fn apply_preset(&mut self, preset: WatchPreset) {
        match preset {
            WatchPreset::Safe => {
                self.config.watch_use_limit = true;
                self.config.watch_limit_mode = LimitMode::Soft;
                self.config.watch_max_mb = 180;
                self.config.watch_idle_secs = 15;
                self.config.watch_ram_threshold = 0;
                self.config.watch_efficiency = true;
                self.config.auto_game_mode = false;
                self.push_log("Preset `Hemat Aman` dipilih (Soft Limit + EcoQoS).");
            }
            WatchPreset::AdaptiveHard => {
                self.config.watch_use_limit = true;
                self.config.watch_limit_mode = LimitMode::Hard;
                self.config.watch_max_mb = 180;
                self.config.watch_idle_secs = 10;
                self.config.watch_ram_threshold = 0;
                self.config.watch_efficiency = true;
                self.config.auto_game_mode = false;
                self.push_log(
                    "Preset `Hemat Maks (Adaptive Hard)` dipilih — kunci RAM di background dengan batas aman anti-lag.",
                );
            }
            WatchPreset::Gaming => {
                self.config.watch_use_limit = true;
                self.config.watch_limit_mode = LimitMode::Hard;
                self.config.watch_max_mb = 160;
                self.config.watch_idle_secs = 5;
                self.config.watch_ram_threshold = 0;
                self.config.watch_efficiency = true;
                self.config.auto_game_mode = true;
                self.push_log("Preset `Mode Gaming` dipilih (Adaptive Hard + Auto Game Boost).");
            }
            WatchPreset::Custom => {}
        }

        self.worker
            .send(WorkerCommand::SetAutoGameMode(self.config.auto_game_mode));
        self.save_config();
    }

    fn start_watch(&mut self) {
        if self.config.watch_targets.is_empty() {
            self.push_log("Pilih minimal 1 aplikasi target sebelum mengaktifkan Auto Hemat.");
            return;
        }

        let policy = WatchPolicy {
            targets: self.config.watch_targets.iter().cloned().collect(),
            per_app_rules: self
                .config
                .app_rules
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect(),
            interval: Duration::from_secs(5),
            max_working_set_bytes: self
                .config
                .watch_use_limit
                .then(|| self.config.watch_max_mb.saturating_mul(MIB)),
            limit_mode: self.config.watch_limit_mode,
            background_priority: MemoryPriority::Low,
            enable_efficiency_mode: self.config.watch_efficiency,
            trim_idle_delay: Duration::from_secs(self.config.watch_idle_secs),
            trim_cooldown: Duration::from_secs(60),
            ram_threshold_percent: self.config.watch_ram_threshold,
            include_foreground: false,
        };

        self.watch_running = true;
        self.worker.send(WorkerCommand::StartWatch(policy));
    }

    fn stop_watch(&mut self) {
        self.watch_running = false;
        self.worker.send(WorkerCommand::StopWatch);
    }

    fn refresh_metrics(&mut self, now: Instant) {
        let elapsed_secs = now.duration_since(self.last_refresh).as_secs_f64();
        self.last_refresh = now;

        if let Ok(curr_cpu) = self.engine.system_cpu_times() {
            if let Some(prev) = self.prev_sys_cpu {
                self.sys_cpu_percent = curr_cpu.usage_percent_since(prev);
            }
            self.prev_sys_cpu = Some(curr_cpu);
            push_history(&mut self.cpu_history, self.sys_cpu_percent);
        }

        if let Ok(mem) = self.engine.system_memory() {
            push_history(&mut self.ram_history, mem.load_percent as f32);
            self.sys_mem = Some(mem);
        }

        self.power_status = self.engine.power_status();

        if let Ok(all_groups) = self.engine.list_app_groups(None, true) {
            self.total_process_count = all_groups.iter().map(AppGroup::process_count).sum();
            self.total_apps_ws_bytes = all_groups
                .iter()
                .map(|g| g.total_working_set_bytes)
                .sum();

            let mut next_cpu_map = HashMap::with_capacity(all_groups.len());
            let mut next_rows = Vec::with_capacity(all_groups.len());

            for group in all_groups {
                let key = normalize_app_name(&group.exe_name);
                let cpu_percent = if elapsed_secs >= 0.25 {
                    let prev_ticks = self
                        .prev_app_cpu
                        .get(&key)
                        .copied()
                        .unwrap_or(group.total_cpu_time_100ns);
                    let delta = group.total_cpu_time_100ns.saturating_sub(prev_ticks) as f64;
                    let total_capacity = elapsed_secs * TICKS_PER_SEC * (self.logical_cores as f64);
                    ((delta / total_capacity) * 100.0).clamp(0.0, 100.0) as f32
                } else {
                    0.0
                };

                next_cpu_map.insert(key, group.total_cpu_time_100ns);
                next_rows.push(AppRow { group, cpu_percent });
            }

            self.prev_app_cpu = next_cpu_map;
            self.rows = next_rows;
            self.sort_rows();
        }
    }

    fn sort_rows(&mut self) {
        match self.sort_by {
            SortColumn::Ram => self.rows.sort_by(|a, b| {
                b.group
                    .total_working_set_bytes
                    .cmp(&a.group.total_working_set_bytes)
                    .then_with(|| a.group.exe_name.cmp(&b.group.exe_name))
            }),
            SortColumn::Cpu => self.rows.sort_by(|a, b| {
                b.cpu_percent.total_cmp(&a.cpu_percent).then_with(|| {
                    b.group
                        .total_working_set_bytes
                        .cmp(&a.group.total_working_set_bytes)
                })
            }),
            SortColumn::Name => self.rows.sort_by(|a, b| {
                a.group
                    .exe_name
                    .to_ascii_lowercase()
                    .cmp(&b.group.exe_name.to_ascii_lowercase())
            }),
        }
    }

    fn poll_background_events(&mut self, ctx: &egui::Context) {
        for update in self.worker.poll_updates() {
            match update {
                WorkerUpdate::Log(msg) => self.push_log(msg),
                WorkerUpdate::SavedBytes(bytes) => {
                    self.session_saved_bytes = self.session_saved_bytes.saturating_add(bytes);
                }
                WorkerUpdate::WatchRunning(running) => self.watch_running = running,
                WorkerUpdate::FullscreenActive(fs) => self.in_fullscreen_game = fs,
                WorkerUpdate::LeakDetected(app_name) => {
                    self.leaked_apps.insert(normalize_app_name(&app_name));
                }
            }
        }

        if let Some(ref tray) = self.tray {
            for cmd in tray.poll_commands() {
                match cmd {
                    TrayCommand::ShowWindow => self.refresh_metrics(Instant::now()),
                    TrayCommand::GameBoost => self.refresh_metrics(Instant::now()),
                    TrayCommand::Quit => {
                        self.allow_exit.store(true, Ordering::SeqCst);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }

    fn trim_app(&mut self, exe_name: &str) {
        self.leaked_apps.remove(&normalize_app_name(exe_name));
        match self.engine.trim_target(exe_name) {
            Ok(reports) => self.record_reports("TRIM", &reports),
            Err(err) => self.push_log(format!("Trim `{exe_name}` gagal: {err}")),
        }
    }

    fn apply_limit_selected(&mut self, exe_name: &str) {
        match self.engine.apply_limit_target(
            exe_name,
            self.limit_max_mb.saturating_mul(MIB),
            self.limit_mode,
            Some(self.limit_priority),
        ) {
            Ok(reports) => self.record_reports("LIMIT", &reports),
            Err(err) => self.push_log(format!("Limit `{exe_name}` gagal: {err}")),
        }
    }

    fn reset_app(&mut self, exe_name: &str) {
        match self.engine.reset_target(exe_name) {
            Ok(reports) => self.record_reports("RESET", &reports),
            Err(err) => self.push_log(format!("Reset `{exe_name}` gagal: {err}")),
        }
    }

    fn run_standby_cleaner(&mut self) {
        match self.engine.purge_standby_memory() {
            Ok((before, after)) => {
                let gained = after.saturating_sub(before);
                self.session_saved_bytes = self.session_saved_bytes.saturating_add(gained);
                self.push_log(format!(
                    "[CACHE RAM] Standby List dibersihkan: tersedia {} -> {} (+{})",
                    format_bytes(before),
                    format_bytes(after),
                    format_bytes(gained),
                ));
            }
            Err(err) if err.is_access_denied() => {
                self.push_log(
                    "[CACHE RAM] Butuh Administrator — klik tombol `STANDAR • ADMIN` di header.",
                );
            }
            Err(err) => self.push_log(format!("[CACHE RAM] Gagal: {err}")),
        }
    }

    fn restart_as_admin(&mut self, ctx: &egui::Context) {
        match win32::relaunch_as_admin() {
            Ok(()) => {
                self.allow_exit.store(true, Ordering::SeqCst);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.push_log(format!("Gagal restart sebagai Admin: {err}")),
        }
    }

    fn hide_to_tray(&self, ctx: &egui::Context) {
        if let Some(ref tray) = self.tray {
            tray.hide_main_window(ctx);
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    fn toggle_autostart(&mut self, enabled: bool) {
        let exe_cmd = std::env::current_exe()
            .map(|p| format!("\"{}\"", p.to_string_lossy()))
            .unwrap_or_default();

        if exe_cmd.is_empty() {
            self.push_log("Gagal menemukan path ztwk-gui.exe untuk Auto-Start.");
            return;
        }

        match win32::set_autostart(AUTOSTART_REG_KEY, &exe_cmd, enabled) {
            Ok(()) => {
                self.autostart_enabled = enabled;
                self.push_log(if enabled {
                    "Auto-Start Windows AKTIF."
                } else {
                    "Auto-Start Windows dinonaktifkan."
                });
            }
            Err(err) => self.push_log(format!("Gagal mengubah Auto-Start: {err}")),
        }
    }

    fn scan_temp_files(&mut self) {
        let report = maintenance::scan_old_temp_files();
        self.push_log(format!(
            "[TEMP] Ditemukan {} file lama (>24 jam) berukuran {} yang aman dibersihkan.",
            report.eligible_files,
            format_bytes(report.total_bytes),
        ));
        self.temp_scan = Some(report);
    }

    fn clean_temp_files(&mut self) {
        let report = maintenance::clean_old_temp_files();
        self.push_log(format!(
            "[TEMP] Berhasil membersihkan {} file ({} ruang disk bebas, {} file aktif dilewati).",
            report.deleted_files,
            format_bytes(report.freed_bytes),
            report.skipped_in_use,
        ));
        self.temp_scan = Some(maintenance::scan_old_temp_files());
        self.system_health = self.engine.system_health();
    }

    fn toggle_startup_entry(&mut self, index: usize, enabled: bool) {
        let Some(entry) = self.startup_entries.get(index).cloned() else {
            return;
        };

        match maintenance::set_startup_entry_enabled(&entry, enabled) {
            Ok(()) => {
                self.push_log(format!(
                    "[STARTUP] `{}` {}.",
                    entry.name,
                    if enabled {
                        "diaktifkan kembali"
                    } else {
                        "dinonaktifkan (backup aman, bisa dinyalakan lagi kapan saja)"
                    }
                ));
                self.startup_entries = maintenance::list_startup_entries();
            }
            Err(err) => self.push_log(format!("[STARTUP] Gagal mengubah `{}`: {err}", entry.name)),
        }
    }

    fn record_reports(&mut self, tag: &str, reports: &[TweakReport]) {
        for r in reports {
            self.session_saved_bytes = self.session_saved_bytes.saturating_add(r.saved_bytes());
            let mut msg = format!(
                "[{tag}] {} ({}/{} procs): {} -> {} ({})",
                r.app_name,
                r.succeeded,
                r.total_processes,
                format_bytes(r.working_set_before),
                format_bytes(r.working_set_after),
                format_delta(r.working_set_before, r.working_set_after),
            );
            if r.access_denied > 0 {
                msg.push_str(" [Access Denied — jalankan sbg Admin]");
            }
            self.push_log(msg);
        }
    }

    fn push_log(&mut self, message: impl Into<String>) {
        let secs = self.started_at.elapsed().as_secs();
        let entry = format!("[+{secs:>4}s] {}", message.into());
        if self.logs.len() >= MAX_LOG_ENTRIES {
            self.logs.pop_front();
        }
        self.logs.push_back(entry);
    }

    // =========================================================================
    // Header, Footer & `?` Help Modal
    // =========================================================================

    fn render_header(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        ui.horizontal(|ui| {
            // Left: Crisp custom "Z" emblem + ZTWK + Admin pill
            egui::Frame::new()
                .fill(Color32::from_rgb(15, 22, 34))
                .stroke(Stroke::new(1.0_f32, Palette::ACCENT_LINE))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::symmetric(5, 1))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Z")
                            .monospace()
                            .strong()
                            .size(13.0)
                            .color(Palette::ACCENT),
                    );
                });
            ui.label(RichText::new("ZTWK").strong().size(15.5));

            if self.is_admin {
                widgets::badge_outline(ui, "ADMIN", Palette::SUCCESS);
            } else {
                let resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new("STANDAR • ADMIN")
                                .size(10.5)
                                .strong()
                                .color(Palette::WARNING),
                        )
                        .fill(Color32::from_rgba_unmultiplied(232, 178, 56, 18))
                        .stroke(Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(232, 178, 56, 140),
                        )),
                    )
                    .on_hover_text("Klik untuk menjalankan ulang dengan hak Administrator");
                if resp.clicked() {
                    self.restart_as_admin(ctx);
                }
            }

            if self.in_fullscreen_game {
                widgets::badge_outline(ui, "GAME MODE", Palette::ACCENT);
            }

            if self.power_status.battery_saver {
                widgets::badge_outline(ui, "BATTERY SAVER", Palette::WARNING);
            } else if self.power_status.on_battery
                && let Some(pct) = self.power_status.battery_percent
            {
                widgets::badge_outline(ui, &format!("BAT {pct}%"), Palette::NEUTRAL);
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(4.0);

            // Center: 3 sharp technical tabs
            if widgets::nav_tab(ui, "Monitor", self.active_tab == ActiveTab::Monitor, None) {
                self.active_tab = ActiveTab::Monitor;
            }
            let watch_dot = self.watch_running.then_some(Palette::SUCCESS);
            if widgets::nav_tab(
                ui,
                "Auto Hemat",
                self.active_tab == ActiveTab::AutoHemat,
                watch_dot,
            ) {
                self.active_tab = ActiveTab::AutoHemat;
            }
            if widgets::nav_tab(
                ui,
                "Pengaturan",
                self.active_tab == ActiveTab::Pengaturan,
                None,
            ) {
                self.active_tab = ActiveTab::Pengaturan;
            }

            // Right: Tray, Boost RAM, and `?` Help button
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_sized([28.0, 26.0], egui::Button::new(RichText::new("?").strong().size(13.0)))
                    .on_hover_text("Panduan pemakaian & kredit")
                    .clicked()
                {
                    self.show_help_modal = !self.show_help_modal;
                }

                if ui
                    .add_sized([54.0, 26.0], egui::Button::new("Tray"))
                    .on_hover_text("Sembunyikan ke System Tray (Auto Hemat tetap berjalan)")
                    .clicked()
                {
                    self.hide_to_tray(ctx);
                }

                let boost_btn = egui::Button::new(
                    RichText::new("Boost RAM").strong().color(Color32::BLACK),
                )
                .fill(Palette::ACCENT)
                .min_size(egui::vec2(96.0, 26.0));
                if ui
                    .add(boost_btn)
                    .on_hover_text("1-klik: Trim semua aplikasi background sekarang")
                    .clicked()
                {
                    self.worker.send(WorkerCommand::TriggerGameBoost);
                }
            });
        });
    }

    fn render_footer(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let latest = self
                .logs
                .back()
                .map(String::as_str)
                .unwrap_or("Siap digunakan.");
            ui.label(RichText::new(latest).monospace().size(11.0).color(Palette::MUTED));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(m) = self.sys_mem {
                    ui.label(
                        RichText::new(format!(
                            "Commit {} / {}",
                            format_bytes(m.commit_used_bytes),
                            format_bytes(m.commit_total_bytes),
                        ))
                        .monospace()
                        .size(11.0)
                        .color(Palette::MUTED),
                    );
                }
            });
        });
    }

    fn render_help_modal(&mut self, ctx: &egui::Context) {
        if !self.show_help_modal {
            return;
        }

        let mut open = self.show_help_modal;
        egui::Window::new("Panduan Pemakaian & Tentang ZTWK")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .fixed_size(egui::vec2(560.0, 460.0))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("help_modal_scroll")
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Apa itu ZTWK?")
                                .strong()
                                .size(14.0)
                                .color(Palette::ACCENT),
                        );
                        ui.label(
                            RichText::new(
                                "ZTWK adalah aplikasi ringan berbahasa Rust untuk menghemat pemakaian RAM di Windows tanpa mengganggu performa saat aplikasi sedang dipakai, dan aman untuk hardware (CPU, RAM, & SSD).",
                            )
                            .size(12.0)
                            .color(Palette::TEXT_PRIMARY),
                        );

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(6.0);

                        ui.label(
                            RichText::new("Pengertian Fitur & Tombol")
                                .strong()
                                .size(13.5)
                                .color(Palette::ACCENT),
                        );
                        ui.add_space(4.0);

                        help_item(
                            ui,
                            "Daftar Aplikasi (Monitor)",
                            "Secara default hanya menampilkan aplikasi yang sedang kamu buka di layar/taskbar. Aplikasi tersembunyi (seperti Chrome background) tidak ditampilkan agar tidak membingungkan — centang `Proses BG` jika ingin melihat semuanya.",
                        );
                        help_item(
                            ui,
                            "Trim RAM",
                            "Meminta Windows memindahkan data memori yang sedang tidak dipakai dari RAM fisik ke Standby List. Data TIDAK dihapus (aplikasi tidak crash/logout) dan RAM langsung lebih lega.",
                        );
                        help_item(
                            ui,
                            "Soft Mode (Aman)",
                            "Menyarankan Windows memangkas aplikasi saat RAM mulai penuh, namun tetap membebaskan aplikasi memakai RAM penuh saat lega. Paling aman dan 0 lag.",
                        );
                        help_item(
                            ui,
                            "Adaptive Hard Mode (Anti-Lag)",
                            "Mengunci RAM aplikasi saat idle di background menggunakan batas aman otomatis. Saat kamu klik balik ke aplikasinya, kunci langsung dilepas total; jika terjadi lonjakan paging/voice call, otomatis melonggar ke Soft Mode.",
                        );
                        help_item(
                            ui,
                            "Auto Hemat & Tray",
                            "Otomatis menjaga aplikasi target di kolom [W] bahkan saat jendela disembunyikan ke System Tray (pojok kanan bawah). Saat ditutup, semua pengaturan aplikasi dikembalikan persis seperti semula.",
                        );
                        help_item(
                            ui,
                            "Boost RAM & Anti-Freeze",
                            "`Boost RAM` langsung meringankan semua aplikasi background dalam 1 klik. `Anti-Freeze` bekerja otomatis ketika RAM sistem >= 85% agar komputer tidak sempat macet.",
                        );
                        help_item(
                            ui,
                            "Perawatan Aman & Startup",
                            "Membersihkan Standby Cache (butuh Admin), menghapus file `%TEMP%` lama (>24 jam, melewati file aktif), dan mematikan aplikasi Startup Windows secara aman (100% bisa dinyalakan kembali kapan saja).",
                        );

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(6.0);

                        ui.label(
                            RichText::new("Keamanan Windows & Hardware")
                                .strong()
                                .size(13.0)
                                .color(Palette::SUCCESS),
                        );
                        ui.label(
                            RichText::new(
                                "• Menggunakan Win32 API resmi — tanpa modifikasi sistem berbahaya.\n\
                                 • Proses inti Windows (dwm, audiodg, svchost, explorer, dll.) otomatis dilindungi.\n\
                                 • Background CPU & Disk I/O Priority diturunkan lembut saat idle dan dipulihkan persis aslinya.\n\
                                 • Memory-Leak Detector mendeteksi aplikasi idle yang RAM-nya terus merangkak naik.\n\
                                 • Anti-Thrash, SSD Bounce-Back Guard, Sleep/Wake Grace Period (45 dtk), & Battery Saver Guard menjaga SSD & baterai tetap awet.",
                            )
                            .size(11.5)
                            .color(Palette::MUTED),
                        );

                        ui.add_space(12.0);
                        egui::Frame::new()
                            .fill(Palette::GRAPH_BG)
                            .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                            .corner_radius(CornerRadius::same(3))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("Credit")
                                            .size(12.0)
                                            .color(Palette::MUTED),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new("Frd")
                                                    .strong()
                                                    .size(13.5)
                                                    .color(Palette::ACCENT),
                                            );
                                        },
                                    );
                                });
                            });
                    });
            });

        self.show_help_modal = open;
    }

    // =========================================================================
    // Tab 1: Monitor (Matches Mockup #1)
    // =========================================================================

    fn render_tab_monitor(&mut self, ui: &mut Ui) {
        // 1. Top 3 crisp equal telemetry cards
        ui.columns(3, |cols| {
            // Card 1: CPU + grid sparkline
            widgets::card_frame().show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CPU").size(12.0).strong());
                    ui.label(
                        RichText::new(format!(
                            "{} cores • {} proses",
                            self.logical_cores, self.total_process_count
                        ))
                        .monospace()
                        .size(11.0)
                        .color(Palette::MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:.1}%", self.sys_cpu_percent))
                                .monospace()
                                .strong()
                                .size(19.0)
                                .color(Palette::ACCENT),
                        );
                    });
                });
                ui.add_space(6.0);
                widgets::sparkline(ui, &self.cpu_history, Palette::ACCENT_LINE, 44.0);
            });

            // Card 2: RAM Fisik + crisp meter bar + Working Set / Standby-Available split
            widgets::card_frame().show(&mut cols[1], |ui| {
                let (load, sub, avail_text) = match self.sys_mem {
                    Some(m) => (
                        m.load_percent as f32,
                        format!(
                            "{} / {} • {} bebas",
                            format_bytes(m.used_bytes),
                            format_bytes(m.total_bytes),
                            format_bytes(m.available_bytes),
                        ),
                        format_bytes(m.available_bytes),
                    ),
                    None => (0.0, "Membaca...".to_string(), "-".to_string()),
                };
                let color = widgets::load_color(load);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("RAM FISIK").size(12.0).strong());
                    ui.label(RichText::new(sub).monospace().size(10.5).color(Palette::MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{load:.0}%"))
                                .monospace()
                                .strong()
                                .size(19.0)
                                .color(color),
                        );
                    });
                });
                ui.add_space(8.0);
                widgets::meter_bar(ui, load / 100.0, color, 14.0);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Working Set: {}",
                            format_bytes(self.total_apps_ws_bytes)
                        ))
                        .monospace()
                        .size(10.5)
                        .color(Palette::MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Tersedia: {avail_text}"))
                                .monospace()
                                .size(10.5)
                                .color(Palette::MUTED),
                        );
                    });
                });
            });

            // Card 3: Auto Hemat summary + quick controls
            widgets::card_frame().show(&mut cols[2], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("AUTO HEMAT").size(12.0).strong());
                    ui.label(
                        RichText::new(format!(
                            "{} dihemat • {} target",
                            format_bytes(self.session_saved_bytes),
                            self.config.watch_targets.len(),
                        ))
                        .monospace()
                        .size(10.5)
                        .color(Palette::MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.watch_running {
                            widgets::badge_solid(ui, "AKTIF", Palette::SUCCESS, Color32::BLACK);
                        } else {
                            widgets::badge_outline(ui, "OFF", Palette::NEUTRAL);
                        }
                    });
                });
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if self.watch_running {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Hentikan").strong().color(Color32::WHITE),
                                )
                                .fill(Palette::DANGER)
                                .min_size(egui::vec2(86.0, 26.0)),
                            )
                            .clicked()
                        {
                            self.stop_watch();
                        }
                    } else if ui
                        .add_enabled(
                            !self.config.watch_targets.is_empty(),
                            egui::Button::new(
                                RichText::new("Aktifkan").strong().color(Color32::BLACK),
                            )
                            .fill(Palette::SUCCESS)
                            .min_size(egui::vec2(86.0, 26.0)),
                        )
                        .clicked()
                    {
                        self.start_watch();
                    }

                    if ui
                        .add_sized([102.0, 26.0], egui::Button::new("Atur Mode ->"))
                        .clicked()
                    {
                        self.active_tab = ActiveTab::AutoHemat;
                    }
                });
            });
        });

        ui.add_space(10.0);

        // 2. Main 2-column area: Process Table (Left) + Inspector (Right)
        let total_w = ui.available_width();
        let inspector_w = 305.0_f32.min(total_w * 0.34);
        let table_w = (total_w - inspector_w - 10.0).max(400.0);

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(table_w, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| self.render_app_table(ui),
            );

            ui.add_space(2.0);

            ui.allocate_ui_with_layout(
                egui::vec2(inspector_w, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| self.render_selected_inspector(ui),
            );
        });
    }

    fn render_app_table(&mut self, ui: &mut Ui) {
        let query = normalize_app_name(&self.search_query);
        let mut pending_trim: Option<String> = None;
        let mut pending_select: Option<String> = None;
        let mut config_changed = false;

        let visible: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                if !self.show_system_apps && row.group.is_protected {
                    return false;
                }
                // By default show ONLY apps the user actually has open (`has_visible_window`),
                // unless searching explicitly or `Proses BG` / `Sistem` is checked!
                if !self.show_background_apps
                    && !self.show_system_apps
                    && query.is_empty()
                    && !row.group.has_visible_window
                {
                    return false;
                }
                query.is_empty() || normalize_app_name(&row.group.exe_name).contains(&query)
            })
            .map(|(i, _)| i)
            .collect();

        widgets::card_frame()
            .inner_margin(egui::Margin::same(0))
            .show(ui, |ui| {
                // Top filter toolbar inside the table card (like mockup #1)
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.search_query)
                                    .desired_width(185.0)
                                    .hint_text("Cari aplikasi (discord, chrome...)"),
                            );

                            ui.separator();
                            let prev = self.sort_by;
                            ui.selectable_value(&mut self.sort_by, SortColumn::Ram, "RAM");
                            ui.selectable_value(&mut self.sort_by, SortColumn::Cpu, "CPU");
                            ui.selectable_value(&mut self.sort_by, SortColumn::Name, "Nama");
                            if self.sort_by != prev {
                                self.sort_rows();
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.checkbox(&mut self.show_system_apps, "Sistem");
                                    ui.checkbox(&mut self.show_background_apps, "Proses BG")
                                        .on_hover_text(
                                            "Tampilkan juga proses background tanpa jendela terbuka (misal Chrome background)",
                                        );
                                },
                            );
                        });
                    });

                // Pixel-locked column geometry computed from the exact card width so header
                // and every single row align down to the exact pixel regardless of name length.
                let table_w = ui.available_width().max(520.0);
                let cols = TableColumns::compute(table_w);

                // Shaded column header strip stretching 100% edge-to-edge
                let (hdr_rect, _) =
                    ui.allocate_exact_size(egui::vec2(table_w, 28.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(hdr_rect, CornerRadius::ZERO, Palette::SURFACE_ALT);
                ui.painter().line_segment(
                    [hdr_rect.left_top(), hdr_rect.right_top()],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );
                ui.painter().line_segment(
                    [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
                    Stroke::new(1.0_f32, Palette::BORDER),
                );

                draw_cell_left(ui, cols.watch(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("W")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::MUTED),
                    )
                    .on_hover_text("Centang untuk masukkan ke Auto Hemat");
                });
                draw_cell_left(ui, cols.app(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("APLIKASI")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::MUTED),
                    );
                });
                draw_cell_right(ui, cols.proc(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("PROC")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::MUTED),
                    );
                });
                draw_cell_right(ui, cols.cpu(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("CPU")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::MUTED),
                    );
                });
                draw_cell_right(ui, cols.ram(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("RAM")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::ACCENT),
                    );
                });
                draw_cell_right(ui, cols.aksi(hdr_rect), |ui| {
                    ui.label(
                        RichText::new("AKSI")
                            .monospace()
                            .size(11.0)
                            .strong()
                            .color(Palette::MUTED),
                    );
                });

                // Rows list stretching 100% edge-to-edge with pixel-locked columns
                egui::ScrollArea::vertical()
                    .id_salt("monitor_table_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;

                        if visible.is_empty() {
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(
                                    RichText::new(
                                        "Tidak ada aplikasi terbuka yang cocok. Centang `Proses BG` untuk melihat proses background.",
                                    )
                                    .size(12.0)
                                    .color(Palette::MUTED),
                                );
                            });
                            return;
                        }

                        let scroll_w = ui.available_width().max(520.0);

                        for idx in visible {
                            let row = &self.rows[idx];
                            let exe = row.group.exe_name.clone();
                            let norm = normalize_app_name(&exe);
                            let is_selected = self.selected_app.as_deref() == Some(exe.as_str());
                            let is_protected = row.group.is_protected;
                            let watched = self.config.watch_targets.contains(&norm);
                            let has_rule = self.config.app_rules.contains_key(&norm);
                            let is_leaking = self.leaked_apps.contains(&norm);

                            let (row_rect, row_resp) = ui.allocate_exact_size(
                                egui::vec2(scroll_w, 34.0),
                                egui::Sense::click(),
                            );
                            if row_resp.clicked() {
                                pending_select = Some(exe.clone());
                            }

                            let row_bg = if is_selected {
                                Palette::ROW_SELECTED
                            } else if row_resp.hovered() {
                                Color32::from_rgba_unmultiplied(40, 52, 74, 80)
                            } else {
                                Color32::TRANSPARENT
                            };
                            if row_bg != Color32::TRANSPARENT {
                                ui.painter()
                                    .rect_filled(row_rect, CornerRadius::ZERO, row_bg);
                            }

                            // Crisp full-width bottom divider
                            ui.painter().line_segment(
                                [row_rect.left_bottom(), row_rect.right_bottom()],
                                Stroke::new(0.5_f32, Palette::BORDER),
                            );

                            let text_col = if is_selected {
                                Palette::ACCENT
                            } else {
                                Palette::TEXT_PRIMARY
                            };

                            // Column 1: Clear native checkbox
                            draw_cell_left(ui, cols.watch(row_rect), |ui| {
                                let cb_enabled = !is_protected && !self.watch_running;
                                let mut is_watched = watched;
                                if ui
                                    .add_enabled(
                                        cb_enabled,
                                        egui::Checkbox::without_text(&mut is_watched),
                                    )
                                    .on_hover_text(if is_protected {
                                        "Proses sistem Windows dilindungi"
                                    } else if self.watch_running {
                                        "Hentikan Auto Hemat dulu untuk mengubah target"
                                    } else if is_watched {
                                        "Masuk daftar Auto Hemat (klik untuk hapus)"
                                    } else {
                                        "Centang untuk masukkan ke Auto Hemat"
                                    })
                                    .changed()
                                {
                                    if is_watched {
                                        self.config.watch_targets.insert(norm.clone());
                                        pending_select = Some(exe.clone());
                                    } else {
                                        self.config.watch_targets.remove(&norm);
                                    }
                                    config_changed = true;
                                }
                            });

                            // Column 2: Left-aligned application name + optional badges
                            draw_cell_left(ui, cols.app(row_rect), |ui| {
                                let name_resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(&exe).strong().color(text_col),
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                );
                                if name_resp.clicked() {
                                    pending_select = Some(exe.clone());
                                }
                                if has_rule {
                                    widgets::badge_outline(ui, "RULE", Palette::ACCENT);
                                }
                                if is_leaking {
                                    widgets::badge_outline(ui, "LEAK", Palette::WARNING);
                                }
                            });

                            // Column 3: Process count (right-aligned monospace)
                            draw_cell_right(ui, cols.proc(row_rect), |ui| {
                                ui.label(
                                    RichText::new(format!("{}", row.group.process_count()))
                                        .monospace()
                                        .color(Palette::MUTED),
                                );
                            });

                            // Column 4: CPU % (right-aligned monospace)
                            draw_cell_right(ui, cols.cpu(row_rect), |ui| {
                                let cpu_col = if row.cpu_percent >= 10.0 {
                                    Palette::WARNING
                                } else {
                                    Palette::MUTED
                                };
                                ui.label(
                                    RichText::new(format!("{:.1}%", row.cpu_percent))
                                        .monospace()
                                        .color(cpu_col),
                                );
                            });

                            // Column 5: RAM (right-aligned monospace)
                            draw_cell_right(ui, cols.ram(row_rect), |ui| {
                                ui.label(
                                    RichText::new(format_bytes(row.group.total_working_set_bytes))
                                        .monospace()
                                        .strong()
                                        .color(text_col),
                                );
                            });

                            // Column 6: Actions (right-aligned)
                            draw_cell_right(ui, cols.aksi(row_rect), |ui| {
                                if is_protected {
                                    widgets::badge_outline(ui, "SYSTEM", Palette::NEUTRAL);
                                } else {
                                    let trim_btn = egui::Button::new(
                                        RichText::new("Trim").size(11.5).strong(),
                                    )
                                    .min_size(egui::vec2(54.0, 22.0));
                                    if ui.add(trim_btn).clicked() {
                                        pending_trim = Some(exe.clone());
                                    }
                                    if row.group.is_foreground {
                                        widgets::badge_outline(ui, "ACTIVE", Palette::SUCCESS);
                                    }
                                }
                            });
                        }
                    });
            });

        if let Some(exe) = pending_select {
            self.select_app(&exe);
        }
        if config_changed {
            self.save_config();
        }
        if let Some(exe) = pending_trim {
            self.trim_app(&exe);
            self.refresh_metrics(Instant::now());
        }
    }

    fn render_selected_inspector(&mut self, ui: &mut Ui) {
        widgets::card_frame().show(ui, |ui| {
            ui.label(
                RichText::new("INSPEKTOR APLIKASI")
                    .monospace()
                    .size(11.0)
                    .strong()
                    .color(Palette::MUTED),
            );
            ui.add_space(4.0);

            let selected = self
                .selected_app
                .as_ref()
                .and_then(|name| self.rows.iter().find(|r| r.group.exe_name == *name));

            let Some(row) = selected else {
                ui.label(
                    RichText::new("Pilih aplikasi di tabel kiri untuk Trim atau atur Limit RAM.")
                        .size(12.0)
                        .color(Palette::MUTED),
                );
                return;
            };

            let exe = row.group.exe_name.clone();
            let protected = row.group.is_protected;
            let ws = row.group.total_working_set_bytes;
            let priv_mem = row.group.total_private_bytes;
            let procs = row.group.process_count();
            let rec = recommend_safe_limits(&row.group);
            let safe_hard_mb = rec.safe_hard_min_bytes / MIB;
            let rec_soft_mb = rec.recommended_soft_bytes / MIB;

            ui.label(RichText::new(&exe).strong().size(18.0).color(Palette::ACCENT));
            ui.label(
                RichText::new(format!(
                    "{procs} proses • WS {} • Private {}",
                    format_bytes(ws),
                    format_bytes(priv_mem)
                ))
                .monospace()
                .size(11.0)
                .color(Palette::MUTED),
            );

            if protected {
                ui.add_space(10.0);
                widgets::badge_outline(ui, "PROSES SISTEM DILINDUNGI", Palette::NEUTRAL);
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Tidak dapat diubah agar Windows tetap stabil.")
                        .size(12.0)
                        .color(Palette::MUTED),
                );
                return;
            }

            ui.add_space(12.0);
            ui.columns(2, |cols| {
                let trim_btn = egui::Button::new(
                    RichText::new("Trim RAM").strong().color(Color32::BLACK),
                )
                .fill(Palette::SUCCESS)
                .min_size(egui::vec2(cols[0].available_width(), 30.0));
                if cols[0].add(trim_btn).clicked() {
                    self.trim_app(&exe);
                    self.refresh_metrics(Instant::now());
                }

                let reset_btn = egui::Button::new("Reset Default")
                    .min_size(egui::vec2(cols[1].available_width(), 30.0));
                if cols[1].add(reset_btn).clicked() {
                    self.reset_app(&exe);
                    self.refresh_metrics(Instant::now());
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);

            ui.label(RichText::new("Limit RAM Manual").strong().size(13.0));
            ui.label(
                RichText::new(format!(
                    "Batas aman: Hard >= {safe_hard_mb} MiB • Soft ~{rec_soft_mb} MiB"
                ))
                .monospace()
                .size(10.5)
                .color(Palette::SUCCESS),
            );
            ui.add_space(6.0);

            // Crisp bordered Soft / Hard selector box matching mockup #1
            let prev_mode = self.limit_mode;
            egui::Frame::new()
                .fill(Palette::GRAPH_BG)
                .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.limit_mode, LimitMode::Soft, "Soft (Aman)");
                        ui.add_space(6.0);
                        ui.radio_value(
                            &mut self.limit_mode,
                            LimitMode::Hard,
                            "Hard (Anti-Lag)",
                        );
                    });
                });
            if self.limit_mode != prev_mode {
                self.limit_max_mb = match self.limit_mode {
                    LimitMode::Hard => safe_hard_mb,
                    LimitMode::Soft => rec_soft_mb,
                };
            }

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Batas (MiB):").size(12.0).color(Palette::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Pakai Aman").clicked() {
                        self.limit_max_mb = match self.limit_mode {
                            LimitMode::Hard => safe_hard_mb,
                            LimitMode::Soft => rec_soft_mb,
                        };
                    }
                    ui.add(
                        egui::DragValue::new(&mut self.limit_max_mb)
                            .range(16..=8192)
                            .speed(8),
                    );
                });
            });

            if self.limit_mode == LimitMode::Hard && self.limit_max_mb < safe_hard_mb {
                ui.label(
                    RichText::new(format!(
                        "Otomatis dinaikkan ke {safe_hard_mb} MiB agar tidak lag."
                    ))
                    .size(11.0)
                    .color(Palette::WARNING),
                );
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Prioritas:").size(12.0).color(Palette::MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("inspector_prio")
                        .width(150.0)
                        .selected_text(format!("{}", self.limit_priority))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.limit_priority,
                                MemoryPriority::VeryLow,
                                "very-low",
                            );
                            ui.selectable_value(
                                &mut self.limit_priority,
                                MemoryPriority::Low,
                                "low (disarankan)",
                            );
                            ui.selectable_value(
                                &mut self.limit_priority,
                                MemoryPriority::Medium,
                                "medium",
                            );
                            ui.selectable_value(
                                &mut self.limit_priority,
                                MemoryPriority::Normal,
                                "normal",
                            );
                        });
                });
            });

            ui.add_space(12.0);
            let apply_btn = egui::Button::new(
                RichText::new("Terapkan Limit").strong().color(Color32::BLACK),
            )
            .fill(Palette::ACCENT)
            .min_size(egui::vec2(ui.available_width(), 30.0));
            if ui.add(apply_btn).clicked() {
                self.apply_limit_selected(&exe);
                self.refresh_metrics(Instant::now());
            }

            // Per-App Custom Rule for Auto Hemat
            let norm = normalize_app_name(&exe);
            let existing_rule = self.config.app_rules.get(&norm).copied();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui
                    .button("Simpan Rule Auto Hemat")
                    .on_hover_text(
                        "Simpan batas & mode khusus ini untuk aplikasi ini saat Auto Hemat aktif",
                    )
                    .clicked()
                {
                    let rule = AppRule {
                        max_mb: self.limit_max_mb,
                        mode: self.limit_mode,
                    };
                    self.config.app_rules.insert(norm.clone(), rule);
                    self.config.watch_targets.insert(norm.clone());
                    self.save_config();
                    self.push_log(format!(
                        "[RULE] Rule khusus disimpan: {exe} = {} MiB ({}).",
                        rule.max_mb, rule.mode
                    ));
                }
                if existing_rule.is_some() && ui.small_button("Hapus Rule").clicked() {
                    self.config.app_rules.remove(&norm);
                    self.save_config();
                    self.push_log(format!(
                        "[RULE] Rule khusus untuk {exe} dihapus (kembali ke profil global)."
                    ));
                }
            });
            if let Some(r) = existing_rule {
                ui.label(
                    RichText::new(format!("Rule aktif: {} MiB ({})", r.max_mb, r.mode))
                        .monospace()
                        .size(10.5)
                        .color(Palette::ACCENT),
                );
            }
        });
    }

    // =========================================================================
    // Tab 2: Auto Hemat (Matches Mockup #2)
    // =========================================================================

    fn render_tab_auto_hemat(&mut self, ui: &mut Ui) {
        let editable = !self.watch_running;
        let active_preset = self.current_preset();
        let mut config_changed = false;

        egui::ScrollArea::vertical()
            .id_salt("auto_hemat_scroll")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("1. Pilih Profil Hemat RAM").strong().size(14.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new("POLICY SELECTOR")
                                .monospace()
                                .size(10.5)
                                .color(Palette::MUTED),
                        );
                    });
                });
                ui.add_space(6.0);

                ui.add_enabled_ui(editable, |ui| {
                    ui.columns(3, |cols| {
                        self.render_preset_card(
                            &mut cols[0],
                            "Hemat Aman",
                            "SOFT",
                            Palette::SUCCESS,
                            "Paling halus untuk pemakaian harian. RAM dipangkas lembut saat idle di background.",
                            active_preset == WatchPreset::Safe,
                            WatchPreset::Safe,
                        );
                        self.render_preset_card(
                            &mut cols[1],
                            "Hemat Maks",
                            "ADAPTIVE HARD",
                            Palette::ACCENT,
                            "Kunci RAM ketat di background (batas aman anti-lag), lepas total saat kamu pakai.",
                            active_preset == WatchPreset::AdaptiveHard,
                            WatchPreset::AdaptiveHard,
                        );
                        self.render_preset_card(
                            &mut cols[2],
                            "Mode Gaming",
                            "AUTO BOOST",
                            Palette::WARNING,
                            "Adaptive Hard + otomatis Boost semua app background saat kamu buka game fullscreen.",
                            active_preset == WatchPreset::Gaming,
                            WatchPreset::Gaming,
                        );
                    });
                });

                ui.add_space(14.0);

                // Step 2: Target apps
                ui.horizontal(|ui| {
                    ui.label(RichText::new("2. Aplikasi yang Dijaga").strong().size(14.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} PROSES TERDAFTAR",
                                self.config.watch_targets.len()
                            ))
                            .monospace()
                            .size(10.5)
                            .color(Palette::MUTED),
                        );
                    });
                });
                ui.add_space(6.0);

                widgets::card_frame().show(ui, |ui| {
                    let targets: Vec<String> = self.config.watch_targets.iter().cloned().collect();
                    let mut remove_target: Option<String> = None;

                    if targets.is_empty() {
                        ui.label(
                            RichText::new(
                                "Belum ada target dipilih. Klik aplikasi terbuka di bawah untuk menambahkannya:",
                            )
                            .size(12.0)
                            .color(Palette::WARNING),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for target in &targets {
                                let rule_tag = self
                                    .config
                                    .app_rules
                                    .get(target)
                                    .map(|r| format!(" ({}M {})", r.max_mb, r.mode))
                                    .unwrap_or_default();
                                let label = if editable {
                                    format!("{target}{rule_tag}  x")
                                } else {
                                    format!("{target}{rule_tag}")
                                };
                                let chip = egui::Button::new(
                                    RichText::new(label)
                                        .monospace()
                                        .strong()
                                        .color(Palette::TEXT_PRIMARY),
                                )
                                .fill(Palette::SURFACE_ALT)
                                .stroke(Stroke::new(1.0_f32, Palette::BORDER_STRONG));

                                if ui.add_enabled(editable, chip).clicked() {
                                    remove_target = Some(target.clone());
                                }
                            }
                        });
                    }

                    if let Some(rem) = remove_target {
                        self.config.watch_targets.remove(&rem);
                        config_changed = true;
                    }

                    if editable {
                        // Suggest ONLY apps the user actually has open right now!
                        let suggestions: Vec<(String, String)> = self
                            .rows
                            .iter()
                            .filter(|r| !r.group.is_protected && r.group.has_visible_window)
                            .filter_map(|r| {
                                let norm = normalize_app_name(&r.group.exe_name);
                                (!self.config.watch_targets.contains(&norm))
                                    .then_some((norm, r.group.exe_name.clone()))
                            })
                            .take(6)
                            .collect();

                        if !suggestions.is_empty() {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new("Tambah cepat dari aplikasi yang sedang kamu buka:")
                                    .size(11.0)
                                    .color(Palette::MUTED),
                            );
                            ui.horizontal_wrapped(|ui| {
                                for (norm, display_name) in suggestions {
                                    if ui.small_button(format!("+ {display_name}")).clicked() {
                                        self.config.watch_targets.insert(norm);
                                        config_changed = true;
                                    }
                                }
                            });
                        }
                    }
                });

                ui.add_space(14.0);

                // Step 3: Status banner + Start/Stop + Advanced
                widgets::card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let dot_col = if self.watch_running {
                                    Palette::SUCCESS
                                } else {
                                    Palette::NEUTRAL
                                };
                                let (r, _) =
                                    ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                                ui.painter().circle_filled(r.center(), 4.0, dot_col);
                                ui.label(
                                    RichText::new(if self.watch_running {
                                        "Auto Hemat sedang berjalan di background"
                                    } else {
                                        "Siap menghemat RAM otomatis"
                                    })
                                    .strong()
                                    .size(13.5),
                                );
                            });
                            ui.label(
                                RichText::new(format!(
                                    "Mode: {} • Limit: {} • Idle: {} dtk • EcoQoS: {}",
                                    self.config.watch_limit_mode,
                                    if self.config.watch_use_limit {
                                        format!("{} MiB", self.config.watch_max_mb)
                                    } else {
                                        "Trim saja".to_string()
                                    },
                                    self.config.watch_idle_secs,
                                    if self.config.watch_efficiency { "ON" } else { "OFF" },
                                ))
                                .monospace()
                                .size(11.0)
                                .color(Palette::MUTED),
                            );
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.watch_running {
                                let btn = egui::Button::new(
                                    RichText::new("Hentikan & Pulihkan Semua")
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(Palette::DANGER)
                                .min_size(egui::vec2(215.0, 34.0));
                                if ui.add(btn).clicked() {
                                    self.stop_watch();
                                }
                            } else {
                                let btn = egui::Button::new(
                                    RichText::new("Aktifkan Auto Hemat")
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(Palette::SUCCESS)
                                .min_size(egui::vec2(215.0, 34.0));
                                if ui
                                    .add_enabled(!self.config.watch_targets.is_empty(), btn)
                                    .clicked()
                                {
                                    self.start_watch();
                                }
                            }
                        });
                    });

                    ui.add_space(8.0);
                    egui::CollapsingHeader::new(
                        RichText::new("Pengaturan Lanjutan (Opsional)")
                            .size(12.0)
                            .color(Palette::MUTED),
                    )
                    .show(ui, |ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Mode Limit:");
                                if ui
                                    .radio_value(
                                        &mut self.config.watch_limit_mode,
                                        LimitMode::Soft,
                                        "Soft (Aman)",
                                    )
                                    .changed()
                                {
                                    config_changed = true;
                                }
                                if ui
                                    .radio_value(
                                        &mut self.config.watch_limit_mode,
                                        LimitMode::Hard,
                                        "Adaptive Hard (Anti-Lag)",
                                    )
                                    .changed()
                                {
                                    config_changed = true;
                                }
                            });

                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut self.config.watch_use_limit, "Limit (MiB):")
                                    .changed()
                                {
                                    config_changed = true;
                                }
                                if ui
                                    .add_enabled(
                                        self.config.watch_use_limit,
                                        egui::DragValue::new(&mut self.config.watch_max_mb)
                                            .range(16..=4096)
                                            .speed(8),
                                    )
                                    .changed()
                                {
                                    config_changed = true;
                                }
                                ui.separator();
                                ui.label("Tunggu idle (dtk):");
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut self.config.watch_idle_secs)
                                            .range(3..=300)
                                            .speed(1),
                                    )
                                    .changed()
                                {
                                    config_changed = true;
                                }
                                ui.separator();
                                ui.label("Ambang RAM (%):");
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut self.config.watch_ram_threshold)
                                            .range(0..=95)
                                            .speed(1),
                                    )
                                    .changed()
                                {
                                    config_changed = true;
                                }
                            });

                            if ui
                                .checkbox(
                                    &mut self.config.watch_efficiency,
                                    "Aktifkan Windows Efficiency Mode (EcoQoS) saat idle",
                                )
                                .changed()
                            {
                                config_changed = true;
                            }
                        });
                    });
                });
            });

        if config_changed {
            self.save_config();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_preset_card(
        &mut self,
        ui: &mut Ui,
        title: &str,
        badge_text: &str,
        accent: Color32,
        desc: &str,
        selected: bool,
        preset: WatchPreset,
    ) {
        widgets::preset_card_frame(selected, accent).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).strong().size(14.5));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if selected {
                        widgets::badge_solid(ui, badge_text, accent, Color32::BLACK);
                    } else {
                        widgets::badge_outline(ui, badge_text, accent);
                    }
                });
            });
            ui.add_space(6.0);
            ui.label(RichText::new(desc).size(11.5).color(Palette::MUTED));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if selected {
                    ui.label(
                        RichText::new("• PROFIL AKTIF")
                            .monospace()
                            .size(10.5)
                            .strong()
                            .color(accent),
                    );
                } else {
                    ui.label(
                        RichText::new("SIAP PAKAI")
                            .monospace()
                            .size(10.5)
                            .color(Palette::MUTED),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_label = if selected { "Dipilih" } else { "Pilih Profil" };
                    let btn = if selected {
                        egui::Button::new(RichText::new(btn_label).strong().color(accent))
                            .stroke(Stroke::new(1.0_f32, accent))
                    } else {
                        egui::Button::new(btn_label)
                    };
                    if ui.add_sized([86.0, 24.0], btn).clicked() {
                        self.apply_preset(preset);
                    }
                });
            });
        });
    }

    // =========================================================================
    // Tab 3: Pengaturan (Matches Mockup #3)
    // =========================================================================

    fn render_tab_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let mut config_changed = false;
        let mut pending_startup_toggle: Option<(usize, bool)> = None;

        egui::ScrollArea::vertical()
            .id_salt("settings_tab_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.columns(2, |cols| {
                    widgets::card_frame().show(&mut cols[0], |ui| {
                        ui.label(
                            RichText::new("OTOMASI & ANTI-FREEZE")
                                .monospace()
                                .strong()
                                .size(12.0)
                                .color(Palette::MUTED),
                        );
                        ui.add_space(8.0);

                        let mut relief_changed = false;
                        ui.horizontal(|ui| {
                            if ui
                                .checkbox(
                                    &mut self.config.auto_ram_relief,
                                    "Auto RAM Relief (Anti-Freeze) saat >=",
                                )
                                .changed()
                            {
                                relief_changed = true;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(
                                            self.config.auto_ram_relief,
                                            egui::DragValue::new(
                                                &mut self.config.auto_ram_relief_threshold,
                                            )
                                            .range(70..=95)
                                            .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        relief_changed = true;
                                    }
                                },
                            );
                        });
                        if relief_changed {
                            self.worker.send(WorkerCommand::SetAutoRamRelief {
                                enabled: self.config.auto_ram_relief,
                                threshold_percent: self.config.auto_ram_relief_threshold,
                            });
                            config_changed = true;
                        }

                        if ui
                            .checkbox(
                                &mut self.config.auto_game_mode,
                                "Auto Game Mode (Boost otomatis saat game fullscreen)",
                            )
                            .changed()
                        {
                            self.worker
                                .send(WorkerCommand::SetAutoGameMode(self.config.auto_game_mode));
                            config_changed = true;
                        }

                        if ui
                            .checkbox(
                                &mut self.config.auto_start_watch,
                                "Aktifkan Auto Hemat otomatis saat aplikasi dibuka",
                            )
                            .changed()
                        {
                            config_changed = true;
                        }

                        if ui
                            .checkbox(
                                &mut self.config.minimize_to_tray,
                                "Sembunyikan ke System Tray saat tombol X diklik",
                            )
                            .changed()
                        {
                            config_changed = true;
                        }

                        let mut autostart = self.autostart_enabled;
                        if ui
                            .checkbox(&mut autostart, "Jalankan otomatis saat Windows nyala")
                            .changed()
                        {
                            self.toggle_autostart(autostart);
                        }
                    });

                    widgets::card_frame().show(&mut cols[1], |ui| {
                        ui.label(
                            RichText::new("PERAWATAN AMAN (TANPA EFEK SAMPING)")
                                .monospace()
                                .strong()
                                .size(12.0)
                                .color(Palette::MUTED),
                        );
                        ui.add_space(8.0);

                        ui.horizontal(|ui| {
                            if ui.button("Bersihkan Cache RAM").clicked() {
                                self.run_standby_cleaner();
                                self.refresh_metrics(Instant::now());
                            }
                            if !self.is_admin {
                                let admin_btn = egui::Button::new(
                                    RichText::new("Restart sbg Admin").color(Palette::WARNING),
                                );
                                if ui.add(admin_btn).clicked() {
                                    self.restart_as_admin(ctx);
                                }
                            }
                        });

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);

                        ui.label(
                            RichText::new("Pembersih File Sementara (%TEMP% > 24 jam)")
                                .strong()
                                .size(12.0),
                        );
                        ui.label(
                            RichText::new(
                                "Hanya menghapus file temp lama yang tidak dipakai agar ruang Pagefile di C: tetap lega.",
                            )
                            .size(11.0)
                            .color(Palette::MUTED),
                        );

                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Scan Temp").clicked() {
                                self.scan_temp_files();
                            }
                            let can_clean = self
                                .temp_scan
                                .map(|r| r.eligible_files > 0)
                                .unwrap_or(true);
                            let clean_btn = egui::Button::new(
                                RichText::new("Bersihkan Temp Aman").color(Palette::SUCCESS),
                            )
                            .stroke(Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(46, 196, 98, 130),
                            ));
                            if ui.add_enabled(can_clean, clean_btn).clicked() {
                                self.clean_temp_files();
                            }
                        });

                        if let Some(scan) = self.temp_scan {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!(
                                    "Siap dibersihkan: {} ({} file lama)",
                                    format_bytes(scan.total_bytes),
                                    scan.eligible_files,
                                ))
                                .monospace()
                                .size(11.0)
                                .color(Palette::SUCCESS),
                            );
                        }

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);

                        // Read-only System Storage & Pagefile Health Summary
                        let h = self.system_health;
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Kesehatan Sistem (Read-Only)")
                                    .strong()
                                    .size(11.5),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if h.low_disk_space || h.pagefile_too_small {
                                        widgets::badge_outline(ui, "PERHATIAN", Palette::WARNING);
                                    } else {
                                        widgets::badge_outline(ui, "SEHAT", Palette::SUCCESS);
                                    }
                                },
                            );
                        });
                        if h.system_drive_total_bytes > 0 {
                            let disk_col = if h.low_disk_space {
                                Palette::WARNING
                            } else {
                                Palette::MUTED
                            };
                            ui.label(
                                RichText::new(format!(
                                    "Drive C: {} bebas / {}{}",
                                    format_bytes(h.system_drive_free_bytes),
                                    format_bytes(h.system_drive_total_bytes),
                                    if h.low_disk_space {
                                        " (< 5 GiB — bersihkan ruang!)"
                                    } else {
                                        ""
                                    }
                                ))
                                .monospace()
                                .size(10.5)
                                .color(disk_col),
                            );
                        }
                        let pf_col = if h.pagefile_too_small {
                            Palette::WARNING
                        } else {
                            Palette::MUTED
                        };
                        ui.label(
                            RichText::new(format!(
                                "Pagefile Windows: {}{}",
                                format_bytes(h.pagefile_bytes),
                                if h.pagefile_too_small {
                                    " (terlalu kecil / nonaktif)"
                                } else {
                                    " (aktif)"
                                }
                            ))
                            .monospace()
                            .size(10.5)
                            .color(pf_col),
                        );
                    });
                });

                ui.add_space(10.0);

                // Row 2: Startup Apps Manager
                widgets::card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("APLIKASI STARTUP WINDOWS (100% BISA DIKEMBALIKAN)")
                                .monospace()
                                .strong()
                                .size(12.0)
                                .color(Palette::MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Muat Ulang").clicked() {
                                self.startup_entries = maintenance::list_startup_entries();
                            }
                        });
                    });
                    ui.label(
                        RichText::new(
                            "Matikan aplikasi yang tidak perlu ikut menyala saat Windows booting agar RAM awal jauh lebih lega.",
                        )
                        .size(11.5)
                        .color(Palette::MUTED),
                    );
                    ui.add_space(8.0);

                    if self.startup_entries.is_empty() {
                        ui.label(
                            RichText::new("Tidak ada aplikasi startup user yang ditemukan.")
                                .size(12.0)
                                .color(Palette::MUTED),
                        );
                    } else {
                        for (idx, entry) in self.startup_entries.iter().enumerate() {
                            if idx > 0 {
                                ui.separator();
                            }
                            ui.horizontal(|ui| {
                                let mut enabled = entry.enabled;
                                if ui.checkbox(&mut enabled, "").changed() {
                                    pending_startup_toggle = Some((idx, enabled));
                                }
                                ui.label(RichText::new(&entry.name).strong().size(12.5));
                                if entry.enabled {
                                    widgets::badge_solid(
                                        ui,
                                        "AKTIF",
                                        Palette::SUCCESS,
                                        Color32::BLACK,
                                    );
                                } else {
                                    widgets::badge_outline(ui, "NONAKTIF", Palette::NEUTRAL);
                                }
                                ui.label(
                                    RichText::new(&entry.command)
                                        .monospace()
                                        .size(11.0)
                                        .color(Palette::MUTED),
                                );
                            });
                        }
                    }
                });

                ui.add_space(10.0);

                // Row 3: Terminal-style Activity Log
                widgets::card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("LOG AKTIVITAS")
                                .monospace()
                                .strong()
                                .size(12.0)
                                .color(Palette::MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Bersihkan Log").clicked() {
                                self.logs.clear();
                            }
                        });
                    });
                    ui.add_space(6.0);

                    egui::Frame::new()
                        .fill(Palette::GRAPH_BG)
                        .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("settings_log_scroll")
                                .stick_to_bottom(true)
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    for line in &self.logs {
                                        let color = if line.contains("[GUARD]")
                                            || line.contains("[ANTI-LAG]")
                                        {
                                            Palette::WARNING
                                        } else if line.contains("[AUTO]")
                                            || line.contains("[TRIM]")
                                            || line.contains("[BOOST]")
                                            || line.contains("[TEMP]")
                                        {
                                            Palette::SUCCESS
                                        } else {
                                            Palette::TEXT_PRIMARY
                                        };
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .size(11.0)
                                                .color(color),
                                        );
                                    }
                                });
                        });
                });
            });

        if let Some((idx, enabled)) = pending_startup_toggle {
            self.toggle_startup_entry(idx, enabled);
        }
        if config_changed {
            self.save_config();
        }
    }
}

impl eframe::App for ZtwkGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.main_hwnd_registered
            && let Some(hwnd) = win32::find_own_window_by_title(crate::WINDOW_TITLE)
        {
            if let Some(ref tray) = self.tray {
                tray.set_main_hwnd(hwnd);
            }
            self.main_hwnd_registered = true;
        }

        self.poll_background_events(ctx);

        if ctx.input(|i| i.viewport().close_requested())
            && self.config.minimize_to_tray
            && !self.allow_exit.load(Ordering::SeqCst)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }

        let now = Instant::now();
        if now.duration_since(self.last_refresh) >= REFRESH_INTERVAL {
            self.refresh_metrics(now);
        }

        ctx.request_repaint_after(REFRESH_INTERVAL);

        egui::TopBottomPanel::top("header_panel")
            .frame(
                egui::Frame::new()
                    .fill(Palette::HEADER_BG)
                    .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 9)),
            )
            .show(ctx, |ui| self.render_header(ctx, ui));

        egui::TopBottomPanel::bottom("footer_panel")
            .frame(
                egui::Frame::new()
                    .fill(Palette::HEADER_BG)
                    .stroke(Stroke::new(1.0_f32, Palette::BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 5)),
            )
            .show(ctx, |ui| self.render_footer(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Palette::BG_BASE)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| match self.active_tab {
                ActiveTab::Monitor => self.render_tab_monitor(ui),
                ActiveTab::AutoHemat => self.render_tab_auto_hemat(ui),
                ActiveTab::Pengaturan => self.render_tab_settings(ctx, ui),
            });

        self.render_help_modal(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config();
        self.worker.shutdown();
        self.tray.take();
    }
}

/// Fixed horizontal column offsets so header and rows stay pixel-locked edge-to-edge.
struct TableColumns {
    watch_x: f32,
    watch_w: f32,
    app_x: f32,
    app_w: f32,
    proc_x: f32,
    proc_w: f32,
    cpu_x: f32,
    cpu_w: f32,
    ram_x: f32,
    ram_w: f32,
    aksi_x: f32,
    aksi_w: f32,
}

impl TableColumns {
    fn compute(total_w: f32) -> Self {
        let pad_left = 12.0;
        let pad_right = 18.0;
        let gap = 14.0;
        let watch_w = 26.0;
        let proc_w = 48.0;
        let cpu_w = 58.0;
        let ram_w = 96.0;
        let aksi_w = 128.0;

        let aksi_x = (total_w - pad_right - aksi_w).max(0.0);
        let ram_x = (aksi_x - gap - ram_w).max(0.0);
        let cpu_x = (ram_x - gap - cpu_w).max(0.0);
        let proc_x = (cpu_x - gap - proc_w).max(0.0);
        let watch_x = pad_left;
        let app_x = watch_x + watch_w + 10.0;
        let app_w = (proc_x - gap - app_x).max(120.0);

        Self {
            watch_x,
            watch_w,
            app_x,
            app_w,
            proc_x,
            proc_w,
            cpu_x,
            cpu_w,
            ram_x,
            ram_w,
            aksi_x,
            aksi_w,
        }
    }

    fn slice(row: egui::Rect, x: f32, w: f32) -> egui::Rect {
        egui::Rect::from_min_size(
            egui::pos2(row.left() + x, row.top()),
            egui::vec2(w, row.height()),
        )
    }

    fn watch(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.watch_x, self.watch_w)
    }

    fn app(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.app_x, self.app_w)
    }

    fn proc(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.proc_x, self.proc_w)
    }

    fn cpu(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.cpu_x, self.cpu_w)
    }

    fn ram(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.ram_x, self.ram_w)
    }

    fn aksi(&self, row: egui::Rect) -> egui::Rect {
        Self::slice(row, self.aksi_x, self.aksi_w)
    }
}

/// Renders a strictly left-aligned cell inside an exact `Rect` without shifting the parent layout.
fn draw_cell_left(ui: &mut Ui, rect: egui::Rect, add_contents: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut child);
}

/// Renders a strictly right-aligned cell inside an exact `Rect` without shifting the parent layout.
fn draw_cell_right(ui: &mut Ui, rect: egui::Rect, add_contents: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add_contents(&mut child);
}

fn help_item(ui: &mut Ui, title: &str, body: &str) {
    ui.label(RichText::new(title).strong().size(12.0));
    ui.label(RichText::new(body).size(11.5).color(Palette::MUTED));
    ui.add_space(6.0);
}

fn push_history(buf: &mut VecDeque<f32>, value: f32) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(value.clamp(0.0, 100.0));
}
