#!/usr/bin/env python3
"""Measure a short-lived restart fixture in a disposable Linux user session."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid


def command(*args):
    return subprocess.check_output(args, text=True, timeout=5)


def trial(daemon_path, cli_path, scratch):
    stamp = uuid.uuid4().hex
    unit = f"rcop-p18-{stamp}.service"
    log = scratch / "starts"
    socket = scratch / "daemon.sock"
    config = scratch / "config.toml"
    config.touch()
    daemon = None
    workload = (
        "import sys, time\n"
        "from pathlib import Path\n"
        "with Path(sys.argv[1]).open('a') as log:\n"
        "    print(time.time_ns() // 1000000, file=log)\n"
        "time.sleep(1)\n"
        "sys.exit(1)\n"
    )

    def rpc(*args):
        return json.loads(command(cli_path, "--socket", str(socket), *args, "--json"))

    def snapshot_after(previous):
        deadline = time.monotonic() + 19
        while time.monotonic() < deadline:
            if daemon.poll() is not None:
                raise RuntimeError("observer daemon exited")
            if socket.exists():
                doc = rpc("services")
                if doc.get("sampled_at_unix_ms", 0) > previous:
                    return doc
            time.sleep(0.25)
        raise RuntimeError("missing observer sample before deadline")

    try:
        command(
            "systemd-run", "--user", "--quiet", "--unit", unit,
            "--property", "Restart=on-failure", "--property", "RestartSec=5s",
            "--property", "CPUAccounting=yes", "/usr/bin/python3", "-c", workload, str(log),
        )
        deadline = time.monotonic() + 3
        while not log.exists() and time.monotonic() < deadline:
            time.sleep(0.05)
        if not log.exists():
            raise RuntimeError("fixture failed to start")
        daemon = subprocess.Popen(
            [
                daemon_path, "--config", str(config), "--socket", str(socket), "--incidents-dir",
                str(scratch / "journal"), "--disable-governor", "--sample-interval-ms", "60000",
                "--observe-user-services", "--observe-service", unit,
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        baseline = snapshot_after(0)
        assert baseline["services"][0]["state"] == "startup", baseline
        before = rpc("snapshot")
        latest = snapshot_after(baseline["sampled_at_unix_ms"])
        upper = latest["sampled_at_unix_ms"]
        lower = baseline["sampled_at_unix_ms"]
        independent = [
            int(start) for start in log.read_text().splitlines()
            if lower < int(start) <= upper
        ]
        assert len(independent) >= 2, independent
        row = latest["services"][0]
        assert row["state"] == "restart_storm", latest
        assert row["restart_delta"] == len(independent), latest
        assert row["cpu_delta_ns"] is None and row["cpu_coverage"] in ("partial", "unavailable"), row
        for _ in range(12):
            again = rpc("services")
            assert again["sampled_at_unix_ms"] == upper, again
            assert again["services"] == latest["services"], again
        after = rpc("snapshot")
        assert before["journal"] == after["journal"], (before["journal"], after["journal"])
        assert before["pressure"]["governor"] == after["pressure"]["governor"]
        print(json.dumps({
            "restart_delta": row["restart_delta"], "independent_starts": len(independent),
            "window_ms": latest["window_ms"], "cpu_coverage": row["cpu_coverage"],
            "repeated_reads": 12,
        }))
    finally:
        if daemon is not None:
            daemon.terminate()
            try:
                daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon.kill()
                daemon.wait(timeout=5)
        subprocess.run(["systemctl", "--user", "stop", unit], timeout=5, check=False)
        subprocess.run(["systemctl", "--user", "reset-failed", unit], timeout=5, check=False,
                       stderr=subprocess.DEVNULL)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("daemon", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("cli", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("--scratch", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="p18-", dir=args.scratch) as scratch:
        trial(args.daemon, args.cli, Path(scratch))


if __name__ == "__main__":
    main()
