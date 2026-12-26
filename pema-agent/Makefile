# Pema Clinic CRM + Zalo Agent: common commands. Run from pema-agent/. Needs cargo, bun, and docker for the stack targets.
# Windows without make: run the commands of each recipe by hand (they are plain cargo/bun/docker calls).
# One checkout + one infra/.env = ONE clinic (single tenant): no target takes a clinic slug or id. A second clinic is
# a second stack with its own infra/.env (infra/README.md "One system, one clinic").

BACKEND := backend/rust
AGENT_BACKEND := backend/agent-rust
ZALO_RUST := connectors/zalo/rust
HUB_RUST := connectors/hub/rust
FRONTEND := frontend
OPENAPI := backend/openapi.json
COMPOSE := docker compose -f infra/docker-compose.yml --env-file infra/.env
# Behind the Caddy reverse proxy: the override stops api and frontend from publishing ports (infra/README.md).
COMPOSE_PROXY := docker compose -f infra/docker-compose.yml -f infra/docker-compose.proxy.yml --env-file infra/.env
# Load infra/.env (if present) into the environment of one recipe line.
LOAD_ENV_ROOT := set -a; if [ -f infra/.env ]; then . infra/.env; fi; set +a;
LOAD_ENV := set -a; if [ -f ../../infra/.env ]; then . ../../infra/.env; fi; set +a;

.PHONY: help setup lint format typecheck types db-upgrade clean \
        infra-secrets infra-config up up-app up-proxy down down-proxy logs ps db-migrate agent-migrate hub-migrate db-bootstrap \
        retention-dry-run backup restore-verify

help:
	@echo "setup          fetch Rust workspaces (CRM, agent, zalo, hub) and install frontend (bun) dependencies"
	@echo "lint           cargo fmt --check + cargo clippy (CRM, agent, zalo, hub) + frontend format/lint check"
	@echo "format         cargo fmt (CRM, agent, zalo, hub) + frontend prettier"
	@echo "typecheck      cargo check (CRM, agent, zalo, hub) and tsc (frontend)"
	@echo "types          regenerate frontend TypeScript types from $(OPENAPI) and typecheck"
	@echo "db-upgrade     run pema-crm migrate on the host (reads infra/.env)"
	@echo "infra-secrets  create infra/.env with random secrets (refuses to overwrite)"
	@echo "infra-config   docker compose config (default+app, and proxy with the override; uses infra/.env or a throwaway one)"
	@echo "up / down      start / stop unified stack (postgres, redis, migrate, agent-migrate, hub-migrate, egress, api, agent, zalo, hub-connectors)"
	@echo "up-app         up + frontend (single dashboard on :3020)"
	@echo "up-proxy       stack behind Caddy (profile proxy + docker-compose.proxy.yml); down-proxy stops it"
	@echo "retention-dry-run  pema-crm retention --dry-run in the api container (counts, deletes nothing)"
	@echo "db-migrate     CRM roles + SQL migrations inside the compose network (one-shot migrate service)"
	@echo "agent-migrate  Agent SQL migrations inside the compose network (one-shot agent-migrate service)"
	@echo "hub-migrate    Hub connector DB (pema_hub_conn) role + SQL migrations inside the compose network (one-shot hub-migrate service)"
	@echo "db-bootstrap   only the role/password bootstrap via pema-crm bootstrap-roles (rotates passwords)"
	@echo "backup / restore-verify   infra/scripts/backup-postgres.sh, restore into a scratch DB (FILE=...)"

setup:
	cd $(BACKEND) && cargo fetch
	cd $(AGENT_BACKEND) && cargo fetch
	cd $(ZALO_RUST) && cargo fetch
	cd $(HUB_RUST) && cargo fetch
	cd $(FRONTEND) && bun install

lint:
	cd $(BACKEND) && cargo fmt --all -- --check
	cd $(BACKEND) && cargo clippy --workspace -- -D warnings
	cd $(AGENT_BACKEND) && cargo fmt --all -- --check
	cd $(AGENT_BACKEND) && cargo clippy --workspace -- -D warnings
	cd $(ZALO_RUST) && cargo fmt --all -- --check
	cd $(ZALO_RUST) && cargo clippy --workspace -- -D warnings
	cd $(HUB_RUST) && cargo fmt --all -- --check
	cd $(HUB_RUST) && cargo clippy --workspace -- -D warnings
	cd $(FRONTEND) && bun run format:check
	cd $(FRONTEND) && bun run lint

format:
	cd $(BACKEND) && cargo fmt --all
	cd $(AGENT_BACKEND) && cargo fmt --all
	cd $(ZALO_RUST) && cargo fmt --all
	cd $(HUB_RUST) && cargo fmt --all
	cd $(FRONTEND) && bun run format

typecheck:
	cd $(BACKEND) && cargo check --workspace
	cd $(AGENT_BACKEND) && cargo check --workspace
	cd $(ZALO_RUST) && cargo check --workspace
	cd $(HUB_RUST) && cargo check --workspace
	cd $(FRONTEND) && bun run check:types

types:
	cd $(FRONTEND) && bun run gen:types && bun run check:types

db-upgrade:
	cd $(BACKEND) && $(LOAD_ENV) cargo run -p crm-server --bin pema-crm -- migrate

infra-secrets:
	infra/scripts/gen-secrets.sh

# .env.example leaves the secrets as placeholders, so without an infra/.env the check runs against a throwaway env
# file with random values.
infra-config:
	@f=infra/.env; \
	if [ ! -f "$$f" ]; then d=$$(mktemp -d); f="$$d/env"; infra/scripts/gen-secrets.sh "$$f" >/dev/null; fi; \
	docker compose -f infra/docker-compose.yml --env-file "$$f" --profile app config --quiet && \
	docker compose -f infra/docker-compose.yml -f infra/docker-compose.proxy.yml --env-file "$$f" --profile proxy config --quiet && \
	echo "compose file valid (default+app, and proxy with the override)"

up:
	$(COMPOSE) up -d --build

up-app:
	$(COMPOSE) --profile app up -d --build

# TẠM TẮT LLM LOCAL (2026-10-02): re-enable together with the `ollama` services in infra/docker-compose.yml
# (and add up-ollama back to .PHONY).
# up-ollama:
# 	$(COMPOSE) --profile ollama up -d

# The stack behind Caddy (infra/README.md "Reverse proxy"). Needs infra/.env with PEMA_PROXY_TLS and PEMA_PUBLIC_DOMAIN.
up-proxy:
	$(COMPOSE_PROXY) --profile proxy up -d --build

down:
	$(COMPOSE) down

down-proxy:
	$(COMPOSE_PROXY) --profile proxy down

logs:
	$(COMPOSE) logs -f --tail=100

ps:
	$(COMPOSE) ps

db-migrate:
	$(COMPOSE) run --rm migrate

agent-migrate:
	$(COMPOSE) run --rm agent-migrate

hub-migrate:
	$(COMPOSE) run --rm hub-migrate

# Counts what the retention job WOULD delete, deletes nothing.
retention-dry-run:
	$(COMPOSE) exec api pema-crm retention --dry-run

db-bootstrap:
	$(LOAD_ENV_ROOT) infra/scripts/bootstrap-roles.sh

backup:
	$(LOAD_ENV_ROOT) infra/scripts/backup-postgres.sh

restore-verify:
	@test -n "$(FILE)" || (echo "usage: make restore-verify FILE=/var/backups/pema/pema-YYYYmmdd-HHMMSS.tar.age"; exit 1)
	infra/scripts/restore-postgres.sh --verify "$(FILE)"

clean:
	cd $(BACKEND) && cargo clean
	cd $(AGENT_BACKEND) && cargo clean
	cd $(ZALO_RUST) && cargo clean
	cd $(HUB_RUST) && cargo clean
	rm -rf $(FRONTEND)/node_modules
