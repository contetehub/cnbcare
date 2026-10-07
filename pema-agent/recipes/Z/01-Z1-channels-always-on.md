# Z1 — Channels always on: remove PEMA_ZALO_PERSONAL_ENABLED and the channel enable gate

## Goal
The Zalo personal account, the official Zalo Bot and Zalo OA need no flag and no "Bật kênh" switch to work. The
bridge always runs with the stack.

## Read first
1. `PLAN-AI01-Z.md` §1–§3 (rows "Settings.zalo_personal_enabled", "channel_setting.enabled", Bot, OA).
2. Every reader of the flag (search the backend for `zalo_personal_enabled` and `flag_enabled`, skip
   `node_modules`): `pema/config/env.py`, `composition/{intake,api_wiring,testing}.py`, `workers/main.py`,
   `api/routers/{admin_accounts,webhooks_zalo_bridge}.py`, `channels/zalo_personal/{account_manager,proactive_gate,
   services,service_testing,testing}.py`; the Node bridge `backend/bridges/zalo-personal/` (`src/config.ts`,
   `src/config.test.ts`, `src/index.ts`, `.env.example`, `README.md`); `infra/docker-compose.yml` (service `zalo-personal-bridge`, profile `bridge`),
   `infra/docker-compose.local.yml`, `infra/.env.example`, `infra/.env.local-demo`, `infra/README.md`, `Makefile`,
   root `docker-compose.yml` comments, `pema-agent/README.md`, `pema-agent/docs/{ARCH-AI01,SECURITY-REVIEW-AI01}.md`
   (one dated line each: removed by owner decision 2026-10-07).
3. `clinic.channel_setting.enabled` readers: `admin_accounts.py` (QR), `proactive_gate.py`, `clinic/actions/identities.py`,
   `api/routers/admin_channels.py`, `channel_settings.py`.

## Ingredients
- Delete the setting and every `flag_enabled` parameter/branch; the personal account manager, QR login, bridge webhook
  and workers behave as "on" always. Tests that switched the flag off are rewritten or removed (say which).
- Bridge (Node): no flag; zca-js loads at start. Keep the HMAC secret check.
- Compose: `zalo-personal-bridge` loses `profiles: ["bridge"]` (starts with the stack); `PEMA_ZALO_BRIDGE_SECRET` stays
  required; the local-demo value already exists. Remove `PEMA_ZALO_PERSONAL_ENABLED` from compose, env files, README,
  Makefile (`config --profile bridge` checks).
- Migration `z1_0010_channels_on.py` on the single head: `channel_setting.enabled` default true, `UPDATE … SET
  enabled = true`; downgrade to the named previous head restores the default false (rows left as they are). Keep the
  column (future management table); comment it as "not read since Z1".
- Remove `enabled` as a gate in QR login and `proactive_gate`; `identities.py` reports channels as on. The kill switch,
  caps, windows and gaps stay exactly as they are.
- OA: no gate anywhere in config or account creation; `oa_api.py` stays a stub. Do not implement OA.
- New/changed error texts in Vietnamese; delete "Tài khoản cá nhân đang bị tắt bằng cờ cấu hình." and "Bật kênh Zalo cá
  nhân ở trang Kênh trước khi quét QR." (grep must find neither in `pema-agent/`, `node_modules` excluded).

## Steps
1. Search, then remove, then make the type checker and tests pass.
2. Migration with up/down test against a named revision.
3. Regenerate `openapi.json` and `schema.d.ts` if a DTO changed (e.g. `enabled` stays in the DTO but is ignored —
   decide and say so). Frontend text/toggle changes are Z4's; touch FE only for compile errors.

## Acceptance
- `PEMA_ZALO_PERSONAL_ENABLED` and `flag_enabled` occur nowhere (except this recipe and the plan).
- pytest: QR login starts with no flag and `enabled = false` in the row; proactive gate passes with `enabled = false`
  and still refuses with the kill switch on; bridge webhook accepted with a valid HMAC; compose `config --quiet` valid.
- Full gate (see `00-README.md`).

## Out of scope
- OA adapter; channel management table; any change to the kill switch, caps or windows; review/identity rules (Z2).

## Report
Use `_REPORT-TEMPLATE.md`; list every file where the flag was removed.
