"""Exercise the build checker with a private temporary fixture, no daemon."""
import json
import runpy
import tempfile
import unittest
from pathlib import Path

evaluate = runpy.run_path(str(Path(__file__).with_name('p11-build.py')))['evaluate']


class BuildCheck(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.samples = [[phase, i, 0, 4096, writes, '1', 100 + i]
                        for i, (phase, writes) in enumerate(zip(
                            ['idle'] * 2 + ['busy'] * 4 + ['recovery'] * 3,
                            [0, 0, 0, 100, 100, 100, 100, 200, 200]))]
        self.jobs = [dict(task=task, status='passed', exit_code=0, elapsed_ms=1000)
                     for task in ['build', 'test', 'test']]
        self.records = [
            dict(sequence=i, outcome='skipped', dropped=0,
                 frame=dict(timestamp_unix_ms=t, boot_id='boot', stale=False,
                            workloads=[dict(id='scope', write_bytes=w)]))
            for i, (t, w) in enumerate([(100000, 0), (103000, 100), (108000, 100)], 1)]
        for name, text in [('times', '102\n103\n103\n104\n104\n105'),
                           ('trial.log', 'complete 9 100'), ('refusal-time', '102.5'),
                           ('refusal-status', '75'), ('refusal.json', '{"status":"busy"}')]:
            (self.root / name).write_text(text)

    def report(self, scope='scope'):
        for name, rows in [('samples', self.samples), ('jobs.jsonl', self.jobs)]:
            (self.root / name).write_text('\n'.join(map(json.dumps, rows)))
        (self.root / 'history.json').write_text(json.dumps(dict(records=self.records)))
        return evaluate(self.root, scope)['violations']

    def test_complete(self):
        self.assertEqual(self.report(), [])

    def test_early_stop(self):
        self.records.pop()
        self.assertEqual(self.report(), ['attribution mismatch', 'missing settled recovery frame'])

    def test_scope(self):
        self.assertIn('attribution mismatch', self.report('wrong'))

    def test_refusal(self):
        (self.root / 'refusal-time').write_text('107')
        self.assertIn('missing overlapping busy refusal', self.report())

    def test_limits(self):
        self.samples[-1][3] = 8 << 20
        self.assertIn('daemon overhead', self.report())

    def test_failed_repeat(self):
        self.jobs[-1]['exit_code'] = 1
        with self.assertRaisesRegex(ValueError, 'failed or missing work'):
            self.report()

    def test_dropped(self):
        self.records[1]['dropped'] = 1
        with self.assertRaisesRegex(ValueError, 'invalid history'):
            self.report()


if __name__ == '__main__':
    unittest.main()
