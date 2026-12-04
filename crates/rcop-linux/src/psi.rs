//! Linux kernel PSI (Pressure Stall Information) `epoll` monitor.

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rcop_core::CoreError;

/// Default PSI memory trigger: 150 ms stall within a 1,000 ms window.
pub const DEFAULT_MEMORY_PSI_TRIGGER: &str = "some 150000 1000000";

/// Default PSI I/O trigger: 200 ms stall within a 1,000 ms window.
pub const DEFAULT_IO_PSI_TRIGGER: &str = "some 200000 1000000";

/// Operating mode of [`PsiMonitor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsiMonitorMode {
    /// Kernel PSI `epoll` trigger registration succeeded on at least one pressure file.
    EpollTrigger,
    /// Unprivileged or container environment without writable PSI triggers; uses coarse `epoll_wait` timer.
    TimerFallback,
}

/// Source of a PSI or wakeup event returned by [`PsiMonitor::wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum PsiSource {
    Memory = 1,
    Io = 2,
    CgroupMemory = 3,
    Wakeup = 4,
}

impl PsiSource {
    fn from_u64(val: u64) -> Option<Self> {
        match val {
            1 => Some(Self::Memory),
            2 => Some(Self::Io),
            3 => Some(Self::CgroupMemory),
            4 => Some(Self::Wakeup),
            _ => None,
        }
    }
}

/// Result of a blocking [`PsiMonitor::wait`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsiWaitResult {
    /// One or more registered PSI triggers or wakeup fds fired.
    Triggered(Vec<PsiSource>),
    /// `epoll_wait` timed out with no events.
    Timeout,
}

/// Event-driven Linux PSI `epoll` monitor with graceful unprivileged fallback.
pub struct PsiMonitor {
    epoll_fd: OwnedFd,
    watched_files: Vec<File>,
    wakeup_fd: Option<OwnedFd>,
    mode: PsiMonitorMode,
}

impl PsiMonitor {
    /// Creates a new `PsiMonitor`, attempting to register `/proc/pressure/memory`
    /// and optional `/proc/pressure/io` and cgroup `memory.pressure` triggers.
    pub fn new(
        memory_trigger: &str,
        io_trigger: Option<&str>,
        cgroup_pressure_path: Option<&Path>,
    ) -> Result<Self, CoreError> {
        let epoll_raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll_raw < 0 {
            return Err(CoreError::Io {
                path: "epoll_create1".to_string(),
                source: io::Error::last_os_error(),
            });
        }
        // SAFETY: `epoll_raw` is a newly created valid fd from `epoll_create1`.
        let epoll_fd = unsafe { OwnedFd::from_raw_fd(epoll_raw) };

        let mut monitor = Self {
            epoll_fd,
            watched_files: Vec::new(),
            wakeup_fd: None,
            mode: PsiMonitorMode::TimerFallback,
        };

        if monitor
            .try_register_psi(
                Path::new("/proc/pressure/memory"),
                memory_trigger,
                PsiSource::Memory,
            )
            .is_ok()
        {
            monitor.mode = PsiMonitorMode::EpollTrigger;
        }

        if let Some(io_trig) = io_trigger {
            if monitor
                .try_register_psi(Path::new("/proc/pressure/io"), io_trig, PsiSource::Io)
                .is_ok()
            {
                monitor.mode = PsiMonitorMode::EpollTrigger;
            }
        }

        if let Some(cg_path) = cgroup_pressure_path {
            if monitor
                .try_register_psi(cg_path, memory_trigger, PsiSource::CgroupMemory)
                .is_ok()
            {
                monitor.mode = PsiMonitorMode::EpollTrigger;
            }
        }

        Ok(monitor)
    }

    /// Creates an `epoll` monitor with an internal `eventfd` wakeup source (useful for tests
    /// and clean daemon shutdown).
    pub fn with_wakeup_eventfd() -> Result<(Self, RawFd), CoreError> {
        let epoll_raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if epoll_raw < 0 {
            return Err(CoreError::Io {
                path: "epoll_create1".to_string(),
                source: io::Error::last_os_error(),
            });
        }
        let epoll_fd = unsafe { OwnedFd::from_raw_fd(epoll_raw) };

        let efd_raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if efd_raw < 0 {
            return Err(CoreError::Io {
                path: "eventfd".to_string(),
                source: io::Error::last_os_error(),
            });
        }
        let wakeup_fd = unsafe { OwnedFd::from_raw_fd(efd_raw) };
        let raw_wakeup = wakeup_fd.as_raw_fd();

        register_epoll_fd(
            epoll_fd.as_raw_fd(),
            raw_wakeup,
            libc::EPOLLIN as u32,
            PsiSource::Wakeup as u64,
        )
        .map_err(|source| CoreError::Io {
            path: "epoll_ctl".to_string(),
            source,
        })?;

        Ok((
            Self {
                epoll_fd,
                watched_files: Vec::new(),
                wakeup_fd: Some(wakeup_fd),
                mode: PsiMonitorMode::TimerFallback,
            },
            raw_wakeup,
        ))
    }

    /// Returns the active monitoring mode.
    pub fn mode(&self) -> PsiMonitorMode {
        self.mode
    }

    /// Returns the number of registered PSI trigger files.
    pub fn watched_count(&self) -> usize {
        self.watched_files.len()
    }

    /// Returns the raw `epoll` file descriptor for integration with external `poll()` loops.
    pub fn epoll_raw_fd(&self) -> RawFd {
        self.epoll_fd.as_raw_fd()
    }

    /// Registers a PSI file (`O_RDWR | O_NONBLOCK`), writes the trigger string, and adds it to `epoll`.
    fn try_register_psi(
        &mut self,
        path: &Path,
        trigger: &str,
        source: PsiSource,
    ) -> Result<(), io::Error> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;

        let c_trigger = CString::new(trigger).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in PSI trigger")
        })?;
        let bytes = c_trigger.as_bytes_with_nul();
        // SAFETY: `file` is an open fd and `bytes` is a valid NUL-terminated buffer.
        let written = unsafe {
            libc::write(
                file.as_raw_fd(),
                bytes.as_ptr().cast::<libc::c_void>(),
                bytes.len(),
            )
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
        }

        register_epoll_fd(
            self.epoll_fd.as_raw_fd(),
            file.as_raw_fd(),
            (libc::EPOLLPRI | libc::EPOLLERR) as u32,
            source as u64,
        )?;

        self.watched_files.push(file);
        Ok(())
    }

    /// Blocks in `epoll_wait` up to `timeout_ms` without busy-polling.
    pub fn wait(&mut self, timeout_ms: i32) -> Result<PsiWaitResult, CoreError> {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 8];
        let ready = unsafe {
            libc::epoll_wait(
                self.epoll_fd.as_raw_fd(),
                events.as_mut_ptr(),
                events.len() as i32,
                timeout_ms,
            )
        };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(PsiWaitResult::Timeout);
            }
            return Err(CoreError::Io {
                path: "epoll_wait".to_string(),
                source: err,
            });
        }
        if ready == 0 {
            return Ok(PsiWaitResult::Timeout);
        }

        let mut triggered = Vec::with_capacity(ready as usize);
        for ev in &events[..ready as usize] {
            if let Some(src) = PsiSource::from_u64(ev.u64) {
                if src == PsiSource::Wakeup {
                    if let Some(ref wfd) = self.wakeup_fd {
                        let mut buf: u64 = 0;
                        // Drain eventfd counter so level-triggered EPOLLIN clears.
                        unsafe {
                            libc::read(
                                wfd.as_raw_fd(),
                                (&mut buf as *mut u64).cast::<libc::c_void>(),
                                std::mem::size_of::<u64>(),
                            );
                        }
                    }
                }
                triggered.push(src);
            }
        }
        Ok(PsiWaitResult::Triggered(triggered))
    }
}

fn register_epoll_fd(
    epoll_fd: RawFd,
    target_fd: RawFd,
    events: u32,
    token: u64,
) -> Result<(), io::Error> {
    let mut ev = libc::epoll_event { events, u64: token };
    let rc = unsafe { libc::epoll_ctl(epoll_fd, libc::EPOLL_CTL_ADD, target_fd, &mut ev) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Signals an `eventfd` created by [`PsiMonitor::with_wakeup_eventfd`].
pub fn signal_eventfd(fd: RawFd) -> Result<(), io::Error> {
    let val: u64 = 1;
    let rc = unsafe {
        libc::write(
            fd,
            (&val as *const u64).cast::<libc::c_void>(),
            std::mem::size_of::<u64>(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn epoll_wait_blocks_on_timeout_without_busy_spin_and_wakes_on_eventfd() {
        let (mut monitor, wakeup_fd) =
            PsiMonitor::with_wakeup_eventfd().expect("eventfd monitor should initialize");

        // Timeout case: 30 ms wait should take >= 20 ms (proves blocking, not busy spin).
        let start = Instant::now();
        let res = monitor.wait(30).expect("epoll_wait timeout should succeed");
        assert_eq!(res, PsiWaitResult::Timeout);
        assert!(start.elapsed() >= Duration::from_millis(20));

        // Wakeup case: signaling eventfd wakes epoll_wait immediately.
        signal_eventfd(wakeup_fd).expect("signal_eventfd should succeed");
        let res = monitor.wait(500).expect("epoll_wait wakeup should succeed");
        assert_eq!(res, PsiWaitResult::Triggered(vec![PsiSource::Wakeup]));
    }

    #[test]
    fn psi_monitor_initializes_cleanly_on_host_or_falls_back() {
        let monitor = PsiMonitor::new(
            DEFAULT_MEMORY_PSI_TRIGGER,
            Some(DEFAULT_IO_PSI_TRIGGER),
            None,
        )
        .expect("PsiMonitor::new should never fail even without PSI write perms");

        if Path::new("/proc/pressure/memory").exists() && monitor.watched_count() > 0 {
            assert_eq!(monitor.mode(), PsiMonitorMode::EpollTrigger);
        } else {
            assert_eq!(monitor.mode(), PsiMonitorMode::TimerFallback);
        }
    }
}
