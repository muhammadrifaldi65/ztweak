//! Pure Win32 System Tray controller for `ztwk-gui`.
//!
//! Runs a tiny hidden message-only window (`HWND_MESSAGE`) on a dedicated background
//! thread with zero extra crate dependencies.
//!
//! # Reliability Notes
//! - Uses `TPM_RETURNCMD | TPM_NONOTIFY` with `TrackPopupMenu` so menu selections are
//!   returned synchronously and never lost by `HWND_MESSAGE` routing quirks.
//! - Uses direct Win32 `ShowWindow` / `SetForegroundWindow` / `PostMessageW(WM_CLOSE)`
//!   on the real `eframe` main window `HWND` so `Buka Dashboard` and `Keluar` always
//!   respond instantaneously even when `eframe`'s paint loop is paused while hidden.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use eframe::egui;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HWND_MESSAGE, IDI_APPLICATION,
    LoadIconW, MF_SEPARATOR, MF_STRING, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
    PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE, SW_RESTORE, SW_SHOW,
    SetForegroundWindow, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TrackPopupMenu, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_USER, WNDCLASSW,
};

use crate::icon;
use crate::worker::WorkerCommand;

pub const TRAY_WINDOW_CLASS: &str = "ZtwkTrayHiddenWindow";
const WM_TRAY_ICON: u32 = WM_USER + 1;
/// Custom message posted by a second `ztwk-gui.exe` launch to wake the existing window.
pub const WM_SHOW_EXISTING: u32 = WM_USER + 2;
const TRAY_ICON_ID: u32 = 1;

const MENU_SHOW: usize = 1001;
const MENU_BOOST: usize = 1002;
const MENU_QUIT: usize = 1003;

/// User actions triggered from the Windows System Tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    GameBoost,
    Quit,
}

struct TrayShared {
    tx: mpsc::Sender<TrayCommand>,
    worker_tx: mpsc::Sender<WorkerCommand>,
    ctx: egui::Context,
    /// Native `HWND` of the main `eframe` window (0 until captured on first frame).
    main_hwnd: AtomicIsize,
    /// Shared exit flag set to `true` before posting `WM_CLOSE` so close-to-tray never cancels Quit.
    allow_exit: Arc<AtomicBool>,
}

static TRAY_SHARED: OnceLock<TrayShared> = OnceLock::new();

/// RAII handle to the active System Tray thread. Automatically removes the tray icon
/// and closes the hidden message window when dropped.
pub struct TrayController {
    rx: mpsc::Receiver<TrayCommand>,
    tray_hwnd: Arc<AtomicIsize>,
}

impl TrayController {
    /// Spawns the native Windows System Tray icon and returns a controller for polling events.
    pub fn start(
        ctx: egui::Context,
        worker_tx: mpsc::Sender<WorkerCommand>,
        allow_exit: Arc<AtomicBool>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = TRAY_SHARED.set(TrayShared {
            tx,
            worker_tx,
            ctx,
            main_hwnd: AtomicIsize::new(0),
            allow_exit,
        });
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let thread_hwnd = Arc::clone(&hwnd_slot);

        let _ = thread::Builder::new()
            .name("ztwk-tray".to_string())
            .spawn(move || run_tray_message_loop(thread_hwnd));

        Self {
            rx,
            tray_hwnd: hwnd_slot,
        }
    }

    /// Registers the native Win32 `HWND` of the main `eframe` window so tray actions
    /// can show, hide, focus, and close it reliably at the OS level.
    pub fn set_main_hwnd(&self, hwnd: isize) {
        if let Some(shared) = TRAY_SHARED.get() {
            shared.main_hwnd.store(hwnd, Ordering::SeqCst);
        }
    }

    /// Hides the main GUI window cleanly to the System Tray.
    pub fn hide_main_window(&self, ctx: &egui::Context) {
        if let Some(shared) = TRAY_SHARED.get() {
            let raw = shared.main_hwnd.load(Ordering::SeqCst);
            if raw != 0 {
                // SAFETY: `raw` is our own verified top-level `eframe` window `HWND`.
                unsafe {
                    ShowWindow(raw as HWND, SW_HIDE);
                }
                return;
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// Drains any pending commands triggered from the tray icon without blocking.
    pub fn poll_commands(&self) -> Vec<TrayCommand> {
        let mut cmds = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            cmds.push(cmd);
        }
        cmds
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        let raw_hwnd = self.tray_hwnd.swap(0, Ordering::SeqCst);
        if raw_hwnd != 0 {
            // SAFETY: Posts `WM_CLOSE` to our own message-only window so `NIM_DELETE` runs cleanly.
            unsafe {
                PostMessageW(raw_hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
    }
}

fn encode_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn emit_tray_command(cmd: TrayCommand) {
    let Some(shared) = TRAY_SHARED.get() else {
        return;
    };

    let main_hwnd = shared.main_hwnd.load(Ordering::SeqCst) as HWND;

    match cmd {
        TrayCommand::ShowWindow => {
            if !main_hwnd.is_null() {
                // SAFETY: Directly shows, un-minimizes, and focuses our own verified main window.
                unsafe {
                    ShowWindow(main_hwnd, SW_SHOW);
                    ShowWindow(main_hwnd, SW_RESTORE);
                    SetForegroundWindow(main_hwnd);
                }
            } else {
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                shared.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            let _ = shared.tx.send(cmd);
            shared.ctx.request_repaint();
        }
        TrayCommand::GameBoost => {
            // Execute immediately on the background worker even while GUI is hidden in tray!
            let _ = shared.worker_tx.send(WorkerCommand::TriggerGameBoost);
            let _ = shared.tx.send(cmd);
            shared.ctx.request_repaint();
        }
        TrayCommand::Quit => {
            // Set `allow_exit` BEFORE posting WM_CLOSE so close-to-tray never cancels Quit!
            shared.allow_exit.store(true, Ordering::SeqCst);
            let _ = shared.tx.send(cmd);

            if !main_hwnd.is_null() {
                // SAFETY: Wakes the main window and posts `WM_CLOSE` so `eframe::on_exit` runs cleanly.
                unsafe {
                    ShowWindow(main_hwnd, SW_SHOW);
                    PostMessageW(main_hwnd, WM_CLOSE, 0, 0);
                }
            } else {
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                shared.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            shared.ctx.request_repaint();
        }
    }
}

fn run_tray_message_loop(hwnd_slot: Arc<AtomicIsize>) {
    let class_name = encode_utf16(TRAY_WINDOW_CLASS);

    // SAFETY: Standard Win32 message-only window creation and tray registration.
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = zeroed();
        wc.lpfnWndProc = Some(tray_wnd_proc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }

        hwnd_slot.store(hwnd as isize, Ordering::SeqCst);

        let custom_icon = icon::build_win32_hicon();
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = if custom_icon.is_null() {
            LoadIconW(null_mut(), IDI_APPLICATION)
        } else {
            custom_icon
        };

        let tip = encode_utf16("ZTWK — Smart Windows RAM Tweaker");
        let copy_len = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Remove tray icon and destroy custom HICON cleanly on thread exit.
        Shell_NotifyIconW(NIM_DELETE, &nid);
        if !custom_icon.is_null() {
            DestroyIcon(custom_icon);
        }
        hwnd_slot.store(0, Ordering::SeqCst);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let mouse_event = (lparam as u32) & 0xFFFF;
            match mouse_event {
                WM_LBUTTONUP => {
                    emit_tray_command(TrayCommand::ShowWindow);
                }
                WM_RBUTTONUP => {
                    // SAFETY: Displays a synchronous Win32 popup menu and returns the chosen ID.
                    let selected = unsafe { show_context_menu(hwnd) };
                    match selected {
                        MENU_SHOW => emit_tray_command(TrayCommand::ShowWindow),
                        MENU_BOOST => emit_tray_command(TrayCommand::GameBoost),
                        MENU_QUIT => emit_tray_command(TrayCommand::Quit),
                        _ => {}
                    }
                }
                _ => {}
            }
            0
        }
        WM_SHOW_EXISTING => {
            emit_tray_command(TrayCommand::ShowWindow);
            0
        }
        WM_POWERBROADCAST => {
            let event = wparam as u32;
            if (event == PBT_APMRESUMEAUTOMATIC || event == PBT_APMRESUMESUSPEND)
                && let Some(shared) = TRAY_SHARED.get()
            {
                let _ = shared.worker_tx.send(WorkerCommand::PowerResumed);
            }
            1
        }
        WM_CLOSE => {
            // SAFETY: Destroys our own hidden window.
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: Exits this thread's `GetMessageW` loop.
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: Delegates unhandled messages to default Win32 handler.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Shows the native right-click popup menu and synchronously returns the selected `MENU_*` ID
/// (or `0` if the user clicked outside to cancel).
unsafe fn show_context_menu(hwnd: HWND) -> usize {
    // SAFETY: Creates and displays a temporary Win32 popup menu, then destroys it cleanly.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return 0;
        }

        let label_show = encode_utf16("Buka Dashboard ztwk");
        let label_boost = encode_utf16("Game Boost (Trim Background)");
        // Double `&&` renders a literal `&` in Win32 menu strings.
        let label_quit = encode_utf16("Keluar && Pulihkan Semua");

        AppendMenuW(menu, MF_STRING, MENU_SHOW, label_show.as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_BOOST, label_boost.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, label_quit.as_ptr());

        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);

        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as usize;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        cmd
    }
}
