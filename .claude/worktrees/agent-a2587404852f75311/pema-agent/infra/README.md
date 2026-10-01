# infra

Stage A ships only `docker-compose.yml` (Postgres 17 + pgvector, Redis) and `.env.example`, enough
to run and test the DDL. Package F extends them: api, scheduler, ai-worker and ollama services, role
and schema bootstrap script, and the Ubuntu-native guide (NVIDIA driver, Ollama/llama-server,
Docker, Tailscale).

```
cp .env.example .env     # edit placeholders; never commit .env
docker compose --env-file .env up -d
```

Migrations run as the owner role; the roles `be_app` and `ai_service` are created by the first
alembic migration of either service (NOLOGIN unless `PEMA_BE_APP_PASSWORD` /
`PEMA_AI_SERVICE_PASSWORD` are set).
