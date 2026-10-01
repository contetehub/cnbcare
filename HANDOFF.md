# HANDOFF — Clinic AI agent backend (Pema / cnbphongkham)

Language of the user: Vietnamese. Reply in Vietnamese.
Status: **design discussion only. No code written, no files in any repo changed** (only this file).

## Goal

Build a Python FastAPI backend + AI agent service to plug into the existing clinic project at `E:\Desktop\cnbphongkham` (Pema Digital Clinic). That project becomes **one unified app: CRM + agent dashboard** for staff, with **Zalo** as the customer-facing channel for CSKH (customer care).

Client requirements (from the recorded conversation between clinic owner "A" and tech advisor "B"):

1. Intake questions (age, location, duration, itching, prior treatment, prior drugs, effect).
2. Post-treatment follow-up at fixed milestones (e.g. 2 days after laser: pain/itch, medication used correctly, running out).
3. Handle patient reports ("red, itchy" -> ask for a photo; later: personalised replies from a reaction-photo library, escalate to doctor; bot "learns").
4. Booking and reminders (appointments, re-visit, birthdays, holidays).
5. Patient data and analytics (phone, before/after photos, meds; auto before/after collage after 3-4 months).
6. Vision: replicate to many private clinics, then Vietnam, then abroad. Priority: customer care first; advanced AI is "still far". A fears data leaks (declined a vendor's chatbot trial for that reason).

## Current Progress (conclusions only, nothing implemented)

### `E:\500-AI-Agents-Projects` (open-source catalog repo)

- 21 sample agents. Convention: exactly 5 files per agent (README.md, agent.py, requirements.txt, .env.example, metadata.yaml). CONTRIBUTION.md, DCO sign-off CI.
- `13-customer-support-agent`: LangGraph + FAISS RAG demo. English escalation keywords, `route_after_escalation_check` is a no-op, pins old `langgraph==0.2.0`, no `.env.example`.
- `21-pii-sanitization-agent`: calls the external TrustBoost API (itself a data exit) and strips phone numbers, which we need as an identifier.
- No existing agent covers the requirement.

### `E:\Desktop\cnbphongkham` (read-only exploration)

- A **localStorage prototype**: vanilla HTML/JS, key `pema-demo-v2`, static `python -m http.server 4173`. Plus the KMP mobile app `pema-kmp/`, plus `prototype/finance_server.py` (stdlib `http.server` + SQLite, port 4174; the `X-Pema-Role` header is only a simulation). **There is no FastAPI anywhere** (grep confirmed).
- `prototype/shared/crm-automation.js` and `crm-data.js` already hold the follow-up rule engine: d1/d3/d7 after laser, due, overdue, no_show, abandoned (45 days), dormant90/180, birthday (manual, "không gửi tự động"), `marketingOptOut`, channels `Gọi điện | Zalo | SMS | Ghi chú nội bộ`, entities `crmTasks / crmActivities / crmAutomationRules`. Demo clock fixed at 2026-09-20.
- `docs/ARCH-PB01.md` already targets a pilot "modular monolith": API gateway, Identity/RBAC, Postgres, job queue, Zalo/SMS adapters, AI orchestration with a doctor-approval gate, plus an authorization matrix.
- `AGENT.md` rules to respect: synthetic data only in the repo; AI drafts carry sources and are doctor-reviewed; no autonomous diagnosis, efficacy score or protocol change; docs flow SCOPE -> SPEC -> MODULEMAP -> ARCH; run the listed test suites; the role switch is not RBAC.

### External projects evaluated (README level only, no code read)

| Project | Verdict |
|---|---|
| Hermes Agent (Nous, Python, MIT) | Personal assistant, cron + chat channels, no Zalo, no RAG index, "not secured by default for multi-user". Not a core. |
| OpenClaw (Node/TS, MIT) | Personal gateway, 20+ channels, Zalo plugin `@openclaw/zalo`. Heavy 2026 security history (CVE-2026-25253, ClawHavoc malicious skills, exposed instances). Not a core. |
| `vuhai2002/zalo-agent` (TS/Node, SQLite FTS5, MIT, 6 stars) | Zalo-specific, KB + cron + MCP client (default-deny), good security design. Personal-account mode uses unofficial `zca-js` (ban risk). Bot API mode has only 7/15 tools, text only. Keyword-only search, single author. Usable as demo or channel layer, not as core. |
| `BuilderIO/agent-native` (TS/React/Nitro) | Adopted only the principle "agent works through the same action layer as the UI", not the stack. |

### Machine (this PC)

RTX 3060 12 GB, i5-12400F (6c/12t), 32 GB RAM, C: only 26 GB free, E: 1.1 TB free. User will run **Linux** and run the LLM on this PC. Linux mode (dual-boot/native vs WSL2) is NOT decided yet.

## Decisions (confirmed by user unless marked "proposed")

- Python **FastAPI** as BE and AI service. `cnbphongkham` = CRM + agent dashboard in one app. Zalo = CSKH channel to customers. (confirmed)
- Language decision (confirmed by user): **Python (latest stable, 3.14 / 3.12+) for BE and AI service; FE later = Next.js (TypeScript)**. Rust/Julia/Mojo/C++ rejected for BE/orchestration (no ecosystem benefit; time is spent in GPU inference, which is already C++ via llama.cpp). A TypeScript BE was considered and dropped (my earlier "shared types with the dashboard" argument was wrong: the current dashboard is vanilla JS).
- Because the FE will be Next.js: keep ALL business logic and permissions in the FastAPI `actions/` layer; Next.js is UI only (plus thin session-cookie/BFF handling if needed), never a second source of business rules. Generate TypeScript types/client from FastAPI's OpenAPI schema so FE and BE share contracts.
- Concurrency (confirmed): BE uses **1 CPU core** (1 API process + scheduler); remaining CPU/GPU is reserved for the AI side. Multi-core comes from separate processes, not threads; free-threaded Python only as an optional experiment for `ai-worker`.
- Inference engine: start with Ollama; move to `llama-server` (llama.cpp) if finer control is needed (parallel slots, JSON-schema/grammar-constrained output, KV-cache options, bge-m3 GGUF embeddings). `ai-worker` stays thin Python and talks to it over an OpenAI-compatible API.
- Note: the existing prototype dashboard stays vanilla JS until the Next.js FE exists; during the transition it should call the FastAPI API instead of localStorage.
- Zalo integration (confirmed by user): port the *channel layer* of `vuhai2002/zalo-agent` (MIT; keep copyright notice) to Python as `backend/app/adapters/zalo/` behind a `ChannelPort` (parse_inbound, send_text, verify_webhook; Bot API first, OA API + ZNS later). Port its middleware (allowlist, rate limiter / daily proactive cap, message batcher, per-conversation serialisation) and its tests (to pytest). Do NOT port its agent loop, memory, KB, MCP client or dashboard.
- Personal-account mode (`zca-js`, unofficial) is KEPT per user decision, as an optional adapter behind the same `ChannelPort`: feature-flagged and off by default, use a secondary Zalo account (never the clinic's main one), daily proactive cap, kill switch, encrypted credentials, risk documented (account suspension / ToS). Official Bot API / OA remain the default path.
- Execution mode (confirmed): write the plan first, then fan out to **subagents (Sonnet 5.5, high effort)** working in separate worktrees; the user wants to be told BEFORE any subagent is started. Plan = `pema-agent/docs/PLAN-AI01.md` (goal, scope, architecture, repo layout, shared contracts, work packages A–G, conventions). **All new code/docs/infra live under one new folder `pema-agent/`** so the old prototype, KMP app and finance server are untouched. Subagent definition lives in the project at `.claude/agents/pema-builder.md` (model sonnet, effort high); note it is only loaded when a session starts with cwd = cnbphongkham. User asked to run ALL packages (A → B/C/D/E in parallel → F → G) in one go after a single "go", not stage by stage. **Next.js FE is now in scope** (package E). zalo-agent clone for reading only is at the session scratchpad (`.../scratchpad/zalo-agent`), outside the repo; no license file needed because no code is copied.
- Scope for now (confirmed): **CSKH only, text only**. No image processing/analysis, no before/after collage. If a patient sends an image, flag it in the Inbox and hand off to staff; do not analyse or store beyond what the hand-off needs.
- **Separate the AI service from the BE** (LLM runs on this PC). Share one Postgres *server* but **not tables**: schemas `clinic.*` (BE-owned) and `ai.*` (AI-owned), separate DB roles; the AI role has no grant on `clinic.*`. (proposed; user said "tách riêng nhưng chung DB" and was told to share the server, not the tables)
- AI reaches patient data only through BE **actions** (HTTP/MCP, service token) that return minimal, PII-masked context. AI writes drafts via action `review_item.create`; doctor/CSKH approves in the dashboard; BE sends. PII is masked before any LLM call; embeddings are computed locally.
- BE layout: modular monolith (`domain/`, `actions/`, `api/`, `workers/`) plus an `ai/` module that only imports `actions/` (enforce with import-linter). The agent's tools are the same functions the REST routes call. Phase 1 needs almost no LLM (scheduler + CRM rules + dashboard).
- Frameworks: LangGraph for orchestration only, as a thin layer; LlamaIndex optional for ingestion; not CrewAI/AutoGen/Agno for the patient-facing side. Hybrid retrieval (pgvector + BM25). Tenant by `clinic_id` + Postgres RLS.
- LLM on this PC (proposed): start with Qwen3-8B (Q5/Q6) + `bge-m3` embeddings on CPU, 1-2 concurrent requests, context 4-8k. Upgrade to a 14B Q4 only after an eval set shows 8B is insufficient. A VLM (Qwen2.5-VL-7B) only in a later phase, not concurrent with 14B. Ollama first, vLLM later (needs WSL2 on Windows). Link PC and server via Tailscale/WireGuard; never expose Ollama/Postgres/Redis to the internet. Queue job timeout (~2 min) falls back to human CSKH.
- Dashboard has two layers: **Operations** (today's tasks from `crmTasks`, conversation Inbox, AI-draft review queue, Patient 360) and **Agent admin** (KB documents, ZNS templates, milestone rules, flow toggles, logs, eval). Admin only for owner/manager.
- Zalo: official **OA + ZNS** for the patient channel. Staff never answer from Zalo directly; messages land in Patient 360/Inbox and replies are sent by BE. A **zalo_uid <-> patient verification flow** (phone share or code from reception, match `phone_hash`) is required before revealing any personal data.
- Zalo vs Patient app (web + KMP): proposed split, not yet confirmed. Zalo = conversation and reminders; Patient app = history, prescriptions, consented photos, before/after.
- Keep existing rules: birthday = no auto-send; `marketingOptOut` blocks marketing; doctor approval for AI drafts; red-flag keywords (bleeding, fever, pus, shortness of breath, also typed without diacritics) escalate to a doctor WITHOUT calling the LLM.
- Legal: health data is sensitive personal data under Vietnam Decree 13/2023/NĐ-CP. The user was told to confirm with a lawyer (not verified by me).

## What Worked

- Reading `ARCH-PB01.md`, `AGENT.md` and `crm-automation.js` showed that the project already encodes the target architecture and the rule set. Reuse them.
- WebFetch of each GitHub README plus targeted WebSearch (Zalo plugin, OpenClaw security, Hermes multi-user) was enough to rank candidates.
- Hardware probe: `nvidia-smi` and `powershell.exe Get-CimInstance` from Git Bash.

## What Didn't Work / Pitfalls

- A large parallel batch of reads against `E:\Desktop\cnbphongkham` was rejected by the user (too broad). The user then asked to look only at the "web fastapi" part, which does not exist. Keep reads small and targeted.
- A recursive `grep -r` over the whole `cnbphongkham` tree timed out (>120 s, moved to background). The tree contains `flutter-template/` (legacy; do not read/build), `node_modules`, `build`. Use Grep/Glob scoped to `prototype/`, `docs/`, `pema-kmp/`.
- The user interrupted when I started scaffolding `agents/22-enterprise-rag-agent` ("chỉ lên ý tưởng trước"). Do not write code until the user asks.
- Python 3.14.4 on the Windows box has no langchain installed, and the repo-pinned versions likely do not support 3.14; no `OPENAI_API_KEY` set. Use Python 3.11/3.12 on Linux.
- A long Bash heredoc failed in this environment; use the Write tool for big files.

## Decisions confirmed 2026-10-01 (recorded in PLAN-AI01 §8)

- No Zalo OA/ZNS yet → AI01 does Bot API only; `oa_api.py` is a stub. Reminders go via Bot API to patients who already messaged the bot, otherwise CSKH sends manually from the dashboard.
- PC runs **native Ubuntu**, not WSL2 → package F writes Ubuntu-only install docs.
- Vitech/MISA: not touched in AI01.
- Keep **both** Zalo and the Patient app (web + KMP); Zalo = conversation + reminders, Patient app = history/prescriptions/photos.
- Clinical review: doctors are on the team and will review templates/KB/AI drafts. Legal compliance (Decree 13/2023) is the owner's responsibility; code keeps PII masking, consent, audit, RLS.
- Still undecided (not blocking): server location (clinic premises vs VN cloud), backup, UPS.

## Next Steps

1. Plan is written (`pema-agent/docs/PLAN-AI01.md`). Waiting for the user's single "go" before starting any subagent; the user wants to be told before any subagent starts.
2. On "go": run package A alone, then B1/B2/C1/C2/D/E in parallel, then F, then G, each as a `pema-builder` subagent in its own worktree, no pause between stages; deliver one final consolidated report.
3. Follow `cnbphongkham/AGENT.md` doc flow when scope changes: SCOPE-PB01 -> SPEC-PB01 -> MODULEMAP-PB01 -> ARCH-PB01 (and PB02 for finance), then README and SECTION_PROGRESS.
4. Delivery order: (1) BE FastAPI + Postgres + auth/RBAC + audit replacing `pema-demo-v2`; (2) CRM via API with ported rules; (3) Zalo OA inbox/outbox + identity verification; (4) AI: draft replies, RAG, triage with doctor approval; (5) photos/VLM, before/after, multi-clinic onboarding.
5. Optional demo for the owner with zalo-agent (Bot API, synthetic KB, web/image/video tools disabled, Ollama), fake data only. First verify: Bot API receives customer images, chat history is encrypted, how its MCP client behaves.
6. Optional, only on request: a trimmed 5-file `agents/22-...` in `500-AI-Agents-Projects` (SQLite, synthetic Vietnamese dermatology KB, no recording content or names). That repo needs DCO sign-off on commits.
7. Never commit real patient data, phone numbers, photos or tokens. Do not copy recording content (names/companies) into any repo.
