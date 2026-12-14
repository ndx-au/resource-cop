#!/usr/bin/env python3
"""Exercise observation in an explicitly marked, disposable Debian VM only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import time

ROOT = Path('/var/lib/rcop-p11')
LIVE = Path('/run/rcop-p11')
UNIT = 'rcop-p11-observe.service'
GROUPS = {'build': 8 << 20, 'index': 2 << 20}
TOOLS = ('resource-copd', 'rcop')


def require(ok, message):
    if not ok:
        raise ValueError(message)


def run(*cmd):
    return subprocess.check_output(cmd, text=True, timeout=60).strip()


def guard():
    require(os.getuid() == 0 and Path('/etc/rcop-disposable').is_file()
            and Path('/etc/debian_version').is_file()
            and Path('/proc/1/comm').read_text().strip() == 'systemd'
            and Path('/sys/fs/cgroup/cgroup.controllers').is_file()
            and run('systemd-detect-virt', '--vm') in ('qemu', 'kvm'),
            'requires a marked disposable Debian QEMU guest as root')


def boot():
    return Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def digest(directory):
    return {t: hashlib.file_digest((directory / t).open('rb'), 'sha256').hexdigest()
            for t in TOOLS}


def history(previous=False):
    return json.loads(run(ROOT / 'rcop', 'incidents', '--history', '--last', '256',
                          '--incidents-dir', ROOT / 'history', '--json',
                          *(['--previous-boot'] if previous else [])))['records']


def limits():
    require(run('systemctl', 'is-active', 'systemd-oomd.service') == 'active', 'OOM manager')
    return run('systemctl', 'show', 'systemd-oomd.service', 'system.slice',
               '--property=Id,MemoryMin,MemoryHigh,MemoryMax,CPUWeight,CPUQuotaPerSecUSec,IOWeight')


def wait(probe):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        value = probe()
        if value:
            return value
        time.sleep(1)
    raise TimeoutError('guest observation failed to converge')


def verify(data, records, current, revision, installed, settings):
    require(data['revision'] == revision and installed == data['digests'], 'revision')
    require(settings == data['limits'] and data['oom_pid_before'] == data['oom_pid_after'],
            'protections')
    require(current != data['boot'] and records and
            all(r['frame']['boot_id'] == data['boot'] for r in records), 'previous boot')
    require(data['peak_bytes'] < 12 << 20, 'memory ceiling')
    # An orderly restart can journal a skipped thaw when no scopes were frozen.
    require(data['restart'] and not data['actions'] and all(
        r['outcome'] == 'skipped' and r['action'] in ('containment', 'thaw')
        for r in records), 'observation only')
    start, end = data['start'], data['end']
    require(type(start) is int and type(end) is int and 0 <= start < end and
            all(type(r['sequence']) is int for r in records), 'coverage')
    rows = [r for r in records if start < r['sequence'] <= end]
    require(len(rows) == end - start and len({r['sequence'] for r in rows}) == len(rows)
            and all(not r['frame']['stale'] and not r['dropped'] for r in rows), 'coverage')
    counts = {}
    for role, expected in GROUPS.items():
        name = f'system.slice/rcop-p11-{role}.service'
        observed = 0
        for row in rows:
            workloads = row['frame']['workloads']
            require(isinstance(workloads, list), 'workload coverage')
            deltas = [w.get('write_bytes') for w in workloads if w['id'] == name]
            require(len(deltas) == 1, 'workload coverage')
            require(type(deltas[0]) is int and deltas[0] >= 0, 'write delta')
            observed += deltas[0]
        process, system = data['counters'][role]
        require(expected <= process <= expected + 524288 and
                abs(system - process) <= 524288 and abs(observed - system) <= 524288,
                'attribution')
        counts[role] = dict(process=process, cgroup=system, history=observed)
    return dict(revision=revision, recovered=True, bytes=counts,
                sampled_peak_bytes=data['peak_bytes'], field_qualified=False)


# Workers remain alive through the last sample so short jobs cannot disappear
# from the cgroup hierarchy during the observation.
WORKER = r"""
import os, subprocess, sys, time
from pathlib import Path
role, size = sys.argv[1], int(sys.argv[2])
live = Path('/run/rcop-p11')
root = Path('/var/lib/rcop-p11')
(live / (role + '.ready')).touch()
while not (live / 'go').is_file():
    time.sleep(.2)
if role == 'build':
    for i in range(4):
        src = root / f'unit{i}.c'
        src.write_text(f'int f{i}(void) {{ return {i}; }}')
        subprocess.run(['tcc', '-c', src, '-o', src.with_suffix('.o')], check=True)
    item = b'compiled-object\n'
else:
    item = b'\n'.join(sorted(set(Path('/proc/filesystems').read_bytes().split()))) + b'\n'
with (root / role).open('wb') as output:
    output.write((item * (size // len(item) + 1))[:size])
    output.flush()
    os.fsync(output)
(live / (role + '.done')).touch()
while not (live / 'finish').is_file():
    time.sleep(.2)
"""


def pid(unit):
    return int(run('systemctl', 'show', '--property=MainPID', '--value', unit))


def counters(role):
    unit = f'rcop-p11-{role}.service'
    proc = Path('/proc') / str(pid(unit))
    group = f'/system.slice/{unit}'
    require(f'0::{group}' in (proc / 'cgroup').read_text().splitlines(), 'worker membership')
    process = int(next(s.split()[1] for s in (proc / 'io').read_text().splitlines()
                       if s.startswith('write_bytes:')))
    system = sum(int(s[7:]) for s in Path('/sys/fs/cgroup' + group + '/io.stat').read_text()
                 .split() if s.startswith('wbytes='))
    return process, system


def prepare(args):
    require(args.bin_dir and shutil.which('tcc'), 'binary directory and tcc required')
    data = dict(boot=boot(), revision=args.revision, limits=limits(),
                oom_pid_before=pid('systemd-oomd'), digests=digest(args.bin_dir))
    ROOT.mkdir(mode=0o700)
    LIVE.mkdir(mode=0o700)
    for t in TOOLS:
        shutil.copyfile(args.bin_dir / t, ROOT / t)
        (ROOT / t).chmod(0o755)
    require(digest(ROOT) == data['digests'], 'installation mismatch')
    sock = LIVE / 'daemon.sock'
    run('systemd-run', '--unit=' + UNIT, '--service-type=exec',
        ROOT / 'resource-copd', '--disable-governor', '--incidents-dir', ROOT / 'history',
        '--socket', sock)
    first = pid(UNIT)
    wait(sock.exists)
    run('systemctl', 'restart', UNIT)
    daemon = pid(UNIT)
    data['restart'] = daemon > 0 and first > 0 and daemon != first
    peaks = []

    def status():
        status_path = Path('/proc') / str(daemon) / 'status'
        peaks.append(sum(int(s.split()[1]) * 1024 for s in status_path.read_text().splitlines()
                         if s.startswith(('VmRSS:', 'VmSwap:'))))
        return json.loads(run(ROOT / 'rcop', '--socket', sock, 'status', '--json'))

    wait(sock.exists)
    wait(lambda: status()['evidence']['saved'] > 0)
    for role, size in GROUPS.items():
        run('systemd-run', '--unit=rcop-p11-' + role, '--service-type=exec',
            '--property=IOAccounting=yes', '--property=RuntimeMaxSec=300',
            'python3', '-c', WORKER, role, str(size))
    wait(lambda: all((LIVE / (r + '.ready')).exists() for r in GROUPS))
    start = history()[0]['sequence']
    wait(lambda: history()[0]['sequence'] > start)
    data['start'] = history()[0]['sequence']
    before = {r: counters(r) for r in GROUPS}
    (LIVE / 'go').touch()
    wait(lambda: all((LIVE / (r + '.done')).exists() for r in GROUPS))
    last = history()[0]['sequence']
    wait(lambda: history()[0]['sequence'] > last)
    data['end'] = history()[0]['sequence']
    data['counters'] = {r: [a-b for a, b in zip(counters(r), before[r])] for r in GROUPS}
    (LIVE / 'finish').touch()
    final = status()
    data.update(actions=final['active_frozen_scopes'] + final['incidents_recorded'],
                peak_bytes=max(peaks), oom_pid_after=pid('systemd-oomd'))
    require(limits() == data['limits'], 'limits changed')
    (ROOT / 'trial.json').write_text(json.dumps(data))
    os.sync()
    print('Guest ready for external reset', data['counters'], flush=True)


def fixture():
    rev = '1' * 40
    data = dict(boot='before', revision=rev, limits='unchanged', oom_pid_before=1,
                oom_pid_after=1, digests={'rcop': 'digest'}, start=3, end=4, actions=0,
                restart=True, peak_bytes=5 << 20,
                counters={r: [n, n] for r, n in GROUPS.items()})
    groups = [dict(id=f'system.slice/rcop-p11-{r}.service', write_bytes=n)
              for r, n in GROUPS.items()]
    row = dict(sequence=4, dropped=0, outcome='skipped', action='containment',
               frame=dict(boot_id='before', stale=False, workloads=groups))
    args = dict(data=data, records=[row], current='after', revision=rev,
                installed=data['digests'], settings='unchanged')
    print(json.dumps(verify(**args)))
    swapped = [dict(g, id=groups[1-i]['id']) for i, g in enumerate(groups)]
    def sample(seq, workloads):
        return dict(row, sequence=seq, frame=dict(row['frame'], workloads=workloads))

    def window(second, first=row):
        return dict(data=dict(data, end=5), records=[second, first])

    half = [dict(g, write_bytes=g['write_bytes'] // 2) for g in groups]
    zero = [dict(g, write_bytes=0) for g in groups]
    thaw = dict(row, sequence=2, action='thaw')
    verify(**(args | window(sample(5, half), sample(4, half))))
    verify(**(args | window(sample(5, zero))))
    verify(**(args | dict(records=[row, thaw])))
    for change, reason in [
        (window(sample(4, half), sample(4, half)), 'coverage'),
        (window(sample(6, zero)), 'coverage'),
        (window(sample(5, zero[:1])), 'workload coverage'),
        (window(sample(5, zero + zero[:1])), 'workload coverage'),
        (window(sample(5, None)), 'workload coverage'),
        (window(sample(5, [dict(g, write_bytes=None) for g in groups])), 'write delta'),
        (window(sample(5, [dict(zero[0], write_bytes=-1), zero[1]])), 'write delta'),
        (window(sample(5, [dict(zero[0], write_bytes=False), zero[1]])), 'write delta'),
        (dict(records=[row, dict(thaw, outcome='completed')]), 'observation only'),
        (dict(records=[row, dict(thaw, outcome='failed')]), 'observation only'),
        (dict(records=[row, dict(thaw, action='freeze')]), 'observation only'),
        (dict(data=dict(data, actions=1)), 'observation only'),
        (dict(records=[dict(row, frame=dict(row['frame'], workloads=swapped))]), 'attribution'),
        (dict(settings='changed'), 'protections'),
        (dict(records=[]), 'previous boot'),
        (dict(records=[dict(row, outcome='completed')]), 'observation only'),
        (dict(revision='2' * 40), 'revision'),
        (dict(data=dict(data, peak_bytes=12 << 20)), 'memory ceiling'),
        (dict(records=[dict(row, dropped=1)]), 'coverage'),
    ]:
        try:
            verify(**(args | change))
        except ValueError as err:
            require(str(err) == reason, reason)
            print('rejected', reason)
        else:
            raise ValueError('accepted ' + reason)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=('fixture', 'prepare', 'recover'))
    parser.add_argument('--bin-dir', type=Path)
    parser.add_argument('--revision')
    args = parser.parse_args()
    if args.mode == 'fixture':
        fixture()
    else:
        require(re.fullmatch('[a-f0-9]{40}', args.revision or ''), 'full revision required')
        guard()
        if args.mode == 'prepare':
            prepare(args)
        else:
            result = verify(json.loads((ROOT / 'trial.json').read_text()), history(True),
                            boot(), args.revision, digest(ROOT), limits())
            print(json.dumps(result))
