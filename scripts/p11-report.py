#!/usr/bin/env python3
"""Evaluate private, minute-level matched observations. Print only aggregates."""
import argparse
import json
import math
import re
from pathlib import Path

DAY = 1440
WEEK = 7 * DAY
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
    rows = data['minutes']
    require(len(rows) == WEEK, 'short or long trial')
    baseline, trial, cpu, rss, steady = [], [], [], [], []
    written = missing = deferred = false = 0
    idle = []
    idle_hours = []
    classes = set()
    for i, row in enumerate(rows):
        require(row['minute'] == i and type(row['minute']) is int, 'gap or duplicate')
        if row.get('missing') is True:
            require(set(row) == {'minute', 'missing'}, 'missing minute carries values')
            missing += 1
            idle.clear()
            continue
        group = row['workload']
        require(group in ('idle', 'agents', 'build', 'index', 'mixed')
                and row['baseline_workload'] == group == row['attributed'], 'workload mismatch')
        classes.add(group)
        baseline.append(number(row['baseline_ms'], 'baseline latency', positive=True))
        trial.append(number(row['trial_ms'], 'trial latency', positive=True))
        cpu.append(number(row['cpu_pct'], 'CPU'))
        mem = number(row['rss_swap_bytes'], 'RSS + swap', positive=True, integer=True)
        rss.append(mem)
        if i >= DAY:
            steady.append(mem)
        written += number(row['write_bytes'], 'writes', integer=True)
        require(type(row['would_defer']) is bool and type(row['stall']) is bool,
                'decision labels')
        deferred += row['would_defer']
        false += row['would_defer'] and not row['stall']
        if group == 'idle':
            idle.append(cpu[-1])
            if len(idle) >= 60:
                idle_hours.append(math.fsum(idle[-60:]) / 60)
        else:
            idle.clear()
    require(len(classes) == 5 and idle_hours and steady, 'insufficient workload coverage')
    result = dict(source=data['source'], revision=revision, matched_minutes=len(trial),
                  missing_minutes=missing, baseline_p95_ms=percentile(baseline),
                  trial_p95_ms=percentile(trial), mean_cpu_pct=math.fsum(cpu) / len(cpu),
                  worst_idle_hour_pct=max(idle_hours), peak_rss_swap_bytes=max(rss),
                  steady_peak_bytes=max(steady), write_bytes=written,
                  predicted_deferrals=deferred, predicted_false_deferrals=false)
    violations = []
    for fail, reason in [
        (missing > 0, 'missing observations'),
        (max(idle_hours) >= .2, 'idle CPU'),
        (max(rss) >= 12 * MIB, 'hard memory ceiling'),
        (max(steady) >= 8 * MIB, 'steady memory ceiling'),
        (percentile(trial) > percentile(baseline) * 1.1, 'interactive latency'),
        (written > 7 * 128 * MIB, 'writes'),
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
    for i in range(WEEK):
        label = ('idle', 'agents', 'build', 'index', 'mixed')[(i // 60) % 5]
        rows.append(dict(minute=i, baseline_workload=label, workload=label, attributed=label,
                         baseline_ms=i % 20 + 1, trial_ms=i % 20 + 2, cpu_pct=.1,
                         rss_swap_bytes=6 * MIB, write_bytes=1024,
                         would_defer=i < 12, stall=i < 9))
    sample = dict(source='simulation', revision=rev, minutes=rows)
    result = summarize(sample, rev)
    require(not result['eligible_for_field_review'] and not result['violations']
            and result['predicted_false_deferrals'] == 3
            and result['baseline_p95_ms'] == 19 and result['trial_p95_ms'] == 20
            and result['write_bytes'] == WEEK * 1024, 'fixture totals')
    print(json.dumps(result))
    for bad, reason in [
        (dict(revision='2' * 40), 'revision mismatch'),
        (dict(minutes=rows[:-1]), 'short or long trial'),
        (dict(minutes=[dict(rows[0], attributed='index')] + rows[1:]), 'workload mismatch'),
        (dict(minutes=[dict(rows[0], missing=True, trial_ms=0)] + rows[1:]),
         'missing minute carries values'),
        (dict(minutes=[rows[1]] + rows[1:]), 'gap or duplicate'),
    ]:
        try:
            summarize(sample | bad, rev)
        except ValueError as err:
            require(str(err) == reason, reason)
            print('rejected', reason)
        else:
            raise ValueError('accepted ' + reason)
    rows[DAY] = dict(rows[DAY], rss_swap_bytes=8 * MIB)
    rows[0] = dict(rows[0], rss_swap_bytes=12 * MIB)
    rows[-1] = dict(minute=WEEK-1, missing=True)
    for row in rows[:60]:
        row['cpu_pct'] = .2
    for row in rows[:-1]:
        row.update(write_bytes=MIB, trial_ms=99, would_defer=True)
    bad = summarize(sample, rev)
    require(len(bad['violations']) == 7 and bad['missing_minutes'] == 1, 'limits')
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
