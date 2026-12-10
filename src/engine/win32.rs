//! Safe Rust wrappers around Windows (Win32) memory management APIs.
//!
//! # Architecture & Safety Note
//! All `unsafe` FFI calls are strictly isolated inside this module. Every OS handle
//! is wrapped in [`OwnedHandle`] (RAII) so handles are guaranteed to be closed via
//! `CloseHandle` when dropped, even on early error returns.

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    BOOL, CloseHandle, ERROR_ALREADY_EXISTS, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, FILETIME,
    GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LUID, RECT,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, GetTokenInformation, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Console::{
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetStdHandle, STD_OUTPUT_HANDLE,
    SetConsoleMode, SetConsoleOutputCP,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{GetProcessWorkingSetSizeEx, SetProcessWorkingSetSizeEx};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CreateMutexW, GetCurrentProcess, GetPriorityClass,
    GetProcessInformation, GetProcessTimes, GetSystemTimes, MEMORY_PRIORITY_INFORMATION,
    NORMAL_PRIORITY_CLASS, OpenProcess, OpenProcessToken,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_QUOTA, ProcessMemoryPriority, ProcessPowerThrottling, SetPriorityClass,
    SetProcessInformation,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GW_OWNER, GetClassNameW, GetForegroundWindow,
    GetWindow, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId, HWND_MESSAGE,
    IsWindowVisible, PostMessageW, SW_SHOWNORMAL,
};

use crate::engine::models::{
    LimitMode, MemoryPriority, PowerStatus, ProcessInfo, ProcessMemoryMetrics, ProcessTimes,
    StartupEntry, SystemCpuTimes, SystemMemoryStatus, WorkingSetLimit,
};
use crate::error::{Result, ZtwkError};

// Win32 `SetProcessWorkingSetSizeEx` quota flags (from `winnt.h`).
const QUOTA_LIMITS_HARDWS_MIN_ENABLE: u32 = 0x0000_0001;
const QUOTA_LIMITS_HARDWS_MIN_DISABLE: u32 = 0x0000_0002;
const QUOTA_LIMITS_HARDWS_MAX_ENABLE: u32 = 0x0000_0004;
const QUOTA_LIMITS_HARDWS_MAX_DISABLE: u32 = 0x0000_0008;

/// Minimum safe working set size accepted by Windows (1 MiB).
const MIN_SAFE_WS_BYTES: usize = 1024 * 1024;

/// RAII wrapper around a Win32 `HANDLE` that automatically calls `CloseHandle` on drop.
struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Opens a process handle with the requested Win32 access mask.
    fn open_process(pid: u32, access: u32, operation: &'static str) -> Result<Self> {
        // SAFETY: `OpenProcess` is a standard Win32 call; a null return indicates failure.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return Err(last_win32_error(operation));
        }
        Ok(Self(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is a valid owned OS handle acquired from Win32.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Captures the last Win32 error code into a typed [`ZtwkError`].
fn last_win32_error(operation: &'static str) -> ZtwkError {
    // SAFETY: `GetLastError` reads thread-local error state and has no preconditions.
    let code = unsafe { GetLastError() };
    ZtwkError::Win32 { operation, code }
}

/// Converts a Win32 `FILETIME` (two `u32` halves) into a 64-bit 100-nanosecond tick count.
fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Queries system-wide physical RAM capacity and current utilization.
pub fn query_system_memory() -> Result<SystemMemoryStatus> {
    // SAFETY: `MEMORYSTATUSEX` is a plain C struct; `dwLength` must be set before the call.
    let mut status: MEMORYSTATUSEX = unsafe { zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;

    // SAFETY: `status` is properly initialized with its exact byte size.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        return Err(last_win32_error("GlobalMemoryStatusEx"));
    }

    let total_bytes = status.ullTotalPhys;
    let available_bytes = status.ullAvailPhys;
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let commit_total_bytes = status.ullTotalPageFile;
    let commit_used_bytes = commit_total_bytes.saturating_sub(status.ullAvailPageFile);

    Ok(SystemMemoryStatus {
        total_bytes,
        available_bytes,
        used_bytes,
        load_percent: status.dwMemoryLoad,
        commit_total_bytes,
        commit_used_bytes,
    })
}

/// Queries system-wide cumulative idle, kernel, and user CPU ticks via `GetSystemTimes`.
pub fn query_system_cpu_times() -> Result<SystemCpuTimes> {
    // SAFETY: `FILETIME` is a plain C struct of two `u32` fields.
    let mut idle: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };

    // SAFETY: All three output pointers are valid mutable references.
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(last_win32_error("GetSystemTimes"));
    }

    Ok(SystemCpuTimes {
        idle_100ns: filetime_to_u64(idle),
        kernel_100ns: filetime_to_u64(kernel),
        user_100ns: filetime_to_u64(user),
    })
}

/// Returns the PID owning the currently focused foreground window, if any.
pub fn foreground_pid() -> Option<u32> {
    // SAFETY: `GetForegroundWindow` returns either a valid HWND or null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is non-null and `pid` is a valid mutable pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }

    if pid == 0 { None } else { Some(pid) }
}

/// Returns the set of PIDs that currently own at least one real, visible top-level desktop window.
///
/// Filters out invisible helper windows, zero-sized message windows (e.g. closed Chrome
/// running silently in background), owned toolbars, and Windows shell desktop hosts so the
/// UI can show only applications the user actually has open.
pub fn visible_window_pids() -> HashSet<u32> {
    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is a valid mutable pointer to our local `HashSet<u32>` for the duration of `EnumWindows`.
        unsafe {
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            // Skip owned helper/popup windows; real desktop apps have top-level unowned windows.
            if !GetWindow(hwnd, GW_OWNER).is_null() {
                return 1;
            }
            // Must have a non-empty window title.
            if GetWindowTextLengthW(hwnd) <= 0 {
                return 1;
            }
            // Skip zero-sized hidden/message-only windows.
            let mut rect: RECT = zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return 1;
            }
            if (rect.right - rect.left) <= 0 || (rect.bottom - rect.top) <= 0 {
                return 1;
            }
            // Ignore desktop shell classes.
            let mut class_buf = [0u16; 64];
            let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
            if class_len > 0 {
                let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
                if matches!(
                    class_name.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ) {
                    return 1;
                }
            }

            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                let set = &mut *(lparam as *mut HashSet<u32>);
                set.insert(pid);
            }
            1
        }
    }

    let mut pids: HashSet<u32> = HashSet::new();
    // SAFETY: `EnumWindows` synchronously invokes `enum_proc` before returning, so `&mut pids` remains valid.
    unsafe {
        EnumWindows(Some(enum_proc), (&mut pids as *mut HashSet<u32>) as LPARAM);
    }
    pids
}

/// Queries working set, private bytes, and page fault count for a single process.
pub fn query_process_memory(pid: u32) -> Result<ProcessMemoryMetrics> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;
    query_process_memory_handle(handle.raw())
}

fn query_process_memory_handle(handle: HANDLE) -> Result<ProcessMemoryMetrics> {
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` is a plain C struct; `cb` specifies its size.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { zeroed() };
    counters.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;

    // SAFETY: `K32GetProcessMemoryInfo` accepts a pointer to `PROCESS_MEMORY_COUNTERS_EX`
    // cast to `*mut PROCESS_MEMORY_COUNTERS` when `cb` equals `size_of::<PROCESS_MEMORY_COUNTERS_EX>()`.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            handle,
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };

    if ok == 0 {
        return Err(last_win32_error("K32GetProcessMemoryInfo"));
    }

    Ok(ProcessMemoryMetrics {
        working_set_bytes: counters.WorkingSetSize as u64,
        private_bytes: counters.PrivateUsage as u64,
        page_fault_count: counters.PageFaultCount as u64,
    })
}

/// Queries creation timestamp and cumulative CPU time for a single process.
///
/// The creation timestamp uniquely identifies a process instance even if Windows
/// later recycles the same PID for a different program.
pub fn query_process_times(pid: u32) -> Result<ProcessTimes> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;
    query_process_times_handle(handle.raw())
}

fn query_process_times_handle(handle: HANDLE) -> Result<ProcessTimes> {
    // SAFETY: `FILETIME` is a plain C struct of two `u32` fields.
    let mut creation: FILETIME = unsafe { zeroed() };
    let mut exit: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };

    // SAFETY: All four output pointers are valid mutable references.
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(last_win32_error("GetProcessTimes"));
    }

    Ok(ProcessTimes {
        creation_time_100ns: filetime_to_u64(creation),
        cpu_time_100ns: filetime_to_u64(kernel).saturating_add(filetime_to_u64(user)),
    })
}

/// Queries the current working set limits and quota flags of a process.
pub fn query_working_set_limit(pid: u32) -> Result<WorkingSetLimit> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;

    let mut min_bytes: usize = 0;
    let mut max_bytes: usize = 0;
    let mut flags: u32 = 0;

    // SAFETY: All three output pointers are valid mutable references.
    let ok = unsafe {
        GetProcessWorkingSetSizeEx(handle.raw(), &mut min_bytes, &mut max_bytes, &mut flags)
    };
    if ok == 0 {
        return Err(last_win32_error("GetProcessWorkingSetSizeEx"));
    }

    Ok(WorkingSetLimit {
        min_bytes,
        max_bytes,
        flags,
    })
}

/// Queries the current Windows Memory Priority of a process.
pub fn query_memory_priority(pid: u32) -> Result<MemoryPriority> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;

    // SAFETY: `MEMORY_PRIORITY_INFORMATION` is a plain C struct containing a single `u32`.
    let mut info: MEMORY_PRIORITY_INFORMATION = unsafe { zeroed() };

    // SAFETY: `info` matches `ProcessMemoryPriority` and its exact byte size is passed.
    let ok = unsafe {
        GetProcessInformation(
            handle.raw(),
            ProcessMemoryPriority,
            (&mut info as *mut MEMORY_PRIORITY_INFORMATION).cast::<c_void>(),
            size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_win32_error("GetProcessInformation(MemoryPriority)"));
    }

    Ok(MemoryPriority::from_win32(info.MemoryPriority).unwrap_or(MemoryPriority::Normal))
}

/// Enumerates all running Windows processes along with memory and timing metrics.
///
/// Opens each process at most once per enumeration pass for efficiency. Protected
/// kernel/system processes that reject `PROCESS_QUERY_LIMITED_INFORMATION` still
/// appear with zeroed metrics rather than aborting enumeration.
pub fn list_processes() -> Result<Vec<ProcessInfo>> {
    // SAFETY: Creates a read-only snapshot of the process table.
    let raw_snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw_snapshot == INVALID_HANDLE_VALUE || raw_snapshot.is_null() {
        return Err(last_win32_error("CreateToolhelp32Snapshot"));
    }
    let snapshot = OwnedHandle(raw_snapshot);

    // SAFETY: `PROCESSENTRY32W` is a plain C struct; `dwSize` must be initialized.
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

    // SAFETY: `snapshot` is valid and `entry.dwSize` is initialized.
    let mut has_entry = unsafe { Process32FirstW(snapshot.raw(), &mut entry) } != 0;
    let mut processes = Vec::with_capacity(256);

    while has_entry {
        let pid = entry.th32ProcessID;
        if pid != 0 {
            let exe_name = decode_utf16_null_terminated(&entry.szExeFile);
            let (mem, times) = OwnedHandle::open_process(
                pid,
                PROCESS_QUERY_LIMITED_INFORMATION,
                "OpenProcess(QUERY_LIMITED_INFORMATION)",
            )
            .map(|h| {
                let mem = query_process_memory_handle(h.raw()).unwrap_or_default();
                let times = query_process_times_handle(h.raw()).unwrap_or_default();
                (mem, times)
            })
            .unwrap_or_default();

            processes.push(ProcessInfo {
                pid,
                parent_pid: entry.th32ParentProcessID,
                exe_name,
                working_set_bytes: mem.working_set_bytes,
                private_bytes: mem.private_bytes,
                page_fault_count: mem.page_fault_count,
                creation_time_100ns: times.creation_time_100ns,
                cpu_time_100ns: times.cpu_time_100ns,
            });
        }

        // SAFETY: Advances iteration over the same valid snapshot.
        has_entry = unsafe { Process32NextW(snapshot.raw(), &mut entry) } != 0;
    }

    Ok(processes)
}

/// Asks Windows to trim unused pages from the process's working set into the Standby List.
///
/// Passing `(usize::MAX, usize::MAX, 0)` to `SetProcessWorkingSetSizeEx` is the official
/// documented Win32 way to empty a process's working set without imposing permanent hard limits.
pub fn trim_working_set(pid: u32) -> Result<()> {
    let handle = OwnedHandle::open_process(pid, PROCESS_SET_QUOTA, "OpenProcess(SET_QUOTA)")?;

    // SAFETY: `usize::MAX` maps directly to `(SIZE_T)-1` in the Win32 specification.
    let ok = unsafe { SetProcessWorkingSetSizeEx(handle.raw(), usize::MAX, usize::MAX, 0) };
    if ok == 0 {
        return Err(last_win32_error("SetProcessWorkingSetSizeEx(trim)"));
    }

    Ok(())
}

/// Applies a Soft or Hard working set limit to a single process.
///
/// - [`LimitMode::Soft`]: Sets `QUOTA_LIMITS_HARDWS_MAX_DISABLE`, letting the app burst
///   above `max_bytes` when system RAM is free, while signaling Windows to reclaim it first.
/// - [`LimitMode::Hard`]: Sets `QUOTA_LIMITS_HARDWS_MAX_ENABLE`, capping physical working set
///   strictly at `max_bytes`.
pub fn set_working_set_limit(
    pid: u32,
    min_bytes: usize,
    max_bytes: usize,
    mode: LimitMode,
) -> Result<()> {
    let clamped_min = min_bytes.max(MIN_SAFE_WS_BYTES);
    let clamped_max = max_bytes.max(clamped_min.saturating_add(MIN_SAFE_WS_BYTES));

    let flags = match mode {
        LimitMode::Soft => QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_DISABLE,
        LimitMode::Hard => QUOTA_LIMITS_HARDWS_MIN_DISABLE | QUOTA_LIMITS_HARDWS_MAX_ENABLE,
    };

    let handle = OwnedHandle::open_process(pid, PROCESS_SET_QUOTA, "OpenProcess(SET_QUOTA)")?;

    // SAFETY: `clamped_min < clamped_max` and both exceed Windows' minimum page threshold.
    let ok = unsafe { SetProcessWorkingSetSizeEx(handle.raw(), clamped_min, clamped_max, flags) };
    if ok == 0 {
        return Err(last_win32_error("SetProcessWorkingSetSizeEx(limit)"));
    }

    Ok(())
}

/// Restores a previously captured [`WorkingSetLimit`] snapshot verbatim.
pub fn restore_working_set_limit(pid: u32, snapshot: WorkingSetLimit) -> Result<()> {
    let clamped_min = snapshot.min_bytes.max(MIN_SAFE_WS_BYTES);
    let clamped_max = snapshot
        .max_bytes
        .max(clamped_min.saturating_add(MIN_SAFE_WS_BYTES));

    // Convert raw query flags into explicit enable/disable flags accepted by SetProcessWorkingSetSizeEx.
    let min_flag = if snapshot.flags & QUOTA_LIMITS_HARDWS_MIN_ENABLE != 0 {
        QUOTA_LIMITS_HARDWS_MIN_ENABLE
    } else {
        QUOTA_LIMITS_HARDWS_MIN_DISABLE
    };
    let max_flag = if snapshot.flags & QUOTA_LIMITS_HARDWS_MAX_ENABLE != 0 {
        QUOTA_LIMITS_HARDWS_MAX_ENABLE
    } else {
        QUOTA_LIMITS_HARDWS_MAX_DISABLE
    };

    let handle = OwnedHandle::open_process(pid, PROCESS_SET_QUOTA, "OpenProcess(SET_QUOTA)")?;

    // SAFETY: `clamped_min < clamped_max` and explicit valid min/max flags are set.
    let ok = unsafe {
        SetProcessWorkingSetSizeEx(handle.raw(), clamped_min, clamped_max, min_flag | max_flag)
    };
    if ok == 0 {
        return Err(last_win32_error("SetProcessWorkingSetSizeEx(restore)"));
    }

    Ok(())
}

/// Disables any Hard working set cap on a process **without** shrinking its current
/// working set quota if it is already using standard soft limits.
pub fn clear_hard_working_set_limit(pid: u32) -> Result<()> {
    if let Ok(current) = query_working_set_limit(pid) {
        let has_hard_limit = (current.flags
            & (QUOTA_LIMITS_HARDWS_MIN_ENABLE | QUOTA_LIMITS_HARDWS_MAX_ENABLE))
            != 0;
        if !has_hard_limit {
            // Already running under default Windows soft limits — nothing to change!
            return Ok(());
        }

        let safe_min = current.min_bytes.max(MIN_SAFE_WS_BYTES);
        let safe_max = current
            .max_bytes
            .max(safe_min.saturating_add(MIN_SAFE_WS_BYTES));
        return set_working_set_limit(pid, safe_min, safe_max, LimitMode::Soft);
    }

    // Fallback when we cannot query existing limits first.
    set_working_set_limit(
        pid,
        MIN_SAFE_WS_BYTES,
        4 * MIN_SAFE_WS_BYTES,
        LimitMode::Soft,
    )
}

/// Sets the Windows Memory Priority (1..=5) for a process.
pub fn set_memory_priority(pid: u32, priority: MemoryPriority) -> Result<()> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_SET_INFORMATION,
        "OpenProcess(SET_INFORMATION)",
    )?;

    let info = MEMORY_PRIORITY_INFORMATION {
        MemoryPriority: priority.as_win32(),
    };

    // SAFETY: `info` matches `ProcessMemoryPriority` and its exact byte size is passed.
    let ok = unsafe {
        SetProcessInformation(
            handle.raw(),
            ProcessMemoryPriority,
            (&info as *const MEMORY_PRIORITY_INFORMATION).cast::<c_void>(),
            size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        )
    };

    if ok == 0 {
        return Err(last_win32_error("SetProcessInformation(MemoryPriority)"));
    }

    Ok(())
}

/// Enables or disables Windows Efficiency Mode (EcoQoS) for a process.
///
/// When enabled, Windows schedules the process on efficiency cores / lower frequency
/// and reduces background resource contention.
pub fn set_efficiency_mode(pid: u32, enabled: bool) -> Result<()> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_SET_INFORMATION,
        "OpenProcess(SET_INFORMATION)",
    )?;

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };

    // SAFETY: `state` matches `ProcessPowerThrottling` and uses `CURRENT_VERSION`.
    let ok = unsafe {
        SetProcessInformation(
            handle.raw(),
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };

    if ok == 0 {
        return Err(last_win32_error("SetProcessInformation(PowerThrottling)"));
    }

    Ok(())
}

/// Converts a null-terminated UTF-16 buffer from Win32 into a Rust `String`.
fn decode_utf16_null_terminated(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Encodes a Rust string as a null-terminated UTF-16 vector for Win32 `*W` APIs.
fn encode_utf16_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns `true` if the current process is running with Windows Administrator privileges.
pub fn is_running_as_admin() -> bool {
    let mut raw_token: HANDLE = null_mut();
    // SAFETY: Queries the elevation token of the current process (read-only).
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) };
    if opened == 0 || raw_token.is_null() {
        return false;
    }
    let token = OwnedHandle(raw_token);

    let mut elevation: TOKEN_ELEVATION = unsafe { zeroed() };
    let mut returned_len: u32 = 0;

    // SAFETY: `elevation` matches `TokenElevation` and its exact byte size is passed.
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned_len,
        )
    };

    ok != 0 && elevation.TokenIsElevated != 0
}

/// Launches a fresh elevated (Administrator) instance of the current executable via UAC prompt.
pub fn relaunch_as_admin() -> Result<()> {
    let exe_path = std::env::current_exe().map_err(|err| {
        ZtwkError::InvalidConfig(format!("failed to locate current executable: {err}"))
    })?;
    let exe_wide = encode_utf16_null(&exe_path.to_string_lossy());
    let verb_wide = encode_utf16_null("runas");

    // SAFETY: `ShellExecuteW` returns an `HINSTANCE` > 32 on success.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb_wide.as_ptr(),
            exe_wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };

    if (result as usize) <= 32 {
        return Err(last_win32_error("ShellExecuteW(runas)"));
    }

    Ok(())
}

/// Detects whether the current foreground window is a fullscreen application (e.g. a game).
///
/// Ignores the Windows desktop shell (`Progman`, `WorkerW`, `Shell_TrayWnd`) so idling
/// on the desktop never falsely triggers Game Mode. Returns `Some(pid)` if fullscreen.
pub fn foreground_fullscreen_pid() -> Option<u32> {
    // SAFETY: `GetForegroundWindow` returns either a valid HWND or null.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }

    // Ignore Windows desktop & taskbar shell classes.
    let mut class_buf = [0u16; 64];
    // SAFETY: `class_buf` is a valid mutable UTF-16 buffer.
    let class_len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
    if class_len > 0 {
        let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
        if matches!(
            class_name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }
    }

    let mut win_rect: RECT = unsafe { zeroed() };
    // SAFETY: `hwnd` is non-null and `win_rect` is a valid output struct.
    if unsafe { GetWindowRect(hwnd, &mut win_rect) } == 0 {
        return None;
    }

    // SAFETY: Retrieves the monitor containing this foreground window.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }

    let mut mon_info: MONITORINFO = unsafe { zeroed() };
    mon_info.cbSize = size_of::<MONITORINFO>() as u32;
    // SAFETY: `mon_info.cbSize` is initialized before calling `GetMonitorInfoW`.
    if unsafe { GetMonitorInfoW(monitor, &mut mon_info) } == 0 {
        return None;
    }

    let mon = mon_info.rcMonitor;
    let covers_monitor = win_rect.left <= mon.left
        && win_rect.top <= mon.top
        && win_rect.right >= mon.right
        && win_rect.bottom >= mon.bottom;

    if !covers_monitor {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is non-null and `pid` is a valid mutable pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }

    if pid == 0 { None } else { Some(pid) }
}

/// Enables a named privilege (e.g., `SeProfileSingleProcessPrivilege`) on the current process.
fn enable_current_privilege(privilege_name: &str) -> Result<()> {
    let mut raw_token: HANDLE = null_mut();
    // SAFETY: Opens the current process token with privilege-adjust access.
    let opened = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw_token,
        )
    };
    if opened == 0 || raw_token.is_null() {
        return Err(last_win32_error("OpenProcessToken"));
    }
    let token = OwnedHandle(raw_token);

    let wide_name = encode_utf16_null(privilege_name);
    let mut luid: LUID = unsafe { zeroed() };
    // SAFETY: Resolves the privilege name to a local LUID.
    if unsafe { LookupPrivilegeValueW(null(), wide_name.as_ptr(), &mut luid) } == 0 {
        return Err(last_win32_error("LookupPrivilegeValueW"));
    }

    let mut tp: TOKEN_PRIVILEGES = unsafe { zeroed() };
    tp.PrivilegeCount = 1;
    tp.Privileges[0].Luid = luid;
    tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;

    // SAFETY: `tp` is a properly initialized single-privilege `TOKEN_PRIVILEGES`.
    if unsafe {
        AdjustTokenPrivileges(
            token.raw(),
            0,
            &tp,
            size_of::<TOKEN_PRIVILEGES>() as u32,
            null_mut(),
            null_mut(),
        )
    } == 0
    {
        return Err(last_win32_error("AdjustTokenPrivileges"));
    }

    // `AdjustTokenPrivileges` returns non-zero even when ERROR_NOT_ALL_ASSIGNED (1300) occurs.
    let last_err = unsafe { GetLastError() };
    if last_err != ERROR_SUCCESS {
        return Err(ZtwkError::Win32 {
            operation: "AdjustTokenPrivileges(SeProfileSingleProcessPrivilege)",
            code: ZtwkError::ERROR_ACCESS_DENIED,
        });
    }

    Ok(())
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetSystemInformation(
        system_information_class: u32,
        system_information: *const c_void,
        system_information_length: u32,
    ) -> i32;
    fn NtQueryInformationProcess(
        process_handle: HANDLE,
        process_information_class: u32,
        process_information: *mut c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
    fn NtSetInformationProcess(
        process_handle: HANDLE,
        process_information_class: u32,
        process_information: *const c_void,
        process_information_length: u32,
    ) -> i32;
}

const PROCESS_IO_PRIORITY_CLASS: u32 = 33;
const IO_PRIORITY_LOW: u32 = 1;
const IO_PRIORITY_NORMAL: u32 = 2;

/// Queries the current Windows I/O priority (`0=VeryLow, 1=Low, 2=Normal, 3=High`) of a process.
pub fn query_io_priority(pid: u32) -> Result<u32> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;
    let mut prio: u32 = IO_PRIORITY_NORMAL;
    let mut returned: u32 = 0;

    // SAFETY: `ProcessIoPriority` (33) writes a `u32` `IO_PRIORITY_HINT`.
    let status = unsafe {
        NtQueryInformationProcess(
            handle.raw(),
            PROCESS_IO_PRIORITY_CLASS,
            (&mut prio as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
            &mut returned,
        )
    };
    if status < 0 {
        return Err(ZtwkError::Win32 {
            operation: "NtQueryInformationProcess(IoPriority)",
            code: status as u32,
        });
    }
    Ok(prio)
}

/// Sets the Windows I/O priority of a process (`0=VeryLow, 1=Low, 2=Normal`).
pub fn set_io_priority(pid: u32, io_priority: u32) -> Result<()> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_SET_INFORMATION,
        "OpenProcess(SET_INFORMATION)",
    )?;
    // SAFETY: `ProcessIoPriority` (33) takes a `u32` `IO_PRIORITY_HINT`.
    let status = unsafe {
        NtSetInformationProcess(
            handle.raw(),
            PROCESS_IO_PRIORITY_CLASS,
            (&io_priority as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    if status < 0 {
        return Err(ZtwkError::Win32 {
            operation: "NtSetInformationProcess(IoPriority)",
            code: status as u32,
        });
    }
    Ok(())
}

/// Gently lowers a `Normal` I/O priority process to `Low` while idle in background
/// so foreground games and apps get priority disk access. Returns `Ok(Some(orig))` if changed.
pub fn lower_normal_io_priority(pid: u32) -> Result<Option<u32>> {
    let current = query_io_priority(pid)?;
    if current != IO_PRIORITY_NORMAL {
        return Ok(None);
    }
    set_io_priority(pid, IO_PRIORITY_LOW)?;
    Ok(Some(current))
}

/// Queries free and total bytes on the Windows system drive (e.g. `C:\`) safely (read-only).
pub fn query_system_drive_space() -> Option<(u64, u64)> {
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let root = format!("{drive}\\");
    let wide = encode_utf16_null(&root);

    let mut free_avail: u64 = 0;
    let mut total_bytes: u64 = 0;
    let mut total_free: u64 = 0;

    // SAFETY: `GetDiskFreeSpaceExW` writes valid `u64` byte counts.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_avail,
            &mut total_bytes,
            &mut total_free,
        )
    };
    if ok == 0 {
        None
    } else {
        Some((free_avail, total_bytes))
    }
}

/// Purges the Windows Standby Memory List (cached unused RAM) safely via `ntdll`.
///
/// Requires Administrator privileges (`SeProfileSingleProcessPrivilege`). Does not touch
/// active process memory — only releases cached standby pages back to the Free list.
pub fn purge_standby_list() -> Result<()> {
    const SYSTEM_MEMORY_LIST_INFORMATION: u32 = 80;
    const MEMORY_PURGE_STANDBY_LIST: u32 = 4;

    enable_current_privilege("SeProfileSingleProcessPrivilege")?;

    let command: u32 = MEMORY_PURGE_STANDBY_LIST;
    // SAFETY: `SystemMemoryListInformation` expects a `u32` `SYSTEM_MEMORY_LIST_COMMAND`.
    let status = unsafe {
        NtSetSystemInformation(
            SYSTEM_MEMORY_LIST_INFORMATION,
            (&command as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };

    if status < 0 {
        return Err(ZtwkError::Win32 {
            operation: "NtSetSystemInformation(PurgeStandbyList)",
            code: status as u32,
        });
    }

    Ok(())
}

const RUN_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Checks whether an auto-start entry exists in `HKCU\...\CurrentVersion\Run`.
pub fn is_autostart_enabled(value_name: &str) -> bool {
    let subkey = encode_utf16_null(RUN_REG_SUBKEY);
    let mut hkey: HKEY = null_mut();

    // SAFETY: Opens the current user's Run key for read-only query.
    let open_res =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if open_res != ERROR_SUCCESS {
        return false;
    }

    let val_name = encode_utf16_null(value_name);
    let mut data_len: u32 = 0;
    // SAFETY: Queries value existence without allocating a buffer.
    let query_res = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut data_len,
        )
    };

    // SAFETY: Closes the opened registry key handle.
    unsafe {
        RegCloseKey(hkey);
    }

    query_res == ERROR_SUCCESS && data_len > 0
}

/// Enables or disables Windows login auto-start for the current user (no Admin required).
pub fn set_autostart(value_name: &str, exe_command: &str, enabled: bool) -> Result<()> {
    let subkey = encode_utf16_null(RUN_REG_SUBKEY);
    let mut hkey: HKEY = null_mut();

    // SAFETY: Opens `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` for writing.
    let open_res =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) };
    if open_res != ERROR_SUCCESS {
        return Err(ZtwkError::Win32 {
            operation: "RegOpenKeyExW(Run)",
            code: open_res,
        });
    }

    let val_name = encode_utf16_null(value_name);
    let op_res = if enabled {
        let data_wide = encode_utf16_null(exe_command);
        let byte_len = (data_wide.len() * size_of::<u16>()) as u32;
        // SAFETY: Writes a null-terminated UTF-16 `REG_SZ` string.
        unsafe {
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                data_wide.as_ptr().cast::<u8>(),
                byte_len,
            )
        }
    } else {
        // SAFETY: Removes the auto-start registry value.
        let res = unsafe { RegDeleteValueW(hkey, val_name.as_ptr()) };
        // ERROR_FILE_NOT_FOUND (2) is fine when already disabled.
        if res == 2 { ERROR_SUCCESS } else { res }
    };

    // SAFETY: Always closes the registry handle.
    unsafe {
        RegCloseKey(hkey);
    }

    if op_res != ERROR_SUCCESS {
        return Err(ZtwkError::Win32 {
            operation: if enabled {
                "RegSetValueExW(Run)"
            } else {
                "RegDeleteValueW(Run)"
            },
            code: op_res,
        });
    }

    Ok(())
}

/// Queries whether the PC is on AC power, Battery, or Windows Battery Saver mode.
pub fn query_power_status() -> PowerStatus {
    // SAFETY: `SYSTEM_POWER_STATUS` is a plain C struct.
    let mut sps: SYSTEM_POWER_STATUS = unsafe { zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut sps) };
    if ok == 0 {
        return PowerStatus::default();
    }

    // ACLineStatus: 0 = battery, 1 = AC plugged in, 255 = unknown.
    let on_battery = sps.ACLineStatus == 0;
    let battery_percent = if sps.BatteryLifePercent <= 100 {
        Some(sps.BatteryLifePercent)
    } else {
        None
    };
    let battery_saver = sps.SystemStatusFlag != 0;

    PowerStatus {
        on_battery,
        battery_percent,
        battery_saver,
    }
}

/// Queries the Win32 CPU priority class of a process (`NORMAL_PRIORITY_CLASS`, etc.).
pub fn query_priority_class(pid: u32) -> Result<u32> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_QUERY_LIMITED_INFORMATION,
        "OpenProcess(QUERY_LIMITED_INFORMATION)",
    )?;
    // SAFETY: `GetPriorityClass` returns 0 on failure.
    let class = unsafe { GetPriorityClass(handle.raw()) };
    if class == 0 {
        return Err(last_win32_error("GetPriorityClass"));
    }
    Ok(class)
}

/// Sets a process's Win32 CPU priority class.
pub fn set_priority_class(pid: u32, priority_class: u32) -> Result<()> {
    let handle = OwnedHandle::open_process(
        pid,
        PROCESS_SET_INFORMATION,
        "OpenProcess(SET_INFORMATION)",
    )?;
    // SAFETY: Sets priority class on an owned handle with `PROCESS_SET_INFORMATION`.
    let ok = unsafe { SetPriorityClass(handle.raw(), priority_class) };
    if ok == 0 {
        return Err(last_win32_error("SetPriorityClass"));
    }
    Ok(())
}

/// Gently lowers a `NORMAL_PRIORITY_CLASS` process to `BELOW_NORMAL_PRIORITY_CLASS`
/// so active foreground apps feel snappier. Leaves non-Normal processes untouched.
/// Returns `Ok(Some(original_class))` if lowered, or `Ok(None)` if left unchanged.
pub fn lower_normal_priority_class(pid: u32) -> Result<Option<u32>> {
    let current = query_priority_class(pid)?;
    if current != NORMAL_PRIORITY_CLASS {
        return Ok(None);
    }
    set_priority_class(pid, BELOW_NORMAL_PRIORITY_CLASS)?;
    Ok(Some(current))
}

/// Lists all current-user startup programs registered in `HKCU\...\CurrentVersion\Run`.
pub fn list_user_startup_entries() -> Vec<StartupEntry> {
    let subkey = encode_utf16_null(RUN_REG_SUBKEY);
    let mut hkey: HKEY = null_mut();

    // SAFETY: Opens `HKCU\...\Run` for read-only enumeration.
    let open_res =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) };
    if open_res != ERROR_SUCCESS {
        return Vec::new();
    }

    let mut entries = Vec::new();
    let mut index: u32 = 0;

    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len: u32 = name_buf.len() as u32;
        let mut value_type: u32 = 0;
        let mut data_buf = [0u8; 2048];
        let mut data_len: u32 = data_buf.len() as u32;

        // SAFETY: Enumerates string values inside the opened Run key.
        let res = unsafe {
            RegEnumValueW(
                hkey,
                index,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut value_type,
                data_buf.as_mut_ptr(),
                &mut data_len,
            )
        };

        if res == ERROR_NO_MORE_ITEMS {
            break;
        }
        index += 1;

        if res != ERROR_SUCCESS {
            continue;
        }

        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        // Only expose string command entries (REG_SZ = 1, REG_EXPAND_SZ = 2).
        if value_type == REG_SZ || value_type == 2 {
            let u16_count = (data_len as usize) / 2;
            let (chunks, _) = data_buf[..u16_count * 2].as_chunks::<2>();
            let mut wide = Vec::with_capacity(chunks.len());
            for &chunk in chunks {
                wide.push(u16::from_le_bytes(chunk));
            }
            let command = decode_utf16_null_terminated(&wide);
            if !name.is_empty() && !command.is_empty() {
                entries.push(StartupEntry {
                    name,
                    command,
                    enabled: true,
                });
            }
        }
    }

    // SAFETY: Always closes the opened registry handle.
    unsafe {
        RegCloseKey(hkey);
    }

    entries
}

/// RAII single-instance mutex guard so double-clicking `ztwk-gui.exe` never creates
/// duplicate instances or fighting SmartWatchers.
pub struct SingleInstanceGuard {
    _handle: OwnedHandle,
}

impl SingleInstanceGuard {
    /// Tries to acquire a named process mutex. Returns `Ok(Some(guard))` if this is the
    /// first running instance, or `Ok(None)` if another instance is already active.
    pub fn acquire(mutex_name: &str) -> Result<Option<Self>> {
        let wide = encode_utf16_null(mutex_name);
        // SAFETY: Creates or opens a named kernel mutex for the current user session.
        let raw = unsafe { CreateMutexW(null(), 0, wide.as_ptr()) };
        if raw.is_null() {
            return Err(last_win32_error("CreateMutexW"));
        }

        // SAFETY: Checks whether the mutex already existed before our call.
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle(raw);

        if already_exists {
            return Ok(None);
        }

        Ok(Some(Self { _handle: handle }))
    }
}

/// Enables UTF-8 (`CP_UTF8`) and ANSI Virtual Terminal color sequences on Windows consoles
/// so Unicode banners (`█`, `╔`, `═`) and green ANSI colors render cleanly in PowerShell & cmd.
pub fn enable_windows_console_ansi() {
    const CP_UTF8: u32 = 65001;
    // SAFETY: Standard Win32 console configuration calls; failure is harmless when piped.
    unsafe {
        SetConsoleOutputCP(CP_UTF8);
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            let mut mode: u32 = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

/// Finds a top-level window belonging to the **current process** by its window title.
///
/// Verifies the owning PID via `GetWindowThreadProcessId` so it can never return
/// another application's window.
pub fn find_own_window_by_title(title: &str) -> Option<isize> {
    let wide = encode_utf16_null(title);
    // SAFETY: Searches top-level windows matching `title`.
    let hwnd = unsafe { FindWindowW(null(), wide.as_ptr()) };
    if hwnd.is_null() {
        return None;
    }

    let mut pid: u32 = 0;
    // SAFETY: Verifies this window belongs to our own process.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }

    if pid == std::process::id() {
        Some(hwnd as isize)
    } else {
        None
    }
}

/// Sends a custom window message to an existing message-only tray window (`HWND_MESSAGE`)
/// so a second launch smoothly restores the already-running GUI window.
pub fn notify_existing_window(class_name: &str, msg: u32) -> bool {
    let wide = encode_utf16_null(class_name);
    // SAFETY: `FindWindowExW` with `HWND_MESSAGE` searches message-only windows cleanly.
    let hwnd = unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), wide.as_ptr(), null()) };
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: Posts a notification message to our existing instance's tray window.
    unsafe { PostMessageW(hwnd, msg, 0, 0) != 0 }
}
