//! Windows Job Objects (`JobMemoryLimit`, `ProcessMemoryLimit`, `CpuRateControl`) for `rcop run`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned while configuring or running a process inside a Windows Job Object.
#[derive(Debug, Error)]
pub enum JobObjectError {
    #[error("invalid Job Object configuration: {0}")]
    InvalidConfig(String),

    #[error("Windows Job Object API failed during {op}: {source}")]
    Win32 {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to spawn child command '{cmd}': {source}")]
    Spawn {
        cmd: String,
        #[source]
        source: std::io::Error,
    },
}

/// Configuration for a Windows Job Object wrapper around `rcop run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobObjectConfig {
    /// Total memory commit ceiling for all processes in the Job (`JobMemoryLimit`).
    pub job_memory_limit_bytes: Option<u64>,
    /// Per-process memory commit ceiling (`ProcessMemoryLimit`).
    pub process_memory_limit_bytes: Option<u64>,
    /// Hard CPU rate cap percentage (`1..=100`).
    pub cpu_rate_pct: Option<u8>,
    /// Terminate all processes in the Job when the last Job handle closes.
    pub kill_on_job_close: bool,
}

impl Default for JobObjectConfig {
    fn default() -> Self {
        Self {
            job_memory_limit_bytes: None,
            process_memory_limit_bytes: None,
            cpu_rate_pct: None,
            kill_on_job_close: true,
        }
    }
}

impl JobObjectConfig {
    /// Validates Job Object parameters before calling Win32 APIs.
    pub fn validate(&self) -> Result<(), JobObjectError> {
        if let Some(mem) = self.job_memory_limit_bytes {
            if mem == 0 {
                return Err(JobObjectError::InvalidConfig(
                    "job_memory_limit_bytes must be > 0".to_string(),
                ));
            }
        }
        if let Some(pmem) = self.process_memory_limit_bytes {
            if pmem == 0 {
                return Err(JobObjectError::InvalidConfig(
                    "process_memory_limit_bytes must be > 0".to_string(),
                ));
            }
        }
        if let Some(pct) = self.cpu_rate_pct {
            if !(1..=100).contains(&pct) {
                return Err(JobObjectError::InvalidConfig(format!(
                    "cpu_rate_pct must be between 1 and 100, got {pct}"
                )));
            }
        }
        Ok(())
    }

    /// Converts `cpu_rate_pct` (`1..=100`) into Win32 `CpuRate` units (1/100th of 1%, `100..=10000`).
    pub fn win32_cpu_rate_tenths(&self) -> Option<u32> {
        self.cpu_rate_pct
            .map(|pct| (pct.clamp(1, 100) as u32) * 100)
    }
}

/// Execution summary and peak accounting metrics reported after a Job Object run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobObjectOutcome {
    pub exit_code: i32,
    pub peak_job_memory_bytes: u64,
    pub peak_process_memory_bytes: u64,
    pub memory_limit_breached: bool,
    pub cpu_rate_pct: Option<u8>,
}

/// Determines whether a Job Object run breached its configured memory limit.
pub fn detect_memory_limit_breach(
    exit_code: i32,
    peak_job_memory_bytes: u64,
    peak_process_memory_bytes: u64,
    config: &JobObjectConfig,
) -> bool {
    // Windows NTSTATUS STATUS_NO_MEMORY (0xC0000017) or ERROR_NOT_ENOUGH_MEMORY (8)
    // or Rust/C++ allocator abort exit codes when commit limit is hit.
    let job_hit = config
        .job_memory_limit_bytes
        .is_some_and(|lim| peak_job_memory_bytes >= lim.saturating_mul(95) / 100);
    let proc_hit = config
        .process_memory_limit_bytes
        .is_some_and(|lim| peak_process_memory_bytes >= lim.saturating_mul(95) / 100);
    let status_no_memory = exit_code as u32 == 0xC000_0017 || exit_code == 8;
    status_no_memory || (exit_code != 0 && (job_hit || proc_hit))
}

#[cfg(target_os = "windows")]
pub mod live {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectCpuRateControlInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        JOBOBJECT_CPU_RATE_CONTROL_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };

    use super::*;

    const CREATE_SUSPENDED: u32 = 0x0000_0004;

    #[link(name = "ntdll")]
    extern "system" {
        fn NtResumeProcess(ProcessHandle: HANDLE) -> i32;
    }

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an owned Win32 handle.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// Spawns `cmd` with `args` inside a configured Windows Job Object enforcing
    /// `JobMemoryLimit`, `ProcessMemoryLimit`, and `CpuRateControl`.
    pub fn run_in_job_object(
        cmd: &str,
        args: &[String],
        config: &JobObjectConfig,
    ) -> Result<JobObjectOutcome, JobObjectError> {
        config.validate()?;

        // SAFETY: Null security attributes and unnamed job object are valid.
        let job_raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job_raw.is_null() {
            return Err(JobObjectError::Win32 {
                op: "CreateJobObjectW",
                source: std::io::Error::last_os_error(),
            });
        }
        let job = OwnedHandle(job_raw);

        // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is POD.
        let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        let mut flags = 0u32;
        if config.kill_on_job_close {
            flags |= JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        }
        if let Some(job_mem) = config.job_memory_limit_bytes {
            flags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
            ext.JobMemoryLimit = job_mem as usize;
        }
        if let Some(proc_mem) = config.process_memory_limit_bytes {
            flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            ext.ProcessMemoryLimit = proc_mem as usize;
        }
        ext.BasicLimitInformation.LimitFlags = flags;

        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&ext as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(JobObjectError::Win32 {
                op: "SetInformationJobObject(ExtendedLimit)",
                source: std::io::Error::last_os_error(),
            });
        }

        if let Some(rate) = config.win32_cpu_rate_tenths() {
            // SAFETY: `JOBOBJECT_CPU_RATE_CONTROL_INFORMATION` is POD.
            let mut cpu: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { zeroed() };
            cpu.ControlFlags =
                JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            cpu.Anonymous.CpuRate = rate;
            let cpu_ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectCpuRateControlInformation,
                    (&cpu as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast::<c_void>(),
                    size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                )
            };
            if cpu_ok == 0 {
                return Err(JobObjectError::Win32 {
                    op: "SetInformationJobObject(CpuRateControl)",
                    source: std::io::Error::last_os_error(),
                });
            }
        }

        // Spawn suspended so the child is assigned to the Job Object before any allocation occurs.
        let mut child = Command::new(cmd)
            .args(args)
            .creation_flags(CREATE_SUSPENDED)
            .spawn()
            .map_err(|source| JobObjectError::Spawn {
                cmd: cmd.to_string(),
                source,
            })?;

        let proc_handle = child.as_raw_handle() as HANDLE;
        let assigned = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
        if assigned == 0 {
            let err = std::io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(JobObjectError::Win32 {
                op: "AssignProcessToJobObject",
                source: err,
            });
        }

        let nt_status = unsafe { NtResumeProcess(proc_handle) };
        if nt_status < 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(JobObjectError::Win32 {
                op: "NtResumeProcess",
                source: std::io::Error::from_raw_os_error(nt_status),
            });
        }

        let status = child.wait().map_err(|source| JobObjectError::Win32 {
            op: "WaitForSingleObject",
            source,
        })?;
        let exit_code = status.code().unwrap_or(1);

        let mut queried: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        let q_ok = unsafe {
            QueryInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&mut queried as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        let (peak_job, peak_proc) = if q_ok != 0 {
            (
                queried.PeakJobMemoryUsed as u64,
                queried.PeakProcessMemoryUsed as u64,
            )
        } else {
            (0, 0)
        };

        let memory_limit_breached =
            detect_memory_limit_breach(exit_code, peak_job, peak_proc, config);

        Ok(JobObjectOutcome {
            exit_code,
            peak_job_memory_bytes: peak_job,
            peak_process_memory_bytes: peak_proc,
            memory_limit_breached,
            cpu_rate_pct: config.cpu_rate_pct,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_object_config_validates_limits_and_converts_cpu_rate() {
        let valid = JobObjectConfig {
            job_memory_limit_bytes: Some(512 * 1024 * 1024),
            process_memory_limit_bytes: Some(256 * 1024 * 1024),
            cpu_rate_pct: Some(50),
            kill_on_job_close: true,
        };
        assert!(valid.validate().is_ok());
        assert_eq!(valid.win32_cpu_rate_tenths(), Some(5000));

        let zero_mem = JobObjectConfig {
            job_memory_limit_bytes: Some(0),
            ..Default::default()
        };
        assert!(zero_mem.validate().is_err());

        let bad_cpu = JobObjectConfig {
            cpu_rate_pct: Some(150),
            ..Default::default()
        };
        assert!(bad_cpu.validate().is_err());
    }

    #[test]
    fn memory_limit_breach_detection_flags_status_no_memory_and_peak_near_limit() {
        let cfg = JobObjectConfig {
            job_memory_limit_bytes: Some(64 * 1024 * 1024),
            ..Default::default()
        };
        assert!(detect_memory_limit_breach(
            0xC000_0017u32 as i32,
            10 * 1024 * 1024,
            10 * 1024 * 1024,
            &cfg
        ));
        assert!(detect_memory_limit_breach(
            101,
            63 * 1024 * 1024,
            63 * 1024 * 1024,
            &cfg
        ));
        assert!(!detect_memory_limit_breach(
            0,
            64 * 1024 * 1024,
            64 * 1024 * 1024,
            &cfg
        ));
    }
}
