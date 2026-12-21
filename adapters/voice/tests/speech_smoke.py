"""Offline VQE → Silero smoke test. Supply synthetic single-utterance WAVs only.

Requires numpy and sherpa-onnx. No microphone, network, transcript or saved PCM.
Each case starts a fresh worker and detector. Only aggregate counts are printed.
"""

import argparse
import json
import os
import subprocess
import tempfile
import wave
from pathlib import Path

import numpy as np
import sherpa_onnx as sherpa


RATE = 16_000
HOP = 256
WINDOW = 2 * HOP
MAX_SECONDS = 20
QUIET_RMS = 240


def read_clip(path):
    with wave.open(str(path), "rb") as wav:
        count = wav.getnframes()
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (1, 2, RATE):
            raise ValueError("Expected 16 kHz mono signed 16-bit PCM")
        if not 0 < count <= RATE * MAX_SECONDS:
            raise ValueError("Invalid clip duration")
        samples = np.frombuffer(wav.readframes(count), dtype="<i2")
        if samples.size != count:
            raise ValueError("Truncated clip")
        return samples


def quiet_copy(samples):
    values = samples.astype(np.float64)
    rms = np.sqrt(np.mean(values**2))
    if rms == 0:
        raise ValueError("Empty speech fixture")
    return np.rint(values * min(1.0, QUIET_RMS / rms)).astype("<i2")


def process(worker, model, samples):
    # Drain the delayed VQE hop and allow a real VAD stop before end of input.
    padding = RATE + (-(samples.size + RATE) % WINDOW)
    frames = np.pad(samples, (0, padding)).reshape(-1, HOP)
    inputs = np.zeros(len(frames), dtype=[("playing", "u1"), ("pcm", "<i2", (HOP, 2))])
    inputs["pcm"][:, :, 0] = frames  # No playback, zero far-end reference.
    with tempfile.TemporaryDirectory() as cwd:
        result = subprocess.run(
            [worker, model], input=inputs.tobytes(), stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, cwd=cwd, env={}, timeout=60, check=True,
        )
    outputs = np.frombuffer(result.stdout, dtype=[("gate", "u1"), ("pcm", "<i2", HOP)])
    if len(outputs) != len(frames) or np.any(outputs["gate"] > 1):
        raise ValueError("Invalid VQE response")
    return outputs["pcm"].flatten(), int(np.count_nonzero(outputs["gate"]))


def speech_count(model, pcm):
    # sherpa can write model paths directly to stderr on invalid input.
    # This is a single-process standalone test, before any concurrent work.
    saved = os.dup(2)
    try:
        with open(os.devnull, "wb") as sink:
            os.dup2(sink.fileno(), 2)
            return detect(model, pcm)
    finally:
        os.dup2(saved, 2)
        os.close(saved)


def detect(model, pcm):
    config = sherpa.VadModelConfig()
    config.sample_rate = RATE
    config.num_threads = 1
    config.provider = "cpu"
    config.silero_vad.model = str(model)
    config.silero_vad.threshold = 0.5
    config.silero_vad.min_silence_duration = 0.65
    config.silero_vad.min_speech_duration = 0.2
    config.silero_vad.window_size = WINDOW
    detector = sherpa.VoiceActivityDetector(config, buffer_size_in_seconds=MAX_SECONDS + 5)
    count = 0
    for frame in (pcm.astype(np.float32) / 32768).reshape(-1, WINDOW):
        detector.accept_waveform(frame)
        while not detector.empty():
            count += 1
            detector.pop()
    if detector.is_speech_detected():
        raise ValueError("Speech did not end during trailing silence")
    return count


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("worker", "model", "vad"):
        parser.add_argument("--" + arg, type=Path, required=True)
    parser.add_argument("clips", type=Path, nargs="+")
    args = parser.parse_args()
    worker, model, vad = (p.resolve(strict=True) for p in (args.worker, args.model, args.vad))

    def run(samples):
        pcm, gated = process(worker, model, samples)
        return speech_count(vad, pcm), gated, bool(np.any(pcm))

    silence = run(np.zeros(RATE * 2, dtype="<i2"))
    noise = run(np.random.default_rng(0).integers(-160, 161, RATE * 2, dtype="<i2"))
    passed = {"speech": 0, "quiet": 0}
    for path in args.clips:
        samples = read_clip(path)
        for mode, clip in (("speech", samples), ("quiet", quiet_copy(samples))):
            segments, gated, audible = run(clip)
            if segments == 1 and gated > 0 and audible:
                passed[mode] += 1
    ok = silence == (0, 0, False) and noise[0] == 0 and min(passed.values()) == len(args.clips)
    print(json.dumps({
        "ok": ok, "clips": len(args.clips), "speech_passed": passed["speech"],
        "quiet_passed": passed["quiet"], "silence_segments": silence[0],
        "silence_nonzero": silence[2], "silence_gate_hops": silence[1],
        "noise_segments": noise[0],
    }))
    return 0 if ok else 1


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, EOFError, RuntimeError, ValueError, subprocess.SubprocessError, wave.Error):
        raise SystemExit("Smoke test failed to process the synthetic fixtures.")
