use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use rcop_core::PlatformBackend;
use rcop_ipc::{
    BudgetKind, BudgetRequest, BudgetResult, LeaseAcquireRequest, LeaseAcquireResult,
    LeaseAcquireStatus, LeaseActionResult, LeaseReleaseRequest, RpcMethod,
};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use rcop_linux::audit::{run_audit, AuditRoots};
#[cfg(unix)]
use rcop_linux::disk::{scan_disk, DiskScanOptions};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use rcop_linux::LinuxBackend;
#[cfg(target_os = "macos")]
use rcop_macos::audit::{run_macos_container_audit, MacOsAuditRoots};
#[cfg(target_os = "macos")]
use rcop_macos::MacOsBackend;
#[cfg(target_os = "windows")]
use rcop_windows::audit::{run_windows_container_audit, WindowsAuditRoots};
#[cfg(target_os = "windows")]
use rcop_windows::WindowsBackend;
use serde_json::{json, Value};

use crate::{parse_byte_size, parse_duration_secs, resolve_socket, send_rpc_with_params};

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;

/// Runs the thin stdio JSON-RPC 2.0 MCP server (`rcop mcp`).
pub fn run_mcp(socket: Option<PathBuf>) -> ExitCode {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    serve_stdio(&mut reader, &mut writer, socket)
}

pub fn serve_stdio<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    socket: Option<PathBuf>,
) -> ExitCode {
    let mut held_leases: Vec<String> = Vec::new();
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_) => {}
            Err(e) => {
                eprintln!("rcop mcp: stdin read error: {e}");
                break;
            }
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = jsonrpc_error(
                    Value::Null,
                    JSONRPC_PARSE_ERROR,
                    &format!("parse error: {e}"),
                );
                write_json_line(writer, &err_resp);
                continue;
            }
        };

        let id = req.get("id").cloned();
        let valid_version = req.get("jsonrpc").and_then(Value::as_str) == Some("2.0");
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            let err_resp = jsonrpc_error(
                id.unwrap_or(Value::Null),
                JSONRPC_INVALID_REQUEST,
                "invalid JSON-RPC 2.0 request: missing method",
            );
            write_json_line(writer, &err_resp);
            continue;
        };

        if !valid_version {
            let err_resp = jsonrpc_error(
                id.unwrap_or(Value::Null),
                JSONRPC_INVALID_REQUEST,
                "invalid JSON-RPC 2.0 request: jsonrpc must be \"2.0\"",
            );
            write_json_line(writer, &err_resp);
            continue;
        }

        let params = req.get("params").cloned().unwrap_or(Value::Null);
        let resp_opt = dispatch_method(method, &params, id, socket.as_ref(), &mut held_leases);
        if let Some(resp) = resp_opt {
            write_json_line(writer, &resp);
        }
    }

    // Release any session-held leases cleanly on stdin EOF.
    if !held_leases.is_empty() {
        if let Ok(sock) = resolve_socket(socket) {
            for lease_id in held_leases.drain(..) {
                let _ = send_rpc_with_params::<LeaseReleaseRequest, LeaseActionResult>(
                    &sock,
                    RpcMethod::LeaseRelease,
                    &LeaseReleaseRequest { id: lease_id },
                );
            }
        }
    }

    ExitCode::SUCCESS
}

fn dispatch_method(
    method: &str,
    params: &Value,
    id: Option<Value>,
    socket: Option<&PathBuf>,
    held_leases: &mut Vec<String>,
) -> Option<Value> {
    if method.starts_with("notifications/") {
        return id.map(|req_id| jsonrpc_result(req_id, json!({})));
    }

    let req_id = id.unwrap_or(Value::Null);
    match method {
        "initialize" => Some(jsonrpc_result(
            req_id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "resource-cop",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        )),
        "ping" => Some(jsonrpc_result(req_id, json!({}))),
        "tools/list" => Some(jsonrpc_result(req_id, tools_list_payload())),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(
                    req_id,
                    JSONRPC_INVALID_PARAMS,
                    "tools/call requires string params.name",
                ));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match call_tool(name, &args, socket, held_leases) {
                Ok(tool_res) => Some(jsonrpc_result(req_id, tool_res)),
                Err((code, msg)) => Some(jsonrpc_error(req_id, code, &msg)),
            }
        }
        _ => Some(jsonrpc_error(
            req_id,
            JSONRPC_METHOD_NOT_FOUND,
            &format!("method not found: {method}"),
        )),
    }
}

pub fn tools_list_payload() -> Value {
    json!({
        "tools": [
            {
                "name": "get_budget",
                "description": "Check RAM/disk headroom and admission control decision.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "need_ram": { "type": "string" },
                        "need_disk": { "type": "string" },
                        "kind": { "type": "string", "enum": ["build", "test", "container", "agent"] }
                    }
                }
            },
            {
                "name": "acquire_lease",
                "description": "Acquire a concurrency semaphore lease from resource-copd.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "slot": { "type": "string" },
                        "ttl": { "type": "string" },
                        "owner": { "type": "string" }
                    },
                    "required": ["slot"]
                }
            },
            {
                "name": "release_lease",
                "description": "Release a held concurrency lease by lease_id.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "lease_id": { "type": "string" }
                    },
                    "required": ["lease_id"]
                }
            },
            {
                "name": "scan_disk",
                "description": "Read-only scan of reclaimable caches and RAM-backed mounts.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "allowlist_only": { "type": "boolean" }
                    }
                }
            },
            {
                "name": "audit_system",
                "description": "Read-only OS and toolchain drift audit (never mutates /etc).",
                "inputSchema": {
                    "type": "object",
                    "properties": {}
                }
            }
        ]
    })
}

fn call_tool(
    name: &str,
    args: &Value,
    socket: Option<&PathBuf>,
    held_leases: &mut Vec<String>,
) -> Result<Value, (i64, String)> {
    match name {
        "get_budget" => {
            let need_ram_bytes = parse_optional_size(args.get("need_ram"))?;
            let need_disk_bytes = parse_optional_size(args.get("need_disk"))?;
            let kind = match args.get("kind").and_then(Value::as_str) {
                None => None,
                Some("build") => Some(BudgetKind::Build),
                Some("test") => Some(BudgetKind::Test),
                Some("container") => Some(BudgetKind::Container),
                Some("agent") => Some(BudgetKind::Agent),
                Some(other) => {
                    return Err((
                        JSONRPC_INVALID_PARAMS,
                        format!("invalid budget kind '{other}'"),
                    ))
                }
            };

            let sock = match resolve_socket(socket.cloned()) {
                Ok(p) => p,
                Err(msg) => return Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            };
            let req = BudgetRequest {
                storage: None,
                need_ram_bytes,
                need_disk_bytes,
                kind,
            };
            match send_rpc_with_params::<BudgetRequest, BudgetResult>(
                &sock,
                RpcMethod::Budget,
                &req,
            ) {
                Ok(res) => Ok(tool_ok_json(&res)),
                Err(msg) => Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            }
        }
        "acquire_lease" => {
            let Some(slot) = args
                .get("slot")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err((
                    JSONRPC_INVALID_PARAMS,
                    "acquire_lease requires non-empty string 'slot'".to_string(),
                ));
            };
            let ttl_s = match args.get("ttl") {
                None | Some(Value::Null) => 900,
                Some(Value::Number(n)) => n
                    .as_u64()
                    .filter(|&v| v > 0)
                    .ok_or((JSONRPC_INVALID_PARAMS, "ttl must be > 0".to_string()))?,
                Some(Value::String(s)) => {
                    parse_duration_secs(s).map_err(|e| (JSONRPC_INVALID_PARAMS, e))?
                }
                _ => {
                    return Err((
                        JSONRPC_INVALID_PARAMS,
                        "ttl must be a duration string or positive integer".to_string(),
                    ))
                }
            };
            let owner = args
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("rcop-mcp")
                .to_string();

            let sock = match resolve_socket(socket.cloned()) {
                Ok(p) => p,
                Err(msg) => return Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            };
            let req = LeaseAcquireRequest {
                storage: None,
                slot: slot.to_string(),
                owner,
                pid: std::process::id(),
                ttl_s,
            };
            match send_rpc_with_params::<LeaseAcquireRequest, LeaseAcquireResult>(
                &sock,
                RpcMethod::LeaseAcquire,
                &req,
            ) {
                Ok(res) => {
                    if res.status == LeaseAcquireStatus::Granted {
                        if let Some(ref lease) = res.lease {
                            held_leases.push(lease.id.clone());
                        }
                    }
                    Ok(tool_ok_json(&res))
                }
                Err(msg) => Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            }
        }
        "release_lease" => {
            let Some(lease_id) = args
                .get("lease_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                return Err((
                    JSONRPC_INVALID_PARAMS,
                    "release_lease requires non-empty string 'lease_id'".to_string(),
                ));
            };

            let sock = match resolve_socket(socket.cloned()) {
                Ok(p) => p,
                Err(msg) => return Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            };
            let req = LeaseReleaseRequest {
                id: lease_id.to_string(),
            };
            match send_rpc_with_params::<LeaseReleaseRequest, LeaseActionResult>(
                &sock,
                RpcMethod::LeaseRelease,
                &req,
            ) {
                Ok(res) => {
                    held_leases.retain(|id| id != lease_id);
                    Ok(tool_ok_json(&res))
                }
                Err(msg) => Ok(tool_error_content(&format!("daemon offline: {msg}"))),
            }
        }
        "scan_disk" => {
            let _allowlist_only = args
                .get("allowlist_only")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            #[cfg(unix)]
            {
                if let Err(msg) = rcop_ipc::check_scan(socket) {
                    return Ok(tool_error_content(&msg));
                }
                let opts = DiskScanOptions {
                    include_system_probes: false,
                    ..DiskScanOptions::default()
                };
                let report = scan_disk(&opts);
                Ok(tool_ok_json(&report))
            }
            #[cfg(not(unix))]
            {
                Ok(tool_ok_json(&json!({
                    "schema_version": 1,
                    "items": [],
                    "total_reclaimable_bytes": 0
                })))
            }
        }
        "audit_system" => {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let backend = LinuxBackend::new();
            #[cfg(target_os = "macos")]
            let backend = MacOsBackend::new();
            #[cfg(target_os = "windows")]
            let backend = WindowsBackend::new();
            let hw = backend.host_hardware().map_err(|e| {
                (
                    JSONRPC_INVALID_PARAMS,
                    format!("failed to read host hardware: {e}"),
                )
            })?;
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            let report = run_audit(&AuditRoots::default(), &hw, false, true)
                .map_err(|e| (JSONRPC_INVALID_PARAMS, format!("audit failed: {e}")))?;
            #[cfg(target_os = "macos")]
            let report = run_macos_container_audit(&MacOsAuditRoots::default(), &hw, false, true)
                .map_err(|e| (JSONRPC_INVALID_PARAMS, format!("audit failed: {e}")))?;
            #[cfg(target_os = "windows")]
            let report =
                run_windows_container_audit(&WindowsAuditRoots::default(), &hw, false, true)
                    .map_err(|e| (JSONRPC_INVALID_PARAMS, format!("audit failed: {e}")))?;
            Ok(tool_ok_json(&report))
        }
        other => Err((
            JSONRPC_INVALID_PARAMS,
            format!("unknown MCP tool '{other}'"),
        )),
    }
}

fn parse_optional_size(val: Option<&Value>) -> Result<Option<u64>, (i64, String)> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or((
            JSONRPC_INVALID_PARAMS,
            "size must be non-negative".to_string(),
        )),
        Some(Value::String(s)) => parse_byte_size(s)
            .map(Some)
            .map_err(|e| (JSONRPC_INVALID_PARAMS, e)),
        _ => Err((
            JSONRPC_INVALID_PARAMS,
            "size must be a string (e.g. \"4G\") or integer".to_string(),
        )),
    }
}

fn tool_ok_json<T: serde::Serialize>(val: &T) -> Value {
    let text = serde_json::to_string(val).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_error_content(msg: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg }],
        "isError": true
    })
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) {
    if let Ok(encoded) = serde_json::to_string(value) {
        let _ = writeln!(writer, "{encoded}");
        let _ = writer.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_list_schema_is_compact_under_4kib() {
        let payload = tools_list_payload();
        let serialized = serde_json::to_string(&payload).unwrap();
        assert!(
            serialized.len() < 4096,
            "tools/list schema {} bytes >= 4096",
            serialized.len()
        );
        let tools = payload["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
    }

    #[test]
    fn known_bad_4a_malformed_json_and_unknown_method_keep_server_alive() {
        let input = concat!(
            "{bad json\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/nonexistent\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"acquire_lease\",\"arguments\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n",
        );
        let mut reader = io::Cursor::new(input.as_bytes());
        let mut output = Vec::new();
        let code = serve_stdio(&mut reader, &mut output, None);
        assert_eq!(code, ExitCode::SUCCESS);

        let lines: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["error"]["code"], JSONRPC_PARSE_ERROR);
        assert_eq!(lines[1]["error"]["code"], JSONRPC_METHOD_NOT_FOUND);
        assert_eq!(lines[2]["error"]["code"], JSONRPC_INVALID_PARAMS);
        assert_eq!(lines[3]["id"], 3);
        assert!(lines[3]["result"].is_object());
    }
}
