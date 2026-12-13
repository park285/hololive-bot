#!/usr/bin/env bash
set -euo pipefail

usage="usage: alarm-dispatch-outbox-retention.sh <status> <retention-days> <limit>"

status="${1:-}"
retention_days="${2:-}"
limit="${3:-}"

if [[ -z "$status" || -z "$retention_days" || -z "$limit" ]]; then
  echo "$usage" >&2
  exit 2
fi

case "$status" in
  sent|dlq|quarantined|cancelled)
    ;;
  *)
    echo "status must be one of: sent, dlq, quarantined, cancelled" >&2
    exit 2
    ;;
esac

case "$retention_days" in
  ''|*[!0-9]*)
    echo "retention-days must be a positive integer" >&2
    exit 2
    ;;
esac

case "$limit" in
  ''|*[!0-9]*)
    echo "limit must be a positive integer" >&2
    exit 2
    ;;
esac

if [[ "$retention_days" -le 0 || "$limit" -le 0 || "$limit" -gt 10000 ]]; then
  echo "retention-days and limit must be positive; limit must be <= 10000" >&2
  exit 2
fi

if [[ -z "${DATABASE_URL:-}" ]]; then
  echo "DATABASE_URL is required" >&2
  exit 2
fi

sql="$(dirname "${BASH_SOURCE[0]}")/sql/alarm-dispatch/retention.sql"
[[ -s "$sql" ]] || { echo "missing or empty SQL: $sql" >&2; exit 2; }
psql "$DATABASE_URL" \
  -v ON_ERROR_STOP=1 \
  -v status="$status" \
  -v timestamp_column="${status}_at" \
  -v retention_days="$retention_days" \
  -v limit="$limit" <"$sql"
