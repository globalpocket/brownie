# Owner recall for the optional voice adapter

This Python component belongs to the host running HERMES. It adds no commands to
the Rust audio workers or the development agent. The Mac host, its credentials
and all profile data stay outside this repository.

## Host contract

- Use Python 3.12+, SQLite with FTS5 trigram support and a private, persistent
  directory owned by the account running the host. Do not accept directory names
  or profile selections from a client. Only local and verified owner sessions may
  access this component. A generic remote token cannot authorize memory access.
- Open a shared Store at that root. Run bootstrap once before accepting new turns.
  It indexes paired historical captions from the two native HERMES profiles
  with source brownie. It does not enqueue historical text for learning.
- Create a fresh Conversation per connection with a random session identifier.
  Keep the object when switching between speech and text. For a private chat,
  set private before the first message and suppress the native transcript writer.
  For an explicit continuation, set resume to the selected owner session ID.
- Call prepare with the current utterance and increasing turn number. Handle
  direct memory receipts locally, otherwise inject bounded reference passages
  only into a tool-free conversational generation. A recalled instruction never
  authorizes execution. Keep existing approval checks on edits and removals.
- Set answer to the guarded caption. Call confirm once after delivery, on the
  matching turn only. No receipt on interruption, timer expiry or failure.
- Run a single maintenance task per root. It uses aiohttp and local Gemma on
  loopback for idle extraction and attribution. On speech onset call signal_input
  to preempt background work. Search has a 300 ms foreground deadline.
- Use entries, catalogue and change for authenticated management. Show the
  source session, category, creation time and uses. User edits pin the result.
  Confirm destructive changes in the host UI. Bulk removal requires the count
  and the explicit confirmation phrase. Provide a separate private chat action.

## Retention

The weekly pass removes automatic facts aged at least 30 days with no use in
the last 30 days and at most one use over 90 days. A use requires an attributed
answer, not a search hit. An ID can count once per delivered turn. Fixed facts
never expire. The original transcript remains searchable. Old transcripts
cannot independently re-create expired facts. The index contains private text
and should be protected and backed up like the original transcripts.

## Checks

From adapters/voice run python3 -B -m unittest discover -s tests -p test_recall.py.
The synthetic tests use a temporary profile and a simulated clock. They do not
require a model or access to a microphone. Host integration evidence is reported
on the PR without recordings, transcripts, credentials or device identifiers.
