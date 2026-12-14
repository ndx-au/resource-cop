#!/usr/bin/env python3
"""Replay synthetic pressure through the installed Linux daemon and CLI."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from time import monotonic as clock


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def validate(burst, sustained, labels, status, grants, launched):
    check(burst == 'allow', 'false burst deferral')
    check(sustained == 'deny', 'missed sustained stall')
    check(labels['readers'] == ['reader.scope'] and labels['writers'] == ['writer.scope']
          and labels['waiters'] == ['blocked.scope'], 'incorrect I/O attribution')
    check(status['incidents_recorded'] == 0 and not status['frozen_scopes'], 'containment')
    check(not launched, 'unchecked launch')
    check([name for name, _ in grants] == ['compiler', 'indexer', 'agent'], 'unfair recovery')
    check(all(b[1]-a[1] >= 180 for a, b in zip(grants, grants[1:])), 'simultaneous drain')


def controls(**observed):
    validate(**observed)
    mutations = {
        'memory-only classifier': dict(sustained='allow'),
        'every-burst classifier': dict(burst='deny'),
        'blocked reader blamed': dict(labels=dict(observed['labels'], readers=['blocked.scope'])),
        'containment': dict(status=dict(observed['status'], incidents_recorded=1)),
        'unchecked launch': dict(launched=True),
        'starvation': dict(grants=observed['grants'][:-1]),
        'simultaneous drain': dict(grants=[(name, 0) for name, _ in observed['grants']]),
    }
    for name, patch in mutations.items():
        try:
            validate(**(observed | patch))
        except AssertionError as exc:
            print('rejected control', name, '-', exc)
        else:
            raise AssertionError(f'accepted bad control: {name}')


def wait_until(probe, timeout=6):
    end = clock() + timeout
    while clock() < end:
        value = probe()
        if value:
            return value
        time.sleep(.04)
    raise TimeoutError(probe)


def pressure(path, avg):
    temp = path.with_suffix('.new')
    temp.write_text(f'some avg10={avg} avg60=0 avg300=0 total=100000\n'
                    'full avg10=0 avg60=0 avg300=0 total=0\n')
    temp.replace(path)


def replay(root):
    proc = root / 'proc'
    psi = proc / 'pressure'
    psi.mkdir(parents=True)
    (proc / 'meminfo').write_text('MemTotal: 33554432 kB\nMemAvailable: 25165824 kB\n')
    (proc / 'vmstat').write_text('pswpin 0\npswpout 0\n')
    config = root / 'policy.toml'
    config.write_text('[general]\nprofile = "agent-swarm"\n[builds]\nmax_concurrent_builds = 3\n')
    socket = root / 'runtime' / 'daemon.sock'
    rcop = ['rcop', '--socket', socket]
    groups = root / 'sys/fs/cgroup'
    for key in ('reader', 'writer', 'blocked'):
        group = groups / f'{key}.scope'
        group.mkdir(parents=True)
        (group / 'io.stat').write_text('8:0 rbytes=0 wbytes=0\n')
        pressure(group / 'io.pressure', 70 if key == 'blocked' else 0)

    def inject(io, queue, memory=0):
        pressure(psi / 'memory', memory)
        pressure(psi / 'io', io)
        (proc / 'diskstats').write_text(f'8 0 sda 1 0 4 0 1 0 4 0 {queue} 200 300\n')
        return clock()

    def call(*args):
        return subprocess.run([*rcop, *args], capture_output=True, timeout=5)

    def budget():
        out = call('budget', '--kind', 'build', '--json')
        check(out.returncode in (0, 2, 3), out)
        return json.loads(out.stdout)

    def observe(reason, start):
        result = wait_until(lambda: (b if (b := budget())['io']['reason'] == reason else None))
        print(reason, 'injection_to_cli_ms', round((clock()-start)*1000), result['decision'])
        return result

    def lease(owner):
        return ['lease', 'acquire', '--slot', 'build', '--owner', owner, '--json']

    def inventory():
        return call('disk', 'inventory', '--destination', root, '--json')

    def inventory_allowed(stage):
        result = inventory()
        check(result.returncode == 0 and json.loads(result.stdout)['items'] == [], result)
        print('inventory allowed', stage)

    inventory_allowed('standalone')
    inject(0, 0)
    with subprocess.Popen(['resource-copd', '--socket', socket, '--config', config,
                           '--proc-root', proc, '--incidents-dir', root / 'history',
                           '--thaw-cooldown-ms', '100']) as daemon:
        try:
            wait_until(lambda: socket.exists() and call('ping').returncode == 0)
            check(budget()['decision'] == 'allow', 'healthy')
            start = inject(60, 4)
            burst = observe('io_burst', start)
            check(burst['decision'] == 'allow', 'false burst deferral')
            out = call(*lease('burst'))
            check(out.returncode == 0, out)
            lid = json.loads(out.stdout)['lease']['id']
            check(call('lease', 'release', '--id', lid).returncode == 0, 'release burst')
            observe('io_clear', inject(0, 0))
            start = inject(65, 8)
            denied = observe('sustained_io_stall', start)
            check(denied['decision'] == 'deny' and denied['headroom_ram_mib'] >= 16000, denied)
            check(denied['level'] == 'L0_HEALTHY', denied)
            check(denied['io']['retry_ms'] > 0, denied)
            for role, stats in [('reader','rbytes=1048576 wbytes=0'), ('writer','rbytes=0 wbytes=8388608')]:
                (groups/f'{role}.scope/io.stat').write_text(f'8:0 {stats}\n')
            labels = wait_until(lambda: (i if (i := budget()['io'])['readers'] and i['writers'] else None))
            check(labels['readers'] == ['reader.scope'] and labels['writers'] == ['writer.scope']
                  and labels['waiters'] == ['blocked.scope'], labels)
            print('I/O roles', labels['readers'], labels['writers'], labels['waiters'])
            scan = call('disk', 'scan', '--json')
            check(scan.returncode != 0 and b'sustained_io_stall' in scan.stdout + scan.stderr, scan)
            report = inventory()
            check(budget()['decision'] == 'deny', 'stall ended unexpectedly')
            check(report.returncode != 0 and b'sustained_io_stall' in report.stdout + report.stderr,
                  report)
            print('inventory deferred during sustained stall')
            marker = root / 'launched'
            out = call('run', '--profile', 'rust-build', '--', 'touch', marker)
            check(out.returncode != 0 and b'storage contention' in out.stdout + out.stderr
                  and not marker.exists(), out)
            status = json.loads(call('status', '--json').stdout)
            check(status['incidents_recorded'] == 0 and not status['frozen_scopes'], status)
            print('io-only containment incidents', status['incidents_recorded'])
            clients = []
            try:
                for name in ['compiler', 'indexer', 'agent']:
                    before = budget()['io']['queued']
                    clients.append(subprocess.Popen([*rcop, *lease(name), '--wait', '--wait-timeout', '12s'],
                                                    stdout=subprocess.PIPE))
                    wait_until(lambda: budget()['io']['queued'] > before)
                check(all(c.poll() is None for c in clients), 'unchecked launch')
                start = inject(0, 0)
                grants = []
                while len(grants) < len(clients) and clock()-start < 10:
                    for c in clients:
                        if c.stdout.closed or c.poll() is None:
                            continue
                        result = json.load(c.stdout)
                        c.stdout.close()
                        check(result['status'] == 'granted', result)
                        grants.append((result['lease']['owner'], round((clock()-start)*1000)))
                    time.sleep(.01)
                print('recovery order and ms', grants)
                controls(burst=burst['decision'], sustained=denied['decision'], labels=labels,
                         status=status, grants=grants, launched=marker.exists())
            finally:
                for c in clients:
                    if c.poll() is None:
                        c.kill()
                    c.wait()
            for entry in budget()['active_leases']:
                check(call('lease','release','--id',entry['id']).returncode == 0, entry)
            wait_until(lambda: not budget()['io']['deferred'])
            inventory_allowed('recovery')
            (proc/'diskstats').unlink()
            missing = observe('io_telemetry_missing', clock())
            check(missing['decision'] == 'allow' and missing['io']['max_in_flight'] is None, missing)
            inject(0, 0, memory=25)
            memory = wait_until(lambda: (b if (b := budget())['level'] == 'L2_CONTAINMENT' else None))
            check(memory['decision'] == 'deny' and not memory['io']['deferred'], memory)
            combined = observe('sustained_io_stall', inject(60, 9, memory=25))
            check(combined['decision'] == 'deny' and combined['level'] == 'L2_CONTAINMENT', combined)
            print('memory-only and combined L2, 0 false deferrals / 3 eligible budget labels')
        finally:
            daemon.terminate()
            daemon.wait(timeout=5)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as job:
        os.environ.update(XDG_RUNTIME_DIR=job, XDG_STATE_HOME=job, HOME=job)
        replay(Path(job))
