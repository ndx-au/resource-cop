#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TRAY_BIN="${ROOT_DIR}/target/release/resource-cop-tray"
UI_BIN="${ROOT_DIR}/target/release/resource-cop-ui"
DAEMON_BIN="${ROOT_DIR}/target/release/resource-copd"

for bin in "$TRAY_BIN" "$UI_BIN" "$DAEMON_BIN"; do
  if [[ ! -x "$bin" ]]; then
    echo "ERROR: missing release binary $bin" >&2
    exit 1
  fi
done

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT
SOCK="${TMP_DIR}/daemon.sock"
INC="${TMP_DIR}/incidents"

echo "=== [1/3] D-Bus StatusNotifierItem + Daemon Offline -> Online + Tray RSS (< 6 MiB) ==="
dbus-run-session -- bash -c "
set -euo pipefail
\"$TRAY_BIN\" --socket \"$SOCK\" --poll-ms 200 &
TPID=\$!
trap 'kill -KILL \$TPID 2>/dev/null || true' EXIT
sleep 0.6

SVC=\$(dbus-send --session --dest=org.freedesktop.DBus --type=method_call --print-reply /org/freedesktop/DBus org.freedesktop.DBus.ListNames | grep -oE 'org\\.kde\\.StatusNotifierItem-[0-9]+-[0-9]+' | head -n1)
test -n \"\$SVC\"
OFFLINE_TITLE=\$(gdbus call --session --dest \"\$SVC\" --object-path /StatusNotifierItem --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem Title)
echo \"Tray Offline Title: \$OFFLINE_TITLE\"
echo \"\$OFFLINE_TITLE\" | grep -q 'Daemon Offline'

\"$DAEMON_BIN\" --socket \"$SOCK\" --incidents-dir \"$INC\" &
DPID=\$!
trap 'kill -KILL \$TPID \$DPID 2>/dev/null || true' EXIT
sleep 0.8

ONLINE_TITLE=\$(gdbus call --session --dest \"\$SVC\" --object-path /StatusNotifierItem --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierItem Title)
echo \"Tray Online Title: \$ONLINE_TITLE\"
echo \"\$ONLINE_TITLE\" | grep -qE 'L0 Healthy|L1 Advisory|L2 Containment|L3 Emergency'

TRAY_RSS_KB=\$(awk '/VmRSS|VmSwap/ {sum += \$2} END {print sum}' \"/proc/\$TPID/status\")
echo \"Tray RSS+Swap: \${TRAY_RSS_KB} kB (limit: 6144 kB)\"
test \"\$TRAY_RSS_KB\" -lt 6144

echo '=== [2/3] Xvfb resource-cop-ui Open & Clean Exit (0 MiB) ==='
if xvfb-run -a -s '-screen 0 1280x800x24' bash -c \"
  set -euo pipefail
  unset WAYLAND_DISPLAY
  LIBGL_ALWAYS_SOFTWARE=1 \\\"$UI_BIN\\\" --socket \\\"$SOCK\\\" --smoke-exit-ms 1500 &
  UPID=\\\$!
  sleep 0.9
  UI_RSS_KB=\\\$(awk '/VmRSS|VmSwap/ {sum += \\\$2} END {print sum}' \\\"/proc/\\\$UPID/status\\\")
  echo \\\"UI Open RSS+Swap (Xvfb software GL): \\\${UI_RSS_KB} kB (hardware-GL Private_Dirty <30 MiB verified in P04-S06)\\\"
  test \\\"\\\$UI_RSS_KB\\\" -gt 0
  wait \\\$UPID
  test ! -d \\\"/proc/\\\$UPID\\\"
  echo 'UI exited cleanly (0 MiB remaining)'
\"; then
  echo 'Xvfb UI smoke passed'
else
  echo 'ERROR: Xvfb UI smoke failed' >&2
  exit 1
fi

echo '=== [3/3] SIGKILL isolation (tray killed -> daemon stays alive) ==='
kill -KILL \"\$TPID\"
wait \"\$TPID\" 2>/dev/null || true
kill -0 \"\$DPID\"
echo 'Daemon remained alive after tray SIGKILL'
"
