"""Exercise the event reader in memory; never launch a CLI or spend quota."""
import asyncio
import json
from types import SimpleNamespace
import unittest

from live import Codex


class Writer:
    def __init__(self):
        self.requests = []

    def write(self, data):
        self.requests.append(json.loads(data))

    async def drain(self):
        pass


class EventReaderTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.client = Codex()
        self.stream = asyncio.StreamReader()
        self.client.p = SimpleNamespace(stdout=self.stream, stdin=Writer())
        self.reader = asyncio.create_task(self.client.read())

    async def asyncTearDown(self):
        if not self.stream.at_eof():
            self.stream.feed_eof()
        await self.reader

    def emit(self, message):
        self.stream.feed_data((json.dumps(message) + '\n').encode())

    def finish(self, turn_id, status='completed'):
        self.emit({'method': 'turn/completed',
                   'params': {'turn': {'id': turn_id, 'status': status}}})

    async def test_completion_before_start_reply_is_not_lost(self):
        start = asyncio.create_task(self.client.turn('thread', 'fixture'))
        await asyncio.sleep(0)
        request = self.client.p.stdin.requests[-1]
        self.finish('early')
        self.emit({'id': request['id'], 'result': {'turn': {'id': 'early'}}})
        turn = await asyncio.wait_for(start, 1)
        self.assertEqual(await self.client.completed(turn, 1), 'completed')

    async def test_other_turn_does_not_finish_waiter(self):
        waiting = asyncio.create_task(self.client.completed('target', 1))
        self.stream.feed_data(b'non-json diagnostic\n')
        self.finish('unrelated')
        await asyncio.sleep(0)
        self.assertFalse(waiting.done())
        self.finish('target', 'interrupted')
        self.assertEqual(await waiting, 'interrupted')

    async def test_timeout_does_not_cancel_another_waiter(self):
        waiting = asyncio.create_task(self.client.completed('shared', 1))
        with self.assertRaises(TimeoutError):
            await self.client.completed('shared', .01)
        self.finish('shared')
        self.assertEqual(await waiting, 'completed')
        self.assertEqual(await self.client.completed('shared', 1), 'completed')

    async def test_cancelled_waiter_does_not_lose_later_completion(self):
        waiting = asyncio.create_task(self.client.completed('cancelled', 1))
        await asyncio.sleep(0)
        waiting.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await waiting
        self.finish('cancelled')
        self.assertEqual(await self.client.completed('cancelled', 1), 'completed')

    async def test_disconnect_releases_rpc_and_turn_waiters(self):
        rpc = asyncio.create_task(self.client.rpc('account/read', {}, timeout=10))
        waiting = asyncio.create_task(self.client.completed('missing', timeout=10))
        await asyncio.sleep(0)
        self.stream.feed_eof()
        for task in [rpc, waiting]:
            with self.assertRaises(ConnectionError):
                await asyncio.wait_for(task, 1)
        self.assertEqual(self.client.pending, {})
        with self.assertRaises(ConnectionError):
            await self.client.rpc('account/read', {})

    async def test_output_burst_keeps_counts_not_payloads(self):
        delta = {'method': 'item/agentMessage/delta',
                 'params': {'delta': 'x' * 1024}}
        for _ in range(5000):
            self.emit(delta)
        self.finish('burst')
        self.assertEqual(await self.client.completed('burst', 2), 'completed')
        self.assertEqual(self.client.event_counts['item/agentMessage/delta'], 5000)
        self.assertEqual(self.client.event_counts['turn/completed'], 1)
        self.assertEqual(self.client.completed_turns, {'burst': 'completed'})
        self.assertFalse(hasattr(self.client, 'events'))


if __name__ == '__main__':
    unittest.main()
