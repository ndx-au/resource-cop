use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use thiserror::Error;

/// Linux `SO_PEERCRED` credentials extracted from a connected Unix socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerCredentials {
    pub uid: u32,
    pub gid: u32,
    pub pid: i32,
}

/// Errors from `SO_PEERCRED` peer authorization.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PeerAuthError {
    #[error("unauthorized IPC peer uid {peer_uid} (expected uid {expected_uid})")]
    UnauthorizedUid { peer_uid: u32, expected_uid: u32 },
}

/// Returns the current process effective UID.
pub fn current_uid() -> u32 {
    // SAFETY: `geteuid` is always safe to call and has no preconditions.
    unsafe { libc::geteuid() }
}

/// Extracts `SO_PEERCRED` (Linux) or `getpeereid` (BSD/macOS) credentials from a connected Unix socket.
pub fn extract_peer_credentials(stream: &UnixStream) -> Result<PeerCredentials, std::io::Error> {
    #[cfg(target_os = "linux")]
    {
        let mut ucred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `ucred` is properly initialized and `len` is set to its exact byte size.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut ucred as *mut libc::ucred).cast::<libc::c_void>(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(PeerCredentials {
            uid: ucred.uid,
            gid: ucred.gid,
            pid: ucred.pid,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        // SAFETY: `getpeereid` writes peer effective UID/GID for a connected Unix domain socket.
        let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        #[allow(unused_mut)]
        let mut pid: libc::pid_t = 0;
        #[cfg(target_os = "macos")]
        {
            let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
            // SAFETY: `LOCAL_PEERPID` writes `pid_t` on macOS Unix domain sockets.
            unsafe {
                let _ = libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_LOCAL,
                    libc::LOCAL_PEERPID,
                    (&mut pid as *mut libc::pid_t).cast::<libc::c_void>(),
                    &mut len,
                );
            }
        }
        Ok(PeerCredentials { uid, gid, pid })
    }
}

/// Authorizes a peer based on its `SO_PEERCRED` UID.
///
/// Accepts peers whose UID matches `expected_uid`, or root (`uid == 0`) when `allow_root` is true.
pub fn authorize_peer(
    creds: PeerCredentials,
    expected_uid: u32,
    allow_root: bool,
) -> Result<(), PeerAuthError> {
    if creds.uid == expected_uid || (allow_root && creds.uid == 0) {
        Ok(())
    } else {
        Err(PeerAuthError::UnauthorizedUid {
            peer_uid: creds.uid,
            expected_uid,
        })
    }
}

/// Binds a Unix Domain Socket listener with `0700` parent directory and `0600` socket permissions.
pub fn bind_secure_unix_listener(path: &Path) -> Result<UnixListener, std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn binds_unix_socket_with_0700_dir_and_0600_socket_mode() {
        let dir = TempDir::new().unwrap();
        let runtime_dir = dir.path().join("resource-cop");
        let sock_path = runtime_dir.join("daemon.sock");

        let _listener = bind_secure_unix_listener(&sock_path).unwrap();

        let dir_mode = fs::metadata(&runtime_dir).unwrap().permissions().mode() & 0o777;
        let sock_mode = fs::metadata(&sock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(sock_mode, 0o600);
    }

    #[test]
    fn extracts_so_peercred_and_authorizes_matching_uid() {
        let (a, _b) = UnixStream::pair().unwrap();
        let creds = extract_peer_credentials(&a).unwrap();
        let my_uid = current_uid();
        assert_eq!(creds.uid, my_uid);
        assert!(authorize_peer(creds, my_uid, true).is_ok());
    }

    #[test]
    fn known_bad_unauthorized_peer_uid_is_rejected_deterministically() {
        let foreign_peer = PeerCredentials {
            uid: 1001,
            gid: 1001,
            pid: 9999,
        };
        let err = authorize_peer(foreign_peer, 1000, true).unwrap_err();
        assert_eq!(
            err,
            PeerAuthError::UnauthorizedUid {
                peer_uid: 1001,
                expected_uid: 1000
            }
        );

        // Even root is rejected when allow_root is false
        let root_peer = PeerCredentials {
            uid: 0,
            gid: 0,
            pid: 1,
        };
        assert!(authorize_peer(root_peer, 1000, false).is_err());
        assert!(authorize_peer(root_peer, 1000, true).is_ok());
    }
}
