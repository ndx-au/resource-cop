#!/usr/bin/env bash
set -euo pipefail

# P06 macOS live integration smoke suite (Gate 1 & Gate 2).
# Exercises live resource-copd + rcop status --json capability handshake,
# vm_stat/sysctl telemetry, rcop audit --json, and clean daemon shutdown.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

TMP_DIR="$(mktemp -d)"
SOCK_PATH="$TMP_DIR/resource-copd.sock"
INCIDENTS_DIR="$TMP_DIR/incidents"
mkdir -p "$INCIDENTS_DIR"

DAEMON_PID=""
cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill -TERM "$DAEMON_PID" 2>/dev/null || true
    wait "$DAEMON_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

cargo build --locked -p resource-copd -p rcop

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}/debug"
DAEMON_BIN="$TARGET_DIR/resource-copd"
RCOP_BIN="$TARGET_DIR/rcop"

"$DAEMON_BIN" --socket "$SOCK_PATH" --incidents-dir "$INCIDENTS_DIR" &
DAEMON_PID=$!

for _ in $(seq 1 50); do
  if [[ -S "$SOCK_PATH" ]]; then
    break
  fi
  sleep 0.1
done

if [[ ! -S "$SOCK_PATH" ]]; then
  echo "ERROR: resource-copd socket did not appear at $SOCK_PATH"
  exit 1
fi

STATUS_JSON="$("$RCOP_BIN" --socket "$SOCK_PATH" status --json)"
echo "=== rcop status --json ==="
echo "$STATUS_JSON"

python3 - "$STATUS_JSON" <<'PY'
import json, sys
data = json.loads(sys.argv[1])
caps = data["capabilities"]
assert caps["platform"] == "macos", f"expected macos platform, got {caps['platform']}"
assert caps["memory_caps"]["hard_cap"] is False, "expected hard_cap=False on macOS"
assert caps["freeze_thaw"]["cgroup_freeze"] is False, "expected cgroup_freeze=False on macOS"
assert caps["freeze_thaw"]["process_group_signal"] is True, "expected process_group_signal=True"
assert caps["container_caps"]["vm_config_audit"] is True, "expected vm_config_audit=True"
assert caps["tray_support"]["menu_bar"] is True, "expected menu_bar=True"
assert data["telemetry"]["memory"]["total_bytes"] > 0, "expected total_bytes > 0"
print("Gate 2 capability & telemetry assertions PASSED")
PY

"$RCOP_BIN" audit --json >/dev/null
echo "rcop audit --json PASSED"
