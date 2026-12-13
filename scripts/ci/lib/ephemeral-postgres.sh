#!/usr/bin/env bash
set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/ephemeral-service.sh"

DEFAULT_POSTGRES_TEST_IMAGE="docker.io/library/postgres:19.0-alpine@sha256:5ff02674c0b20dbb699e58729e56619dec69c9f3f691f303b629c0326f552c89"
POSTGRES_TEST_CONTAINER=""
POSTGRES_TEST_TLS_DIR=""
POSTGRES_TEST_SOCKET_DIR=""
POSTGRES_TEST_USER="hololive_rusttest"

cleanup_ephemeral_postgres() {
  if [[ -n "${POSTGRES_TEST_CONTAINER}" ]]; then
    podman rm --force --volumes "${POSTGRES_TEST_CONTAINER}" >/dev/null 2>&1 || true
    POSTGRES_TEST_CONTAINER=""
  fi
  if [[ -n "${POSTGRES_TEST_TLS_DIR}" ]]; then
    rm -rf -- "${POSTGRES_TEST_TLS_DIR}"
    POSTGRES_TEST_TLS_DIR=""
  fi
  if [[ -n "${POSTGRES_TEST_SOCKET_DIR}" ]]; then
    podman unshare rm -rf -- "${POSTGRES_TEST_SOCKET_DIR}"
    POSTGRES_TEST_SOCKET_DIR=""
  fi
  unset HOLOLIVE_TEST_POSTGRES_URL HOLOLIVE_TEST_POSTGRES_CA HOLOLIVE_TEST_POSTGRES_SOCKET_DIR
  unset HOLOLIVE_TEST_POSTGRES_OWNER_TOKEN HOLOLIVE_TEST_POSTGRES_ALLOW_EXTERNAL
}

postgres_ready() {
  podman exec "$1" \
    pg_isready --host 127.0.0.1 --username "${POSTGRES_TEST_USER}" --dbname postgres >/dev/null 2>&1
}

start_ephemeral_postgres() {
  local image="${1:-${DEFAULT_POSTGRES_TEST_IMAGE}}"
  local container_prefix="$2"
  local ready_timeout="$3"

  validate_ephemeral_service postgres "$container_prefix" "$ready_timeout"

  local password
  password="$(ephemeral_password postgres)"

  POSTGRES_TEST_TLS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${container_prefix}-tls.XXXXXX")"
  issue_ephemeral_tls "${POSTGRES_TEST_TLS_DIR}" postgres
  POSTGRES_TEST_SOCKET_DIR="$(mktemp -d "${TMPDIR:-/tmp}/${container_prefix}-socket.XXXXXX")"
  chmod 0777 "${POSTGRES_TEST_SOCKET_DIR}"

  POSTGRES_TEST_CONTAINER="${container_prefix}-$$-${RANDOM}"
  echo "[rust] starting ephemeral postgres image=${image} container=${POSTGRES_TEST_CONTAINER}"
  local platform
  platform="$(podman info --format '{{.Host.OS}}/{{.Host.Arch}}')"
  POSTGRES_PASSWORD="${password}" \
  POSTGRES_USER="${POSTGRES_TEST_USER}" \
  POSTGRES_HOST_AUTH_METHOD=scram-sha-256 \
  POSTGRES_INITDB_ARGS="--auth-host=scram-sha-256 --auth-local=scram-sha-256" \
    podman run --detach --rm --name "${POSTGRES_TEST_CONTAINER}" \
    --platform "${platform}" \
    --log-driver k8s-file \
    --label io.iris.observability.logs=exclude \
    --env POSTGRES_PASSWORD \
    --env POSTGRES_USER \
    --env POSTGRES_HOST_AUTH_METHOD \
    --env POSTGRES_INITDB_ARGS \
    --tmpfs /var/lib/postgresql \
    --shm-size 256m \
    --volume "${POSTGRES_TEST_TLS_DIR}:/tls-src:ro,Z" \
    --volume "${POSTGRES_TEST_SOCKET_DIR}:/var/run/postgresql:Z" \
    -p 127.0.0.1::5432 \
    --entrypoint /bin/sh \
    "${image}" \
    -c 'mkdir -p /tls && cp /tls-src/server.pem /tls-src/server.key /tls/ && chown -R postgres:postgres /tls && chmod 0600 /tls/server.key && exec docker-entrypoint.sh postgres "$@"' sh \
    -c ssl=on -c ssl_cert_file=/tls/server.pem -c ssl_key_file=/tls/server.key \
    -c max_connections=400 -c fsync=off -c synchronous_commit=off -c full_page_writes=off >/dev/null

  local port
  wait_for_ephemeral_service port postgres "$POSTGRES_TEST_CONTAINER" 5432 "$ready_timeout" postgres_ready

  local owner_token
  owner_token="$(openssl rand -hex 16)"
  [[ "${owner_token}" =~ ^[0-9a-f]{32}$ ]] || {
    echo "[rust] failed to generate ephemeral postgres ownership token" >&2
    exit 1
  }
  PGPASSWORD="${password}" podman exec --env PGPASSWORD "${POSTGRES_TEST_CONTAINER}" \
    psql --host 127.0.0.1 --username "${POSTGRES_TEST_USER}" --dbname postgres --quiet -v ON_ERROR_STOP=1 \
    --command "CREATE TABLE ci_ephemeral_sentinel (token text NOT NULL); INSERT INTO ci_ephemeral_sentinel (token) VALUES ('${owner_token}');" >/dev/null

  export HOLOLIVE_TEST_POSTGRES_OWNER_TOKEN="${owner_token}"
  unset HOLOLIVE_TEST_POSTGRES_ALLOW_EXTERNAL
  export HOLOLIVE_TEST_POSTGRES_CA="${POSTGRES_TEST_TLS_DIR}/ca.pem"
  export HOLOLIVE_TEST_POSTGRES_SOCKET_DIR="${POSTGRES_TEST_SOCKET_DIR}"
  export HOLOLIVE_TEST_POSTGRES_URL="postgresql://${POSTGRES_TEST_USER}:${password}@127.0.0.1:${port}/postgres?sslmode=disable"
  echo "[rust] postgres ready on 127.0.0.1:${port}"
}
