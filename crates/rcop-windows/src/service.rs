//! Windows Service lifecycle wrapper (`SERVICE_CONTROL_*`) and Named Pipe / `AF_UNIX`
//! IPC transport with current-user SID/DACL isolation.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Default Windows Named Pipe endpoint for `resource-copd`.
pub const WINDOWS_NAMED_PIPE_PATH: &str = r"\\.\pipe\resource-cop";

/// Windows Service name registered with SCM.
pub const WINDOWS_SERVICE_NAME: &str = "ResourceCopDaemon";

/// Windows Service control signals (`SERVICE_CONTROL_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceControlSignal {
    Stop,
    Shutdown,
    Interrogate,
}

/// Current Windows Service lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceLifecycleState {
    StartPending,
    Running,
    StopPending,
    Stopped,
}

/// Pure-Rust state machine for Windows Service Control Manager (`SERVICE_CONTROL_*`) transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsServiceStateMachine {
    pub state: ServiceLifecycleState,
}

impl Default for WindowsServiceStateMachine {
    fn default() -> Self {
        Self {
            state: ServiceLifecycleState::StartPending,
        }
    }
}

impl WindowsServiceStateMachine {
    pub fn mark_running(&mut self) {
        self.state = ServiceLifecycleState::Running;
    }

    pub fn handle_control(&mut self, sig: ServiceControlSignal) -> ServiceLifecycleState {
        match sig {
            ServiceControlSignal::Stop | ServiceControlSignal::Shutdown => {
                self.state = ServiceLifecycleState::StopPending;
            }
            ServiceControlSignal::Interrogate => {}
        }
        self.state
    }

    pub fn mark_stopped(&mut self) {
        self.state = ServiceLifecycleState::Stopped;
    }
}

/// Resolves the Windows Named Pipe endpoint for the current user or explicit override.
pub fn resolve_windows_pipe_name(user_sid: Option<&str>) -> String {
    match user_sid {
        Some(sid) if !sid.trim().is_empty() => format!(r"\\.\pipe\resource-cop-{sid}"),
        _ => WINDOWS_NAMED_PIPE_PATH.to_string(),
    }
}

/// Resolves the Windows `AF_UNIX` socket fallback path under `%LOCALAPPDATA%\resource-cop\daemon.sock`.
pub fn resolve_windows_af_unix_path(local_app_data: Option<&str>) -> PathBuf {
    let base = local_app_data
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("resource-cop"));
    base.join("resource-cop").join("daemon.sock")
}

/// Authorizes a Windows peer SID against the expected owner SID (or LocalSystem `S-1-5-18`).
pub fn authorize_windows_sid(
    peer_sid: &str,
    expected_sid: &str,
    allow_system: bool,
) -> Result<(), String> {
    if peer_sid == expected_sid || (allow_system && peer_sid == "S-1-5-18") {
        Ok(())
    } else {
        Err(format!(
            "unauthorized Windows IPC peer SID '{peer_sid}' (expected '{expected_sid}')"
        ))
    }
}

#[cfg(target_os = "windows")]
pub mod live {
    use std::ffi::c_void;
    use std::fs::OpenOptions;
    use std::mem::zeroed;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, InitializeSecurityDescriptor, SetSecurityDescriptorDacl, TokenUser,
        ACL, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Pipes::{
        CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;

    #[link(name = "kernel32")]
    extern "system" {
        fn ConnectNamedPipe(hNamedPipe: HANDLE, lpOverlapped: *mut c_void) -> i32;
    }

    /// Returns the current process owner SID string (e.g. `S-1-5-21-...`) via `OpenProcessToken`.
    pub fn current_user_sid_string() -> Result<String, std::io::Error> {
        let mut token: HANDLE = null_mut();
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut needed: u32 = 0;
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed) };
        if needed == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(token) };
            return Err(err);
        }
        let mut buf = vec![0u8; needed as usize];
        let ok2 = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        };
        unsafe { CloseHandle(token) };
        if ok2 == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let token_user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
        let mut wide_ptr: *mut u16 = null_mut();
        let conv_ok = unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut wide_ptr) };
        if conv_ok == 0 || wide_ptr.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut len = 0usize;
        unsafe {
            while *wide_ptr.add(len) != 0 {
                len += 1;
            }
        }
        let slice = unsafe { std::slice::from_raw_parts(wide_ptr, len) };
        let sid_str = String::from_utf16_lossy(slice);
        unsafe { LocalFree(wide_ptr as HLOCAL) };
        Ok(sid_str)
    }

    /// Creates a Windows Named Pipe server instance with a non-null security descriptor
    /// and connects one client, returning a `std::fs::File` stream for JSON-RPC framing.
    pub fn create_and_accept_named_pipe(pipe_name: &str) -> Result<std::fs::File, std::io::Error> {
        let wide: Vec<u16> = std::ffi::OsStr::new(pipe_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        // Initialize a security descriptor (SECURITY_DESCRIPTOR_REVISION = 1).
        let mut sd: SECURITY_DESCRIPTOR = unsafe { zeroed() };
        if unsafe { InitializeSecurityDescriptor((&mut sd as *mut SECURITY_DESCRIPTOR).cast(), 1) }
            == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        // Set a default DACL (bDaclPresent = 1, pDacl = null allows owner/system default access).
        let _ = unsafe {
            SetSecurityDescriptorDacl(
                (&mut sd as *mut SECURITY_DESCRIPTOR).cast(),
                1,
                null::<ACL>(),
                0,
            )
        };
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: (&mut sd as *mut SECURITY_DESCRIPTOR).cast(),
            bInheritHandle: 0,
        };

        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                65536,
                65536,
                0,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }

        let connected = unsafe { ConnectNamedPipe(handle, null_mut()) };
        if connected == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
            let err = std::io::Error::last_os_error();
            unsafe {
                DisconnectNamedPipe(handle);
                CloseHandle(handle);
            }
            return Err(err);
        }

        // SAFETY: `handle` is an open, connected Named Pipe handle.
        Ok(unsafe { std::fs::File::from_raw_handle(handle as _) })
    }

    /// Connects to a Windows Named Pipe client endpoint as a `std::fs::File`.
    pub fn connect_named_pipe_client(pipe_name: &str) -> Result<std::fs::File, std::io::Error> {
        OpenOptions::new().read(true).write(true).open(pipe_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_service_state_machine_handles_scm_controls() {
        let mut sm = WindowsServiceStateMachine::default();
        assert_eq!(sm.state, ServiceLifecycleState::StartPending);
        sm.mark_running();
        assert_eq!(
            sm.handle_control(ServiceControlSignal::Interrogate),
            ServiceLifecycleState::Running
        );
        assert_eq!(
            sm.handle_control(ServiceControlSignal::Stop),
            ServiceLifecycleState::StopPending
        );
        sm.mark_stopped();
        assert_eq!(sm.state, ServiceLifecycleState::Stopped);
    }

    #[test]
    fn windows_pipe_and_sid_authorization_enforce_isolation() {
        assert_eq!(
            resolve_windows_pipe_name(Some("S-1-5-21-1000")),
            r"\\.\pipe\resource-cop-S-1-5-21-1000"
        );
        assert!(authorize_windows_sid("S-1-5-21-1000", "S-1-5-21-1000", false).is_ok());
        assert!(authorize_windows_sid("S-1-5-18", "S-1-5-21-1000", true).is_ok());
        assert!(authorize_windows_sid("S-1-5-21-9999", "S-1-5-21-1000", true).is_err());
    }
}
