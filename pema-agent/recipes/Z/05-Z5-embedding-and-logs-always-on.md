# Z5 — Embedding and log files always on: remove PEMA_EMBEDDING_ENABLED and PEMA_LOG_FILE_ENABLED

## Goal
No switch decides whether the knowledge base computes vectors or whether logs are written to files: both always run.
When the embedding service is unreachable the system keeps working on keyword search and fills the vectors in later.

## Read first
1. `PLAN-AI01-Z.md` §1 (decision 5), §2 rows embedding and log files.
2. Embedding: `pema/knowledge/embedding_client.py` (`EmbeddingSettings.enabled`, default false since 2026-10-02 "TẠM TẮT
   LLM LOCAL"), `composition/runtime.py` (`OllamaEmbeddingClient(config) if config.enabled else None`),
   `knowledge/kb_search.py` (`nhung_cau_hoi` never raises: the keyword side answers when vectors fail),
   `knowledge/kb_ingest_worker.py` (`_nhung_cac_doan` stores chunks without vectors on failure),
   `knowledge/kb_chunk_store.py`; tests `tests/knowledge/test_embedding_client.py`; `kb-samples/README.md`.
3. Log files: `pema/config/env.py` (`log_file_enabled`, `log_dir` = `<data_dir>/logs`), `shared/logger.py` (daily
   rotation, `keep_days`), callers `bootstrap.py`, `composition/api_wiring.py`, `workers/{main,retention,kb_ingest_worker}.py`,
   `api/routers/admin_usage.py` (hint "Ghi log ra file đang tắt…").
4. Compose: `infra/docker-compose.yml` (lines with `PEMA_EMBEDDING_*`, `PEMA_LOG_FILE_ENABLED`, the commented `ollama` /
   `ollama-pull` services and `ollama-models` volume); `infra/.env.example`, `infra/.env.local-demo`, `infra/README.md`,
   `Makefile` (`up-ollama`), root `docker-compose.yml` comments; `pema-agent/docs/ARCH-AI01.md` (KB section).

## Ingredients
- Delete `EmbeddingSettings.enabled` and the `if config.enabled` branch: the embedder is always built from
  `PEMA_EMBEDDING_BASE_URL` / `MODEL`. Keep `allow_remote` (clinic text stays on the clinic network: a safety rule,
  not an on/off switch) and the unreachable-endpoint behaviour (search falls back to keywords, ingest stores the chunk
  without a vector, one warning log, never a crash).
- Backfill: chunks stored without a vector get embedded later by the KB ingest worker (periodic pass, batch limit,
  idempotent, skipped while the endpoint is down). Test with a fake embedder that fails, then recovers.
- Stack: an embedding endpoint that starts with `docker compose up --build`. Un-comment the `ollama` service WITHOUT a
  profile, CPU by default (the GPU `deploy` block stays commented with a note for the RTX machine), and a one-shot pull
  of the embedding model only (`bge-m3`; the chat-model pull and the `pema-chat` alias stay commented: the agent uses
  a third-party LLM API). `PEMA_EMBEDDING_BASE_URL` defaults to `http://ollama:11434/v1`. api and worker do not wait
  for ollama to be healthy (the fallback covers a slow first pull).
- Delete `log_file_enabled` and every `file_enabled=` argument: file logging is always on in `<data_dir>/logs`, daily
  rotation, `LOG_FILE_KEEP_DAYS` kept. Compose mounts a named volume for the logs of api and worker. The logs page
  hint about the flag goes away. Logs still never contain PII (existing rule).
- Remove both variables from env files, compose, READMEs, Makefile, ARCH-AI01 (one dated line: removed 2026-10-07).

## Steps
1. Remove the flags; rewrite tests that toggled them (list them).
2. Backfill pass + tests; logger always writes a file (test with a temporary data dir).
3. `docker compose -f pema-agent/infra/docker-compose.yml --env-file pema-agent/infra/.env.example config --quiet` and,
   from the repo root, `docker compose config --quiet` both valid.

## Acceptance
- `PEMA_EMBEDDING_ENABLED` and `PEMA_LOG_FILE_ENABLED` occur nowhere (except the plan and this recipe).
- pytest: search answers with keywords when the embedder fails; ingest keeps chunks without vectors; backfill fills
  them when the embedder recovers; a log file is created under the data dir. Full gate (see `00-README.md`).

## Out of scope
- Local chat LLM (Ollama chat model): still paused; the agent uses the third-party API set on the Providers page.

## Report
Use `_REPORT-TEMPLATE.md`; say how big the first `bge-m3` pull is and that search stayed up while ollama was down.
