"""Local worker transport. Paths and prompt come only from trusted host settings."""

import asyncio
import contextlib
import struct
from pathlib import Path
from tempfile import TemporaryDirectory

HOP = 256
BYTES = HOP * 2
ZERO = bytes(BYTES)
REQUEST = struct.Struct("<QII")
RESPONSE = struct.Struct("<QBI")


class WorkerError(RuntimeError):
    """Deliberately omit raw audio, prompts, text and host paths."""


class _Worker:
    def __init__(self, executable, model):
        self.command = (Path(executable), Path(model))
        if any(not p.is_absolute() or not p.is_file() for p in self.command):
            raise ValueError("absolute local worker and model files required")
        self._process = None
        self._dir = None

    async def _spawn(self):
        # Native libraries may look for plugins in the working directory.
        self._dir = TemporaryDirectory(prefix="brownie-voice-")
        try:
            self._process = await asyncio.create_subprocess_exec(
                *self.command, cwd=self._dir.name, env={}, close_fds=True,
                stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.DEVNULL, limit=8192,
            )
        except BaseException as exc:
            self._dir.cleanup()
            self._dir = None
            if isinstance(exc, OSError):
                raise WorkerError("worker launch failed") from None
            raise

    async def close(self):
        proc, self._process = self._process, None
        directory, self._dir = self._dir, None
        if proc is None:
            return
        try:
            if proc.returncode is None:
                with contextlib.suppress(ProcessLookupError):
                    proc.kill()
            proc.stdin.close()
            await proc.wait()
        finally:
            directory.cleanup()


class Vqe(_Worker):
    """One reader, one 16 ms microphone/reference pair in flight."""

    async def open(self):
        if self._process is not None:
            raise WorkerError("VQE already started")
        await self._spawn()
        # Include model load before the caller starts the microphone clock.
        try:
            if await self.enhance(ZERO, ZERO, False, timeout=15) != (ZERO, False):
                raise WorkerError("unexpected VQE warmup")
        except BaseException:
            await self.close()
            raise

    async def enhance(self, mic, reference, playing, *, timeout=2, on_failure=None):
        if not (len(mic) == len(reference) == BYTES and type(playing) is bool):
            raise ValueError("expected two 16 ms PCM16 frames and a playback flag")
        proc = self._process
        if proc is None:
            raise WorkerError("VQE is closed")
        packet = bytearray(1 + 2 * BYTES)
        packet[0] = playing
        packet[1::4], packet[2::4] = mic[::2], mic[1::2]
        packet[3::4], packet[4::4] = reference[::2], reference[1::2]
        try:
            async with asyncio.timeout(timeout):
                proc.stdin.write(packet)
                await proc.stdin.drain()
                data = await proc.stdout.readexactly(1 + BYTES)
                if data[0] > 1:
                    raise WorkerError("invalid VQE gate")
                return data[1:], bool(data[0])
        except BaseException:
            # Reaping the child yields to the decoder and event reader. The
            # session must revoke pending transcripts before either can run.
            try:
                if on_failure is not None:
                    on_failure()
            finally:
                await self.close()
            raise


class Whisper(_Worker):
    """One persistent decoder. An interrupted exchange invalidates both pipes."""

    def __init__(self, executable, model, prompt=""):
        super().__init__(executable, model)
        self._prompt = prompt.encode("utf-8")
        if len(self._prompt) > 2048 or b"\x00" in self._prompt:
            raise ValueError("invalid transcription vocabulary")
        self._lock = asyncio.Lock()

    async def open(self):
        if self._process is None:
            try:
                async with asyncio.timeout(30):
                    await self._spawn()
                    if await self._process.stdout.readexactly(4) != b"BW01":
                        raise WorkerError("incompatible Whisper worker")
            except BaseException:
                await self.close()
                raise

    async def decode(self, turn, pcm):
        if not 0 < turn < 2**64 or not 3200 <= len(pcm) <= 640000 or len(pcm) % 2:
            raise ValueError("invalid Whisper turn")
        async with self._lock:
            await self.open()
            p = self._process
            try:
                header = REQUEST.pack(turn, len(self._prompt), len(pcm) // 2)
                p.stdin.writelines((header, self._prompt, pcm))
                await p.stdin.drain()
                reply = await p.stdout.readexactly(RESPONSE.size)
                item, status, n = RESPONSE.unpack(reply)
                if (item != turn or status not in (0, 1, 2) or n > 4096
                        or (status == 0) != (n > 0)):
                    raise WorkerError("invalid Whisper response")
                if status == 2:
                    raise WorkerError("Whisper decoding failed")
                if status == 1:
                    return ""
                raw = await p.stdout.readexactly(n)
                if b"\x00" in raw:
                    raise WorkerError("invalid Whisper text")
                return raw.decode("utf-8").strip()
            except BaseException:
                # Never interpret part of an abandoned reply as another turn.
                await self.close()
                raise
