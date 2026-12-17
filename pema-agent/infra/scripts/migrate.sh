#!/usr/bin/env bash
# Run the CRM database migrations via `pema-crm migrate`: wait for Postgres, bootstrap runtime role `be_app`,
# apply embedded SQL migrations, and verify that `clinic.clinic` holds exactly ONE clinic row.
#
# The clinic row is created on an empty database from PEMA_CLINIC_NAME (default "Pema Clinic") and, when set,
# PEMA_CLINIC_ID. Rerunning never renames it or changes its id.
#
# Environment:
#   PEMA_MIGRATION_DATABASE_URL   owner/superuser URL, e.g. postgres://postgres:...@host:5432/pema
#   PEMA_BE_APP_PASSWORD          password of be_app
#   PEMA_CLINIC_NAME              optional clinic display name (first run only)
#   PEMA_CLINIC_ID                optional fixed installation UUID
#   PEMA_SKIP_ROLE_BOOTSTRAP      optional `true` to skip role bootstrap when a DBA manages roles
#   PEMA_MIGRATE_WAIT_SECONDS     optional wait timeout for Postgres (default 60)
set -euo pipefail

: "${PEMA_MIGRATION_DATABASE_URL:?set PEMA_MIGRATION_DATABASE_URL (owner/superuser URL)}"

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

if command -v pema-crm >/dev/null 2>&1; then
  exec pema-crm migrate
fi

exec cargo run --manifest-path "$REPO/backend/rust/Cargo.toml" -p crm-server --bin pema-crm -- migrate
