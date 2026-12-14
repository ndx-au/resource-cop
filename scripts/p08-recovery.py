#!/usr/bin/env python3
"""Replay two synthetic boots using installed resource-copd and rcop binaries."""
import json
import os
from pathlib import Path
import resource
import signal
import subprocess
import tempfile
import time


def wait_for(predicate):
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.025)
    raise AssertionError("fixture failed to converge")


def run(root):
    proc = root / "proc"
    history = root / "incidents"
    watch = root / "fixture.scope"
    boot = proc / "sys/kernel/random/boot_id"
    sock = root / "daemon.sock"
    groups = root / "sys/fs/cgroup"
    for d in (watch, boot.parent, proc / "pressure", proc / "123",
              groups / "agent.scope/compiler", groups / "indexer.scope"):
        d.mkdir(parents=True)
    boot.write_text("boot-a")
    (proc / "123/cmdline").write_bytes(b"rustc\x00ARG_CANARY")
    (proc / "123/environ").write_bytes(b"TOKEN=ENV_CANARY")
    (proc / "meminfo").write_text("MemTotal: 8192000 kB\nMemAvailable: 102400 kB\n")
    for kind in ("memory", "io"):
        (proc / "pressure" / kind).write_text("some avg10=40\nfull avg10=21\n")
    (watch / "cgroup.freeze").write_text("0")
    (watch / "memory.high").write_text("max")
    vmstat = proc / "vmstat"
    os.mkfifo(vmstat)  # hold the history worker, never the sampler

    def workloads(value):
        for group, n in (("agent.scope", value), ("agent.scope/compiler", value),
                         ("indexer.scope", value // 50)):
            (groups / group / "io.stat").write_text(f"8:1 rbytes=0 wbytes={n}\n")
            (groups / group / "memory.current").write_text(str(n))

    def start(dest):
        return subprocess.Popen(
            ["resource-copd", "--socket", sock, "--disable-governor",
             "--proc-root", proc, "--incidents-dir", dest, "--watch-cgroup", watch],
            preexec_fn=lambda: signal.signal(signal.SIGXFSZ, signal.SIG_IGN))

    def status():
        out = subprocess.run(["rcop", "--socket", sock, "status", "--json"],
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=2)
        if out.returncode:
            return {}
        value = json.loads(out.stdout)
        assert value["incidents_recorded"] == value["active_frozen_scopes"] == 0
        return value["evidence"]

    def stop(child):
        child.kill()
        child.wait(timeout=3)

    def read(dest, *args):
        output = subprocess.check_output(["rcop", "incidents", "--history",
                                          "--incidents-dir", dest, *args], timeout=3)
        assert b"ARG_CANARY" not in output and b"ENV_CANARY" not in output
        return output

    workloads(0)
    child = start(history)
    try:
        wait_for(lambda: status().get("dropped", 0) > 0)
        held = status()
        assert held["saved"] == 0 and held["queue_capacity"] == 8
        progressing = lambda s: s["samples"] > held["samples"]
        assert not progressing(held)  # stalled sampler control
        wait_for(lambda: progressing(status()))
        vmstat.rename(root / "blocked")
        vmstat.write_text("pswpin 0\npswpout 0\n")
        fd = os.open(root / "blocked", os.O_WRONLY | os.O_NONBLOCK)
        os.close(fd)
        wait_for(lambda: status()["saved"] >= 10)
        # Bound only this child to simulate a full destination. The unit test
        # injects ENOSPC directly. This path exercises a real EFBIG write.
        limit = resource.prlimit(child.pid, resource.RLIMIT_FSIZE)
        before = status()
        resource.prlimit(child.pid, resource.RLIMIT_FSIZE, (0, limit[1]))
        wait_for(lambda: status()["dropped"] > before["dropped"])
        resource.prlimit(child.pid, resource.RLIMIT_FSIZE, limit)
        before = status()
        for i in range(1, 6):
            workloads(i * 50000)
            wait_for(lambda: status()["saved"] >= before["saved"] + i)
    finally:
        stop(child)
    assert (watch / "cgroup.freeze").read_text() == "0"
    assert (watch / "memory.high").read_text() == "max"
    rows = json.loads(read(history, "--last", "256", "--json"))["records"]
    assert any(row["onset"] for row in rows)
    assert all(row["outcome"] == "skipped" for row in rows)
    assert any(row["frame"]["workloads"][0]["id"] == "agent.scope" and
               row["frame"]["workloads"][0]["write_bytes"] == 50000 for row in rows)
    journal = history / "history-v1.ring"
    assert journal.stat().st_size <= 1024 * 1024
    with journal.open("r+b") as stream:
        stream.truncate(rows[0]["sequence"] * 4096 - 7)
    boot.write_text("boot-b")
    child = start(history)
    try:
        wait_for(lambda: status().get("saved", 0) >= 1)
        args = ("--previous-boot", "--proc-root", proc, "--last", "1")
        actual = json.loads(read(history, *args, "--json"))["records"]
        expected = [rows[1]]
        assert actual == expected
        assert json.loads(read(history, "--last", "1", "--json"))["records"] != expected
        assert b"boot-a" in read(history, *args)
        print("Recovered", actual[0]["sequence"], "from boot-a. Blocked writer", held)
    finally:
        stop(child)
    # A torn very first write has no complete slot to recover from.
    for prefix, valid in ((b"RCOP", True), (b"RCXX", False)):
        dest = root / prefix.decode()
        dest.mkdir()
        ring = dest / "history-v1.ring"
        ring.write_bytes(prefix)
        ring.chmod(0o600)
        child = start(dest)
        try:
            wait_for(lambda: status().get("samples", 0) >= 6)
            stats = status()
            print("First header", prefix, stats["saved"], "saved,", stats["dropped"], "dropped")
            if valid:
                assert stats["saved"] > 0
                recovered = json.loads(read(dest, "--last", "256", "--json"))["records"]
                assert recovered[-1]["sequence"] == 1
                assert recovered[-1]["frame"]["boot_id"] == "boot-b"
            else:
                assert stats["saved"] == 0 and stats["dropped"] > 0
                assert ring.read_bytes() == prefix
        finally:
            stop(child)
    # Unwritable history leaves only the in-memory ring. It cannot recover.
    unusable = root / "no-history"
    unusable.write_text("fixture")
    child = start(unusable)
    try:
        wait_for(lambda: status().get("dropped", 0) >= 2)
    finally:
        stop(child)
    result = subprocess.run(["rcop", "incidents", "--incidents-dir", unusable, "--json"],
                            stdout=subprocess.PIPE, check=False)
    assert result.returncode != 0 and "error" in json.loads(result.stdout)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as scratch:
        run(Path(scratch))
