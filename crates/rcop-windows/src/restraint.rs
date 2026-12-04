//! Windows `EcoQoS` / ProBalance-style priority restraint, `NtSuspendProcess` freeze/thaw,
//! and protected Windows system/desktop allowlist.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default Windows system and desktop infrastructure processes that must never be
/// throttled, suspended, or terminated.
pub const WINDOWS_DEFAULT_PROTECTED_IMAGES: &[&str] = &[
    "system",
    "system idle process",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "dwm.exe",
    "explorer.exe",
    "svchost.exe",
    "resource-copd.exe",
    "resource-copd",
    "tmog.exe",
    "tmog",
];

/// Errors from Windows process restraint or freeze/thaw operations.
#[derive(Debug, Error)]
pub enum WindowsRestraintError {
    #[error("refusing {action} on protected Windows process pid={pid} ({image})")]
    ProtectedProcess {
        action: &'static str,
        pid: u32,
        image: String,
    },

    #[error("Windows restraint API failed during {op} for pid={pid}: {source}")]
    Win32 {
        op: &'static str,
        pid: u32,
        #[source]
        source: std::io::Error,
    },
}

/// Case-insensitive Windows protected system/desktop allowlist.
#[derive(Debug, Clone)]
pub struct WindowsProtectedAllowlist {
    protected_images: HashSet<String>,
    active_terminal_pid: Option<u32>,
}

impl Default for WindowsProtectedAllowlist {
    fn default() -> Self {
        Self::new(std::iter::empty::<String>(), None)
    }
}

impl WindowsProtectedAllowlist {
    pub fn new<I, S>(extra_images: I, active_terminal_pid: Option<u32>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut protected_images: HashSet<String> = WINDOWS_DEFAULT_PROTECTED_IMAGES
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for img in extra_images {
            protected_images.insert(img.into().to_ascii_lowercase());
        }
        Self {
            protected_images,
            active_terminal_pid,
        }
    }

    /// Returns `true` if `pid` or `image_name` is protected from restraint or suspension.
    pub fn is_protected(&self, pid: u32, image_name: &str) -> bool {
        if pid == 0 || pid == 4 || Some(pid) == self.active_terminal_pid {
            return true;
        }
        let lower = image_name.trim().to_ascii_lowercase();
        let file_name = std::path::Path::new(&lower)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&lower);
        self.protected_images.contains(file_name)
            || self.protected_images.contains(&format!("{file_name}.exe"))
    }

    /// Guard helper that fails closed if the target is on the protected allowlist.
    pub fn check_allowed(
        &self,
        action: &'static str,
        pid: u32,
        image_name: &str,
    ) -> Result<(), WindowsRestraintError> {
        if self.is_protected(pid, image_name) {
            return Err(WindowsRestraintError::ProtectedProcess {
                action,
                pid,
                image: image_name.to_string(),
            });
        }
        Ok(())
    }
}

/// ProBalance-style dynamic priority / `EcoQoS` restraint tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowsRestraintTier {
    /// Normal priority + EcoQoS disabled.
    Normal,
    /// `BELOW_NORMAL_PRIORITY_CLASS` + `EcoQoS` (`ProcessPowerThrottling`).
    EcoQosBelowNormal,
    /// `IDLE_PRIORITY_CLASS` + `EcoQoS` (`ProcessPowerThrottling`).
    EcoQosIdle,
}

#[cfg(target_os = "windows")]
pub mod live {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
        BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION, PROCESS_SUSPEND_RESUME,
    };

    use super::*;

    #[link(name = "ntdll")]
    extern "system" {
        fn NtSuspendProcess(ProcessHandle: HANDLE) -> i32;
        fn NtResumeProcess(ProcessHandle: HANDLE) -> i32;
    }

    /// Applies `EcoQoS` (`ProcessPowerThrottling`) and ProBalance-style priority class
    /// restraint to `pid` after verifying it is not on [`WindowsProtectedAllowlist`].
    pub fn apply_restraint(
        pid: u32,
        image_name: &str,
        tier: WindowsRestraintTier,
        allowlist: &WindowsProtectedAllowlist,
    ) -> Result<(), WindowsRestraintError> {
        allowlist.check_allowed("eco_qos_restraint", pid, image_name)?;

        let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
        if handle.is_null() {
            return Err(WindowsRestraintError::Win32 {
                op: "OpenProcess(PROCESS_SET_INFORMATION)",
                pid,
                source: std::io::Error::last_os_error(),
            });
        }

        let (priority_class, enable_eco) = match tier {
            WindowsRestraintTier::Normal => (NORMAL_PRIORITY_CLASS, false),
            WindowsRestraintTier::EcoQosBelowNormal => (BELOW_NORMAL_PRIORITY_CLASS, true),
            WindowsRestraintTier::EcoQosIdle => (IDLE_PRIORITY_CLASS, true),
        };

        let prio_ok = unsafe { SetPriorityClass(handle, priority_class) };
        if prio_ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(handle) };
            return Err(WindowsRestraintError::Win32 {
                op: "SetPriorityClass",
                pid,
                source: err,
            });
        }

        // SAFETY: `PROCESS_POWER_THROTTLING_STATE` is POD with `Version` initialized.
        let mut throttling: PROCESS_POWER_THROTTLING_STATE = unsafe { zeroed() };
        throttling.Version = PROCESS_POWER_THROTTLING_CURRENT_VERSION;
        throttling.ControlMask = PROCESS_POWER_THROTTLING_EXECUTION_SPEED;
        throttling.StateMask = if enable_eco {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        };

        let eco_ok = unsafe {
            SetProcessInformation(
                handle,
                ProcessPowerThrottling,
                (&throttling as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
        let err = std::io::Error::last_os_error();
        unsafe { CloseHandle(handle) };
        if eco_ok == 0 {
            return Err(WindowsRestraintError::Win32 {
                op: "SetProcessInformation(ProcessPowerThrottling)",
                pid,
                source: err,
            });
        }
        Ok(())
    }

    /// Suspends `pid` via `NtSuspendProcess` after verifying it is not protected.
    pub fn suspend_process(
        pid: u32,
        image_name: &str,
        allowlist: &WindowsProtectedAllowlist,
    ) -> Result<(), WindowsRestraintError> {
        allowlist.check_allowed("nt_suspend_process", pid, image_name)?;
        let handle = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
        if handle.is_null() {
            return Err(WindowsRestraintError::Win32 {
                op: "OpenProcess(PROCESS_SUSPEND_RESUME)",
                pid,
                source: std::io::Error::last_os_error(),
            });
        }
        let status = unsafe { NtSuspendProcess(handle) };
        unsafe { CloseHandle(handle) };
        if status < 0 {
            return Err(WindowsRestraintError::Win32 {
                op: "NtSuspendProcess",
                pid,
                source: std::io::Error::from_raw_os_error(status),
            });
        }
        Ok(())
    }

    /// Resumes `pid` via `NtResumeProcess`.
    pub fn resume_process(pid: u32) -> Result<(), WindowsRestraintError> {
        let handle = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, 0, pid) };
        if handle.is_null() {
            return Err(WindowsRestraintError::Win32 {
                op: "OpenProcess(PROCESS_SUSPEND_RESUME)",
                pid,
                source: std::io::Error::last_os_error(),
            });
        }
        let status = unsafe { NtResumeProcess(handle) };
        unsafe { CloseHandle(handle) };
        if status < 0 {
            return Err(WindowsRestraintError::Win32 {
                op: "NtResumeProcess",
                pid,
                source: std::io::Error::from_raw_os_error(status),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_protected_allowlist_blocks_system_desktop_and_tmog() {
        let allowlist = WindowsProtectedAllowlist::new(Vec::<String>::new(), Some(4242));
        for (pid, img) in [
            (0, "System Idle Process"),
            (4, "System"),
            (512, "dwm.exe"),
            (612, "EXPLORER.EXE"),
            (700, "lsass.exe"),
            (800, "svchost.exe"),
            (900, "resource-copd.exe"),
            (910, "tmog.exe"),
            (4242, "WindowsTerminal.exe"),
        ] {
            assert!(
                allowlist.check_allowed("suspend", pid, img).is_err(),
                "expected {img} ({pid}) to be protected"
            );
        }

        assert!(allowlist.check_allowed("suspend", 9999, "node.exe").is_ok());
        assert!(allowlist
            .check_allowed("eco_qos", 9998, "cargo.exe")
            .is_ok());
    }
}
