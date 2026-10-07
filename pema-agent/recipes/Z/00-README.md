# Package Z recipes — open channels (anyone is answered, staff hand control back to the AI)

One file = one step. Template: Goal → Read first → Ingredients → Steps → Acceptance → Out of scope → Report.
Source of truth: `pema-agent/docs/PLAN-AI01-Z.md`; the plan wins over a recipe. Branch: `feat/open-channels`.

## Order

```
01-Z1-channels-always-on ───────────┐
02-Z2-open-conversations ───────────┼─► 03-Z3-handback-to-ai ─► 04-Z4-fe-docs-e2e
05-Z5-embedding-and-logs-always-on ─┘
```
Z1, Z2 and Z5 may run in parallel worktrees (Z1 and Z5 both edit compose, env files and the Makefile: merge one,
then sync the other); the director merges them one at a time (shared: `openapi.json`,
`schema.d.ts`, tests of `policy` and `zalo_personal`).

## Locations (write only here)

```
pema-agent/backend/apps/api/pema/**              config, composition, workers, routers, channels, policy, agent/tools,
                                                  scheduler, clinic/actions, clinic/crm_rules, conversation (Z1–Z3)
pema-agent/backend/packages/contracts/**         policy profile data, DTOs (Z2, Z3)
pema-agent/backend/bridges/zalo-personal/src/**  remove the flag (Z1)
pema-agent/backend/apps/api/alembic/versions/z<step>_*.py
pema-agent/backend/apps/api/tests/**, pema-agent/backend/apps/api/openapi.json
pema-agent/infra/** (compose, env examples, README), pema-agent/Makefile, root docker-compose.yml comments (Z1)
pema-agent/frontend/** (Z4; Z1–Z3 only to keep it compiling), .claude/skills/pema-web-design/web-design-changes.md (Z4)
pema-agent/kb-samples/README.md (Z5)
pema-agent/evals/**, pema-agent/docs/**, pema-agent/README.md, AGENT.md, HANDOFF.md (Z4)
```
Read-only: `prototype/`, `pema-kmp/`, `docs/` PB01/PB02 prose, design canvases (Z4 records differences with
`record_web_note`).

## Gate (the director runs it before each `--no-ff` merge)

- BE (`pema-agent/backend`): `uv run ruff check . ../evals`, `uv run ruff format --check . ../evals`, `uv run pyright`,
  `uv run lint-imports`, full `uv run pytest` with `PEMA_TEST_DATABASE_URL` on a throwaway `pgvector/pgvector:pg17`
  (`-c fsync=off`) and `PEMA_TEST_REDIS_URL` on `redis:7`, `uv run alembic heads` = 1.
- FE (`pema-agent/frontend`, every step that touched `openapi.json` or the FE): `pnpm test` (count must not drop),
  `pnpm lint`, `pnpm check:types`, `pnpm inventory`, `pnpm build`, `pnpm smoke`, `pnpm dev:mock` + `pnpm visual`;
  Z4 also `node .claude/skills/pema-web-design/scripts/pending-web.cjs` with no NOT LOGGED.
- Z1, Z5: `docker compose -f pema-agent/infra/docker-compose.yml --env-file pema-agent/infra/.env.example config --quiet`
  and, from the repo root, `docker compose config --quiet`.
- Expected failures only: the clock-dependent tests in `tests/care/test_care_routing_store.py`.
- `git log --format=%B <branch>..HEAD` has no attribution line.

## Common rules

- Remove, do not hide: no dead flag reads left behind; tests that asserted the old behaviour are rewritten, and the
  report lists them.
- Keep the safety listed in `PLAN-AI01-Z.md` §3; a step that would weaken one of them stops and reports instead.
- Single tenant (`clinic_id` = installation id). Synthetic data only. Vietnamese UI copy. No AI attribution in git.
- Report ≤ 30 lines with `_REPORT-TEMPLATE.md` and real numbers.
