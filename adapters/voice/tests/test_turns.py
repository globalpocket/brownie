"""No hardware, third-party modules, microphone or network required."""
import asyncio
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import AsyncMock

from brownie_voice import Input, VoiceBridge
from brownie_voice.native import BYTES, ZERO, Vqe, WorkerError
from brownie_voice.turns import PREFIX, Turns

AUDIO = b"\x08\x00" * 256
START = "input_audio_buffer.speech_started"
STOP = "input_audio_buffer.speech_stopped"
COMMIT = "input_audio_buffer.committed"
DONE = PREFIX + "completed"
FAILED = PREFIX + "failed"


class TurnTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.voiced = False
        self.decoder = AsyncMock()
        self.decoder.decode.return_value = "今何時ですか"
        self.turns = Turns(lambda _: self.voiced, self.decoder)
        self.addAsyncCleanup(self.turns.close)

    def feed(self, voiced, count, gate=True):
        self.voiced = voiced
        for _ in range(count):
            self.turns.push(AUDIO if voiced else ZERO, voiced and gate)

    def utterance(self):
        self.feed(True, 60)
        self.feed(False, 2)

    async def next(self, kind):
        row = await asyncio.wait_for(self.turns.event(), 1)
        self.assertEqual(row["type"], kind)
        return row

    async def committed(self):
        rows = [await self.next(kind) for kind in (START, STOP, COMMIT)]
        self.assertEqual(len({r["item_id"] for r in rows}), 1)
        return rows[0]["item_id"]

    async def test_start_is_early_and_pre_roll_bounded(self):
        self.feed(False, 100)
        self.feed(True, 6)
        row = await self.next(START)
        self.assertEqual(row["audio_start_ms"], 62*16)
        self.decoder.decode.assert_not_called()
        self.feed(True, 60)
        self.feed(False, 2)
        await self.next(STOP)
        await self.next(COMMIT)
        result = await self.next(DONE)
        self.assertEqual(row["item_id"], result["item_id"])
        self.assertEqual(self.decoder.decode.await_args.args[1][:38*BYTES], ZERO * 38)

    async def test_no_decoder_for_silence_and_restored_audio_alone(self):
        self.feed(False, 250)
        self.feed(True, 100, gate=False)
        self.feed(False, 60)
        self.decoder.decode.assert_not_called()
        self.assertTrue(self.turns._events.empty())

    async def test_never_transcribe_a_loud_suffix_after_a_lost_prefix(self):
        self.feed(True, 60, gate=False)
        self.feed(True, 80)
        self.feed(False, 60)
        self.assertTrue(self.turns._events.empty())
        self.decoder.decode.assert_not_called()

    async def test_brief_retrigger_keeps_existing_recognition(self):
        ready = asyncio.Event()
        async def delayed(*_):
            await ready.wait()
            return "質問"
        self.decoder.decode.side_effect = delayed
        self.utterance()
        item = await self.committed()
        self.feed(True, 10)
        self.feed(False, 42)
        ready.set()
        self.assertEqual((await self.next(DONE))["item_id"], item)

    async def test_cancellation_resistant_text_cannot_escape_deadline(self):
        async def resistant(*_):
            try:
                await asyncio.Future()
            except asyncio.CancelledError:
                return "late"
        self.turns.timeout = 0.02
        self.decoder.decode.side_effect = resistant
        self.utterance()
        await self.committed()
        event = await self.next(FAILED)
        self.assertEqual(event["error"]["code"], "timeout")
        self.assertNotIn("transcript", event)

    async def test_new_speech_supersedes_slow_result_even_if_cancel_is_ignored(self):
        started = asyncio.Event()
        async def delayed(number, pcm):
            if number == 1:
                started.set()
                try:
                    await asyncio.Future()
                except asyncio.CancelledError:
                    return "stale"
            return "fresh"
        self.decoder.decode.side_effect = delayed
        self.utterance()
        first = await self.committed()
        await asyncio.wait_for(started.wait(), 1)
        self.utterance()
        failed = await self.next(FAILED)
        self.assertEqual(failed["item_id"], first)
        self.assertEqual(failed["error"]["code"], "superseded")
        second = await self.committed()
        self.assertNotEqual(first, second)
        reply = await self.next(DONE)
        self.assertEqual((reply["item_id"], reply["transcript"]), (second, "fresh"))

    async def test_queued_old_text_is_not_delivered_after_new_onset(self):
        self.utterance()
        await self.committed()
        await asyncio.sleep(0)
        self.feed(True, 20)
        self.assertNotIn("transcript", await self.next(FAILED))
        await self.next(START)

    async def test_timeout_is_terminal_and_next_turn_can_recover(self):
        self.turns.timeout = 0.02
        async def blocked(*_):
            await asyncio.Future()
        self.decoder.decode.side_effect = blocked
        self.utterance()
        await self.committed()
        self.assertEqual((await self.next(FAILED))["error"]["code"], "timeout")
        self.decoder.decode.side_effect = None
        self.utterance()
        await self.committed()
        await self.next(DONE)

    async def test_partial_command_is_not_dispatched_on_decoder_error(self):
        self.decoder.decode.side_effect = EOFError("private input")
        self.utterance()
        await self.committed()
        event = await self.next(FAILED)
        self.assertNotIn("private", str(event))
        self.assertNotIn("transcript", event)

    async def test_no_output_for_standalone_recognition_artifacts(self):
        for text in ("", "ご視聴ありがとうございました。", "今後の予定をお見せします。"):
            self.decoder.decode.return_value = text
            self.utterance()
            await self.committed()
            self.assertEqual((await self.next(FAILED))["error"]["code"], "no_speech")
        self.decoder.decode.return_value = "「ご視聴ありがとうございました」の意味は？"
        self.utterance()
        await self.committed()
        await self.next(DONE)

    async def test_outro_tail_matched_only_once(self):
        for text, expected in [("ご視聴ありがとうございました", FAILED),
                               ("ありがとうございました。", FAILED),
                               ("ありがとうございました。", DONE)]:
            self.decoder.decode.return_value = text
            self.utterance()
            await self.committed()
            await self.next(expected)

    async def test_input_timeout_invalidates_pending_text_and_unblocks_reader(self):
        self.utterance()
        await self.committed()
        vqe = AsyncMock()
        vqe.enhance.side_effect = TimeoutError()
        with self.assertRaises(TimeoutError):
            await Input(vqe, self.turns).feed(ZERO)
        with self.assertRaises(EOFError):
            await self.turns.event()

    async def test_bad_gate_invalidates_text_before_worker_wait(self):
        await self.check_vqe_failure(WorkerError)

    async def test_stalled_pipe_invalidates_text_before_worker_wait(self):
        await self.check_vqe_failure(TimeoutError)

    async def check_vqe_failure(self, expected):
        # Exercise the actual transport, including warmup and the normal deadline.
        worker = Path(self.enterContext(TemporaryDirectory())) / "vqe.py"
        worker.write_text(
            "import sys\n"
            "src, dst = sys.stdin.buffer, sys.stdout.buffer\n"
            "src.read(1025)\n"
            "dst.write(bytes(513))\n"
            "dst.flush()\n"
            "src.read(1025)\n"
            f"if {expected is WorkerError}:\n"
            "    dst.write(bytes([2]) + bytes(512))\n"
            "    dst.flush()\n"
            "src.read()\n", encoding="utf-8")
        vqe = Vqe(sys.executable, worker)
        self.addAsyncCleanup(vqe.close)
        await vqe.open()
        source = Input(vqe, self.turns)
        proc = vqe._process
        real_wait = proc.wait
        waiting, finish = asyncio.Event(), asyncio.Event()
        decoding, release = asyncio.Event(), asyncio.Event()
        self.addCleanup(release.set)
        self.addCleanup(finish.set)

        async def delayed_wait():
            waiting.set()
            await finish.wait()
            return await real_wait()

        async def late_text(*_):
            decoding.set()
            try:
                await release.wait()
            except asyncio.CancelledError:
                await release.wait()
            return "stale"

        proc.wait = delayed_wait
        self.decoder.decode.side_effect = late_text
        self.utterance()
        await self.committed()
        await asyncio.wait_for(decoding.wait(), 1)
        recognition = self.turns._job
        reader = asyncio.create_task(source.event())
        feeder = asyncio.create_task(source.feed(ZERO))
        try:
            await asyncio.wait_for(waiting.wait(), 5)
            # Finish recognition while close() is still waiting for the child.
            release.set()
            await asyncio.wait_for(recognition, 1)
            with self.assertRaises(EOFError):
                await asyncio.wait_for(reader, 1)
        finally:
            release.set()
            finish.set()
            with self.assertRaises(expected):
                await feeder
        self.assertIsNotNone(proc.returncode)
        self.assertIsNone(vqe._process)

    async def test_no_split_commands_at_limit(self):
        self.feed(True, 1400)
        await self.committed()
        self.assertEqual((await self.next(FAILED))["error"]["code"], "too_long")
        self.feed(False, 2)
        self.feed(True, 100)
        self.feed(False, 60)
        self.decoder.decode.assert_not_called()
        self.utterance()
        await self.committed()
        await self.next(DONE)
        self.decoder.decode.assert_awaited_once()

    async def test_partial_hop_and_invalid_flags_rejected(self):
        for hop, gate in [(ZERO[2:], True), (ZERO, 1), (ZERO*2, False)]:
            with self.assertRaises(ValueError):
                self.turns.push(hop, gate)
        self.assertTrue(self.turns._events.empty())

    async def test_disconnect_wakes_reader_and_cancels_decode(self):
        stopped = asyncio.Event()
        async def decode(*_):
            try:
                await asyncio.Future()
            finally:
                stopped.set()
        self.decoder.decode.side_effect = decode
        self.utterance()
        await self.committed()
        reader = asyncio.create_task(self.turns.event())
        await asyncio.sleep(0)
        await self.turns.close()
        self.assertTrue(stopped.is_set())
        with self.assertRaises(EOFError):
            await reader
        with self.assertRaises(RuntimeError):
            self.turns.push(ZERO, False)

    async def test_stalled_consumer_is_closed_instead_of_dropping_ids(self):
        with self.assertRaises(BufferError):
            for _ in range(20):
                self.utterance()
        with self.assertRaises(EOFError):
            await self.turns.event()

    async def test_only_the_meter_can_acknowledge_its_own_observation(self):
        bridge = VoiceBridge(Input(None, self.turns), None)
        with self.assertRaises(ValueError):
            await bridge.send('{"type":"response.create"}')
