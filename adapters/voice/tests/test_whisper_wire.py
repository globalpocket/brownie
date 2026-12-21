"""Opt-in BW01 checks using local model weights and generated silence only.

Set BROWNIE_STT_WORKER and BROWNIE_STT_MODEL to trusted absolute file paths.
"""

import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest


WORKER = os.environ.get("BROWNIE_STT_WORKER")
MODEL = os.environ.get("BROWNIE_STT_MODEL")
READY = b"BW01"


def silence(turn, prompt=b"", samples=1600):
    return struct.pack("<QII", turn, len(prompt), samples) + prompt + bytes(samples * 2)


def no_speech(turn):
    return struct.pack("<QBI", turn, 1, 0)


@unittest.skipUnless(WORKER and MODEL, "Set both BROWNIE_STT_WORKER and BROWNIE_STT_MODEL")
class WhisperWireTests(unittest.TestCase):
    def check_worker(self, data, expected, *, rejected=False):
        for value in (WORKER, MODEL):
            self.assertTrue(Path(value).is_absolute() and Path(value).is_file(),
                            "Expected an absolute path to a regular file")
        try:
            with tempfile.TemporaryDirectory() as cwd:
                result = subprocess.run(
                    [WORKER, MODEL], cwd=cwd, env={}, input=data,
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=60,
                )
        except (OSError, subprocess.TimeoutExpired):
            self.fail("Whisper worker could not start or timed out")
        self.assertEqual(result.returncode, 1 if rejected else 0)
        self.assertFalse(result.stderr, "Unexpected native diagnostics")
        self.assertTrue(result.stdout == READY + expected, "Unexpected BW01 frame sequence")

    def test_multiple_turns_and_inclusive_limits(self):
        # The largest legal prompt is measured in bytes, including multibyte UTF-8.
        prompt = "あ".encode() * 682 + b"ab"
        turns = (1, 2**32 + 1, 2**64 - 1)
        data = silence(turns[0]) + silence(turns[1], prompt, 320000) + silence(turns[2])
        self.check_worker(data, b"".join(map(no_speech, turns)))

    def test_invalid_turns(self):
        self.check_worker(silence(0), b"", rejected=True)
        for turn in (5, 4):
            with self.subTest(turn=turn):
                self.check_worker(silence(5) + silence(turn), no_speech(5), rejected=True)

    def test_invalid_lengths_and_prompt(self):
        for name, data in (
            ("short", silence(1, samples=1599)),
            ("long", silence(1, samples=320001)),
            ("oversize_prompt", silence(1, b"x" * 2049)),
            ("invalid_utf8", silence(1, b"\xc0\x80")),
            ("embedded_nul", silence(1, b"x\x00y")),
        ):
            with self.subTest(name=name):
                self.check_worker(data, b"", rejected=True)

    def test_truncated_frames_are_not_clean_eof(self):
        valid = silence(1, b"test")
        for length in (7, 18, len(valid) - 1):
            with self.subTest(length=length):
                self.check_worker(valid[:length], b"", rejected=True)


if __name__ == "__main__":
    unittest.main()
