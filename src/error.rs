//! Error types for the `ztwk` memory tweaking engine.

use std::fmt;

/// Convenience result alias used across the crate.
pub type Result<T> = std::result::Result<T, ZtwkError>;

/// Structured errors returned by the engine and Windows API wrappers.
#[derive(Debug, Clone)]
pub enum ZtwkError {
    /// A Win32 API call failed with an OS error code (`GetLastError`).
    Win32 {
        operation: &'static str,
        code: u32,
    },
    /// No running process matched the requested target name or PID.
    ProcessNotFound(String),
    /// The caller targeted a protected Windows system process or `ztwk` itself.
    ProtectedProcess(String),
    /// The caller supplied an invalid memory limit or configuration value.
    InvalidConfig(String),
    /// Failed to install OS signal handler (e.g., Ctrl+C).
    SignalHandler(String),
}

impl ZtwkError {
    /// Windows error code for `ERROR_ACCESS_DENIED` (5).
    pub const ERROR_ACCESS_DENIED: u32 = 5;

    /// Returns `true` when the failure was caused by insufficient Windows privileges.
    pub fn is_access_denied(&self) -> bool {
        matches!(
            self,
            Self::Win32 {
                code: Self::ERROR_ACCESS_DENIED,
                ..
            }
        )
    }
}

impl fmt::Display for ZtwkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Win32 { operation, code } => {
                if *code == Self::ERROR_ACCESS_DENIED {
                    write!(
                        f,
                        "Win32 `{operation}` failed (error 5: Access Denied - try running as Administrator)"
                    )
                } else {
                    write!(f, "Win32 `{operation}` failed with OS error code {code}")
                }
            }
            Self::ProcessNotFound(target) => {
                write!(f, "no running process found matching `{target}`")
            }
            Self::ProtectedProcess(name) => {
                write!(
                    f,
                    "`{name}` is a protected Windows system process (or ztwk itself) and cannot be modified for safety"
                )
            }
            Self::InvalidConfig(reason) => write!(f, "invalid configuration: {reason}"),
            Self::SignalHandler(reason) => write!(f, "failed to register signal handler: {reason}"),
        }
    }
}

impl std::error::Error for ZtwkError {}
