#!/usr/bin/env python3
"""Check a private ndu-build run against independent cgroup and daemon counters."""
import argparse
import json
import math
from itertools import groupby
from pathlib import Path

MIB = 1 << 20


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def evaluate(path, scope):
    def lines(name):
        return (path / name).read_text().splitlines()

    jobs = list(map(json.loads, lines('jobs.jsonl')))
    check([j['task'] for j in jobs] == ['build', 'test', 'test']
          and all(j['status'] == 'passed' and j['exit_code'] == 0 and j['elapsed_ms'] > 0
                  for j in jobs), 'failed or missing work')
    times = list(map(float, lines('times')))
    check(len(times) == 6 and all(a <= b for a, b in zip(times, times[1:]))
          and all(abs(end - start - job['elapsed_ms'] / 1000) < 1
                  for start, end, job in zip(times[::2], times[1::2], jobs)), 'job timing')

    samples = list(map(json.loads, lines('samples')))
    complete, count, hz = lines('trial.log')[-1].split()
    check(complete == 'complete' and int(count) == len(samples) and int(hz) > 0,
          'incomplete trial')
    check([k for k, _ in groupby(samples, key=lambda r: r[0])] == ['idle', 'busy', 'recovery'],
          'phase coverage')
    for _, elapsed, ticks, memory, writes, start, epoch in samples:
        check(math.isfinite(elapsed) and math.isfinite(epoch) and start == samples[0][5]
              and type(ticks) is int and ticks >= 0 and type(writes) is int and writes >= 0
              and type(memory) is int and memory > 0, 'restart or invalid counters')
    for a, b in zip(samples, samples[1:]):
        check(0 < b[1] - a[1] <= 1 and 0 < b[6] - a[6] <= 1
              and b[2] >= a[2] and b[4] >= a[4], 'sample gap or counter reset')
    idle = [r for r in samples if r[0] == 'idle']
    recovery = [r for r in samples if r[0] == 'recovery']
    check(len(idle) >= 2 and idle[-1][6] <= times[0] < times[-1] <= recovery[0][6],
          'jobs outside busy phase')
    cpu = (idle[-1][2] - idle[0][2]) * 100 / int(hz) / (idle[-1][1] - idle[0][1])
    peak = max(r[3] for r in samples)
    steady = max(r[3] for r in recovery)
    independent = samples[-1][4] - samples[0][4]
    check(independent > 0, 'no build writes')

    records = json.loads((path / 'history.json').read_text())['records']
    records.sort(key=lambda r: r['sequence'])
    total = 0
    last = 0
    active = False
    quiet = False
    for seq, record in enumerate(records, 1):
        frame = record['frame']
        timestamp = frame['timestamp_unix_ms'] / 1000
        check(record['sequence'] == seq and record['dropped'] == 0 and not frame['stale']
              and record['outcome'] == 'skipped' and timestamp > last
              and frame['boot_id'] == records[0]['frame']['boot_id'], 'invalid history')
        if idle[0][6] <= timestamp <= times[0]:
            quiet = True
        last = timestamp
        amounts = [w['write_bytes'] for w in frame['workloads'] if w['id'] == scope]
        check(len(amounts) <= 1 and all(type(v) is int and v >= 0 for v in amounts),
              'ambiguous workload delta')
        total += sum(amounts)
        if times[0] <= timestamp <= times[-1] and sum(amounts):
            active = True

    last_change = max(b[6] for a, b in zip(samples, samples[1:]) if a[4] != b[4])
    issues = []
    if not quiet:
        issues.append('missing quiet frame')
    if not active or total != independent:
        issues.append('attribution mismatch')
    if last < max(last_change, recovery[0][6]) or last > samples[-1][6] + 1:
        issues.append('missing settled recovery frame')
    if cpu >= .2 or peak >= 12 * MIB or steady >= 8 * MIB:
        issues.append('daemon overhead')
    try:
        refusal = json.loads((path / 'refusal.json').read_text())
        refused = (refusal['status'] == 'busy' and lines('refusal-status') == ['75']
                   and any(a <= float(lines('refusal-time')[0]) <= b
                           for a, b in zip(times[::2], times[1::2])))
    except FileNotFoundError:
        refused = False
    if not refused:
        issues.append('missing overlapping busy refusal')
    return dict(job_ms=[j['elapsed_ms'] for j in jobs], idle_cpu_pct=cpu,
                peak_bytes=peak, recovery_peak_bytes=steady, cgroup_bytes=independent,
                journal_bytes=total, violations=issues)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--scope', required=True, help='exact private cgroup workload ID')
    args = parser.parse_args()
    try:
        report = evaluate(args.directory, args.scope)
    except (KeyError, IndexError, TypeError, ValueError, OverflowError, OSError):
        parser.error('invalid or incomplete evidence, see docs/headless.md')
    print(json.dumps(report))
    raise SystemExit(int(bool(report['violations'])))
