"""End-to-end offline BROWNIE Voice trial. Supply synthetic WAVs only."""

import argparse
import asyncio
import json
import statistics
import time
import unicodedata
from pathlib import Path

import numpy as np
from speech_smoke import read_clip, quiet_copy

from brownie_voice import open_input
from brownie_voice.native import HOP
from brownie_voice.turns import PREFIX, RATE

ORDER = ["input_audio_buffer.speech_started", "input_audio_buffer.speech_stopped",
         "input_audio_buffer.committed", PREFIX + "completed"]


def normalized(text):
    return "".join(c for c in unicodedata.normalize("NFKC", text).casefold() if c.isalnum())


def distance(a, b):
    costs = list(range(len(b) + 1))
    for i, char in enumerate(a, 1):
        row = [i]
        for j, other in enumerate(b, 1):
            row.append(min(row[-1] + 1, costs[j] + 1, costs[j - 1] + (char != other)))
        costs = row
    return costs[-1]


async def trial(source, samples, realtime):
    padding = RATE + (-(samples.size + RATE) % (2 * HOP))
    frames = np.pad(samples, (0, padding)).reshape(-1, HOP)
    times = []
    records = []

    async def receive():
        for _ in ORDER:
            records.append(await source.event())
            times.append(time.monotonic())

    async with asyncio.TaskGroup() as tasks:
        listener = tasks.create_task(receive())
        start = time.monotonic()
        for i, hop in enumerate(frames):
            if realtime:
                await asyncio.sleep(max(0, start + i * HOP / RATE - time.monotonic()))
            await source.feed(hop.tobytes())
        async with asyncio.timeout(12):
            await listener
    if ([r["type"] for r in records] != ORDER or len({r["item_id"] for r in records}) != 1
            or not records[-1].get("transcript")):
        raise RuntimeError("unexpected event order, ID, or transcription status")
    return records[-1]["transcript"], times[-1] - times[1], records[-1]["item_id"]


async def overlap(source, first, second):
    """Start a new utterance while the previous real decode is in flight."""
    committed = asyncio.Event()
    rows = []

    async def receive():
        for _ in range(8):
            row = await source.event()
            rows.append(row)
            if row["type"] == ORDER[2]:
                committed.set()

    async def play(clip, interrupt):
        pcm = np.pad(clip, (0, RATE + (-(len(clip) + RATE) % (2 * HOP))))
        start = time.monotonic()
        for i, hop in enumerate(pcm.reshape(-1, HOP)):
            await asyncio.sleep(max(0, start + i * HOP / RATE - time.monotonic()))
            await source.feed(hop.tobytes())
            if interrupt and committed.is_set():
                return

    async with asyncio.TaskGroup() as tasks:
        listener = tasks.create_task(receive())
        await play(first, True)
        await play(second, False)
        async with asyncio.timeout(12):
            await listener
    if [r["type"] for r in rows] != ORDER[:3] + [PREFIX + "failed"] + ORDER:
        raise RuntimeError("second clip did not overlap the first decode")
    if (rows[3]["error"]["code"] != "superseded" or "transcript" in rows[3]
            or len({r["item_id"] for r in rows[:4]}) != 1
            or len({r["item_id"] for r in rows[4:]}) != 1
            or rows[0]["item_id"] == rows[4]["item_id"]):
        raise RuntimeError("stale result or incorrect utterance ID")
    return rows[-1]["transcript"]


async def run(args):
    refs = args.references.read_text(encoding="utf8").splitlines()
    if len(refs) != len(args.clips) or not all(map(normalized, refs)):
        raise ValueError("supply one non-empty reference per clip")
    repeats = set()
    elapsed = []
    errors = total = exact = 0
    prompt = args.prompt.read_text(encoding="utf8").strip() if args.prompt else ""
    async with open_input(vqe_worker=args.worker, vqe_model=args.model, vad_model=args.vad,
                          stt_worker=args.whisper, stt_model=args.weights, prompt=prompt) as source:
        if args.overlap:
            if len(args.clips) != 2 or args.quiet:
                raise ValueError("use two normal-volume clips for --overlap")
            text = await overlap(source, *map(read_clip, args.clips))
            if normalized(text) != normalized(refs[1]):
                raise RuntimeError("second clip did not match its reference")
            print(json.dumps(dict(superseded=1, stale_transcripts=0, matched_second=True)))
            return
        for path, reference in zip(args.clips, refs):
            clip = read_clip(path)
            if args.quiet:
                clip = quiet_copy(clip)
            text, delay, key = await trial(source, clip, args.realtime)
            if key in repeats:
                raise RuntimeError("repeated utterance id")
            repeats.add(key)
            elapsed.append(delay)
            a, b = normalized(reference), normalized(text)
            errors += distance(a, b)
            total += len(a)
            exact += int(a == b)
        # Any extra event would indicate an unintended split or duplicate.
        try:
            async with asyncio.timeout(0.15):
                await source.event()
            raise RuntimeError("unexpected extra event")
        except TimeoutError:
            pass
    print(json.dumps(dict(clips=len(refs), quiet=args.quiet, realtime=args.realtime,
                          completed=len(repeats), normalized_exact=exact,
                          character_edits=errors, reference_chars=total,
                          median_stop_to_text_ms=round(statistics.median(elapsed)*1000, 1),
                          max_stop_to_text_ms=round(max(elapsed)*1000, 1))))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("worker", "model", "vad", "whisper", "weights", "references"):
        parser.add_argument("--" + field, type=Path, required=True)
    parser.add_argument("--prompt", type=Path)
    parser.add_argument("--quiet", action="store_true")
    parser.add_argument("--realtime", action="store_true")
    parser.add_argument("--overlap", action="store_true")
    parser.add_argument("clips", type=Path, nargs="+")
    asyncio.run(run(parser.parse_args()))
