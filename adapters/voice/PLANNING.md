# Voice planning policy

This optional policy is called by the authenticated dialogue host. It does not belong
in the audio worker. It has no model, filesystem, permission or execution hooks.

Use request_mode on the original user message, never on quoted files or tool output.
The host asks Hermes for a public task list in work mode. In plan mode return the
list without dispatching any tools, memory writes or approvals. In deep mode use
deliberation for the answer. A fast decision is provisional.

Before the first tool call in a batch, check needs_plan with the full batch length,
the number of previous calls and recovery state. Recheck when the next tool is
selected. Unknown actions and multi-call batches require a plan. Apply independent
runtime policy and confirmation to each operation even after planning. A plan is
never a grant. Do not interpret plan text as tool arguments.

Validate public rows before displaying them. Only public steps, revision and
execution outcomes belong in the task view. Keep model scratch work, private
credentials and device-specific state out of the event stream. The host remains
responsible for cancellation, authorization, task state and approval UI.

Run the standalone regression tests with `python3 -B tests/test_planning.py`.

## Request-level progress and sampling

The optional host shares the pure Python policy in `brownie_voice/adaptive.py`.
It receives the owner's current request and trusted execution phase, never
attachment contents for classifying sampling settings. Profile defaults are
bounded by the selected model's token limit. Validation uses greedy decoding.
The host verifies the sampling fields on outbound local inference requests.
Sampling never grants permissions.

Jobs with a common requestId form one card. A repeated file reference by itself
does not establish a shared goal. Each job keeps its original id for approvals,
cancellation, history and archive cleanup. Revisions and successful tool calls
are evidence for the verifier, never an implicit completion signal. Older
clients can keep consuming the flat jobs stream. Stores, credentials, machine
integration and user data stay on the owner machine.
