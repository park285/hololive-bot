#!/usr/bin/env bash

postgres_endpoint_validate() {
  local host="$1" port="$2"
  [[ -n "$host" && -n "$port" ]] || { echo '[postgres-endpoint] missing host or port' >&2; return 1; }
  python3 - "$host" "$port" <<'PY'
import ipaddress
import re
import sys

host, port = sys.argv[1:]
try:
    if not re.fullmatch(r"[0-9]{1,5}", port) or not 0 < int(port) <= 65535:
        raise ValueError("port")
    if ":" in host or re.fullmatch(r"[0-9.]+", host):
        host = str(ipaddress.ip_address(host))
    else:
        host = host.lower().removesuffix(".")
        if len(host) > 253 or any(
            not re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
            for label in host.split(".")
        ):
            raise ValueError("host")
except ValueError:
    sys.exit("[postgres-endpoint] invalid host or port")
print(f"{host}|{int(port)}")
PY
}

postgres_endpoint_env() {
  local file="$1" host port socket
  compose_env_validate_file_format "$file" || return "$?"
  host="$(compose_env_read_value_from_file "$file" POSTGRES_HOST)" || return "$?"
  port="$(compose_env_read_value_from_file "$file" POSTGRES_PORT)" || return "$?"
  socket="$(compose_env_read_value_from_file "$file" POSTGRES_SOCKET_PATH)" || return "$?"
  [[ -z "$socket" ]] || { echo '[postgres-endpoint] socket route is not an app TCP endpoint' >&2; return 1; }
  postgres_endpoint_validate "$host" "$port"
}

postgres_endpoint_container() {
  local values key value host="" port="" socket=""
  values="$(podman inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$1")" || return "$?"
  while IFS='=' read -r key value; do
    case "$key" in
      POSTGRES_HOST) host="$value" ;;
      POSTGRES_PORT) port="$value" ;;
      POSTGRES_SOCKET_PATH) socket="$value" ;;
    esac
  done <<< "$values"
  [[ -z "$socket" ]] || { echo '[postgres-endpoint] socket route is not an app TCP endpoint' >&2; return 1; }
  postgres_endpoint_validate "$host" "$port"
}

quadlet_override_origins() {
  python3 -I -B "$(dirname "${BASH_SOURCE[0]}")/quadlet-environment.py" "$@"
}

postgres_quadlet_environment() {
  local unit_file="$1" compose_file="$2" installed_unit="$3" values key value source
  shift 3
  local -A container=() service_env=()
  local use_compose=false
  values="$(quadlet_override_origins "$installed_unit" "$unit_file" "$@")" || return "$?"
  while IFS='=' read -r key value; do
    case "$key" in
      CONTAINER_*) container["${key#CONTAINER_}"]="$value" ;;
      SERVICE_*) service_env["${key#SERVICE_}"]="$value" ;;
      COMPOSE_ENV_USED) use_compose="$value" ;;
    esac
  done <<< "$values"
  if [[ "$use_compose" == true ]]; then
    [[ "$compose_file" != - ]] || { echo '[postgres-endpoint] missing compose environment source' >&2; return 1; }
    compose_env_validate_file_format "$compose_file" || return "$?"
    for key in "${!service_env[@]}"; do
      if compose_env_key_exists_in_file "$compose_file" "$key"; then
        service_env["$key"]="$(compose_env_read_value_from_file "$compose_file" "$key")" || return "$?"
      fi
    done
  fi
  for key in "$@"; do
    value="${container[$key]}"
    if [[ "$value" =~ ^\$\{([A-Za-z_][A-Za-z0-9_]*)\}$ ]]; then
      source="${BASH_REMATCH[1]}"
      value="${service_env[$source]}"
    fi
    if [[ "$value" == *'$'* || "$value" == *'%'* || "$value" == *$'\n'* ]]; then
      echo '[postgres-endpoint] unresolved Quadlet endpoint expression' >&2
      return 1
    fi
    printf '%s=%s\n' "$key" "$value"
  done
}

postgres_endpoint_quadlet() {
  local values key value host="" port="" socket=""
  values="$(postgres_quadlet_environment "$1" "$2" "${3:-$1}" POSTGRES_HOST POSTGRES_PORT POSTGRES_SOCKET_PATH)" || return "$?"
  while IFS='=' read -r key value; do
    case "$key" in
      POSTGRES_HOST) host="$value" ;;
      POSTGRES_PORT) port="$value" ;;
      POSTGRES_SOCKET_PATH) socket="$value" ;;
    esac
  done <<< "$values"
  [[ -z "$socket" ]] || { echo '[postgres-endpoint] socket route is not an app TCP endpoint' >&2; return 1; }
  postgres_endpoint_validate "$host" "$port"
}

postgres_endpoint_require_same() {
  [[ -n "$1" && "$1" == "$2" ]] || {
    echo '[postgres-endpoint] endpoint transition: single-service rollback refused; retain the recovery point and restore the prior PostgreSQL HBA/config and effective endpoint together before retrying check/apply' >&2
    return 1
  }
}
