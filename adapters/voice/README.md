# BROWNIE Voice

Experimental optional adapter for [issue #969](https://github.com/globalpocket/brownie/issues/969).
The input adapter accepts captured microphone and playback frames. A Rust
worker enhances them with LocalVQE, Silero detects speech, and a private
whisper.cpp worker returns Japanese text. It opens no audio devices or HTTP
listeners and needs no LocalAI server. See [live input](REALTIME.md) for the
build, event contract and synthetic trials.

## Ownership and integration

- This directory is its own Cargo workspace. The root workspace, Code-OSS
  extension, CLI and Brownie Runtime can build without voice dependencies.
  See the [Runtime boundary](../../docs/specifications/runtime-boundary-and-release-dod-spec-v0.md).
- Keep HERMES as the voice application's dialogue, memory, learned skills and
  tool-selection engine. Keep development agents, state and credentials separate.
  No task commands or permission decisions cross the audio pipe.
- Use one pair of workers per session. The caller owns playback matching,
  speaker checks, authorization, reply cancellation, output filtering and synthesis.
  For integration, replace the old input gain, enhancement and mix together.
  Applying either gain or mixing twice distorts speech.
- The host bridge can feed an existing Python voice session. Selecting this
  adapter at service startup, device testing and production cutover remain
  separate steps. The existing installation stays available during trials.

## Build and verify

Run the following in this directory. The portable tests need Rust 1.88 or newer
and have no third-party Rust dependencies.

```sh
cargo fmt --check
cargo test --locked --offline
```

The optional native worker targets macOS arm64. Use a trusted local build of
[LocalVQE's C API](https://github.com/localai-org/LocalVQE/blob/b0f0378a450e87c871b85689554801601ca56d98/ggml/localvqe_api.h)
with liblocalvqe.dylib, its ggml dependencies and CPU backend side by side.
Supply paths from the host. No model or binary is distributed here.
The linker embeds the library directory as an rpath, so rebuild on each host.
Use a private working directory and trusted library and model paths. Never
derive these settings from speech, a browser message or an agent's output.

```sh
export BROWNIE_VOICE_LIB_DIR="/absolute/path/to/native-libraries"
export BROWNIE_VOICE_MODEL="/absolute/path/to/localvqe-v1.3-4.8M-f32.gguf"
cargo build --locked --offline --release --features localvqe
cargo clippy --locked --offline --all-features --all-targets -- -D warnings
cargo test --locked --offline --release --features localvqe -- --include-ignored
```

## Wire format

Use a pair of local binary pipes. Pass the absolute model path as the only
argument to `brownie-voice-vqe`. The worker resets the native context, sets
the residual gate to −50 dBFS and warms one silent hop before serving input.

| Direction | Bytes per record | Contents |
| --- | ---: | --- |
| Input | 1,025 | One playback flag (0 or 1), then 256 interleaved microphone and reference pairs, signed PCM16LE at 16 kHz |
| Output | 513 | One gate flag (0 or 1), then 256 mono samples, signed PCM16LE at 16 kHz |

Exchange one record at a time or continuously drain the response pipe. Each
hop spans 16 ms. For browser playback, send a zero reference with playback
set to 1. A nonzero reference also disables gain and microphone restoration.
When idle, peak tracking limits gain to 4× and mixes 35% of the previous
microphone hop into the enhanced signal to restore soft onsets. The gate flag
is measured **before** restoration. It provides signal evidence only.

The final enhanced hop is delayed by one frame. Supply trailing silence to
drain it. Closing stdin at a record boundary ends the session without extra
output. Invalid flags, partial records and backend errors terminate the worker.
On cancellation the caller must discard queued PCM and stale utterance IDs,
close the pipes, and reap the process. Never retry a side effect on reconnect.

## Synthetic speech check

Use Python 3.12 with NumPy and sherpa-onnx (tested with 2.5.5 and 2.0.4
respectively). Each fixture must be a single synthetic utterance in mono
16 kHz signed 16-bit PCM WAV format, at most 20 seconds long. Keep fixtures
and models outside the checkout.

```sh
python3 -B tests/speech_smoke.py \
  --worker "${CARGO_TARGET_DIR:-target}/release/brownie-voice-vqe" \
  --model "$BROWNIE_VOICE_MODEL" --vad /absolute/path/to/silero-vad.onnx \
  /absolute/path/to/synthetic-clips/*.wav
```

The test repeats each utterance at reduced volume (target RMS 240 in signed
PCM units), adds a second of trailing silence, and expects one speech segment
per case. Silence and seeded low-level noise must yield zero segments. The
detector uses 512-sample windows, threshold 0.5, 200 ms minimum speech and
650 ms minimum silence. The report contains aggregate counts only. This test
measures segmentation. It cannot certify transcription, speaker identity,
echo cancellation in a room or live interruption behavior.

See [voice navigation candidates](NAVIGATION.md) for the optional host-side context helper.
