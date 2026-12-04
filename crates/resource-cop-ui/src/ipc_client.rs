use std::io::{BufReader, BufWriter};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

use rcop_core::ProfileName;
use rcop_ipc::{
    read_frame_line, resolve_user_socket_path, write_frame, FreezeThawRequest, FreezeThawResult,
    IncidentsRequest, IncidentsResult, IpcRequest, IpcResponse, RpcMethod, SetProfileRequest,
    SetProfileResult, StatusResult, SYSTEM_SOCKET_PATH,
};
use serde::de::DeserializeOwned;

#[cfg_attr(not(unix), allow(dead_code))]
pub fn resolve_socket_candidates(override_path: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = override_path {
        return vec![p.to_path_buf()];
    }
    let mut out = Vec::with_capacity(2);
    if let Ok(user_sock) = resolve_user_socket_path() {
        out.push(user_sock);
    }
    out.push(PathBuf::from(SYSTEM_SOCKET_PATH));
    out
}

fn send_ipc_request<T: DeserializeOwned>(
    socket_override: Option<&Path>,
    req: &IpcRequest,
) -> Result<T, String> {
    #[cfg(unix)]
    {
        let candidates = resolve_socket_candidates(socket_override);
        let mut last_err = "no daemon socket found".to_string();
        for sock in candidates {
            match UnixStream::connect(&sock) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(750)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(750)));
                    let writer_stream = stream.try_clone().map_err(|e| e.to_string())?;
                    let mut reader = BufReader::new(stream);
                    let mut writer = BufWriter::new(writer_stream);
                    write_frame(&mut writer, req).map_err(|e| e.to_string())?;
                    let line = read_frame_line(&mut reader).map_err(|e| e.to_string())?;
                    let resp: IpcResponse<T> =
                        serde_json::from_str(&line).map_err(|e| e.to_string())?;
                    if let Some(err) = resp.error {
                        return Err(format!("IPC {}: {}", err.code, err.message));
                    }
                    return resp
                        .result
                        .ok_or_else(|| "missing IPC result payload".to_string());
                }
                Err(err) => last_err = err.to_string(),
            }
        }
        Err(last_err)
    }
    #[cfg(target_os = "windows")]
    {
        let pipe_name = socket_override
            .map(|p| p.to_string_lossy().to_string())
            .filter(|s| s.starts_with(r"\\.\pipe\"))
            .unwrap_or_else(|| {
                rcop_windows::service::live::current_user_sid_string()
                    .map(|sid| rcop_windows::service::resolve_windows_pipe_name(Some(&sid)))
                    .unwrap_or_else(|_| rcop_windows::service::WINDOWS_NAMED_PIPE_PATH.to_string())
            });
        let pipe_file = rcop_windows::service::live::connect_named_pipe_client(&pipe_name)
            .map_err(|e| e.to_string())?;
        let writer_file = pipe_file.try_clone().map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(pipe_file);
        let mut writer = BufWriter::new(writer_file);
        write_frame(&mut writer, req).map_err(|e| e.to_string())?;
        let line = read_frame_line(&mut reader).map_err(|e| e.to_string())?;
        let resp: IpcResponse<T> = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if let Some(err) = resp.error {
            return Err(format!("IPC {}: {}", err.code, err.message));
        }
        resp.result
            .ok_or_else(|| "missing IPC result payload".to_string())
    }
}

pub fn fetch_status(socket_override: Option<&Path>) -> Result<StatusResult, String> {
    let req = IpcRequest::new(1, RpcMethod::Status);
    send_ipc_request(socket_override, &req)
}

pub fn fetch_incidents(
    socket_override: Option<&Path>,
    last: usize,
) -> Result<IncidentsResult, String> {
    let req = IpcRequest::with_params(2, RpcMethod::Incidents, &IncidentsRequest { last })
        .map_err(|e| e.to_string())?;
    send_ipc_request(socket_override, &req)
}

pub fn set_profile(
    socket_override: Option<&Path>,
    profile: ProfileName,
) -> Result<SetProfileResult, String> {
    let req = IpcRequest::with_params(3, RpcMethod::SetProfile, &SetProfileRequest { profile })
        .map_err(|e| e.to_string())?;
    send_ipc_request(socket_override, &req)
}

pub fn freeze_or_thaw(
    socket_override: Option<&Path>,
    target: &str,
    freeze: bool,
) -> Result<FreezeThawResult, String> {
    let method = if freeze {
        RpcMethod::Freeze
    } else {
        RpcMethod::Thaw
    };
    let req = IpcRequest::with_params(
        4,
        method,
        &FreezeThawRequest {
            target: target.to_string(),
        },
    )
    .map_err(|e| e.to_string())?;
    send_ipc_request(socket_override, &req)
}
