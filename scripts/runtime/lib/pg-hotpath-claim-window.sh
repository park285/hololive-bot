#!/usr/bin/env bash

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  echo "pg-hotpath-claim-window.sh must be sourced by pg-hotpath-explain-snapshot.sh" >&2
  exit 2
fi

query_matches_all_patterns() {
  local query="$1"
  shift
  local pattern

  for pattern in "$@"; do
    [[ "${query}" =~ ${pattern} ]] || return 1
  done
}

claim_query_matches_target() {
  local claim_target="$1"
  local normalized_query="${2,,}"
  local is_alarm=false
  local is_youtube=false

  if [[ "${normalized_query}" =~ (^|[^[:alnum:]_])explain([^[:alnum:]_]|$) \
    || "${normalized_query}" == *pg_stat_statements* \
    || "$2" == *hololive-pg-hotpath-stats-observer* ]]; then
    return 1
  fi

  if query_matches_all_patterns "${normalized_query}" \
        'with[[:space:]]+clock[[:space:]]+as[[:space:]]+materialized[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*due_window[[:space:]]+as[[:space:]]+materialized[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*unit_candidates[[:space:]]+as[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*locked_units[[:space:]]+as[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*ranked_units[[:space:]]+as[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*next_units[[:space:]]+as[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*locked_deliveries[[:space:]]+as[[:space:]]+materialized[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*eligible_units[[:space:]]+as[[:space:]]+materialized[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*updated[[:space:]]+as[[:space:]]*[(]' \
        'update[[:space:]]+alarm_dispatch_deliveries[[:space:]]+d[[:space:]]+set' \
        'lock_expires_at[[:space:]]*=[[:space:]]*clock[.]now[[:space:]]*[+]' \
        'returning[[:space:]]+d[.]id[[:space:]]*,[[:space:]]*d[.]event_id' \
        'd[.]claim_keys' \
        'd[.]delivery_context' \
        'from[[:space:]]+updated' \
        'for[[:space:]]+update[[:space:]]+of[[:space:]]+u[[:space:]]+skip[[:space:]]+locked'; then
    is_alarm=true
  fi
  if query_matches_all_patterns "${normalized_query}" \
        'with[[:space:]]+clock[[:space:]]+as[[:space:]]+materialized[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*claim[[:space:]]+as[[:space:]]*[(]' \
        '[)][[:space:]]*,[[:space:]]*updated[[:space:]]+as[[:space:]]*[(]' \
        'update[[:space:]]+youtube_notification_outbox[[:space:]]+as[[:space:]]+outbox[[:space:]]+set[[:space:]]+locked_at' \
        'from[[:space:]]+claim[[:space:]]+where[[:space:]]+outbox[.]id[[:space:]]*=[[:space:]]*claim[.]id' \
        'returning[[:space:]]+outbox[.]id[[:space:]]*,[[:space:]]*outbox[.]kind[[:space:]]*,[[:space:]]*outbox[.]channel_id[[:space:]]*,[[:space:]]*outbox[.]content_id' \
        'outbox[.]payload::text[[:space:]]+as[[:space:]]+payload' \
        'from[[:space:]]+updated' \
        'for[[:space:]]+update[[:space:]]+of[[:space:]]+outbox[[:space:]]+skip[[:space:]]+locked'; then
    is_youtube=true
  fi

  [[ "${is_alarm}" != "${is_youtube}" ]] || return 1
  case "${claim_target}" in
    alarm_dispatch)
      [[ "${is_alarm}" == true ]]
      ;;
    youtube_outbox)
      [[ "${is_youtube}" == true ]]
      ;;
    *)
      return 1
      ;;
  esac
}
