# Pema CSKH agent: common commands. Run from pema-agent/. Needs uv, pnpm, and docker for db targets.
# Windows without make: run the commands in each recipe by hand (they are plain uv/pnpm/docker calls).

BACKEND := backend
FRONTEND := frontend
COMPOSE := docker compose -f infra/docker-compose.yml --env-file infra/.env
OPENAPI := $(BACKEND)/apps/api/openapi.json
# Load infra/.env (if present) into the environment of one recipe line.
LOAD_ENV := set -a; if [ -f ../infra/.env ]; then . ../infra/.env; fi; set +a;

.PHONY: help setup lint format typecheck test test-db openapi types db-upgrade db-downgrade up down clean

help:
	@echo "setup       install Python (uv) and frontend (pnpm) dependencies"
	@echo "lint        ruff + pyright (strict) + import-linter"
	@echo "format      ruff format"
	@echo "test        pytest (DB tests skip unless PEMA_TEST_DATABASE_URL is set)"
	@echo "test-db     pytest tests/ against PEMA_TEST_DATABASE_URL (throwaway Postgres)"
	@echo "openapi     regenerate $(OPENAPI)"
	@echo "types       regenerate frontend TypeScript types from the OpenAPI file"
	@echo "db-upgrade  alembic upgrade head for clinic.* and ai.* (reads infra/.env)"
	@echo "up / down   start / stop the dev stack (postgres, redis) via infra/docker-compose.yml"

setup:
	cd $(BACKEND) && uv sync --all-packages
	cd $(FRONTEND) && pnpm install

lint:
	cd $(BACKEND) && uv run ruff check .
	cd $(BACKEND) && uv run ruff format --check .
	cd $(BACKEND) && uv run pyright
	cd $(BACKEND) && uv run lint-imports

format:
	cd $(BACKEND) && uv run ruff check --fix .
	cd $(BACKEND) && uv run ruff format .

typecheck:
	cd $(BACKEND) && uv run pyright
	cd $(FRONTEND) && pnpm run check:types

test:
	cd $(BACKEND) && uv run pytest

test-db:
	@test -n "$$PEMA_TEST_DATABASE_URL" || (echo "set PEMA_TEST_DATABASE_URL to a throwaway Postgres (see backend/tests/test_database.py)"; exit 1)
	cd $(BACKEND) && uv run pytest tests -v

openapi:
	cd $(BACKEND) && uv run python -m app.cli.export_openapi

types: openapi
	cd $(FRONTEND) && pnpm run gen:types && pnpm run check:types

db-upgrade:
	cd $(BACKEND) && $(LOAD_ENV) uv run alembic -c apps/api/alembic.ini upgrade head
	cd $(BACKEND) && $(LOAD_ENV) uv run alembic -c apps/ai_worker/alembic.ini upgrade head

db-downgrade:
	cd $(BACKEND) && $(LOAD_ENV) uv run alembic -c apps/ai_worker/alembic.ini downgrade base
	cd $(BACKEND) && $(LOAD_ENV) uv run alembic -c apps/api/alembic.ini downgrade base

up:
	$(COMPOSE) up -d

down:
	$(COMPOSE) down

clean:
	rm -rf $(BACKEND)/.venv $(FRONTEND)/node_modules
