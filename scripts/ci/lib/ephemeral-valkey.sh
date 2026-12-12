#!/usr/bin/env bash
set -euo pipefail

DEFAULT_VALKEY_TEST_IMAGE="docker.io/valkey/valkey:9.2.2-alpine3.25@sha256:ae04a5023e8dcdcf6aee74542ca38e1e55769bad888e7b2fb99c232b6a63b21a"
VALKEY_TEST_CONTAINER=""
VALKEY_TEST_TLS_DIR=""
VALKEY_TEST_USER="hololive-rusttest"
VALKEY_CONNECTION_COMMANDS="auth hello ping select role client|setinfo client|tracking"
VALKEY_SHARED_KEYS="coord:member-cache:* ratelimit:sliding:* holodex:api:* live_streams* upcoming_streams_* channel_schedule_* hololive_channel_list youtube:delivery:*"
VALKEY_API_KEYS="${VALKEY_SHARED_KEYS} api:holo:* bot:*"
VALKEY_WORKER_KEYS="${VALKEY_SHARED_KEYS} alarm:* notified:*"
VALKEY_API_COMMANDS="del eval evalsha expire get incr lpush ping publish set subscribe zadd zcard zcount zrange zrangebyscore zremrangebyscore"
VALKEY_WORKER_COMMANDS="brpop del eval evalsha exists expire get hgetall hmget hset incr lpush ping publish sadd scan set smembers srem subscribe zadd zcard zrange zremrangebyscore"
VALKEY_NOTIFY_CHANNEL="coord:member-cache:v2:epoch-notify"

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

ephemeral_valkey_password() {
  local generated
  generated="$(openssl rand -hex 24)"
  [[ "${generated}" =~ ^[0-9a-f]{48}$ ]] || {
    echo "[rust] failed to generate ephemeral valkey password" >&2
    exit 1
  }
  printf '%s' "${generated}"
}

ephemeral_valkey_service_user() {
  local -n acl="$1"
  local name="$2" password="$3" commands="$4" keys="$5" item
  local -a items
  acl+=(--user "${name}" on ">${password}" resetkeys resetchannels)
  read -r -a items <<<"${keys}"
  for item in "${items[@]}"; do acl+=("~${item}"); done
  acl+=("&${VALKEY_NOTIFY_CHANNEL}" -@all)
  read -r -a items <<<"${VALKEY_CONNECTION_COMMANDS} ${commands}"
  for item in "${items[@]}"; do acl+=("+${item}"); done
}

issue_ephemeral_valkey_tls() {
  local dir="$1"
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
    -subj "/CN=hololive rusttest valkey ca" -keyout "${dir}/ca.key" -out "${dir}/ca.pem" \
    -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" >/dev/null 2>&1
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=localhost" -keyout "${dir}/server.key" -out "${dir}/server.csr" >/dev/null 2>&1
  printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "subjectAltName=DNS:localhost" >"${dir}/server.ext"
  openssl x509 -req -in "${dir}/server.csr" -CA "${dir}/ca.pem" -CAkey "${dir}/ca.key" \
    -CAcreateserial -days 2 -extfile "${dir}/server.ext" -out "${dir}/server.pem" >/dev/null 2>&1
  rm -f -- "${dir}/ca.key" "${dir}/server.csr" "${dir}/server.ext" "${dir}/ca.srl"
}

start_ephemeral_valkey() {
  local image="${1:-${DEFAULT_VALKEY_TEST_IMAGE}}"
  local container_prefix="$2"
  local ready_timeout="$3"

  [[ "${container_prefix}" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || {
    echo "[rust] invalid ephemeral valkey container prefix" >&2
    exit 1
  }
  [[ "${ready_timeout}" =~ ^[1-9][0-9]*$ ]] || {
    echo "[rust] invalid ephemeral valkey ready timeout" >&2
    exit 1
  }

  local password api_password worker_password
  password="$(ephemeral_valkey_password)"
  api_password="$(ephemeral_valkey_password)"
  worker_password="$(ephemeral_valkey_password)"
  local -a service_users=()
  ephemeral_valkey_service_user service_users hololive-api "${api_password}" "${VALKEY_API_COMMANDS}" "${VALKEY_API_KEYS}"
  ephemeral_valkey_service_user service_users hololive-worker "${worker_password}" "${VALKEY_WORKER_COMMANDS}" "${VALKEY_WORKER_KEYS}"

  VALKEY_TEST_TLS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${container_prefix}-tls.XXXXXX")"
  issue_ephemeral_valkey_tls "${VALKEY_TEST_TLS_DIR}"

  local -a valkey_test_commands
  read -r -a valkey_test_commands <<<"${VALKEY_CONNECTION_COMMANDS} ${VALKEY_API_COMMANDS} ${VALKEY_WORKER_COMMANDS} llen pttl ttl"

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
    --user "${VALKEY_TEST_USER}" on ">${password}" '~*' '-@all' "${valkey_test_commands[@]/#/+}" \
    "${service_users[@]}" >/dev/null

  local deadline=$((SECONDS + ready_timeout))
  until podman exec "${VALKEY_TEST_CONTAINER}" valkey-cli --tls --cacert /tls/ca.pem -h localhost -p 6380 \
    --user "${VALKEY_TEST_USER}" --pass "${password}" --no-auth-warning ping 2>/dev/null | grep -x PONG >/dev/null; do
    if (( SECONDS >= deadline )); then
      echo "[rust] valkey not ready after ${ready_timeout}s" >&2
      podman logs --tail 30 "${VALKEY_TEST_CONTAINER}" >&2 2>&1 || true
      exit 1
    fi
    if [[ "$(podman inspect --format '{{.State.Running}}' "${VALKEY_TEST_CONTAINER}" 2>/dev/null || true)" != "true" ]]; then
      echo "[rust] valkey container exited before becoming ready" >&2
      exit 1
    fi
    sleep 0.2
  done

  local port_line port
  port_line="$(podman port "${VALKEY_TEST_CONTAINER}" 6380/tcp 2>/dev/null | head -n1 || true)"
  port="${port_line##*:}"
  if [[ ! "${port}" =~ ^[0-9]+$ ]]; then
    echo "[rust] failed to resolve mapped host port for ${VALKEY_TEST_CONTAINER}" >&2
    exit 1
  fi

  export HOLOLIVE_TEST_VALKEY_HOST="localhost"
  export HOLOLIVE_TEST_VALKEY_PORT="${port}"
  export HOLOLIVE_TEST_VALKEY_CA="${VALKEY_TEST_TLS_DIR}/ca.pem"
  export HOLOLIVE_TEST_VALKEY_USER="${VALKEY_TEST_USER}"
  export HOLOLIVE_TEST_VALKEY_PASSWORD="${password}"
  export HOLOLIVE_TEST_VALKEY_API_PASSWORD="${api_password}"
  export HOLOLIVE_TEST_VALKEY_WORKER_PASSWORD="${worker_password}"
  echo "[rust] valkey ready on localhost:${port} (TLS)"
}
