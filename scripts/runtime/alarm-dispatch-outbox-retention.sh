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

retention_days="${retention_days#"${retention_days%%[!0]*}"}"
limit="${limit#"${limit%%[!0]*}"}"
if [[ -z "$retention_days" || -z "$limit" || ${#retention_days} -gt 10 || ${#limit} -gt 5 ]] ||
   (( retention_days > 2147483647 || limit > 10000 )); then
  echo "retention-days must be in 1..2147483647; limit must be in 1..10000" >&2
  exit 2
fi

if [[ -z "${DATABASE_URL:-}" ]]; then
  echo "DATABASE_URL is required" >&2
  exit 2
fi

queries="$(dirname "${BASH_SOURCE[0]}")/../../crates/alarm-core/src/ledger/queries"
deliveries="$queries/alarm_dispatch_retention_delete_${status}.sql"
events="$queries/delete_orphan_events.sql"
for sql in "$deliveries" "$events"; do
  [[ -s "$sql" ]] || { echo "missing or empty SQL: $sql" >&2; exit 2; }
done

execute_worker_query() {
  printf 'PREPARE %s(int, bigint) AS\n' "$1"
  cat -- "$2"
  printf ';\nEXECUTE %s(%s, %s);\n' "$1" "$retention_days" "$limit"
}

{
  execute_worker_query delete_deliveries "$deliveries"
  execute_worker_query delete_events "$events"
} | psql "$DATABASE_URL" -X -v ON_ERROR_STOP=1
