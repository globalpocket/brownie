# Owner timeline and conversation continuity

The optional Python module combines the local and remote BROWNIE transcripts
of one authenticated owner. Only the host can supply the private root. The
host must check origin and owner before calling page, and must not serve
private or hidden sessions. No new ports, Rust worker changes or shared
development agent profiles are required.

Use page(root) for the latest 30 messages. Prepend the returned chronological
rows, preserving the first visible item by key. Pass before unchanged to the
next request and stop at null. Equal timestamps are ordered by scope and id.
The web host uses a 120-element rendering window over the loaded messages.

For context, the host supplies a store with root, db(), timeline_safe(text)
and policy(). The database context manager must commit on success. Exclude
temporary sessions and respect the owner's search and carry flags. Explicit
resume takes precedence. Pass the current session id to context. Keep its
output separate from durable facts, tool requests and approvals. Limit the
prompt using the current model budget. The host supplies ctx and tokens in
addition to DEFAULTS.

Schedule summarize with a local-only HTTP client during idle time. Cancel
on new input. The digest covers the selected session and the older turns.
The last five pairs remain available even if summarization fails. Never
forward the transcript to an external provider.

Run from adapters/voice with Python 3.12 or later.

    python3 -B -m unittest discover -s tests -p test_timeline.py
