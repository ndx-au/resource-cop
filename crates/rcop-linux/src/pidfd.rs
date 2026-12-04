//! Linux `pidfd_open` and `/proc/<pid>` liveness helpers for lease auto-reaping.

#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::os::unix::io::FromRawFd;
use std::os::unix::io::OwnedFd;

/// Opens a non-blocking, close-on-exec `pidfd` for `pid` via `SYS_pidfd_open`.
///
/// Returns `None` if the process has already exited (`ESRCH`) or the kernel does not
/// support `pidfd_open` (`ENOSYS`).
pub fn open_pidfd(pid: u32) -> Option<OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        if pid == 0 {
            return None;
        }
        // SAFETY: `SYS_pidfd_open` takes `(pid_t, unsigned int flags)` and returns an fd or -1.
        let fd =
            unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0 as libc::c_uint) };
        if fd < 0 {
            return None;
        }
        // SAFETY: `SYS_pidfd_open` returned a valid new file descriptor.
        Some(unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

/// Returns `true` if `pid` exists and is not in zombie (`Z`) or dead (`X`) state.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        let stat_path = format!("/proc/{pid}/stat");
        let Ok(stat) = fs::read_to_string(stat_path) else {
            return false;
        };
        let Some(rparen) = stat.rfind(')') else {
            return false;
        };
        let after = stat[rparen + 1..].trim_start();
        let state = after.chars().next().unwrap_or('?');
        !matches!(state, 'Z' | 'X' | 'x')
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: `kill(pid, 0)` probes liveness without sending a signal.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_process_is_alive_and_pidfd_opens() {
        let pid = std::process::id();
        assert!(is_pid_alive(pid));
        #[cfg(target_os = "linux")]
        assert!(open_pidfd(pid).is_some());
    }

    #[test]
    fn pid_zero_is_not_alive() {
        assert!(!is_pid_alive(0));
        assert!(open_pidfd(0).is_none());
    }
}
