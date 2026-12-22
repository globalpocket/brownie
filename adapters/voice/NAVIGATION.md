# Voice navigation candidates

The optional [navigation module](brownie_voice/navigation.py) proposes a destination
from a final Japanese voice turn and retains up to eight turns of host-confirmed
effects. It runs without a model, operating system access, or network I/O. It
does not grant permission to use any tool.

## Host contract

Create one Context per authenticated session. Discard it on disconnect.
Only pass a final, owner-verified utterance to the planner. Screen text, OCR,
model answers, partial transcripts and replayed audio cannot grant consent.

1. Call `confirm(turn, text, monotonic_time)` first. A pending request is consumed
   once. An expired, interrupted or unrelated turn must never authorize a lookup.
2. Otherwise call `site_plan(text, context.site(turn))` and `finish_request(text)`.
   Bind an omitted subject to a recent, successful operation only after checking
   the frontmost application. Ask if the subject is ambiguous or changed.
3. Offer the constrained intent candidates to HERMES along with conversation
   history, foreground state and, when necessary, a local visual observation.
   Include a way to ask for clarification and a conversation option. Check the
   selected effect against independent host policy. Never accept a replacement
   URL, keystroke or command from the model.
4. Recheck the application, window and control immediately before dispatch.
   Verify the effect with the host, then call `remember(turn, app, effect, ok, site)`.
   Store closed labels only. Clear pending consent on interruption and cancel
   outstanding work. Never retry a side effect on an uncertain result.

## Example

The request ブラウザでAppleのページを表示して produces a site candidate for
Apple Japan. After the host confirms the official destination, the follow-up
iPhoneのページを見せて produces a product link candidate. The host should
verify the active origin and select only the exact product introduction link.
Do not infer permission to press a purchase control.

For an unknown site, validate that the extracted subject is a safe public
company or service name. Speak the exact proposed query. After playback,
arm `pending = (turn, deadline, "ask", subject)` for at most 60 seconds.
Only a lookup result from the next affirmative turn permits a public directory
query. Speak up to three candidate domains and arm
`pending = (turn, deadline, "choose", hosts)` for at most 90 seconds.
Use an immutable tuple of verified public domain names. A numbered selection
is required, even for one result. Apply host network policy and check public
resolution again before opening the HTTPS root. The domain helper performs
syntax checks only. It does not verify ownership or authorize redirects.

## Offline tests

Run from adapters/voice with Python 3.12.

```sh
python3 -B -m unittest discover -s tests -p 'test_navigation.py'
```

Platform bindings, local logs, voice recordings, credentials and installed
model files stay outside this adapter.
