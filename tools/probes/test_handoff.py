"""Durability and accounting tests: no provider calls or subscription usage."""
from pathlib import Path
import tempfile
import unittest

from handoff import Journal, tokens


class JournalTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name) / 'journal.sqlite'
        self.j = Journal(self.path)

    def tearDown(self):
        self.j.db.close()
        self.tmp.cleanup()

    def reopen(self):
        self.j.db.close()
        self.j = Journal(self.path)

    def test_restart_preserves_checkpoint_usage_and_exact_switch(self):
        first = self.j.begin('codex', 'initial')
        self.j.observe(first, model='model-a', usage={'input': 100, 'output': 5})
        self.j.observe(first, usage={'input': 140, 'output': 8})
        self.j.observe(first, usage={'input': 140, 'output': 8})
        self.j.finish(first, 'interrupted', True, {'remaining': ['second function']})
        self.reopen()
        second = self.j.begin('gemini', 'injected quota')
        self.j.observe(second, model='model-b')
        self.j.finish(second, 'completed', True, {'checks': 'passed'})
        report = self.j.report()
        a, b = report['attempts']
        self.assertEqual(a['usage'], {'input': 140, 'output': 8})
        self.assertEqual(a['checkpoint'], {'remaining': ['second function']})
        self.assertEqual((b['previous_id'], b['previous_seq']), (first, 3))
        self.assertEqual(b['reason'], 'injected quota')
        self.assertIsNone(b['usage'])
        self.assertIsNone(b['cost']['amount'])
        self.assertEqual(report['task']['state'], 'completed')
        with self.assertRaises(RuntimeError):
            self.j.begin('codex', 'duplicate completion')

    def test_unknown_active_owner_blocks_after_restart(self):
        self.j.begin('codex', 'initial')
        self.reopen()
        with self.assertRaisesRegex(RuntimeError, 'termination is unconfirmed'):
            self.j.begin('gemini', 'unsafe retry')
        self.assertEqual(len(self.j.report()['attempts']), 1)

    def test_failed_attempt_retains_usage_in_retry_report(self):
        first = self.j.begin('codex', 'initial')
        self.j.observe(first, model='model-a', usage={'input': 17, 'output': 0})
        self.j.finish(first, 'verification_failed', True, {'checks': 'failed'})
        second = self.j.begin('codex', 'repair after failed verification')
        self.j.observe(second, model='model-a', usage={'input': 21, 'output': 3})
        self.j.finish(second, 'completed', True, {'checks': 'passed'})
        self.reopen()
        runs = self.j.report()['attempts']
        self.assertEqual([r['status'] for r in runs], ['verification_failed', 'completed'])
        self.assertEqual(sum(r['usage']['input'] for r in runs), 38)
        # Late output cannot mutate a finished attempt.
        self.j.observe(first, usage={'input': 9999})
        self.assertEqual(self.j.report()['attempts'][0]['usage']['input'], 17)

    def test_competing_process_cannot_claim_active_task(self):
        other = Journal(self.path)
        try:
            self.j.begin('codex', 'first claimant')
            with self.assertRaises(RuntimeError):
                other.begin('gemini', 'second claimant')
        finally:
            other.db.close()

    def test_invalid_counters_are_unknown_and_subsets_not_added(self):
        keys = {'input': 'in', 'output': 'out', 'cached_input': 'cache'}
        self.assertEqual(tokens({'in': 100, 'out': 5, 'cache': 70}, keys),
                         {'input': 100, 'output': 5, 'cached_input': 70})
        self.assertEqual(tokens({'in': True, 'out': -5, 'cache': '70'}, keys),
                         dict.fromkeys(keys))


if __name__ == '__main__':
    unittest.main()
