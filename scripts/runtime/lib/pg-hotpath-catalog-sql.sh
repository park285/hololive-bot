#!/usr/bin/env bash

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  echo "pg-hotpath-catalog-sql.sh must be sourced by pg-hotpath-explain-snapshot.sh" >&2
  exit 2
fi

claim_plan() {
  local query="$1" bindings="$2"
  printf "BEGIN;\nSET LOCAL statement_timeout = '5s';\nPREPARE hotpath_claim AS\n%s;\n" "${query%;}"
  printf 'EXPLAIN :claim_explain_options EXECUTE hotpath_claim(%s);\nROLLBACK;\n' "$bindings"
}

load_hotpath_sql() {
  local -n results="$2"
  local sql_dir="$1/sql/pg-hotpath" crates="$1/../../hololive"
  local name path sql marker fragment
  shift 2
  local -A inputs=(
    [claim_due]="$crates/hololive-alarm-core/src/ledger/queries/claim_due.sql"
    [ready_predicate]="$crates/hololive-alarm-core/src/ledger/queries/delivery_ready_predicate.sql"
    [fanout_claim]="$crates/hololive-alarm-youtube/src/youtube/queries/fanout_claim.sql"
    [hot_tables]="$sql_dir/hot-tables.sql"
    [claim_fingerprint]="$sql_dir/claim-fingerprint.sql"
  )
  for name in "$@"; do
    [[ "$name" == *-claim-explain ]] || inputs[$name]="$sql_dir/$name.sql"
  done
  for name in "${!inputs[@]}"; do
    path="${inputs[$name]}"
    if [[ ! -f "$path" || ! -r "$path" || ! -s "$path" ]]; then
      echo "required pg hotpath input missing, empty or unreadable: $path" >&2
      return 2
    fi
    inputs[$name]="$(<"$path")"
  done

  for name in "$@"; do
    case "$name" in
      alarm-dispatch-claim-explain) sql="${inputs[claim_due]}"; fragment=ready_predicate ;;
      youtube-outbox-claim-explain)
        results[$name]="$(claim_plan "${inputs[fanout_claim]}" "'PENDING', 300000, 7200000, 50")"
        continue ;;
      dead-tuples-autovacuum) sql="${inputs[$name]}"; fragment=hot_tables ;;
      claim-statement-window) sql="${inputs[$name]}"; fragment=claim_fingerprint ;;
      *) results[$name]="${inputs[$name]}"; continue ;;
    esac
    marker="/* fragment:$fragment */"
    [[ "$sql" == *"$marker"* ]] || { echo "missing SQL fragment: $fragment" >&2; return 2; }
    sql="${sql//"$marker"/"${inputs[$fragment]}"}"
    if [[ "$name" == alarm-dispatch-claim-explain ]]; then
      sql="$(claim_plan "$sql" "50, 'pg-hotpath-explain', 60000, 10")"
    fi
    results[$name]="$sql"
  done
  for name in "$@"; do
    if [[ -z "${results[$name]}" || "${results[$name]}" == *'/* fragment:'* ]]; then
      echo "incomplete pg hotpath query: $name" >&2
      return 2
    fi
  done
}
