# BROWNIE Voice owner settings

This optional Python 3.12 host component provides a typed preference schema,
revision checks, private atomic snapshots, model profiles and model acquisition.
The Rust workers and the development agent do not load it. Importing the voice
package starts no HTTP listener or download. The deployment supplies aiohttp,
the model directory, server binaries, presets and macOS Keychain access.

## Host integration

Use the deployment root two directories above the module. Keep runtime/preferences
private. Serve the schema and current values only after verifying both the
Tailscale owner and same-origin HTTPS. Loopback bearer access cannot administer
the host. Return public metadata only. Never return a credential from keychain().
Do not accept arbitrary paths, repository hosts, commands or environment values.

Validate the entire draft with preferences.validate before applying it. Reject
stale revisions. Obtain an exclusive session lock before changing services.
Use model_manager.compatible and inspect_candidate before switching, launch one
loopback model under the stable internal alias and probe Japanese output,
function calls, memory JSON, optional vision, the private agent and speech.
Commit only on success. Restart affected services from the last committed
values after failure. Keep the original model and all recovery assets on disk.

The owner gateway, HERMES bridge, Keychain registration UI, speech pipeline and
service supervisor are host integrations maintained outside this adapter.
Hosts must enforce permissions again at execution time. A setting cannot
remove confirmation requirements for high-impact operations.

For memory cleanup, preview the non-pinned records meeting the age, inactivity
and rolling use thresholds together. Disabling cleanup retains data. The
default schedule is weekly with 30 days of age and inactivity and at most
one use over 90 days. Keep source conversations separate.

## Downloads

Use an aiohttp session with trust_env=False. Supply a read-only credential
only after validating its role and obtaining an explicit owner request.
Download by immutable revision, validate size and SHA-256 and retain partial
files for resume. Call restore once at service startup. A digest verifies file
integrity and does not establish publisher trust or runtime compatibility.

Run from adapters/voice with Python 3.12 or later.

    python3 -B -m unittest discover -s tests -p test_preferences.py
