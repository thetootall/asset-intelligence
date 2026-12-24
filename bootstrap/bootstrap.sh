#!/bin/sh
set -eu
export PGPASSWORD="$(cat /bootstrap-secrets/database-admin-password)"
export SAM_RUNTIME_PASSWORD="$(cat /bootstrap-secrets/database-runtime-password)"
psql -X --no-password -v ON_ERROR_STOP=1 -f /bootstrap/bootstrap.sql
# A rerun must prove the stored runtime credential still matches. Never silently rotate.
export PGUSER=software_asset_manager_app PGPASSWORD="$SAM_RUNTIME_PASSWORD"
psql -X --no-password -v ON_ERROR_STOP=1 -c 'SELECT has_schema_privilege(current_user, '\''collection'\'', '\''CREATE'\'');'
unset PGPASSWORD SAM_RUNTIME_PASSWORD

