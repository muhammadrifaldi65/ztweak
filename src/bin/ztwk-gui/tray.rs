//! Pure Win32 System Tray controller for `ztwk-gui`.
//!
//! Runs a tiny hidden message-only window (`HWND_MESSAGE`) on a dedicated background
//! thread with zero extra crate dependencies. Left-click restores the dashboard
//! immediately; right-click opens a native Windows menu (`Buka Dashboard`,
//! `Game Boost Sekarang`, `Keluar`).

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use eframe::egui;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, HWND_MESSAGE, IDI_APPLICATION, LoadIconW,
    MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, TranslateMessage,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_USER, WNDCLASSW,
};

use crate::worker::WorkerCommand;

const WM_TRAY_ICON: u32 = WM_USER + 1;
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
}

static TRAY_SHARED: OnceLock<TrayShared> = OnceLock::new();

/// RAII handle to the active System Tray thread. Automatically removes the tray icon
/// and closes the hidden message window when dropped.
pub struct TrayController {
    rx: mpsc::Receiver<TrayCommand>,
    hwnd: Arc<AtomicIsize>,
}

impl TrayController {
    /// Spawns the native Windows System Tray icon and returns a controller for polling events.
    pub fn start(ctx: egui::Context, worker_tx: mpsc::Sender<WorkerCommand>) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = TRAY_SHARED.set(TrayShared { tx, worker_tx, ctx });
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let thread_hwnd = Arc::clone(&hwnd_slot);

        let _ = thread::Builder::new()
            .name("ztwk-tray".to_string())
            .spawn(move || run_tray_message_loop(thread_hwnd));

        Self {
            rx,
            hwnd: hwnd_slot,
        }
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
        let raw_hwnd = self.hwnd.swap(0, Ordering::SeqCst);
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
    if let Some(shared) = TRAY_SHARED.get() {
        let _ = shared.tx.send(cmd);

        match cmd {
            TrayCommand::ShowWindow => {
                // Wake & restore the viewport directly so hidden windows reappear immediately.
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                shared.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            TrayCommand::Quit => {
                shared
                    .ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
                shared.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            TrayCommand::GameBoost => {
                // Execute immediately on the background worker even while GUI is hidden in tray!
                let _ = shared.worker_tx.send(WorkerCommand::TriggerGameBoost);
            }
        }

        shared.ctx.request_repaint();
    }
}

fn run_tray_message_loop(hwnd_slot: Arc<AtomicIsize>) {
    let class_name = encode_utf16("ZtwkTrayHiddenWindow");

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

        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);

        let tip = encode_utf16("ztwk — Smart Windows RAM Tweaker");
        let copy_len = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Remove tray icon cleanly on thread exit so no ghost icon remains.
        Shell_NotifyIconW(NIM_DELETE, &nid);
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
                // Single left-click restores the window cleanly without double-firing on double-click.
                WM_LBUTTONUP => {
                    emit_tray_command(TrayCommand::ShowWindow);
                }
                WM_RBUTTONUP => {
                    // SAFETY: Displays a native Win32 popup menu at the cursor position.
                    unsafe { show_context_menu(hwnd) };
                }
                _ => {}
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                MENU_SHOW => emit_tray_command(TrayCommand::ShowWindow),
                MENU_BOOST => emit_tray_command(TrayCommand::GameBoost),
                MENU_QUIT => emit_tray_command(TrayCommand::Quit),
                _ => {}
            }
            0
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

unsafe fn show_context_menu(hwnd: HWND) {
    // SAFETY: Creates and shows a temporary Win32 popup menu, then destroys it.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }

        let label_show = encode_utf16("Buka Dashboard ztwk");
        let label_boost = encode_utf16("Game Boost (Trim Background)");
        let label_quit = encode_utf16("Keluar & Pulihkan Semua");

        AppendMenuW(menu, MF_STRING, MENU_SHOW, label_show.as_ptr());
        AppendMenuW(menu, MF_STRING, MENU_BOOST, label_boost.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, label_quit.as_ptr());

        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);

        // Required by Windows so clicking outside closes the tray popup menu properly.
        SetForegroundWindow(hwnd);
        TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        // Microsoft Docs requirement: post WM_NULL after TrackPopupMenu so subsequent
        // task-switch clicks dismiss the popup reliably.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}
