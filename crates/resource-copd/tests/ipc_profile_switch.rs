#![cfg(unix)]

use std::io::{BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rcop_core::ProfileName;
use rcop_ipc::{
    read_frame_line, write_frame, IpcRequest, IpcResponse, RpcMethod, SetProfileRequest,
    SetProfileResult, StatusResult,
};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_socket(sock: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if sock.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    panic!("daemon socket {} did not appear in time", sock.display());
}

fn query_status(sock: &Path) -> StatusResult {
    let stream = UnixStream::connect(sock).unwrap();
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    write_frame(&mut writer, &IpcRequest::new(1, RpcMethod::Status)).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<StatusResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("status result")
}

fn set_profile(sock: &Path, profile: ProfileName) -> SetProfileResult {
    let stream = UnixStream::connect(sock).unwrap();
    let writer_stream = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    let mut writer = BufWriter::new(writer_stream);
    let req =
        IpcRequest::with_params(2, RpcMethod::SetProfile, &SetProfileRequest { profile }).unwrap();
    write_frame(&mut writer, &req).unwrap();
    let line = read_frame_line(&mut reader).unwrap();
    let resp: IpcResponse<SetProfileResult> = serde_json::from_str(&line).unwrap();
    resp.result.expect("set_profile result")
}

#[test]
fn set_profile_updates_daemon_active_profile_and_status() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("daemon.sock");
    let incidents_dir = tmp.path().join("incidents");

    let child = Command::new(env!("CARGO_BIN_EXE_resource-copd"))
        .arg("--socket")
        .arg(&sock)
        .arg("--incidents-dir")
        .arg(&incidents_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn resource-copd");
    let _guard = ChildGuard(child);

    wait_for_socket(&sock, Duration::from_secs(5));

    let initial = query_status(&sock);
    assert_eq!(initial.active_profile, ProfileName::Balanced);

    for target in [
        ProfileName::AgentSwarm,
        ProfileName::BuildSprint,
        ProfileName::QuietBattery,
        ProfileName::Balanced,
    ] {
        let switched = set_profile(&sock, target);
        assert_eq!(switched.active_profile, target);

        let after = query_status(&sock);
        assert_eq!(after.active_profile, target);
    }
}
