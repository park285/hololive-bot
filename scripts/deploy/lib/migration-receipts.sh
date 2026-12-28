#!/usr/bin/env bash

migration_receipts() (
  set -euo pipefail
  cd -- "$1/hololive/hololive-api/scripts/migrations"
  local ordinal name extra expected n=0
  while read -r ordinal name extra || [[ -n "$ordinal" ]]; do
    [[ -z "$ordinal" || "$ordinal" == '#'* ]] && continue
    n=$((n+1))
    printf -v expected '%03d' "$n"
    [[ "$ordinal" =~ ^[0-9]+$ && -z "$extra" ]] || return 1
    if (( n == 1 )); then
      [[ "$name" == 001_schema_epoch5_baseline.sql ]] || return 1
    else
      [[ "$name" =~ ^${expected}_epoch5_[a-z0-9_]+\.sql$ ]] || return 1
    fi
    sha256sum -- "$name" || return 1
  done < manifest.txt
  (( n > 0 ))
)

migration_contract_verdict() {
  local checks
  checks="$(<"$1/hololive/hololive-api/scripts/migrations/contracts/$2")" || return 1
  [[ -n "$checks" ]] || return 1
  printf 'SELECT coalesce(bool_and(ok IS TRUE), false) FROM (%s) AS checks(name, ok)' "${checks%;}"
}

migration_target_contract() {
  migration_contract_verdict "$1" "${2##*  }"
}

migration_collector_proof() {
  local root="$1" position="$2" receipts head name contract query conditions='' comma=''
  case "$position" in
    applied) conditions='epoch IN (3,4,5)' ;;
    target) conditions='epoch IN (3,4,5) AND pending = 0' ;;
    *) return 1 ;;
  esac
  receipts="$(migration_receipts "$root")" || return 1
  head="$(<"$root/hololive/hololive-api/src/migration_runner/queries/lineage_head.sql")" || return 1
  printf '%s\n' 'BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;' 'SET LOCAL search_path = pg_catalog,public,pg_temp;' 'SET LOCAL standard_conforming_strings = on;'
  printf 'PREPARE collector_head(text) AS SELECT CASE WHEN %s THEN (ARRAY[' "$conditions"
  while read -r _ name; do
    contract="$(migration_contract_verdict "$root" "$name")" || return 1
    query="SELECT current_setting('transaction_read_only'), ($contract)"
    printf "%s'%s'" "$comma" "${query//\'/\'\'}"
    comma=,
  done <<<"$receipts"
  printf "]) [applied+1] ELSE 'SELECT current_setting(''transaction_read_only''), false' END FROM (%s) AS h;\n" "${head%;}"
  printf "EXECUTE collector_head('%s')\n" "$receipts"
  printf '%s\n' '\gexec' 'COMMIT;'
}
