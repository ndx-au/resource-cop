#!/usr/bin/env python3
"""Exercise startup capacity v1 with two independent Linux IPC consumers."""
import copy
import json
import multiprocessing as mp
import os
import socket
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

EXAMPLES = json.loads((Path(__file__).resolve().parents[1] /
                       'docs/contracts/startup-v1.json').read_text())


def check(ok, message):
    if not ok:
        raise AssertionError(message)


def rpc(path, request, invalid=False):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(3)
        sock.connect(str(path))
        sock.sendall(json.dumps(request).encode() + b'\n')
        reply = json.loads(sock.makefile('rb').readline())
    check(reply['id'] == request['id'] and reply['jsonrpc'] == '2.0', reply)
    if invalid:
        check(reply['error']['code'] == -32600, reply)
        return
    return reply['result']


def startup(path, op, ticket='', **fields):
    request = copy.deepcopy(EXAMPLES[op])
    if ticket:
        request['params']['request_id'] = ticket
    request['params'].update(fields)
    try:
        result = rpc(path, request)
    except OSError:
        result = dict(version=1, request_id=ticket, status='unavailable',
                      reason='provider_unavailable')
    check(result['version'] == 1 and result['reason'], result)
    if ticket:
        check(result['request_id'] == ticket, result)
    return result


def expect(result, name):
    expected = EXAMPLES[name]
    check(set(result) == set(expected), result)
    for key in ('status', 'reason', 'version'):
        check(result[key] == expected[key], result)
    for key in ('remaining_ms', 'retry_ms'):
        if key in expected:
            check(0 < result[key] <= expected[key], result)


def begin(path):
    result = startup(path, 'begin')
    expect(result, 'ready')
    check(result['request_id'], 'missing ID')
    return result['request_id']


def client(path, barrier, pipe):
    ticket = begin(path)
    barrier.wait(timeout=5)
    while True:
        pipe.send(startup(path, 'acquire', ticket))
        if pipe.recv() == 'exit':
            return


def budget(path):
    return rpc(path, dict(EXAMPLES['begin'], method='budget',
                          params=dict(kind='build', storage=EXAMPLES['acquire']['params']['storage'])))


def accounting(path, count):
    result = budget(path)
    check(result['storage']['reserved_bytes'] == count * 1048576, result)
    check(result['headroom_ram_mib'] == 24576 - count * 64, result)
    check(len(result['active_leases']) == count, result)


def validate(statuses, recovery, stale, unchanged):
    check(sorted(statuses) == ['granted', 'retry'], 'exclusivity')
    check(recovery == 'granted', 'owner loss')
    check(stale == 'expired', 'stale grant')
    check(unchanged, 'build budget')


def race(path):
    ctx = mp.get_context('spawn')
    barrier = ctx.Barrier(2)
    workers = []
    pipes = []
    try:
        for _ in range(2):
            parent, child = ctx.Pipe()
            proc = ctx.Process(target=client, args=(path, barrier, child))
            proc.start()
            child.close()
            workers.append(proc)
            pipes.append(parent)
        start = time.monotonic()
        check(all(p.poll(10) for p in pipes), 'race timeout')
        replies = [p.recv() for p in pipes]
        statuses = [r['status'] for r in replies]
        print('race', statuses, 'ms since dispatch', round((time.monotonic()-start)*1000))
        check(sorted(statuses) == ['granted', 'retry'], 'exclusivity')
        winner = statuses.index('granted')
        loser = 1 - winner
        expect(replies[loser], 'retry')
        expect(replies[winner], 'grant')
        accounting(path, 1)
        # A different process cannot release the winner's reservation.
        expect(startup(path, 'release', replies[winner]['request_id']), 'expired')
        accounting(path, 1)
        pipes[winner].send('exit')
        workers[winner].join(5)
        check(workers[winner].exitcode == 0, 'winner exit')
        time.sleep(replies[loser]['retry_ms'] / 1000)
        pipes[loser].send('retry')
        check(pipes[loser].poll(5), 'retry timeout')
        recovered = pipes[loser].recv()
        expect(recovered, 'grant')
        accounting(path, 1)
        print('owner exit, retry', recovered['status'], 'ms since dispatch',
              round((time.monotonic()-start)*1000))
        pipes[loser].send('exit')
        workers[loser].join(5)
        check(workers[loser].exitcode == 0, 'loser exit')
        accounting(path, 0)
        return statuses, recovered['status']
    finally:
        for worker in workers:
            if worker.is_alive():
                worker.terminate()
            worker.join(5)


@contextmanager
def daemon(root, path):
    with subprocess.Popen(['resource-copd', '--socket', path, '--proc-root', root/'proc',
                           '--incidents-dir', root/'history', '--disable-governor']) as child:
        try:
            for _ in range(100):
                if path.exists() and child.poll() is None:
                    try:
                        budget(path)
                        break
                    except OSError:
                        pass
                time.sleep(.05)
            else:
                raise RuntimeError('startup timeout')
            yield
        finally:
            child.terminate()


def exercise(root):
    proc = root/'proc'
    (proc/'pressure').mkdir(parents=True)
    (proc/'meminfo').write_text('MemTotal: 33554432 kB\nMemAvailable: 25165824 kB\n')
    (proc/'vmstat').write_text('pswpin 0\npswpout 0\n')
    path = root/'runtime'/'daemon.sock'
    os.environ.update(XDG_RUNTIME_DIR=str(root), XDG_STATE_HOME=str(root), HOME=str(root))

    def pressure(avg, queue):
        (proc/'pressure/io').write_text(f'some avg10={avg} avg60=0 avg300=0 total=100000\n'
                                        'full avg10=0 avg60=0 avg300=0 total=0\n')
        (proc/'diskstats').write_text(f'8 0 sda 1 0 4 0 1 0 4 0 {queue} 200 300\n')

    def ordinary():
        raw = subprocess.check_output(['rcop', '--socket', path, 'budget', '--kind', 'build', '--json'])
        result = json.loads(raw)
        check(result['decision'] == 'allow', result)
        return [result[key] for key in ('decision', 'recommended_jobs', 'headroom_ram_mib',
                                       'active_leases', 'reasons')]

    pressure(0, 0)
    with daemon(root, path):
        baseline = ordinary()
        ticket = begin(path)
        request = copy.deepcopy(EXAMPLES['acquire'])
        request['params']['request_id'] = ticket
        for key, value in [('version', 2), ('request_id', ''), ('request_id', None),
                           ('ttl_s', 0), ('ttl_s', 61), ('ram_bytes', 0)]:
            bad = copy.deepcopy(request)
            if value is None:
                del bad['params'][key]
            else:
                bad['params'][key] = value
            rpc(path, bad, invalid=True)
        storage = request['params']['storage']
        for fields, reason in [
                ({'storage': dict(storage, available_bytes=0)}, 'insufficient_destination_space'),
                ({'storage': dict(storage, root_available_bytes=0)}, 'root_reserve'),
                ({'ram_bytes': 1 << 40}, 'memory_pressure')]:
            denied = startup(path, 'acquire', ticket, **fields)
            check(denied['status'] == 'retry' and denied['reason'] == reason, denied)
            accounting(path, 0)
        # A separate build occupies the same filesystem. No startup can double-spend it.
        build = dict(request, method='lease_acquire', params={
            'slot': 'build', 'pid': 0, 'ttl_s': 30, 'owner': 'compiler',
            'storage': dict(storage, expected_bytes=storage['available_bytes'])})
        build_id = rpc(path, build)['lease']['id']
        blocked = rpc(path, request)
        check(blocked['status'] == 'retry' and blocked['reason'] == 'insufficient_destination_space', blocked)
        check(rpc(path, dict(request, method='lease_release', params={'id': build_id}))['ok'], 'build release')
        first = rpc(path, request)
        expect(first, 'grant')
        time.sleep(.05)
        second = rpc(path, request)
        expect(second, 'grant')
        check(second['remaining_ms'] < first['remaining_ms'], 'duplicate extended grant')
        rpc(path, dict(request, params=dict(request['params'], ttl_s=30)), invalid=True)
        accounting(path, 1)
        check(rpc(path, build)['status'] == 'denied_storage', 'build bypassed startup storage')
        lid = budget(path)['active_leases'][0]['id']
        for action, params in [('lease_release', {'id': lid}), ('lease_renew', {'id': lid, 'ttl_s': 3600})]:
            check(not rpc(path, dict(request, method=action, params=params))['ok'], action)
        accounting(path, 1)
        for _ in range(2):
            expect(startup(path, 'release', ticket), 'released')
        expect(rpc(path, request), 'expired')
        accounting(path, 0)
        ticket = begin(path)
        expect(startup(path, 'acquire', ticket, ttl_s=1), 'grant')
        time.sleep(1.1)
        expect(startup(path, 'acquire', ticket, ttl_s=1), 'expired')
        accounting(path, 0)
        statuses, recovered = race(path)
        ticket = begin(path)
        expect(startup(path, 'acquire', ticket), 'grant')
    expect(startup(path, 'acquire', ticket), 'unavailable')
    with daemon(root, path):
        stale = startup(path, 'acquire', ticket)
        expect(stale, 'expired')
        accounting(path, 0)
        unchanged = baseline == ordinary()
        pressure(65, 8)
        for _ in range(100):
            if budget(path)['io']['deferred']:
                break
            time.sleep(.05)
        denied = startup(path, 'acquire', begin(path))
        check(denied['status'] == 'retry' and denied['reason'] == 'sustained_io_stall', denied)
        accounting(path, 0)
    trace = [statuses, recovered, stale['status'], unchanged]
    validate(*trace)
    for i, value in enumerate([['granted', 'granted'], 'retry', 'granted', False]):
        bad = trace.copy()
        bad[i] = value
        try:
            validate(*bad)
        except AssertionError as error:
            print('rejected control', error)
        else:
            raise AssertionError('missed mutation')
    print('startup v1 lifecycle, admission and build budget checks passed')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp))
