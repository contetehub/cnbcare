# Report — step <Z?> <name>

**Worktree/branch:** <branch>  
**Recipe:** `recipes/Z/<file>.md`  
**Status:** done | partial | blocked

## Built
- <models, actions, routers, migrations, FE routes, design ids — 3–8 lines>

## Tests and lint run (real results)
- BE: full `uv run pytest` → <N passed / M skipped / K failed; name any failure other than the 3 known care clock tests>;
  ruff, ruff format --check, pyright, lint-imports → <result>; `alembic heads` → <one head, its name>
- FE (Z4): vitest (≥ count at branch start), lint, check:types, build, `pnpm inventory`, `pnpm visual`, `pending-web.cjs` → <result>
- Design log (Z4): `pending-web.cjs` no NOT LOGGED; screen ids compared → <ids>
- Safety kept: red-flag hand-off test, PII mask test, verified-link-only patient data test (names)

## Assumptions
- <defaults from PLAN-AI01-Z §6 you relied on; fakes used>

## Open items
- <owner inputs; things only an owner decision can finish; cross-package changes you did not make>
