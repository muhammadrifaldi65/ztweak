//! Safety guards that prevent `ztwk` from touching critical Windows system processes
//! or itself.
//!
//! Modifying working set limits, memory priority, or EcoQoS on core OS processes
//! (such as `dwm.exe`, `audiodg.exe`, `csrss.exe`, or `svchost.exe`) can cause
//! desktop stutter, audio crackling, or system instability. Keeping a centralized
//! blocklist guarantees zero accidental side effects on Windows internals.

use crate::format::normalize_app_name;

/// Normalized executable names (lowercase, without `.exe`) of Windows core,
/// security, desktop compositor, audio, and terminal host processes that must
/// never be trimmed, limited, or throttled by `ztwk`.
const PROTECTED_SYSTEM_APPS: &[&str] = &[
    // Kernel & Session Infrastructure
    "system",
    "system idle process",
    "idle",
    "registry",
    "memory compression",
    "secure system",
    "ntoskrnl",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsaiso",
    "svchost",
    "lsm",
    "sppsvc",
    "vmmem",
    "vmmemwsl",
    // Desktop Compositor, Shell & Input (touching these causes UI lag/black screens)
    "dwm",
    "explorer",
    "sihost",
    "fontdrvhost",
    "ctfmon",
    "taskhostw",
    "shellexperiencehost",
    "startmenuexperiencehost",
    "textinputhost",
    "applicationframehost",
    "runtimebroker",
    "dllhost",
    "wudfhost",
    "dashost",
    "spoolsv",
    // Audio Engine (touching this causes crackling / voice dropouts)
    "audiodg",
    // Windows Defender & Security
    "msmpeng",
    "nissrv",
    "mpdefendercoreservice",
    "securityhealthservice",
    "securityhealthsystray",
    "sgrmbroker",
    // Console Hosts
    "conhost",
    "openconsole",
];

/// Returns `true` if `pid` belongs to the currently running `ztwk` process itself.
pub fn is_self_pid(pid: u32) -> bool {
    pid == std::process::id()
}

/// Returns `true` if the executable name belongs to a protected Windows system
/// process (or `ztwk` itself) that must not be modified.
pub fn is_protected_app(exe_name: &str) -> bool {
    let normalized = normalize_app_name(exe_name);
    if normalized == "ztwk" || normalized == "ztwk-gui" {
        return true;
    }
    PROTECTED_SYSTEM_APPS.contains(&normalized.as_str())
}

/// Returns `true` if a specific process `(pid, exe_name)` must be protected from tweaks.
pub fn is_protected_process(pid: u32, exe_name: &str) -> bool {
    pid <= 4 || is_self_pid(pid) || is_protected_app(exe_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_critical_windows_processes() {
        assert!(is_protected_app("dwm.exe"));
        assert!(is_protected_app("DWM.EXE"));
        assert!(is_protected_app("audiodg.exe"));
        assert!(is_protected_app("svchost.exe"));
        assert!(is_protected_app("csrss.exe"));
        assert!(is_protected_app("explorer.exe"));
        assert!(is_protected_app("MsMpEng.exe"));
        assert!(is_protected_app("ztwk.exe"));
    }

    #[test]
    fn allows_regular_user_applications() {
        assert!(!is_protected_app("Discord.exe"));
        assert!(!is_protected_app("chrome.exe"));
        assert!(!is_protected_app("Spotify.exe"));
        assert!(!is_protected_app("Code.exe"));
        assert!(!is_protected_app("notepad.exe"));
    }

    #[test]
    fn protects_kernel_pids_and_self() {
        assert!(is_protected_process(0, "Idle"));
        assert!(is_protected_process(4, "System"));
        assert!(is_protected_process(std::process::id(), "anything.exe"));
    }
}
