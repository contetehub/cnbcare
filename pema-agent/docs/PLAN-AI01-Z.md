# PLAN-AI01-Z — Package Z: open channels (anyone can message, the AI answers, staff hand control back)

Status: planned 2026-10-07 against `dev` `27bd22cd` (single tenant, packages M, U0–U12, W, W2, O merged). Nothing
built. Branch: **`feat/open-channels`** (from `dev` `27bd22cd`). Recipes: `pema-agent/recipes/Z/`.

## 1. Owner decisions (2026-10-07)

1. **No process flags for channels.** `PEMA_ZALO_PERSONAL_ENABLED` goes away; the Zalo personal account, the official
   Zalo Bot account and Zalo OA are usable by default. The per-channel "Bật kênh" switch also stops gating traffic.
   A management table for channels comes later (its own package); until then every channel is on.
2. **Anyone who messages is received and the AI may answer**, with or without a patient record. These are the
   clinic's personal / OA / bot accounts, not a verified patient portal.
3. **Staff on duty decide when the AI talks.** When an operator holds a conversation the AI stays quiet; the
   operator hands control back to the AI with one action, no patient record needed.
4. **Review before send is switched off for now** ("tạm thời"): AI replies and staff messages go out directly. The
   review machinery stays in the code so it can be switched back on.
5. **No feature switches (same day).** Besides every Zalo flag above, `PEMA_EMBEDDING_ENABLED` and
   `PEMA_LOG_FILE_ENABLED` go: vectors for the knowledge base and log files always run.

## 2. What the code does today (checked 2026-10-07) and what changes

| Today | Change |
|---|---|
| `Settings.zalo_personal_enabled` (`PEMA_ZALO_PERSONAL_ENABLED`, default false) read in `composition/intake.py`, `composition/api_wiring.py`, `workers/main.py`, `api/routers/admin_accounts.py` (QR), `api/routers/webhooks_zalo_bridge.py`, `channels/zalo_personal/{account_manager,proactive_gate,services}.py`; the Node bridge (`backend/bridges/zalo-personal/src`) serves only `/health` when it is off; compose service `zalo-personal-bridge` sits behind profile `bridge`; `.env.example`, `.env.local-demo`, `infra/README.md`, `Makefile` mention both | Z1 removes the flag everywhere (settings, wiring, routers, bridge, compose profile, env files, docs, tests). The bridge always starts with the stack. `PEMA_ZALO_BRIDGE_SECRET` stays (it is the HMAC between API and bridge, not a switch). |
| `clinic.channel_setting.enabled` (default false): QR login refuses "Bật kênh Zalo cá nhân ở trang Kênh trước khi quét QR"; `proactive_gate` refuses proactive sends; the switchboard in `/admin/accounts` (`channel-settings-panel.tsx`) has a "Bật kênh" toggle | Z1: nothing reads `enabled` as a gate any more; migration sets default true and every row true; the column stays for the future management table; the toggle leaves the UI. **The emergency kill switch stays** (default off, it never blocks unless someone turns it on), as do caps, send windows and gaps. |
| Zalo Bot: no process flag; account `enabled` per account | Unchanged (an account the admin disabled stays disabled; that is a per-account choice, not a channel flag). |
| Zalo OA: `channels/oa_api.py` is a **stub** (every method raises `NotImplementedError`) | Z1 removes any gate in config/UI so OA accounts can be created and listed. **It cannot carry messages** until an OA adapter exists (OA API, webhook signature, OA credentials) — a separate package; the report must say so. |
| Profile `patient_channel` (default for every account and agent): `outbound_mode = REVIEW` (every AI text becomes a review item), `require_identity_verification = True` (no patient facts until a verified link; `identity_check` items), clinic tools blocked when a profile does not verify (`policy/hooks.py` `filter_tool_keys`) | Z2: `patient_channel` keeps red-flag check, PII masking, media hand-off, template-only scheduled jobs, proactive caps; it changes to `outbound_mode = DIRECT` and `require_identity_verification = False`. Clinic tools are no longer blocked by profile: each tool still resolves the patient only from a **verified** link per call (`agent/tools/clinic_tools.py`) and answers politely when there is none. Identity linking (phone / reception code) stays available, optional. |
| Scheduler and CRM jobs hold for review under `OutboundMode.REVIEW` (`scheduler/run_context.py`, `scheduler/scheduled_job_cap_guard.py`, `clinic/crm_rules/jobs.py`) | Follow the profile automatically (DIRECT now); jobs explicitly marked `draft_only` keep going to review. |
| Staff send (`clinic/actions/conversations.py` `send_message`): replies need only the O2 lock; a **proactive** staff message needs a linked patient and a granted messaging consent | Z2: a proactive staff message is allowed on an unlinked conversation; on a linked patient it is refused only when an explicit refusal (granted = false) is recorded. The O2 lock stays (one operator at a time). |
| O2 assignment (`clinic/actions/assignment.py`): claim / takeover / assign do **not** pause the AI; "Trả lại cho trợ lý AI" (`release(to_agent=True)`) requires `conversation.patient_id` and package M's care control ("Hội thoại chưa gắn với bệnh nhân…", "Chưa nối với trợ lý chăm sóc…") | Z3: the AI switch is per conversation. Claim / takeover / assign → AI paused for that conversation; release to the AI → AI resumes; release to the queue → AI stays paused until someone claims or hands back. No patient needed. When a patient is linked and M's care control is wired and in STAFF, also release it (best effort, logged). Single source of truth: the zalo-agent per-thread switch `agent.threads.bot_enabled` (the inbound routers already respect it; `conversation.account_id` + `external_ref` = thread id) — verify, do not duplicate state. |
| Red flags: `before_llm` hands off to a doctor without calling the LLM | **Kept** (Z2 test proves it still fires on an unlinked sender). |
| `PEMA_EMBEDDING_ENABLED` (default false since 2026-10-02, local Ollama paused): no embedder, keyword-only KB | Z5: embedder always built; an `ollama` service returns to the stack for **embeddings only** (`bge-m3`, CPU by default; the chat model stays paused); unreachable endpoint → keyword search, chunks stored without vectors, backfill later. `PEMA_EMBEDDING_ALLOW_REMOTE` stays (clinic text stays on the clinic network). |
| `PEMA_LOG_FILE_ENABLED` (default false): logs only to stdout | Z5: file logs always written to `<data_dir>/logs`, daily rotation, `LOG_FILE_KEEP_DAYS`; a named volume keeps them; no PII in logs (unchanged). |

## 3. Safety that stays on (owner may change later, not in this package)

Red-flag hand-off before any LLM call; PII masking of the patient-channel profile; inbound media → staff; patient data
only for a verified link (the AI never names someone else's appointment or medicine); proactive caps, send windows,
gaps and the emergency kill switch; the O2 send lock; audit of every staff action. The review queue page stays (red
flags and media still land there).

## 4. Steps

| Step | Scope | Agent | Needs |
|---|---|---|---|
| **Z1** Channels always on | remove `PEMA_ZALO_PERSONAL_ENABLED` and the `enabled` gate; bridge always in the stack; OA ungated (still a stub) | pema-builder | — |
| **Z5** Embedding and log files always on | remove `PEMA_EMBEDDING_ENABLED`, `PEMA_LOG_FILE_ENABLED`; ollama for embeddings in the stack; vector backfill; log volume | pema-builder | — |
| **Z2** Open conversations, direct send | `patient_channel` flags, tool filter, scheduler/CRM follow the profile, proactive staff send rule, tests on an unknown sender | pema-builder | — |
| **Z3** Hand control back to the AI | per-conversation AI pause tied to O2 assignment; release to AI without a patient; inbound respects it; events | pema-builder | Z2 |
| **Z4** Front end, docs, end-to-end | remove "Bật kênh", new texts, inbox AI status and "Trả lại cho AI", policy page text, docs, e2e scenario | pema-ui-builder | Z1, Z3 |

Order: `(Z1 ‖ Z2 ‖ Z5) → Z3 → Z4`.

## 5. Acceptance

- A stranger writes to the personal account (and to a bot account, via its webhook fake): the message is recorded, a
  conversation exists with no patient, the AI answers directly — no review item, no identity-check item.
- An operator claims the conversation: the next inbound message gets no AI reply; the holder is notified (O3).
  "Trả lại cho AI": the next inbound message gets an AI reply. No patient record anywhere in the flow.
- A red-flag message from the same stranger still goes to staff without an LLM call.
- `PEMA_ZALO_PERSONAL_ENABLED`, `PEMA_EMBEDDING_ENABLED` and `PEMA_LOG_FILE_ENABLED` appear nowhere in the repo; KB
  search works with the embedding service down; log files exist after a run; `docker compose up --build` starts the bridge; QR login
  works without touching the channel page.
- Full gate green except the known clock-dependent care tests.

## 6. Open items / defaults

| Item | Default |
|---|---|
| Channel management table | Later package; `channel_setting.enabled` column kept, not read |
| Zalo OA traffic | Needs an OA adapter and OA credentials (separate package) |
| Turning review back on | Set `patient_channel.outbound_mode = REVIEW` (one line) or add a setting later |
| Release to queue | AI stays paused until someone claims or hands back |
| Existing accounts switched by hand to `staff_assistant` | Left as they are |
