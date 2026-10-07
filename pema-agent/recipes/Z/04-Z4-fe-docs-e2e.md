# Z4 — Front end, docs and the end-to-end scenario

## Goal
The web shows the new behaviour honestly: no channel switch, who is talking in each conversation (AI or a person),
one action to hand back to the AI; docs describe the new defaults; one scenario proves the whole flow.

## Read first
1. `PLAN-AI01-Z.md` §1, §3, §5; reports of Z1–Z3; regenerated `schema.d.ts` (`ai_active`, release request).
2. `AGENT.md` "Web design canvas" (mandatory: screen ids first). Relevant ids: the Inbox group **WM** (WM1–WM23 and its
   dialogs), `/admin/accounts` and the channel switchboard (group WJ, find with `list_web_screens`), `/admin/policy`,
   `/review`. Files: `frontend/src/components/admin/channels/channel-settings-panel.tsx`,
   `frontend/src/components/ops/inbox/{thread-view,assignment-dialogs,conversation-list}.tsx`,
   `frontend/src/app/(admin)/admin/policy/page.tsx`, `frontend/src/lib/admin/policy/policy-text.ts`,
   `frontend/src/lib/ops/labels.ts`, mock backend `frontend/mock/`.

## Ingredients
- Channel switchboard: remove the "Bật kênh …" toggle and its texts; keep kill switch, caps, windows, gaps; one line
  "Kênh luôn bật. Bảng quản lý kênh sẽ có sau."; OA rows (if shown) say "Chưa kết nối OA" instead of a switch.
- Account page / QR dialog: no hint about flags or turning the channel on.
- Inbox thread header: a status chip "AI đang trả lời" or "AI tạm dừng · <tên> đang xử lý" / "AI tạm dừng · chờ người
  nhận"; "Trả lại cho AI" enabled whenever the AI is paused and the user may release (no patient condition, no
  disabled state for an unlinked conversation); the release dialog keeps "Trả lại hàng chờ". Conversation list: a small
  AI/person marker. Live update from `assignment.changed`/`inbox.changed`.
- Policy page: the profile table and the paragraph under it describe the 2026-10-07 defaults (direct send, no identity
  requirement; red flags, PII masking and verified-link-only patient data kept). Remove "Mặc định … là Kênh bệnh nhân"
  wording only if it became false; keep the double confirmation when switching to `staff_assistant`.
- Review page: subtitle no longer claims every AI text waits there; it lists what still lands there (red flags,
  media, jobs marked draft).
- Mock backend and vitest for each change; `FEATURE-INVENTORY.md` rows updated, not removed; log every visible
  change in `.claude/skills/pema-web-design/web-design-changes.md`.
- Docs: `pema-agent/README.md` (run: the bridge starts with `docker compose up --build`, QR login steps without any
  flag), `infra/README.md`, `pema-agent/docs/{ARCH-AI01,CONTRACTS-AI01,SECURITY-REVIEW-AI01}.md` (one dated row each:
  channels always on, review off for now, identity optional, what safety stays), `AGENT.md` one dated paragraph,
  `HANDOFF.md` package Z result.
- End-to-end: `pema-agent/evals/open-channels/` (or the nearest existing eval harness) with the fakes: stranger → AI
  reply direct; claim → quiet; hand back → AI reply; red flag → staff; numbers in `report.md`.

## Steps
1. For each screen: spec and canvas first, then code, then `pnpm visual` and compare (name the ids in the report).
2. Docs and the e2e scenario.
3. Full gate (see `00-README.md`), including `pending-web.cjs` with no NOT LOGGED.

## Acceptance
- No UI text mentions a channel flag or "Bật kênh" as a requirement; "Trả lại cho AI" works on an unlinked
  conversation in the mock and in the e2e run; visual 0 overflow at 5 viewports; inventory green.

## Out of scope
- Channel management table, OA adapter, new canvas frames beyond what the changed screens need (log differences with
  `record_web_note` instead).

## Report
Use `_REPORT-TEMPLATE.md`; list the screen ids compared and the e2e numbers.
