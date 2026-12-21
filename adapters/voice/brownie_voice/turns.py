"""Streaming turn management, independent of the agent and its tool policy."""

import asyncio
import json
import re
import unicodedata
from collections import deque
from uuid import uuid4

from .native import BYTES, HOP

RATE = 16000
# Silero confirms after ~200–300 ms. Retain another 300 ms ahead of that.
HISTORY_HOPS = 40
MAX_SAMPLES = RATE * 20
PREFIX = "conversation.item.input_audio_transcription."
ARTIFACT = re.compile(
    r"(?:(?:ご|御)視聴(?:ありがとう|有難う)ございました|(?:(?:今後の)?予定を)?お見せします)+"
)


class Silero:
    """Use the detector's stop signal once. Never append a second 650 ms wait."""

    def __init__(self, model):
        import numpy as np
        import sherpa_onnx as sherpa

        self._np = np
        cfg = sherpa.VadModelConfig()
        cfg.sample_rate = RATE
        cfg.num_threads = 1
        cfg.provider = "cpu"
        vad = cfg.silero_vad
        vad.model = str(model)
        vad.window_size = 2 * HOP
        vad.threshold = 0.5
        vad.min_speech_duration = 0.20
        vad.min_silence_duration = 0.65
        vad.max_speech_duration = 25.0
        self.detector = sherpa.VoiceActivityDetector(cfg, buffer_size_in_seconds=30)

    def __call__(self, pcm):
        np = self._np
        self.detector.accept_waveform(np.frombuffer(pcm, "<i2").astype(np.float32) / 32768)
        # Use our own bounded pre-roll, discard the detector's duplicate audio.
        while not self.detector.empty():
            self.detector.pop()
        return self.detector.is_speech_detected()


def _compact(text):
    return re.sub(r"[\s。、,.!?…「」『』・]+", "", unicodedata.normalize("NFKC", text))


class Turns:
    """One synchronous PCM producer, one async event consumer, one decoder.

    The session only identifies speech. The host owns echo suppression, speaker
    checks, stop requests, playback, and all permission and execution decisions.
    """

    def __init__(self, detector, decoder, *, timeout=10.0):
        self.detector = detector
        self.decoder = decoder
        self.timeout = timeout
        self._id = uuid4().hex
        self._events = asyncio.Queue(maxsize=32)
        self._number = 0
        self._history = deque(maxlen=HISTORY_HOPS)
        self._gate = deque(maxlen=HISTORY_HOPS)
        self._samples = 0
        self._half = None
        self._active = None
        self._candidate = None
        self._job = None
        self._tasks = set()
        self._closed = False
        self._draining = False
        self._outro = None
        self._onset = 0

    @property
    def item(self):
        return f"{self._id}-{self._number}"

    def _emit(self, kind, **details):
        if self._closed:
            return
        if self._events.full():
            self.invalidate()
            raise BufferError("voice consumer stalled")
        self._events.put_nowait(dict(type=kind, item_id=self.item, **details))

    def _fail(self, code):
        self._emit(PREFIX + "failed", error={"code": code})

    def _interrupt(self):
        if self._job is not None:
            self._job.cancel()
            self._job = None
            self._fail("superseded")

    def _end(self, reason=None):
        self._stop = self._samples
        self._emit("input_audio_buffer.speech_stopped", audio_end_ms=self._samples // 16)
        self._emit("input_audio_buffer.committed")
        self._history.clear()
        self._gate.clear()
        audio, self._active = self._active, None
        if reason:
            self._fail(reason)
            return
        # Keep a little endpoint padding but remove most of the VAD hangover.
        pcm = bytes(audio[:-RATE])  # half a second of PCM16
        self._job = asyncio.create_task(self._recognize(self._number, pcm))
        self._tasks.add(self._job)
        self._job.add_done_callback(self._finished)

    def _finished(self, job):
        self._tasks.discard(job)
        if not job.cancelled() and job.exception() is not None:
            self.invalidate()

    async def _recognize(self, number, pcm):
        try:
            async with asyncio.timeout(self.timeout) as deadline:
                text = await self.decoder.decode(number, pcm)
            error = "timeout" if deadline.expired() else ""
        except TimeoutError:
            error = "timeout"
        except (OSError, EOFError, RuntimeError, ValueError):
            error = "decoder"
        # A cancellation-resistant or slow backend cannot release old text.
        if self._closed or number != self._number or self._job is not asyncio.current_task():
            return
        self._job = None
        if not error:
            compact = _compact(text)
            # A split recognition artifact can repeat its last words alone.
            # Match only the immediately following utterance within one second.
            if compact in ("ありがとうございました", "有難うございました"):
                if (self._outro and number == self._outro[0] + 1
                        and self._onset - self._outro[1] <= RATE):
                    error = "no_speech"
            if not compact or ARTIFACT.fullmatch(compact):
                if "視聴" in compact:
                    self._outro = number, self._stop
                error = "no_speech"
        if error:
            self._fail(error)
        else:
            self._emit(PREFIX + "completed", transcript=text)

    def push(self, pcm, above_gate):
        if self._closed:
            raise RuntimeError("voice input is closed")
        if not isinstance(pcm, bytes) or len(pcm) != BYTES or type(above_gate) is not bool:
            raise ValueError("invalid 16 kHz hop")
        self._samples += HOP
        self._history.append(pcm)
        self._gate.append(above_gate)
        if self._half is None:
            self._half = pcm
            return
        pair, self._half = self._half + pcm, None
        speaking = self.detector(pair)
        if self._draining:
            # Never decode the tail of a rejected long command independently.
            # Only rearm after actual sustained quiet, even if VAD auto-splits.
            if not speaking and not any(self._gate):
                self._draining = False
                self._history.clear()
            return
        if self._active is None:
            if not speaking:
                self._candidate = None
                return
            if self._candidate is None:
                # Freeze the initial pre-roll while validating this onset. A
                # louder command suffix must never evict a soft negation.
                self._candidate = bytearray(b"".join(self._history))
                self._candidate_at = self._samples
                self._required = 20 if self._job is not None else 6
            elif self._samples - self._candidate_at > 20 * HOP:
                self._candidate = None
                self._draining = True
                return
            else:
                self._candidate.extend(pair)
            if sum(self._gate) >= self._required:
                self._interrupt()
                self._number += 1
                self._onset = self._candidate_at
                self._active, self._candidate = self._candidate, None
                start = self._samples - len(self._active) // 2
                self._emit("input_audio_buffer.speech_started", audio_start_ms=start // 16)
            return
        self._active.extend(pair)
        if len(self._active) > MAX_SAMPLES * 2:
            self._end("too_long")
            self._draining = True
        elif not speaking:
            self._end()

    async def event(self):
        if self._closed:
            raise EOFError("voice input ended")
        row = await self._events.get()
        if row is None:
            raise EOFError("voice input ended")
        if row["type"] == PREFIX + "completed" and row["item_id"] != self.item:
            return dict(type=PREFIX + "failed", item_id=row["item_id"],
                        error={"code": "superseded"})
        return row

    async def recv(self):
        return json.dumps(await self.event(), ensure_ascii=False)

    def invalidate(self):
        """End delivery immediately, before any worker cleanup can yield."""
        if self._closed:
            return
        self._closed = True
        for task in self._tasks:
            task.cancel()
        self._history.clear()
        self._gate.clear()
        self._active = self._candidate = self._half = self._job = None
        while not self._events.empty():
            self._events.get_nowait()
        self._events.put_nowait(None)

    async def close(self):
        self.invalidate()
        await asyncio.gather(*self._tasks, return_exceptions=True)
