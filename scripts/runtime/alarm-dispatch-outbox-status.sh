#!/usr/bin/env bash
set -euo pipefail

sql="$(dirname "${BASH_SOURCE[0]}")/sql/alarm-dispatch/status.sql"
[[ -s "$sql" ]] || { echo "missing or empty SQL: $sql" >&2; exit 2; }
psql "${DATABASE_URL:?set DATABASE_URL}" -v ON_ERROR_STOP=1 <"$sql"
