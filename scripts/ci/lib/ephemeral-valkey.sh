#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/ephemeral-service.sh"

DEFAULT_VALKEY_TEST_IMAGE="docker.io/valkey/valkey:9.2.2-alpine3.25@sha256:ae04a5023e8dcdcf6aee74542ca38e1e55769bad888e7b2fb99c232b6a63b21a"
VALKEY_TEST_CONTAINER=""
VALKEY_TEST_TLS_DIR=""
VALKEY_TEST_USER="hololive-rusttest"

cleanup_ephemeral_valkey() {
  if [[ -n "${VALKEY_TEST_CONTAINER}" ]]; then
    podman rm --force --volumes "${VALKEY_TEST_CONTAINER}" >/dev/null 2>&1 || true
    VALKEY_TEST_CONTAINER=""
  fi
  if [[ -n "${VALKEY_TEST_TLS_DIR}" ]]; then
    rm -rf -- "${VALKEY_TEST_TLS_DIR}"
    VALKEY_TEST_TLS_DIR=""
  fi
  unset HOLOLIVE_TEST_VALKEY_HOST HOLOLIVE_TEST_VALKEY_PORT HOLOLIVE_TEST_VALKEY_CA
  unset HOLOLIVE_TEST_VALKEY_USER HOLOLIVE_TEST_VALKEY_PASSWORD
  unset HOLOLIVE_TEST_VALKEY_API_PASSWORD HOLOLIVE_TEST_VALKEY_WORKER_PASSWORD
}

valkey_ready() {
  podman exec "$1" valkey-cli --tls --cacert /tls/ca.pem -h localhost -p 6380 \
    --user "${VALKEY_TEST_USER}" --pass "$2" --no-auth-warning ping 2>/dev/null | grep -x PONG >/dev/null
}

start_ephemeral_valkey() {
  local image="${1:-${DEFAULT_VALKEY_TEST_IMAGE}}"
  local container_prefix="$2"
  local ready_timeout="$3"

  validate_ephemeral_service valkey "$container_prefix" "$ready_timeout"

  local password
  password="$(ephemeral_password valkey)"
  local -A service_credentials=()
  local -A test_commands=([+llen]=1 [+pttl]=1 [+ttl]=1)
  local -a service_users=() rules
  local name rule
  while read -r -a rules; do
    name="${rules[0]}"
    if [[ "$name" != hololive-api && "$name" != hololive-worker ]] || [[ -v service_credentials[$name] ]]; then
      echo "unexpected or duplicate Valkey service ACL: $name" >&2
      return 1
    fi
    service_credentials[$name]="$(ephemeral_password valkey)"
    service_users+=(--user "$name" on ">${service_credentials[$name]}" resetkeys resetchannels "${rules[@]:1}")
    for rule in "${rules[@]:1}"; do
      if [[ "$rule" == +* ]]; then test_commands["$rule"]=1; fi
    done
  done < "${BASH_SOURCE[0]%/*}/hololive-services.acl"
  for name in hololive-api hololive-worker; do
    if [[ ! -v service_credentials[$name] ]]; then
      echo "missing Valkey service ACL: $name" >&2
      return 1
    fi
  done

  VALKEY_TEST_TLS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${container_prefix}-tls.XXXXXX")"
  issue_ephemeral_tls "${VALKEY_TEST_TLS_DIR}" valkey

  VALKEY_TEST_CONTAINER="${container_prefix}-$$-${RANDOM}"
  echo "[rust] starting ephemeral valkey image=${image} container=${VALKEY_TEST_CONTAINER}"
  local platform
  platform="$(podman info --format '{{.Host.OS}}/{{.Host.Arch}}')"
  podman run --detach --rm --name "${VALKEY_TEST_CONTAINER}" \
    --platform "${platform}" \
    --log-driver k8s-file \
    --label io.iris.observability.logs=exclude \
    --tmpfs /data \
    --volume "${VALKEY_TEST_TLS_DIR}:/tls-src:ro,Z" \
    -p 127.0.0.1::6380 \
    --entrypoint /bin/sh \
    "${image}" \
    -c 'mkdir -p /tls && cp /tls-src/server.pem /tls-src/server.key /tls-src/ca.pem /tls/ && chown -R valkey:valkey /tls && chmod 0600 /tls/server.key && exec docker-entrypoint.sh valkey-server "$@"' sh \
    --port 0 --tls-port 6380 --tls-auth-clients no \
    --tls-cert-file /tls/server.pem --tls-key-file /tls/server.key --tls-ca-cert-file /tls/ca.pem \
    --save "" --appendonly no \
    --user default off \
    --user "${VALKEY_TEST_USER}" on ">${password}" '~*' '-@all' "${!test_commands[@]}" \
    "${service_users[@]}" >/dev/null

  local port
  wait_for_ephemeral_service port valkey "$VALKEY_TEST_CONTAINER" 6380 "$ready_timeout" valkey_ready "$password"

  export HOLOLIVE_TEST_VALKEY_HOST="localhost"
  export HOLOLIVE_TEST_VALKEY_PORT="${port}"
  export HOLOLIVE_TEST_VALKEY_CA="${VALKEY_TEST_TLS_DIR}/ca.pem"
  export HOLOLIVE_TEST_VALKEY_USER="${VALKEY_TEST_USER}"
  export HOLOLIVE_TEST_VALKEY_PASSWORD="${password}"
  export HOLOLIVE_TEST_VALKEY_API_PASSWORD="${service_credentials[hololive-api]}"
  export HOLOLIVE_TEST_VALKEY_WORKER_PASSWORD="${service_credentials[hololive-worker]}"
  echo "[rust] valkey ready on localhost:${port} (TLS)"
}
