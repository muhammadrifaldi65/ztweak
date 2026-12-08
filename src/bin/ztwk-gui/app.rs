//! Clean, minimalist 3-tab GUI for `ztwk-gui`:
//! - **Monitor**: Real-time CPU/RAM sparklines, searchable app list, and focused single-app inspector
//! - **Auto Hemat**: 1-click preset cards (`Hemat Aman`, `Hemat Maks (Adaptive Hard)`, `Mode Gaming`)
//!   + chip-based target picker + background worker that keeps working even while minimized to Tray
//! - **Pengaturan**: Windows automation toggles, Standby Cache Cleaner, Admin elevation, and Activity Log

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText, Ui};
use ztwk::config::UserConfig;
use ztwk::engine::models::{
    AppGroup, LimitMode, MemoryPriority, SystemCpuTimes, SystemMemoryStatus, TweakReport,
    WatchPolicy,
};
use ztwk::engine::{MemoryEngine, recommend_safe_limits, win32};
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

    // Background worker (keeps Smart Watch & Game Mode alive while hidden in System Tray!)
    worker: BackgroundWorker,
    watch_running: bool,
    in_fullscreen_game: bool,

    // Native Windows System Tray
    tray: Option<TrayController>,
    allow_exit: bool,
    autostart_enabled: bool,

    // Navigation & UI state
    active_tab: ActiveTab,
    search_query: String,
    show_system_apps: bool,
    sort_by: SortColumn,
    selected_app: Option<String>,

    // Real-time system telemetry
    last_refresh: Instant,
    prev_sys_cpu: Option<SystemCpuTimes>,
    sys_cpu_percent: f32,
    sys_mem: Option<SystemMemoryStatus>,
    cpu_history: VecDeque<f32>,
    ram_history: VecDeque<f32>,
    total_process_count: usize,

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

        let worker = BackgroundWorker::spawn(config.auto_game_mode);
        let tray = Some(TrayController::start(cc.egui_ctx.clone(), worker.sender()));

        let now = Instant::now();
        let mut app = Self {
            engine,
            is_admin,
            logical_cores,
            worker,
            watch_running: false,
            in_fullscreen_game: false,
            tray,
            allow_exit: false,
            autostart_enabled,
            active_tab: ActiveTab::Monitor,
            search_query: String::new(),
            show_system_apps: false,
            sort_by: SortColumn::Ram,
            selected_app: None,
            last_refresh: now.checked_sub(REFRESH_INTERVAL).unwrap_or(now),
            prev_sys_cpu: None,
            sys_cpu_percent: 0.0,
            sys_mem: None,
            cpu_history: VecDeque::with_capacity(HISTORY_LEN),
            ram_history: VecDeque::with_capacity(HISTORY_LEN),
            total_process_count: 0,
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
            "ztwk siap (Mode Administrator). Proses kritis Windows otomatis dilindungi."
        } else {
            "ztwk siap. Klik badge `Standar` di atas jika ingin menjalankan sebagai Administrator."
        });

        app.refresh_metrics(now);

        if let Some(first) = app.rows.iter().find(|r| !r.group.is_protected) {
            let exe = first.group.exe_name.clone();
            app.select_app(&exe);
        }

        if app.config.auto_start_watch && !app.config.watch_targets.is_empty() {
            app.start_watch();
        }

        app
    }

    /// Selects an application in the Monitor inspector and syncs its safe RAM recommendation.
    fn select_app(&mut self, exe_name: &str) {
        self.selected_app = Some(exe_name.to_string());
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
                    "Preset `Hemat Maks (Adaptive Hard)` dipilih — kunci RAM di background dengan anti-lag.",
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

        if let Ok(all_groups) = self.engine.list_app_groups(None, true) {
            self.total_process_count = all_groups.iter().map(AppGroup::process_count).sum();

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
            }
        }

        if let Some(ref tray) = self.tray {
            for cmd in tray.poll_commands() {
                match cmd {
                    TrayCommand::ShowWindow => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.refresh_metrics(Instant::now());
                    }
                    TrayCommand::GameBoost => {
                        // Already dispatched straight to worker thread; refresh UI metrics if visible.
                        self.refresh_metrics(Instant::now());
                    }
                    TrayCommand::Quit => {
                        self.allow_exit = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }
    }

    fn trim_app(&mut self, exe_name: &str) {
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
                    "[CACHE RAM] Butuh Administrator — klik tombol `Restart sbg Admin` di Pengaturan.",
                );
            }
            Err(err) => self.push_log(format!("[CACHE RAM] Gagal: {err}")),
        }
    }

    fn restart_as_admin(&mut self, ctx: &egui::Context) {
        match win32::relaunch_as_admin() {
            Ok(()) => {
                self.allow_exit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(err) => self.push_log(format!("Gagal restart sebagai Admin: {err}")),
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
    // Header & Footer
    // =========================================================================

    fn render_header(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        ui.horizontal(|ui| {
            // Left: Clean brand mark + Admin pill
            let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter()
                .circle_filled(dot_rect.center(), 4.5, Palette::ACCENT);
            ui.label(RichText::new("ztwk").strong().size(16.0));

            if self.is_admin {
                widgets::badge(ui, "ADMIN", Palette::SUCCESS);
            } else {
                let resp = ui
                    .add(
                        egui::Button::new(
                            RichText::new("Standar • Admin")
                                .size(11.0)
                                .color(Palette::WARNING),
                        )
                        .fill(Color32::from_rgba_unmultiplied(251, 191, 36, 20))
                        .stroke(egui::Stroke::new(
                            0.75_f32,
                            Color32::from_rgba_unmultiplied(251, 191, 36, 120),
                        )),
                    )
                    .on_hover_text("Klik untuk menjalankan ulang sebagai Administrator");
                if resp.clicked() {
                    self.restart_as_admin(ctx);
                }
            }

            if self.in_fullscreen_game {
                widgets::badge(ui, "GAME MODE", Palette::ACCENT);
            }

            ui.add_space(16.0);

            // Center: 3 clean minimalist tabs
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

            // Right: 2 minimalist quick actions
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("Tray")
                    .on_hover_text("Sembunyikan ke System Tray (Auto Hemat tetap berjalan)")
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }

                let boost_btn = egui::Button::new(
                    RichText::new("Boost RAM").strong().color(Color32::BLACK),
                )
                .fill(Palette::ACCENT);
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
            ui.label(RichText::new(latest).size(11.5).color(Palette::MUTED));

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(m) = self.sys_mem {
                    ui.label(
                        RichText::new(format!(
                            "Commit {} / {}",
                            format_bytes(m.commit_used_bytes),
                            format_bytes(m.commit_total_bytes),
                        ))
                        .size(11.5)
                        .color(Palette::MUTED),
                    );
                }
            });
        });
    }

    // =========================================================================
    // Tab 1: Monitor (Real-Time Dashboard + Clean App Table + Slim Inspector)
    // =========================================================================

    fn render_tab_monitor(&mut self, ui: &mut Ui) {
        // 1. Sleek 3-card telemetry strip
        ui.columns(3, |cols| {
            widgets::card_frame().show(&mut cols[0], |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("CPU").size(12.0).strong().color(Palette::MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:.1}%", self.sys_cpu_percent))
                                .strong()
                                .size(19.0)
                                .color(Palette::ACCENT),
                        );
                    });
                });
                ui.label(
                    RichText::new(format!(
                        "{} cores • {} proses",
                        self.logical_cores, self.total_process_count
                    ))
                    .size(11.0)
                    .color(Palette::MUTED),
                );
                ui.add_space(4.0);
                widgets::slim_bar(ui, self.sys_cpu_percent / 100.0, Palette::ACCENT);
                ui.add_space(5.0);
                widgets::sparkline(ui, &self.cpu_history, Palette::ACCENT, 30.0);
            });

            widgets::card_frame().show(&mut cols[1], |ui| {
                let (load, sub) = match self.sys_mem {
                    Some(m) => (
                        m.load_percent as f32,
                        format!(
                            "{} / {} • {} bebas",
                            format_bytes(m.used_bytes),
                            format_bytes(m.total_bytes),
                            format_bytes(m.available_bytes),
                        ),
                    ),
                    None => (0.0, "Membaca...".to_string()),
                };
                let color = widgets::load_color(load);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("RAM FISIK").size(12.0).strong().color(Palette::MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{load:.0}%"))
                                .strong()
                                .size(19.0)
                                .color(color),
                        );
                    });
                });
                ui.label(RichText::new(sub).size(11.0).color(Palette::MUTED));
                ui.add_space(4.0);
                widgets::slim_bar(ui, load / 100.0, color);
                ui.add_space(5.0);
                widgets::sparkline(ui, &self.ram_history, color, 30.0);
            });

            widgets::card_frame().show(&mut cols[2], |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("AUTO HEMAT")
                            .size(12.0)
                            .strong()
                            .color(Palette::MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.watch_running {
                            widgets::badge(ui, "AKTIF", Palette::SUCCESS);
                        } else {
                            widgets::badge(ui, "OFF", Palette::NEUTRAL);
                        }
                    });
                });
                ui.label(
                    RichText::new(format!(
                        "Dihemat sesi ini: {} • {} target",
                        format_bytes(self.session_saved_bytes),
                        self.config.watch_targets.len(),
                    ))
                    .size(11.5)
                    .color(Palette::MUTED),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if self.watch_running {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Hentikan").strong().color(Color32::WHITE),
                                )
                                .fill(Palette::DANGER),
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
                            .fill(Palette::SUCCESS),
                        )
                        .clicked()
                    {
                        self.start_watch();
                    }

                    if ui.button("Atur Mode ->").clicked() {
                        self.active_tab = ActiveTab::AutoHemat;
                    }
                });
            });
        });

        ui.add_space(10.0);

        // 2. Clean 2-column body: Spacious App Table (Left) + Single Focused Inspector (Right)
        let total_w = ui.available_width();
        let inspector_w = 295.0_f32.min(total_w * 0.34);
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
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .desired_width(180.0)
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

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.show_system_apps, "Sistem");
            });
        });

        ui.add_space(6.0);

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
                query.is_empty() || normalize_app_name(&row.group.exe_name).contains(&query)
            })
            .map(|(i, _)| i)
            .collect();

        widgets::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized(
                    [26.0, 18.0],
                    egui::Label::new(RichText::new("W").size(11.5).strong().color(Palette::MUTED)),
                )
                .on_hover_text("Centang untuk masukkan ke Auto Hemat");
                ui.add_sized(
                    [210.0, 18.0],
                    egui::Label::new(
                        RichText::new("APLIKASI").size(11.5).strong().color(Palette::MUTED),
                    ),
                );
                ui.add_sized(
                    [44.0, 18.0],
                    egui::Label::new(
                        RichText::new("PROC").size(11.5).strong().color(Palette::MUTED),
                    ),
                );
                ui.add_sized(
                    [56.0, 18.0],
                    egui::Label::new(
                        RichText::new("CPU").size(11.5).strong().color(Palette::MUTED),
                    ),
                );
                ui.add_sized(
                    [90.0, 18.0],
                    egui::Label::new(
                        RichText::new("RAM").size(11.5).strong().color(Palette::MUTED),
                    ),
                );
                ui.label(RichText::new("AKSI").size(11.5).strong().color(Palette::MUTED));
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt("monitor_table_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if visible.is_empty() {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("Tidak ada aplikasi yang cocok.")
                                .color(Palette::MUTED),
                        );
                        return;
                    }

                    for idx in visible {
                        let row = &self.rows[idx];
                        let exe = row.group.exe_name.clone();
                        let norm = normalize_app_name(&exe);
                        let is_selected = self.selected_app.as_deref() == Some(exe.as_str());
                        let is_protected = row.group.is_protected;

                        ui.horizontal(|ui| {
                            let mut watched = self.config.watch_targets.contains(&norm);
                            let cb_enabled = !is_protected && !self.watch_running;
                            if ui
                                .add_enabled(cb_enabled, egui::Checkbox::without_text(&mut watched))
                                .on_hover_text(if is_protected {
                                    "Proses sistem Windows dilindungi"
                                } else if self.watch_running {
                                    "Hentikan Auto Hemat dulu untuk mengubah target"
                                } else {
                                    "Tambahkan ke daftar Auto Hemat"
                                })
                                .changed()
                            {
                                if watched {
                                    self.config.watch_targets.insert(norm.clone());
                                    pending_select = Some(exe.clone());
                                } else {
                                    self.config.watch_targets.remove(&norm);
                                }
                                config_changed = true;
                            }

                            if ui
                                .add_sized(
                                    [210.0, 22.0],
                                    egui::SelectableLabel::new(
                                        is_selected,
                                        RichText::new(&exe).strong(),
                                    ),
                                )
                                .clicked()
                            {
                                pending_select = Some(exe.clone());
                            }

                            ui.add_sized(
                                [44.0, 22.0],
                                egui::Label::new(
                                    RichText::new(format!("{}", row.group.process_count()))
                                        .color(Palette::MUTED),
                                ),
                            );

                            let cpu_col = if row.cpu_percent >= 10.0 {
                                Palette::WARNING
                            } else {
                                Palette::MUTED
                            };
                            ui.add_sized(
                                [56.0, 22.0],
                                egui::Label::new(
                                    RichText::new(format!("{:.1}%", row.cpu_percent)).color(cpu_col),
                                ),
                            );

                            ui.add_sized(
                                [90.0, 22.0],
                                egui::Label::new(
                                    RichText::new(format_bytes(row.group.total_working_set_bytes))
                                        .strong(),
                                ),
                            );

                            if is_protected {
                                widgets::badge(ui, "SYSTEM", Palette::NEUTRAL);
                            } else {
                                if ui.small_button("Trim").clicked() {
                                    pending_trim = Some(exe.clone());
                                }
                                if row.group.is_foreground {
                                    widgets::badge(ui, "ACTIVE", Palette::SUCCESS);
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
                    .size(11.5)
                    .strong()
                    .color(Palette::MUTED),
            );
            ui.add_space(6.0);

            let selected = self
                .selected_app
                .as_ref()
                .and_then(|name| self.rows.iter().find(|r| r.group.exe_name == *name));

            let Some(row) = selected else {
                ui.label(
                    RichText::new("Pilih aplikasi di tabel kiri untuk Trim atau atur Limit RAM.")
                        .size(12.5)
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

            ui.label(RichText::new(&exe).strong().size(16.0));
            ui.label(
                RichText::new(format!(
                    "{procs} proses • WS {} • Private {}",
                    format_bytes(ws),
                    format_bytes(priv_mem)
                ))
                .size(11.5)
                .color(Palette::MUTED),
            );

            if protected {
                ui.add_space(10.0);
                widgets::badge(ui, "PROSES SISTEM DILINDUNGI", Palette::NEUTRAL);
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
                .min_size(egui::vec2(cols[0].available_width(), 28.0));
                if cols[0].add(trim_btn).clicked() {
                    self.trim_app(&exe);
                    self.refresh_metrics(Instant::now());
                }

                let reset_btn = egui::Button::new("Reset Default")
                    .min_size(egui::vec2(cols[1].available_width(), 28.0));
                if cols[1].add(reset_btn).clicked() {
                    self.reset_app(&exe);
                    self.refresh_metrics(Instant::now());
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            ui.label(RichText::new("Limit RAM Manual").strong().size(13.0));
            ui.label(
                RichText::new(format!(
                    "Batas aman: Hard >= {safe_hard_mb} MiB • Soft ~{rec_soft_mb} MiB"
                ))
                .size(11.0)
                .color(Palette::SUCCESS),
            );
            ui.add_space(6.0);

            let prev_mode = self.limit_mode;
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.limit_mode, LimitMode::Soft, "Soft (Aman)");
                ui.radio_value(&mut self.limit_mode, LimitMode::Hard, "Hard (Anti-Lag)");
            });
            if self.limit_mode != prev_mode {
                self.limit_max_mb = match self.limit_mode {
                    LimitMode::Hard => safe_hard_mb,
                    LimitMode::Soft => rec_soft_mb,
                };
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Batas (MiB):");
                ui.add(
                    egui::DragValue::new(&mut self.limit_max_mb)
                        .range(16..=8192)
                        .speed(8),
                );
                if ui.small_button("Pakai Aman").clicked() {
                    self.limit_max_mb = match self.limit_mode {
                        LimitMode::Hard => safe_hard_mb,
                        LimitMode::Soft => rec_soft_mb,
                    };
                }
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
                ui.label("Prioritas:");
                egui::ComboBox::from_id_salt("inspector_prio")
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

            ui.add_space(10.0);
            let apply_btn = egui::Button::new(
                RichText::new("Terapkan Limit").strong().color(Color32::BLACK),
            )
            .fill(Palette::ACCENT)
            .min_size(egui::vec2(ui.available_width(), 28.0));
            if ui.add(apply_btn).clicked() {
                self.apply_limit_selected(&exe);
                self.refresh_metrics(Instant::now());
            }
        });
    }

    // =========================================================================
    // Tab 2: Auto Hemat (Simple 1-Click Presets + Target Chips + Smart Watch)
    // =========================================================================

    fn render_tab_auto_hemat(&mut self, ui: &mut Ui) {
        let editable = !self.watch_running;
        let active_preset = self.current_preset();
        let mut config_changed = false;

        egui::ScrollArea::vertical()
            .id_salt("auto_hemat_scroll")
            .show(ui, |ui| {
                // Step 1: 3 Clear Preset Cards
                ui.label(
                    RichText::new("1. Pilih Profil Hemat RAM")
                        .strong()
                        .size(14.0),
                );
                ui.add_space(6.0);

                ui.add_enabled_ui(editable, |ui| {
                    ui.columns(3, |cols| {
                        widgets::preset_card_frame(
                            active_preset == WatchPreset::Safe,
                            Palette::SUCCESS,
                        )
                        .show(&mut cols[0], |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Hemat Aman").strong().size(14.5));
                                widgets::badge(ui, "SOFT", Palette::SUCCESS);
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Paling halus untuk pemakaian harian. RAM dipangkas lembut saat idle di background.",
                                )
                                .size(11.5)
                                .color(Palette::MUTED),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add_sized([ui.available_width(), 26.0], egui::Button::new("Pilih Profil"))
                                .clicked()
                            {
                                self.apply_preset(WatchPreset::Safe);
                            }
                        });

                        widgets::preset_card_frame(
                            active_preset == WatchPreset::AdaptiveHard,
                            Palette::ACCENT,
                        )
                        .show(&mut cols[1], |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Hemat Maks").strong().size(14.5));
                                widgets::badge(ui, "ADAPTIVE HARD", Palette::ACCENT);
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Kunci RAM ketat di background (batas aman anti-lag), lepas total saat kamu pakai.",
                                )
                                .size(11.5)
                                .color(Palette::MUTED),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add_sized([ui.available_width(), 26.0], egui::Button::new("Pilih Profil"))
                                .clicked()
                            {
                                self.apply_preset(WatchPreset::AdaptiveHard);
                            }
                        });

                        widgets::preset_card_frame(
                            active_preset == WatchPreset::Gaming,
                            Palette::WARNING,
                        )
                        .show(&mut cols[2], |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Mode Gaming").strong().size(14.5));
                                widgets::badge(ui, "AUTO BOOST", Palette::WARNING);
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Adaptive Hard + otomatis Boost semua app background saat kamu buka game fullscreen.",
                                )
                                .size(11.5)
                                .color(Palette::MUTED),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add_sized([ui.available_width(), 26.0], egui::Button::new("Pilih Profil"))
                                .clicked()
                            {
                                self.apply_preset(WatchPreset::Gaming);
                            }
                        });
                    });
                });

                ui.add_space(12.0);

                // Step 2: Target Apps Chip Selector
                ui.label(
                    RichText::new("2. Aplikasi yang Dijaga")
                        .strong()
                        .size(14.0),
                );
                ui.add_space(6.0);

                widgets::card_frame().show(ui, |ui| {
                    let targets: Vec<String> = self.config.watch_targets.iter().cloned().collect();
                    let mut remove_target: Option<String> = None;

                    if targets.is_empty() {
                        ui.label(
                            RichText::new(
                                "Belum ada target dipilih. Klik salah satu aplikasi di bawah untuk menambahkannya:",
                            )
                            .size(12.0)
                            .color(Palette::WARNING),
                        );
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for target in &targets {
                                let label = if editable {
                                    format!("{target}  x")
                                } else {
                                    target.clone()
                                };
                                let chip = egui::Button::new(
                                    RichText::new(label).strong().color(Palette::TEXT_PRIMARY),
                                )
                                .fill(Color32::from_rgba_unmultiplied(96, 165, 250, 32))
                                .stroke(egui::Stroke::new(1.0_f32, Palette::ACCENT));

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
                        // Show top 6 currently running non-watched apps as 1-click "+ Add" chips.
                        let suggestions: Vec<(String, String)> = self
                            .rows
                            .iter()
                            .filter(|r| !r.group.is_protected)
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
                                RichText::new("Tambah cepat dari aplikasi berjalan:")
                                    .size(11.5)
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

                ui.add_space(12.0);

                // Step 3: Start/Stop + Optional Advanced Settings
                widgets::card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(if self.watch_running {
                                    "Auto Hemat sedang berjalan di background"
                                } else {
                                    "Siap menghemat RAM otomatis"
                                })
                                .strong()
                                .size(14.0),
                            );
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
                                .size(11.5)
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
                                .min_size(egui::vec2(210.0, 34.0));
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
                                .min_size(egui::vec2(210.0, 34.0));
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

    // =========================================================================
    // Tab 3: Pengaturan (Automation, System Tools & Full Activity Log)
    // =========================================================================

    fn render_tab_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let mut config_changed = false;

        ui.columns(2, |cols| {
            widgets::card_frame().show(&mut cols[0], |ui| {
                ui.label(RichText::new("OTOMASI & TRAY").strong().size(13.0));
                ui.add_space(6.0);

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
                ui.label(RichText::new("ALAT SISTEM & PROFIL").strong().size(13.0));
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    if ui.button("Bersihkan Cache RAM (Standby)").clicked() {
                        self.run_standby_cleaner();
                        self.refresh_metrics(Instant::now());
                    }
                    if !self.is_admin && ui.button("Restart sbg Admin").clicked() {
                        self.restart_as_admin(ctx);
                    }
                });

                ui.add_space(8.0);
                if let Some(path) = UserConfig::default_path() {
                    ui.label(
                        RichText::new(format!("Profil tersimpan otomatis di:\n{}", path.display()))
                            .size(11.5)
                            .color(Palette::MUTED),
                    );
                }
            });
        });

        ui.add_space(10.0);

        widgets::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("LOG AKTIVITAS").strong().size(13.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Bersihkan Log").clicked() {
                        self.logs.clear();
                    }
                });
            });
            ui.separator();

            egui::ScrollArea::vertical()
                .id_salt("settings_log_scroll")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in &self.logs {
                        ui.label(RichText::new(line).monospace().size(11.5));
                    }
                });
        });

        if config_changed {
            self.save_config();
        }
    }
}

impl eframe::App for ZtwkGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background_events(ctx);

        // Close-to-tray intercept unless exiting explicitly via Tray -> Keluar or Restart as Admin.
        if ctx.input(|i| i.viewport().close_requested())
            && self.config.minimize_to_tray
            && !self.allow_exit
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        let now = Instant::now();
        if now.duration_since(self.last_refresh) >= REFRESH_INTERVAL {
            self.refresh_metrics(now);
        }

        // Gentle 1 Hz refresh while visible; zero idle GPU spinning.
        ctx.request_repaint_after(REFRESH_INTERVAL);

        egui::TopBottomPanel::top("header_panel")
            .frame(
                egui::Frame::new()
                    .fill(Palette::SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, Palette::BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ctx, |ui| self.render_header(ctx, ui));

        egui::TopBottomPanel::bottom("footer_panel")
            .frame(
                egui::Frame::new()
                    .fill(Palette::SURFACE)
                    .stroke(egui::Stroke::new(1.0_f32, Palette::BORDER))
                    .inner_margin(egui::Margin::symmetric(14, 6)),
            )
            .show(ctx, |ui| self.render_footer(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Palette::BG_BASE)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| match self.active_tab {
                ActiveTab::Monitor => self.render_tab_monitor(ui),
                ActiveTab::AutoHemat => self.render_tab_auto_hemat(ui),
                ActiveTab::Pengaturan => self.render_tab_settings(ctx, ui),
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_config();
        // Cleanly stop worker (restores all tweaked processes) and remove tray icon immediately.
        self.worker.shutdown();
        self.tray.take();
    }
}

fn push_history(buf: &mut VecDeque<f32>, value: f32) {
    if buf.len() >= HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(value.clamp(0.0, 100.0));
}
