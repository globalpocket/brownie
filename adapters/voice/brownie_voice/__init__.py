"""BROWNIE Voice local streaming input. No agent imports or live device access."""

import asyncio
import base64
import json
from contextlib import asynccontextmanager
from pathlib import Path

from .native import Vqe, Whisper, ZERO
from .turns import Silero, Turns


class Input:
    """A session has one ordered producer and one independent event consumer."""

    def __init__(self, vqe, turns):
        self.vqe = vqe
        self.turns = turns
        self._feeding = False

    async def feed(self, mic, reference=ZERO, *, playing=False, observe=None):
        """Consume a 16 ms pair of raw PCM16LE hops. Never wait for decoding."""
        if self._feeding:
            raise RuntimeError("concurrent microphone producers")
        self._feeding = True
        try:
            pcm, gate = await self.vqe.enhance(
                mic, reference, playing, on_failure=self.turns.invalidate
            )
            if observe:
                await observe(pcm, gate)
            self.turns.push(pcm, gate)
        except BaseException:
            # A gap makes the remaining PCM unsafe to treat as a command.
            # Drop even a queued recognition and wake a blocked consumer.
            await self.turns.close()
            raise
        finally:
            self._feeding = False

    async def event(self):
        return await self.turns.event()


@asynccontextmanager
async def open_input(*, vqe_worker, vqe_model, vad_model, stt_worker, stt_model, prompt=""):
    """Open from host configuration before starting the microphone clock."""
    vad_model = Path(vad_model)
    if not vad_model.is_absolute() or not vad_model.is_file():
        raise ValueError("absolute Silero model file required")
    vqe = Vqe(vqe_worker, vqe_model)
    stt = Whisper(stt_worker, stt_model, prompt)
    detector = await asyncio.to_thread(Silero, vad_model)
    turns = Turns(detector, stt)
    try:
        await vqe.open()
        await stt.open()
        yield Input(vqe, turns)
    finally:
        turns.invalidate()

        async def cleanup():
            try:
                await turns.close()
            finally:
                await asyncio.gather(stt.close(), vqe.close())

        closing = asyncio.create_task(cleanup())
        try:
            await asyncio.shield(closing)
        except asyncio.CancelledError:
            await closing
            raise


class VoiceBridge:
    """Internal shim for the existing Python voice session's duplex meter.

    Give the host this object as its transcription receiver. The host retains
    speaker and echo checks on the original mic, and its 24 kHz barge-in meter.
    Speech recognition always gets the enhanced 16 kHz signal directly.
    """

    def __init__(self, source, resampler):
        self.source = source
        self.resampler = resampler
        self._meter_record = None

    async def recv(self):
        return await self.source.turns.recv()

    async def send(self, message):
        # The host's send() observes audio, then sends it back to its receiver.
        # This in-process acknowledgement cannot inject audio from a web client.
        if message is None or message is not self._meter_record:
            raise ValueError("unexpected host input")
        self._meter_record = None

    async def feed(self, voice, mic, reference):
        import numpy as np

        if voice.ears is not self or self._meter_record is not None:
            raise RuntimeError("invalid voice bridge binding")
        playing = voice.reading()
        mic = voice.echo.process(mic, playing)
        if voice.speaker is not None:
            voice.speaker.feed(mic)

        async def meter(pcm, gate):
            samples = self.resampler.convert(np.frombuffer(pcm, dtype="<i2"))
            self._meter_record = json.dumps({
                "type": "input_audio_buffer.append",
                "audio": base64.b64encode(samples.tobytes()).decode("ascii"),
            })
            try:
                await voice.send(self._meter_record, above_gate=gate)
                if self._meter_record is not None:
                    raise RuntimeError("host meter did not consume audio")
            finally:
                self._meter_record = None

        await self.source.feed(mic.tobytes(), reference.tobytes(), playing=playing, observe=meter)
