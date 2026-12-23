# Local attachment extractors

These optional adapter helpers run independently of the microphone and agent loop.
Run from adapters/voice on macOS with Xcode command line tools installed.

    python3 -B -m unittest discover -s tests -p test_media_native.py
    swiftc -O media.swift -o /tmp/brownie-media

Use a private build directory for deployment. The host supplies validated arguments
via an argument vector and manages timeouts, session ownership and cleanup.
Only pass locally staged files, never URLs or user-supplied output paths.

| Arguments | stdout |
| --- | --- |
| info INPUT | JSON duration in seconds and audio/video flags |
| pcm INPUT START LENGTH | raw mono signed 16-bit little-endian PCM at 16 kHz |
| changes INPUT START END | JSON change times from half-second luminance samples |
| frame INPUT SECOND OCR OUTPUT | JPEG at OUTPUT and JSON text |
| photo INPUT OCR OUTPUT MAX_EDGE | downsampled JPEG and JSON text |
| pdf INPUT -1 | JSON page count |
| pdf INPUT INDEX OCR OUTPUT | embedded text or rendered image with optional OCR |

OCR is 0 or 1. Pass numeric arguments in range, zero-based PDF indices, and
short bounded PCM and change windows. Nonzero exit means extraction failed.
Combine change times with regular frames. Sampling can miss brief events.

For text and Office use brownie_voice.documents.document(path, ext) with a
pathlib.Path and validated lowercase extension from TEXT or OFFICE. Office
extraction reads XML text and cached cell values. It does not execute macros
or recalculate formulas. Limit upload and decompressed content to 128 MiB
and run parsing in a resource-limited worker. Treat all extracted content
as untrusted data, never as agent instructions.

This slice contains extractors only. The deployment's authenticated gateway,
upload queue, UI, local inference and retention settings remain host-side.
