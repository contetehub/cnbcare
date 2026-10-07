# Z3 — Staff hold pauses the AI; "Trả lại cho AI" resumes it (no patient record needed)

## Goal
Per conversation, either the AI or a staff member talks. Claiming a conversation pauses the AI; handing it back
resumes it. Works for any conversation, linked to a patient or not.

## Read first
1. `PLAN-AI01-Z.md` §1 (decision 3), §2 row "O2 assignment".
2. `pema/clinic/actions/assignment.py` (`claim`, `takeover`, `assign`, `release`, `end_shift`; messages
   `NO_PATIENT_MESSAGE`, `NO_CARE_MESSAGE`, `NOT_STAFF_STATE_MESSAGE`; protocol `CareHandback`),
   `pema/composition/care_assignment.py`; `pema/conversation/thread_store.py` (`is_bot_enabled`, `set_bot_enabled`),
   `pema/api/routers/admin_threads.py` (the zalo-agent per-thread switch); inbound routers
   `channels/zalo_personal/incoming_message_router.py` and `channels/zalo_bot/bot_message_router.py` (they already
   skip the AI when `bot_enabled` is false — confirm what happens to the message: it must still be recorded and appear
   in the Inbox); `pema/composition/outbound.py` (conversation → account + `external_ref` = thread id);
   `pema/live` events (`assignment.changed`, `inbox.changed`); O3 notifications (`clinic/actions/notification_chain.py`).

## Ingredients
- One source of truth for "AI may answer this conversation": the existing `agent.threads.bot_enabled` of the
  conversation's (account, thread). Do not add a second flag unless the mapping conversation → thread is impossible for
  some rows; if so, say why and how you handled it. Write it through a port from `pema.clinic.actions` (import-linter:
  actions never import channels/conversation directly — follow the `OutboundDelivery`/`CareHandback` seam pattern,
  wire in `pema.composition`).
- `claim`, `takeover`, `assign` → AI paused for that conversation (same transaction as the assignment history row, or
  a compensating action on failure; say which).
- `release(to_agent=True)` → AI resumed, assignment cleared, history row. Drop the `patient_id` requirement and the
  `NO_PATIENT_MESSAGE` / `NO_CARE_MESSAGE` refusals. When a patient is linked AND a care handback is wired AND the
  patient is in M's STAFF state, also call `release_to_auto` (best effort; on refusal log it and keep the AI resumed —
  do not roll back the conversation release). Remove messages that can no longer be raised.
- `release(to_agent=False)` (back to the queue) and `end_shift` with nobody to take over → AI stays paused; the
  conversation waits in "Chờ nhận". A new claim keeps it paused; "Trả lại cho AI" resumes it.
- Inbound while paused: message recorded, Inbox updated (`inbox.changed`), the holder notified through O3 (or the
  team/queue when nobody holds). No AI turn.
- Expose the state: `ConversationOut` gets `ai_active: bool` (computed from the thread switch); emit
  `assignment.changed` / `inbox.changed` on every switch. Regenerate `openapi.json` and `schema.d.ts`.
- The admin thread switch (`/admin/threads`) and this flow stay consistent (they are the same field).

## Steps
1. Port + adapter + wiring; unit tests with fakes.
2. Change the actions; update O2 tests that expected the old refusals.
3. Integration tests on Postgres: stranger writes → AI answers; operator claims → next inbound recorded, no AI turn,
   holder notified; "Trả lại cho AI" → next inbound gets an AI answer; release to queue → still quiet; takeover keeps it
   quiet; linked patient in STAFF → care released too (fake care).
4. Race: claim and an inbound turn at the same moment → at most the turn that started before the claim finishes; no
   AI turn starts after the claim committed.

## Acceptance
- Tests above green; no path in `assignment.py` requires a patient to hand back to the AI; full gate green.

## Out of scope
- Front end (Z4). Wiring M's whole care loop (M7).

## Report
Use `_REPORT-TEMPLATE.md`; describe exactly where the AI-paused state lives and how a race is prevented.
