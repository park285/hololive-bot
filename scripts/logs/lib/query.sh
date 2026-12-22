# shellcheck shell=bash

LOGS_PODMAN=(podman)
if [[ "$(id -u)" -ne 0 ]]; then
  LOGS_PODMAN=(sudo -n podman)
fi

compose_query_output() {
  local service_key="$1"
  local since="$2"
  local limit="$3"
  local grep_pattern="$4"
  local quiet="$5"
  local service_name
  local output

  service_name="$(resolve_service "${service_key}")"

  if [[ "${quiet}" != "true" ]]; then
    echo "query: container=${service_name} since=${since} limit=${limit} mode=podman logs" >&2
  fi

  output="$("${LOGS_PODMAN[@]}" logs \
    --timestamps \
    --since "${since}" \
    --tail "${limit}" \
    "${service_name}" 2>/dev/null || true)"

  if [[ -n "${grep_pattern}" ]]; then
    printf '%s\n' "${output}" | grep -E -- "${grep_pattern}" || true
  else
    printf '%s\n' "${output}"
  fi
}

cmd_query() {
  local service=""
  local since="1h"
  local limit="1000"
  local grep_pattern=""
  local quiet="false"

  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help)
        usage
        return 0
        ;;
      --since)
        since="${2:-}"
        shift 2
        ;;
      --limit)
        limit="${2:-}"
        shift 2
        ;;
      --grep)
        grep_pattern="${2:-}"
        shift 2
        ;;
      --quiet)
        quiet="true"
        shift
        ;;
      *)
        if [[ -z "${service}" ]]; then
          service="$1"
          shift
        else
          echo "ERROR: unknown arg: $1" >&2
          exit 1
        fi
        ;;
    esac
  done

  if [[ -z "${service}" ]]; then
    echo "ERROR: service is required" >&2
    usage
    exit 1
  fi

  compose_query_output "${service}" "${since}" "${limit}" "${grep_pattern}" "${quiet}"
}

cmd_tail() {
  local service=""
  local since="1h"
  local tail_lines="200"
  local service_name

  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help)
        usage
        return 0
        ;;
      --since)
        since="${2:-}"
        shift 2
        ;;
      --tail)
        tail_lines="${2:-}"
        shift 2
        ;;
      *)
        if [[ -z "${service}" ]]; then
          service="$1"
          shift
        else
          echo "ERROR: unknown arg: $1" >&2
          exit 1
        fi
        ;;
    esac
  done

  if [[ -z "${service}" ]]; then
    echo "ERROR: service is required" >&2
    usage
    exit 1
  fi

  service_name="$(resolve_service "${service}")"
  echo "tail: container=${service_name} since=${since} tail=${tail_lines} mode=podman logs" >&2
  exec "${LOGS_PODMAN[@]}" logs \
    --follow \
    --timestamps \
    --since "${since}" \
    --tail "${tail_lines}" \
    "${service_name}"
}

cmd_backfill() {
  local service=""
  local since="24h"
  local limit="5000"
  local output=""
  local stdout_only="false"
  local snapshot_dir="${REPO_ROOT}/logs/backfill"
  local retention_days="${BACKFILL_RETENTION_DAYS:-7}"
  local enable_log_aux_files="${ENABLE_LOG_AUX_FILES:-0}"
  local tmp_file=""

  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help)
        usage
        return 0
        ;;
      --since)
        since="${2:-}"
        shift 2
        ;;
      --limit)
        limit="${2:-}"
        shift 2
        ;;
      --output)
        output="${2:-}"
        shift 2
        ;;
      --stdout)
        stdout_only="true"
        shift
        ;;
      *)
        if [[ -z "${service}" ]]; then
          service="$1"
          shift
        else
          echo "ERROR: unknown arg: $1" >&2
          exit 1
        fi
        ;;
    esac
  done

  if [[ -z "${service}" ]]; then
    echo "ERROR: service is required" >&2
    usage
    exit 1
  fi

  if [[ "${stdout_only}" == "true" ]]; then
    compose_query_output "${service}" "${since}" "${limit}" "" "true"
    return 0
  fi

  if [[ "${enable_log_aux_files}" != "1" ]]; then
    echo "aux log files disabled: set ENABLE_LOG_AUX_FILES=1 to write snapshot files" >&2
    return 0
  fi

  mkdir -p "${snapshot_dir}"
  if [[ -z "${output}" ]]; then
    output="${snapshot_dir}/${service}-$(date +%Y%m%d-%H%M%S).log"
  fi

  tmp_file="$(mktemp "${snapshot_dir}/.${service}.tmp.XXXXXX")"
  trap 'rm -f "${tmp_file}"' EXIT INT TERM
  compose_query_output "${service}" "${since}" "${limit}" "" "true" > "${tmp_file}"
  mv "${tmp_file}" "${output}"
  trap - EXIT INT TERM

  find "${snapshot_dir}" -type f -name '*.log' -mtime +"${retention_days}" -delete >/dev/null 2>&1 || true
  echo "backfill saved: ${output}" >&2
}
