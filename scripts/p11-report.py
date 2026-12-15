#!/usr/bin/env python3
"""Evaluate private, workload-matched observations. Print only aggregates."""
import argparse
import json
import math
import re
from pathlib import Path

MIB = 1 << 20


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def percentile(values):
    return sorted(values)[math.ceil(len(values) * .95) - 1]


def number(value, name, *, positive=False, integer=False):
    require(type(value) in (int, float) and math.isfinite(value)
            and value >= 0 and (not positive or value > 0)
            and (not integer or type(value) is int), name)
    return value


def summarize(data, revision):
    require(re.fullmatch('[a-f0-9]{40}', revision) and data['revision'] == revision,
            'revision mismatch')
    require(data['source'] in ('simulation', 'guest', 'field'), 'source')
    rows = data['samples']
    period = number(data['interval_seconds'], 'interval', positive=True)
    require(period >= 1, 'interval')
    baseline, trial, cpu, rss, steady = [], [], [], [], []
    written = missing = deferred = false = bursts = 0
    idle = []
    idle_means = []
    previous = None
    for i, row in enumerate(rows):
        require(row['sample'] == i and type(row['sample']) is int, 'gap or duplicate')
        if row.get('missing') is True:
            require(set(row) == {'sample', 'missing'}, 'missing sample carries values')
            missing += 1
            continue
        group = row['workload']
        require(group in ('idle', 'agents', 'build', 'index', 'mixed', 'service')
                and row['baseline_workload'] == group == row['attributed'], 'workload mismatch')
        if previous is None:
            require(group == 'idle', 'missing baseline')
        if previous == 'idle' and group != 'idle':
            bursts += 1
            idle_means.append(math.fsum(idle) / len(idle))
            idle.clear()
        previous = group
        baseline.append(number(row['baseline_ms'], 'baseline latency', positive=True))
        trial.append(number(row['trial_ms'], 'trial latency', positive=True))
        cpu.append(number(row['cpu_pct'], 'CPU'))
        mem = number(row['rss_swap_bytes'], 'RSS + swap', positive=True, integer=True)
        rss.append(mem)
        if group == 'idle' and bursts:
            steady.append(mem)
        written += number(row['write_bytes'], 'writes', integer=True)
        require(type(row['would_defer']) is bool and type(row['stall']) is bool,
                'decision labels')
        deferred += row['would_defer']
        false += row['would_defer'] and not row['stall']
        if group == 'idle':
            idle.append(cpu[-1])
    require(bursts >= 2 and idle and steady and len(trial) >= 20,
            'insufficient workload coverage')
    idle_means.append(math.fsum(idle) / len(idle))
    result = dict(source=data['source'], revision=revision, matched_samples=len(trial),
                  activity_bursts=bursts, interval_seconds=period,
                  missing_samples=missing, baseline_p95_ms=percentile(baseline),
                  trial_p95_ms=percentile(trial), mean_cpu_pct=math.fsum(cpu) / len(cpu),
                  worst_idle_pct=max(idle_means), peak_rss_swap_bytes=max(rss),
                  steady_peak_bytes=max(steady), write_bytes=written,
                  predicted_deferrals=deferred, predicted_false_deferrals=false)
    violations = []
    for fail, reason in [
        (missing > 0, 'missing observations'),
        (max(idle_means) >= .2, 'idle CPU'),
        (max(rss) >= 12 * MIB, 'hard memory ceiling'),
        (max(steady) >= 8 * MIB, 'steady memory ceiling'),
        (percentile(trial) > percentile(baseline) * 1.1, 'interactive latency'),
        (written * 86400 > len(trial) * period * 128 * MIB, 'writes'),
        (false > .01 * len(trial), 'false deferrals'),
    ]:
        if fail:
            violations.append(reason)
    result.update(violations=violations,
                  eligible_for_field_review=data['source'] == 'field' and not violations)
    return result


def fixture():
    rev = '1' * 40
    rows = []
    for i in range(100):
        label = ('idle', 'service', 'idle', 'service', 'idle')[i // 20]
        rows.append(dict(sample=i, baseline_workload=label, workload=label, attributed=label,
                         baseline_ms=i % 20 + 1, trial_ms=i % 20 + 2, cpu_pct=.1,
                         rss_swap_bytes=6 * MIB, write_bytes=1024,
                         would_defer=i < 12, stall=i < 11))
    sample = dict(source='simulation', revision=rev, interval_seconds=2, samples=rows)
    result = summarize(sample, rev)
    require(not result['eligible_for_field_review'] and not result['violations']
            and result['predicted_false_deferrals'] == 1
            and result['baseline_p95_ms'] == 19 and result['trial_p95_ms'] == 20
            and result['write_bytes'] == len(rows) * 1024, 'fixture totals')
    print(json.dumps(result))
    for bad, reason in [
        (dict(revision='2' * 40), 'revision mismatch'),
        (dict(samples=rows[:20]), 'insufficient workload coverage'),
        (dict(samples=rows[:60]), 'insufficient workload coverage'),
        (dict(samples=rows[:80]), 'insufficient workload coverage'),
        (dict(samples=[dict(rows[0], attributed='index')] + rows[1:]), 'workload mismatch'),
        (dict(samples=[dict(rows[0], missing=True)] + rows[1:]), 'missing sample carries values'),
        (dict(samples=[rows[1]] + rows[1:]), 'gap or duplicate'),
    ]:
        try:
            summarize(sample | bad, rev)
        except ValueError as err:
            require(str(err) == reason, reason)
            print('rejected', reason)
        else:
            raise ValueError('accepted ' + reason)
    rows[40] = dict(rows[40], rss_swap_bytes=8 * MIB)
    rows[0] = dict(rows[0], rss_swap_bytes=12 * MIB)
    rows[-1] = dict(sample=len(rows)-1, missing=True)
    for row in rows[:20]:
        row['cpu_pct'] = .2
    for row in rows[:-1]:
        row.update(write_bytes=MIB, trial_ms=99, would_defer=True)
    bad = summarize(sample, rev)
    require(len(bad['violations']) == 7 and bad['missing_samples'] == 1, 'limits')
    print('rejected', bad['violations'])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixture', action='store_true')
    parser.add_argument('--revision')
    parser.add_argument('file', nargs='?', type=Path)
    args = parser.parse_args()
    if args.fixture:
        fixture()
    elif args.file and args.revision:
        try:
            report = summarize(json.loads(args.file.read_text()), args.revision)
        except (KeyError, TypeError, ValueError, OverflowError, OSError):
            parser.error('invalid or incomplete private input, see docs/headless.md')
        print(json.dumps(report))
        raise SystemExit(int(bool(report['violations'])))
    else:
        parser.error('supply --fixture or --revision SHA private.json')
