#!/usr/bin/env bash
set -euo pipefail

usage="usage: alarm-dispatch-outbox-requeue.sh <delivery-id> <operator-id> <reason> force_duplicate_risk_ack=true"

id="${1:?$usage}"
operator_id="${2:?$usage}"
reason="${3:?$usage}"
ack="${4:?$usage}"

if [[ "$ack" != "force_duplicate_risk_ack=true" ]]; then
  echo "$usage" >&2
  exit 64
fi

sql="$(dirname "${BASH_SOURCE[0]}")/sql/alarm-dispatch/requeue.sql"
[[ -s "$sql" ]] || { echo "missing or empty SQL: $sql" >&2; exit 2; }
psql "${DATABASE_URL:?set DATABASE_URL}" -v ON_ERROR_STOP=1 \
  -v id="$id" \
  -v operator_id="$operator_id" \
  -v reason="$reason" <"$sql"
