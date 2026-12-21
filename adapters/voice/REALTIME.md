# BROWNIE Voice live input

This is the input side of [#969](https://github.com/globalpocket/brownie/issues/969).
A trusted local application owns the devices and receives transcription events.
HERMES retains conversation, memory and tool selection. This adapter cannot
execute text. Never treat voice detection or transcription as authorization.

## Build on macOS arm64

Build the [Rust enhancement worker](README.md#build-and-verify) first.
Use Python 3.12, NumPy and sherpa-onnx as in the speech smoke test. The
transcription worker uses an independent checkout of
[whisper.cpp](https://github.com/ggml-org/whisper.cpp/tree/aba02defd6bb6ff5de63721c21e3456645c153e2)
(MIT). Keep that checkout and its build tree outside this repository. Use a
clean checkout and trusted native dependencies. No online model lookup occurs.

From this directory, set WHISPER_SRC and WHISPER_BUILD to absolute paths.
CMake checks the upstream HEAD and links statically with embedded Metal kernels.

```sh
cmake -S whisper -B "$WHISPER_BUILD" -DWHISPER_SRC="$WHISPER_SRC" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_OSX_ARCHITECTURES=arm64
cmake --build "$WHISPER_BUILD" --target brownie-voice-whisper -j 4
export BROWNIE_STT_WORKER="$WHISPER_BUILD/bin/brownie-voice-whisper"
export BROWNIE_STT_MODEL="/absolute/path/to/ggml-large-v3-turbo-q5_0.bin"
export VQE_WORKER="${CARGO_TARGET_DIR:-$PWD/target}/release/brownie-voice-vqe"
export SILERO_MODEL="/absolute/path/to/silero-vad.onnx"
export PYTHONPATH="$PWD${PYTHONPATH:+:$PYTHONPATH}"
python3 -B -m unittest discover -s tests -p 'test_*.py' -v
```

The four native protocol tests are skipped if the two BROWNIE_STT variables
are absent. Tested model hashes (SHA-256) are listed for local verification.

| Asset | SHA-256 |
| --- | --- |
| Whisper large-v3-turbo Q5_0 multilingual | `394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2` |
| Silero ONNX | `a4a068cd6cf1ea8355b84327595838ca748ec29a25bc91fc82e6c299ccdc5808` |
| LocalVQE v1.3 4.8M F32 | `c4f7912485c32cfc206c536f2f050b52513f2f613fdbc616391f6b26ab1d51ec` |

## Host boundary

Use `open_input` as an async context manager. Set trusted absolute worker and
model paths on the host. A UTF-8 vocabulary prompt is optional. Keep secrets,
clipboard content, agent output and user-controlled settings out of this field.

```python
from brownie_voice import open_input
import asyncio

async def listen(settings, frames, handle_event):
    async with open_input(**settings) as source:
        async def consume():
            while True:
                await handle_event(await source.event())

        async with asyncio.TaskGroup() as tasks:
            events = tasks.create_task(consume())
            try:
                async for mic, reference, playing in frames:
                    await source.feed(mic, reference, playing=playing)
            finally:
                events.cancel()
```

The settings keys are `vqe_worker`, `vqe_model`, `vad_model`, `stt_worker`,
`stt_model` and optionally `prompt`. Use exactly one producer and one consumer.
Send two 512-byte PCM16LE buffers at 16 kHz every 16 ms. Include silence.
For browser echo cancellation use a silent reference and an accurate playback
flag. Check frame size, rate, connection identity and playback receipts at the
existing gateway. Do not accept arbitrary worker arguments from a client.

For the existing duplex host, construct `VoiceBridge(source, resampler)` with a
stateful 16-to-24 kHz converter, pass it as the session's transcription receiver,
and run the host's listener. Feed `await bridge.feed(voice, mic, reference)`
using the original NumPy int16 frames **instead of** calling source.feed or
the old gain stage separately. The bridge preserves the host's echo matching,
speaker buffer and playback meter. Only the meter uses resampled audio.
The bridge operates in-process without a network handshake. The existing
host must check speaker identity and permission before any response or action.

## Turn contract

- The enhanced signal enters Silero in 512-sample windows, with a 0.5
  threshold, 200 ms minimum speech and 650 ms minimum silence. Silero's
  stop transition is the sole silence timer. Detection is quantized to windows.
- Hold 640 ms of pre-roll including onset detection time. Confirm six
  gate-positive hops, or twenty if another decode is pending. A weak onset
  gets at most 320 ms to qualify. Otherwise drain it without interpreting a
  louder suffix. Never boost or restore microphone audio during playback.
- Send `input_audio_buffer.speech_started` immediately on qualification.
  Then send `input_audio_buffer.speech_stopped`, `input_audio_buffer.committed`
  and exactly one `conversation.item.input_audio_transcription.completed`
  or `.failed` event for a completed turn while the session remains open.
  All use the same session-scoped `item_id`. The two millisecond offsets use
  the incoming sample clock. Only a completed event contains a transcript.
- At commit, remove the last 500 ms of silence from decoder input. The audio
  buffer including pre-roll and hangover is capped at 20 seconds. Fail an
  overlong input and drain until quiet. Do not issue commands for fragments.
- Recognition runs as a separate task. A qualifying new utterance supersedes
  unfinished decoding. Cancel the old worker, reject stale text, and start a
  fresh worker for the next request. Ordinary turns reuse the loaded model.
  A timeout, empty result or decoder error never produces a command.
  Cancelling a decode does not cancel a development task.
- Exit the context on stream discontinuity, timeout, failure or disconnect.
  On a VQE transport failure the session discards queued events, cancels
  recognition and wakes the reader with EOF before waiting for the worker
  to exit. Do not reconnect midway through a command. The queue holds at most 32
  events. A stalled consumer invalidates the session. The host must discard
  pending approvals and queued playback on disconnect. Do not store PCM,
  transcripts or speaker state in logs or development-agent memory.

## Whisper worker protocol

One private pipe pair per process. The only argument is an absolute local
model path. Startup has a 30 second limit. The worker writes ASCII `BW01`
once it has opened a multilingual model. Decode uses Japanese, translation
off, greedy decoding, four threads, Metal requested and no prior text context.

Each little-endian request starts with a strictly increasing, nonzero unsigned
64-bit turn number, unsigned 32-bit prompt length in bytes (0–2048) and
unsigned 32-bit sample count (1600–320000). Append UTF-8 prompt bytes without
NUL and 16 kHz mono signed PCM16LE. Replies carry the same 64-bit number,
one status byte (0 success, 1 no speech, 2 decoder error), a 32-bit length
and up to 4096 bytes of UTF-8. Only success may have a body. A protocol
failure invalidates the pipe. No retry of the interrupted request is allowed.
The 10 second decode deadline includes worker replacement.

## Offline validation

Use single-utterance synthetic WAVs and a UTF-8 reference file in the same
order, one line per clip. Keep all fixtures outside the checkout. With the
variables above and BROWNIE_VOICE_MODEL set as in the Rust build, run

```sh
python3 -B tests/transcribe_smoke.py \
  --worker "$VQE_WORKER" --model "$BROWNIE_VOICE_MODEL" --vad "$SILERO_MODEL" \
  --whisper "$BROWNIE_STT_WORKER" --weights "$BROWNIE_STT_MODEL" \
  --prompt "$PROMPT_FILE" --references "$REFERENCES" --realtime "$FIXTURES"/*.wav
```

Omit `--prompt` if no vocabulary file is needed. Add `--quiet` to test at
reduced amplitude. Reports use NFKC and case folding with punctuation and
whitespace removed. Check digit and phonetic substitutions separately from
intent and argument correctness. Timing starts at speech-stop detection and
ends at text delivery. It excludes VAD hangover and speech synthesis.

For `--overlap`, use exactly two fixtures and their two references. Choose
a second clip with little leading silence and an unambiguous expected text.
The test starts it at the first commit. If the first decode finishes before
the next onset, the test reports that no overlap occurred. Confirm the first
turn is superseded and only the second transcript is released.
