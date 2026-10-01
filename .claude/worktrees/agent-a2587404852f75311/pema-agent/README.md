# pema-agent

CRM + dashboard agent for Pema Digital Clinic staff, with Zalo as the patient channel. This phase
covers text-only CSKH: intake questions, post-treatment follow-up by milestone, symptom triage and
appointment reminders. The system decides (rules, records, reminders); the LLM only writes language;
a human approves every AI draft before it is sent. All data in this repo is synthetic.

Plan, scope and decisions: [docs/PLAN-AI01.md](docs/PLAN-AI01.md). Shared contracts and the entity
mapping: [docs/CONTRACTS-AI01.md](docs/CONTRACTS-AI01.md).

```
Zalo -> adapters/zalo (ChannelPort) -> BE FastAPI --Redis--> AI worker (no access to clinic.*)
Staff -> Next.js FE -> BE API (OpenAPI is the contract; FE types are generated)
```

| Path | What |
|---|---|
| `backend/packages/contracts` | pydantic DTOs, `ChannelPort`, job payload, error codes (shared) |
| `backend/apps/api` | BE: FastAPI routes, actions, scheduler, Zalo adapters, alembic for `clinic.*` |
| `backend/apps/ai_worker` | AI: LLM gateway, PII masking, RAG, LangGraph flows, alembic for `ai.*` |
| `backend/bridges/zalo-personal` | optional Node sidecar (placeholder until package C2) |
| `frontend` | OpenAPI type generation now; Next.js app in package E |
| `infra` | dev docker-compose (Postgres + pgvector, Redis), `.env.example` |
| `kb-samples` | fictional dermatology documents for the RAG demo (package D) |

## Quick start

```
make setup        # uv sync --all-packages, pnpm install
make lint         # ruff, pyright strict, import-linter
make test         # pytest (DB tests need PEMA_TEST_DATABASE_URL)
make openapi      # backend/apps/api/openapi.json
make types        # frontend/src/lib/api/schema.d.ts from that file
cp infra/.env.example infra/.env   # edit the placeholders
make up           # Postgres + Redis
make db-upgrade   # clinic.* and ai.* (reads infra/.env)
```

Without `make` (plain Windows), run the commands inside each Makefile recipe directly.

## Rules that hold everywhere

- `domain/` and `actions/` never import adapters, api, or AI; the AI worker reaches the BE only
  through HTTP in `ai_worker/tools.py` (enforced by import-linter).
- `ai_service` has no grant on `clinic.*`; `clinic.*` has row level security by `clinic_id`.
- Timestamps on the wire are ISO 8601 with `+07:00`. UI language is Vietnamese.
- Never commit `.env`, tokens, real phone numbers or names. No PII in logs.
- Zalo personal-account mode is off unless `ZALO_PERSONAL_ENABLED` is set and a QR login was done;
  it risks account lock by Zalo (see package C2 docs).
