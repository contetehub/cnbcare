#!/usr/bin/env bash
# Create or refresh the runtime role of the clinic API (`be_app`) and its password, idempotently, via `pema-crm`.
#
#   be_app        API process: DML on clinic.* (no row level security: the database holds ONE clinic, so
#                 the grants of the baseline are the whole access control).
#
# One database = one clinic. Roles are cluster-wide in Postgres: do not point two clinics' stacks at the same
# Postgres cluster (each clinic has its own Postgres, see infra/README.md "One system, one clinic").
#
# Inputs (environment, never arguments, so no password shows in `ps`):
#   PEMA_MIGRATION_DATABASE_URL   owner/superuser URL, e.g. postgres://postgres:...@host:5432/pema
#   PEMA_BE_APP_PASSWORD          password of be_app (empty/unset: the role stays NOLOGIN)
#
# Safe to rerun: also the way to ROTATE a password (change the variable, run it, restart the api service).
set -euo pipefail

: "${PEMA_MIGRATION_DATABASE_URL:?set PEMA_MIGRATION_DATABASE_URL (owner/superuser URL)}"
export PEMA_BE_APP_PASSWORD="${PEMA_BE_APP_PASSWORD:-}"

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

if command -v pema-crm >/dev/null 2>&1; then
  exec pema-crm bootstrap-roles
fi

exec cargo run --manifest-path "$REPO/backend/rust/Cargo.toml" -p crm-server --bin pema-crm -- bootstrap-roles
