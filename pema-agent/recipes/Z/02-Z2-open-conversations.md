# Z2 — Open conversations: anyone is answered, no identity requirement, direct send

## Goal
Whoever messages a clinic account gets an AI answer sent directly, linked to a patient or not. Review-before-send is
off for now. Safety checks that do not depend on a patient record stay on.

## Read first
1. `PLAN-AI01-Z.md` §1–§3 (rows profile, scheduler/CRM, staff send, red flags).
2. `backend/packages/contracts/src/pema_contracts/policy.py` (`PATIENT_CHANNEL_PROFILE`, `STAFF_ASSISTANT_PROFILE`,
   `effective_profile_key`); `pema/policy/hooks.py` (`before_llm` identity branch around `require_identity_verification`,
   `filter_tool_keys`, `on_outbound`), `pema/policy/{identity,review,turn_guard}.py`;
   `pema/agent/tools/clinic_tools.py` (patient resolved only from a VERIFIED link);
   `pema/channels/{deliver_chat_reply,message_turn_processor}.py` (HOLD_FOR_REVIEW handling);
   `pema/scheduler/{run_context,scheduled_job_cap_guard,scheduled_job_send}.py`, `pema/clinic/crm_rules/jobs.py`;
   `pema/clinic/actions/conversations.py` (`send_message`, `_messaging_consented`); `pema/agent/persona_prompt.py`
   (what the prompt tells the model about unverified users).

## Ingredients
- `PATIENT_CHANNEL_PROFILE`: `outbound_mode = DIRECT`, `require_identity_verification = False`. Everything else of the
  profile unchanged (red flags, PII mask, media hand-off, template-only scheduled jobs, staff-only memory, proactive
  cap scope, marketing opt-out). Add a dated comment: owner decision 2026-10-07, review off "for now", switch back by
  setting `REVIEW`. Keep `OutboundMode.REVIEW`, the review queue and every HOLD branch in the code.
- `filter_tool_keys`: stop blocking `CLINIC_TOOL_KEYS` because a profile does not require verification. Each clinic tool
  keeps its own per-call check: no verified link → a polite answer that the clinic must confirm who they are (phone
  or reception code), never another person's data. Add or confirm a test per tool family (appointments, patient
  context, orders if any).
- `before_llm`: with `require_identity_verification = False` no `identity_check` item is opened and the turn continues;
  the optional linking flow (phone number / reception code in the message) still links when the user offers it.
- Persona prompt: an unverified user can ask general questions (services, prices, opening hours, booking requests);
  the model must not state personal medical facts it cannot see. Keep it short; reuse the existing wording if present.
- Scheduler and CRM: no code change if they already follow `outbound_mode`; `draft_only` jobs still go to review.
- `send_message` proactive: allowed when `conversation.patient_id` is NULL; with a linked patient refused only when the
  newest consent row says `granted = false` (no row = allowed). Replies unchanged (O2 lock still applies).

## Steps
1. Change the profile data and the tool filter; run the policy test suite and update tests that asserted the old
   defaults (list them in the report, do not delete red-flag or PII tests).
2. New tests with fakes for the personal router and the bot router: an unknown sender (no `channel_identity`, no
   patient) → message recorded, conversation with `patient_id` NULL, one AI turn, reply sent DIRECT, zero review
   items, zero identity-check items.
3. Same sender writes a red-flag message → hand-off, no LLM call (proves safety kept).
4. Clinic tool called for an unlinked sender → refusal text, no data (one test per tool family).
5. Proactive staff send on an unlinked conversation → sent; on a patient with an explicit refusal → refused.

## Acceptance
- The tests above pass; full gate green (see `00-README.md`).
- `grep -n "REVIEW" policy.py` still shows the enum value and a comment explaining how to switch it back.

## Out of scope
- Pausing the AI when staff hold a conversation (Z3). Removing the review queue page. Changing `staff_assistant`.

## Report
Use `_REPORT-TEMPLATE.md`; list the tests whose expectations changed and why.
