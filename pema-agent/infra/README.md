# infra

Everything needed to run Pema CRM (pure Rust `pema-crm` + Bun TanStack Start): compose stack, Dockerfiles,
environment templates, database bootstrap and migration wrappers, backup/restore, and the Ubuntu-native guide.

**One system = one clinic** (section below). Compose project name: `pema-crm` (separated from the standalone
agent stack `contete-agent`, which uses subnet `172.29.80.0/24`).

```
infra/
  docker-compose.yml        postgres+pgvector, redis, migrate, api  | profiles: frontend, app, proxy (ollama paused)
  docker-compose.local.yml  override used by the repo-root docker-compose.yml (adds `seed`, un-profiles frontend)
  docker-compose.dev.yml    dev override (debug logging, non-secure cookie for local HTTP)
  docker-compose.proxy.yml  override for "behind the proxy": api and frontend stop publishing ports (see Reverse proxy)
  caddy/                    Caddyfile (one host) + modes/{auto,internal,off}.caddy (TLS mode, chosen by PEMA_PROXY_TLS)
  .env.example              every variable, placeholders only (copy to .env, never commit it)
  .env.local-demo           local demo defaults (127.0.0.1 only, ports 3020/18020/15432/16379)
  docker/                   api.Dockerfile (Rust `pema-crm` for api + migrate + seed + retention),
                            frontend.Dockerfile (Bun `oven/bun:1-alpine` for TanStack Start)
                            (+ <name>.Dockerfile.dockerignore, BuildKit picks them up)
  scripts/                  gen-secrets.sh  bootstrap-roles.sh  migrate.sh  backup-postgres.sh
                            restore-postgres.sh  pull-models.sh
  ubuntu/HUONG-DAN-UBUNTU.md  the operator guide (Vietnamese)
  ubuntu/systemd/           Ollama drop-in, llama-server units (roadmap), backup timer, docker-after-tailscale
```

## One system, one clinic

An installation serves exactly ONE clinic, with its own server, Postgres, Redis, and encryption keys.
Patient data of two organisations never shares a database, a Redis, a key or a process, so there is nothing
for a bug to leak across. Nothing in this stack selects a clinic: no clinic slug at login, no `--clinic` option,
no row level security.

* `PEMA_CLINIC_NAME` (default `Pema Clinic`) and the optional `PEMA_CLINIC_ID` (UUID) in `infra/.env` are read by
  `pema-crm migrate`, which creates the one row of `clinic.clinic` on an empty database. Afterwards the installed
  clinic is never renamed and never gets another id; the variables only matter on the first run (and
  `PEMA_CLINIC_ID`, when set, must match the database or `pema-crm migrate` stops).
* The database enforces it: `clinic.clinic` cannot hold a second row and the row cannot be deleted.
  `pema-crm migrate` verifies that `clinic.clinic` holds exactly one row after applying SQL migrations.
* Compose passes the two variables to `migrate` and `api` (anchor `x-backend-env`).

**A second clinic is a second, completely separate stack.** Never a second row in the same database. Preferably on
another machine; on the same Docker host only with everything below different:

| What | Why it must differ |
|---|---|
| a new copy of `infra/.env` (`make infra-secrets` writes fresh random values) | no secret is shared |
| `PEMA_JWT_SECRET`, the DB and Redis passwords | tokens and credentials of clinic A must not open with clinic B's key |
| `COMPOSE_PROJECT_NAME=pema-clinic-b` in that `.env` (or `docker compose -p`) | own containers, networks and volumes (`pg-data`, `redis-data`, `pema-data`, `caddy-data`) |
| its own Postgres and Redis (the same project name gives them) | Postgres role `be_app` is cluster-wide: never point two stacks at one cluster |
| host ports `PEMA_PG_PORT`, `PEMA_REDIS_PORT`, `PEMA_API_PORT`, `PEMA_FRONTEND_PORT`, `PEMA_PROXY_*_PORT` (or other bind IPs) | two stacks cannot publish the same port on one host |
| `PEMA_PROXY_SUBNET`, `PEMA_PROXY_IP_RANGE`, `PEMA_PROXY_IP` | the `edge` network has a fixed subnet |
| its own domain (`PEMA_PUBLIC_DOMAIN`) and certificate | one clinic, one address |
| its own `PEMA_CLINIC_NAME` (and `PEMA_CLINIC_ID` if you fix it) | |
| its own `PEMA_BACKUP_DIR` and age key | a dump is the whole clinic |

## Quick start (from `pema-agent/`)

```
make infra-secrets      # infra/.env with random hex secrets; refuses to overwrite an existing file
make up                 # postgres, redis, migrate (one-shot), api   -> http://127.0.0.1:18020/healthz
make up-app             # up + frontend (TanStack Start + Bun)       -> http://127.0.0.1:3020
make ps
make db-migrate         # re-run `pema-crm migrate` inside the compose network
make infra-config       # validate the compose file (default+app, and proxy with the override)
make down
make up-proxy           # the stack behind Caddy (profile proxy + docker-compose.proxy.yml); make down-proxy stops it
make retention-dry-run  # run `pema-crm retention --dry-run` in the api container (counts, deletes nothing)
```

Without `make` (Windows): the recipes are plain `docker compose -f infra/docker-compose.yml --env-file infra/.env ...`.

## Services and profiles

| Service | Profile | Notes | Depends on |
|---|---|---|---|
| `postgres` | default | `pgvector/pgvector:pg17`, scram, data checksums, port bound to `PEMA_PG_BIND` (default 127.0.0.1) | |
| `redis` | default | password (`PEMA_REDIS_PASSWORD`), AOF, `noeviction` | |
| `migrate` | default | one-shot: `pema-crm migrate` (bootstraps `be_app`, applies embedded SQL migrations, creates/verifies the single clinic row); safe to rerun | postgres |
| `api` | default | Rust `pema-crm serve --host 0.0.0.0 --port 8000`, healthcheck `pema-crm healthcheck --url http://127.0.0.1:8000/healthz`, port `${PEMA_API_BIND:-127.0.0.1}:${PEMA_API_PORT:-18020}:8000` | migrate, redis |
| `frontend` | `frontend`, `app`, `proxy` | TanStack Start server run by Bun (Nitro `.output`); server routes forward `/api/v1` and `/healthz` to `PEMA_API_INTERNAL_URL` (read at runtime, no rebuild to change it), healthcheck `/login`, port `${PEMA_FRONTEND_BIND:-127.0.0.1}:${PEMA_FRONTEND_PORT:-3020}:3000` | api |
| `caddy` | `proxy` | Reverse proxy, the only service that publishes 80/443, attached only to the `edge` network (`172.29.81.0/24`, IP `172.29.81.2`); see "Reverse proxy" | api, frontend |
| `seed` | local demo (`docker-compose.local.yml`) | one-shot: `pema-crm seed-demo`, creates fictional demo clinic accounts & data on an empty database | migrate |
| `ollama`, `ollama-pull` | `ollama` | **TẠM TẮT LLM LOCAL (2026-10-02)**: commented out in `docker-compose.yml` | |

One image serves `api`, `migrate`, `seed`, and retention CLI (`pema-crm-api:${PEMA_IMAGE_TAG}`): 100% Rust multi-stage
build (`rust:1-bookworm` -> `debian:bookworm-slim`), stripped `/usr/local/bin/pema-crm` binary, non-root user
`pema` (uid/gid `10001`), zero Python, zero compiler in runtime.

`frontend` (`pema-crm-frontend:${PEMA_IMAGE_TAG}`): 100% Bun multi-stage build (`oven/bun:1-alpine`), runs
`bun .output/server/index.mjs` as non-root user `pema` (uid/gid `10001`).

## Reverse proxy (profile `proxy`)

Two ways to run, and they do not mix:

* **Development / local demo, no proxy** (`make up-app`, or root `docker compose up --build`): api, frontend,
  postgres and redis publish on loopback (`PEMA_*_BIND`), the browser opens `http://127.0.0.1:3020`. No TLS.
  Set `PEMA_SESSION_COOKIE_SECURE=false` for plain HTTP over localhost/Tailscale (already set in `.env.local-demo`).
* **Behind Caddy** (a clinic server, or any machine other people reach): Caddy publishes 80 and 443 and nothing else does.

```
docker compose -f infra/docker-compose.yml -f infra/docker-compose.proxy.yml --env-file infra/.env --profile proxy up -d --build
```

`docker-compose.proxy.yml` empties the `ports` of `api` and `frontend` (`!reset`, Compose 2.24+) and leaves them
`expose`d on the compose networks. Postgres and Redis keep their loopback ports for host tools; block them in the host
firewall if the machine has a public address.

**TLS mode** (`PEMA_PROXY_TLS` in `.env`, with the address in `PEMA_PUBLIC_DOMAIN`):

| Mode | When | `PEMA_PUBLIC_DOMAIN` | Notes |
|---|---|---|---|
| `auto` (default) | a real domain points at this machine | `clinic.example.com` | Let's Encrypt, renewed by Caddy; needs 80 and 443 reachable from the internet and `PEMA_PROXY_BIND=0.0.0.0` (or the public IP); HSTS (1 year, no subdomains) is sent |
| `internal` | no domain yet | `localhost`, `pema.lan`, a MagicDNS name | Caddy's own CA signs the certificate; browsers warn until the CA root is installed (below); no HSTS |
| `off` | plain HTTP **only** over Tailscale/WireGuard | `http://100.x.y.z` | also `PEMA_PROXY_BIND=<tailscale ip>` and `PEMA_SESSION_COOKIE_SECURE=false` (a Secure cookie is not sent over http, so login would loop); never on the public internet |

Routing: `/api/v1/*` and `/healthz` go to `api:8000`, everything else to `frontend:3000`. The agent gateway
(`/api/v1/agent-gateway/*`) is answered 404 from outside. `/docs`, `/openapi.json` and every other path never
reach the API. Postgres and Redis cannot be routed: Caddy is attached only to the `edge` network (fixed subnet
`PEMA_PROXY_SUBNET`, default `172.29.81.0/24`; `PEMA_PROXY_IP_RANGE`, default `172.29.81.128/25`; Caddy is
`PEMA_PROXY_IP`, default `172.29.81.2`), where only `api` and `frontend` live. Change the subnet, range and IP
together if the subnet collides with one of yours (a running stack needs `down` first, networks cannot change
subnet in place).

**Client address and cookie.** Caddy overwrites `X-Forwarded-For` with the address it sees (it trusts no one in front of
it). `pema-crm` believes `X-Forwarded-For` only when the TCP peer is in `PEMA_TRUSTED_PROXIES` (default: Caddy's fixed
address `172.29.81.2`), takes the first entry from the right that is not itself a trusted proxy, and uses the socket
address for everyone else; `PEMA_DASHBOARD_BEHIND_PROXY=true` is the switch and an empty list trusts nobody.
The session cookie is `HttpOnly`, `SameSite=Lax` and `Secure` (`PEMA_SESSION_COOKIE_SECURE=true`).

**Mode `internal`: install the CA.** `docker compose exec caddy cat /data/caddy/pki/authorities/local/root.crt > pema-root.crt`,
then import it as a trusted root on each device (the file is the public certificate, not a secret; the private key
stays in the `caddy-data` volume). Volumes `caddy-data` and `caddy-config` persist across restarts.

**Changing the API address of the dashboard** (runtime variable): set `PEMA_API_INTERNAL_URL` in `.env`, then
`docker compose ... up -d frontend`. No rebuild.

## Database roles and migrations

* Database `pema` (schemas `ctx`, `clinic`; runtime role `be_app`). Only `be_app` has `CONNECT` on `pema`;
  `PUBLIC` has `CONNECT` revoked.
* Schemas, tables and grants are managed by `pema-crm migrate` (embedded SQL migrations; version tracking in
  `public.alembic_version`, compatible with legacy `public.alembic_version_pema`). There is **no row level
  security**: the database holds one clinic, so the isolation surface is the infrastructure (this stack, its own
  database and Redis) plus the role grants.
* `scripts/bootstrap-roles.sh` wraps `pema-crm bootstrap-roles`: creates `be_app` (`NOLOGIN`, no superuser, no
  `BYPASSRLS`), sets its password from `PEMA_BE_APP_PASSWORD` (empty leaves `NOLOGIN`), and revokes `CONNECT` on
  `pema` from `PUBLIC`. Rerun it (`make db-bootstrap`) to rotate the password.
* `scripts/migrate.sh` wraps `pema-crm migrate`: waits for Postgres, bootstraps `be_app` (unless
  `PEMA_SKIP_ROLE_BOOTSTRAP=true`), applies SQL migrations, and verifies `clinic.clinic` holds exactly one row.
* All database URLs use the standard `postgres://` scheme (`PEMA_MIGRATION_DATABASE_URL`, `PEMA_DATABASE_URL`).

## Network and secrets

* Every published port binds to `127.0.0.1` by default (`PEMA_PG_BIND`, `PEMA_REDIS_BIND`, `PEMA_API_BIND`,
  `PEMA_FRONTEND_BIND`, `PEMA_PROXY_BIND`). Never bind internal DB/Redis/API ports to `0.0.0.0`. To reach a
  service from another machine over Tailscale, bind specifically to the machine's Tailscale IP (`100.x.y.z`).
  Docker publishes ports around ufw, so the bind address, not the firewall, is the control that counts.
* `.env` is git-ignored; `gen-secrets.sh` creates it with mode 600: keep an offline copy.
* Inside the compose network the services get their URLs composed from the passwords (host names `postgres`,
  `redis`); the `localhost` URLs in `.env` are for tools run on the host.

## External Agent ↔ CRM integration

The general agent runs as its own separate stack (`contete-agent` on `172.29.80.0/24`). Integration with this
CRM API is optional and off by default:

1. Set `PEMA_AGENT_GATEWAY_PUBLIC_KEYS` to the Ed25519 public key(s) of the agent's `crm-signer` and restart
   `api`. When empty, `/api/v1/agent-gateway/*` answers 404.
2. Set `PEMA_AGENT_EVENTS_URL` (e.g., `http://agent:8088/v1/hooks/crm/events`) and restart `api` to publish
   signed visit-change events to the agent. When empty, no event is written and no sender runs.

## Backups

`scripts/backup-postgres.sh` (verified dump + globals + the clinic photos of `/var/lib/pema/clinic-media` from
the `api` container, encrypted with age or gpg, retention, off-site hook) and
`scripts/restore-postgres.sh --verify|--restore` (never overwrites the live database or photos; checks
`public.alembic_version` with fallback to `public.alembic_version_pema` and verifies `clinic.clinic` holds
exactly one row). Plaintext is refused unless `PEMA_BACKUP_ALLOW_PLAINTEXT=true`. Nightly timer:
`ubuntu/systemd/pema-backup.{service,timer}`. Details in the Ubuntu guide.
