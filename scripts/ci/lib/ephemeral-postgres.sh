#!/usr/bin/env bash
set -euo pipefail

DEFAULT_POSTGRES_TEST_IMAGE="docker.io/library/postgres:19.0-alpine@sha256:cac45fb483caee3668946088a1c0532db89d5285c28dbfeac889b4068296e06f"
POSTGRES_TEST_CONTAINER=""
POSTGRES_TEST_USER="hololive_rusttest"

cleanup_ephemeral_postgres() {
  if [[ -n "${POSTGRES_TEST_CONTAINER}" ]]; then
    podman rm --force --volumes "${POSTGRES_TEST_CONTAINER}" >/dev/null 2>&1 || true
    POSTGRES_TEST_CONTAINER=""
  fi
  unset HOLOLIVE_TEST_POSTGRES_URL
}

ephemeral_postgres_trap_exit() {
  if (( ${BASH_SUBSHELL:-0} > 0 )); then
    return
  fi

  cleanup_ephemeral_postgres
}

ephemeral_postgres_trap_int() {
  cleanup_ephemeral_postgres
  exit 130
}

ephemeral_postgres_trap_term() {
  cleanup_ephemeral_postgres
  exit 143
}

start_ephemeral_postgres() {
  local image="${1:-${DEFAULT_POSTGRES_TEST_IMAGE}}"
  local container_prefix="$2"
  local ready_timeout="$3"

  [[ "${container_prefix}" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || {
    echo "[rust] invalid ephemeral postgres container prefix" >&2
    exit 1
  }
  [[ "${ready_timeout}" =~ ^[1-9][0-9]*$ ]] || {
    echo "[rust] invalid ephemeral postgres ready timeout" >&2
    exit 1
  }

  local password
  password="$(openssl rand -hex 24)"
  [[ "${password}" =~ ^[0-9a-f]{48}$ ]] || {
    echo "[rust] failed to generate ephemeral postgres password" >&2
    exit 1
  }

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
    -p 127.0.0.1::5432 \
    "${image}" \
    -c max_connections=400 -c fsync=off -c synchronous_commit=off -c full_page_writes=off >/dev/null

  local deadline=$((SECONDS + ready_timeout))
  until podman exec "${POSTGRES_TEST_CONTAINER}" \
    pg_isready --host 127.0.0.1 --username "${POSTGRES_TEST_USER}" --dbname postgres >/dev/null 2>&1; do
    if (( SECONDS >= deadline )); then
      echo "[rust] postgres not ready after ${ready_timeout}s" >&2
      podman logs --tail 30 "${POSTGRES_TEST_CONTAINER}" >&2 2>&1 || true
      exit 1
    fi
    if [[ "$(podman inspect --format '{{.State.Running}}' "${POSTGRES_TEST_CONTAINER}" 2>/dev/null || true)" != "true" ]]; then
      echo "[rust] postgres container exited before becoming ready" >&2
      exit 1
    fi
    sleep 0.2
  done

  local port_line port
  port_line="$(podman port "${POSTGRES_TEST_CONTAINER}" 5432/tcp 2>/dev/null | head -n1 || true)"
  port="${port_line##*:}"
  if [[ ! "${port}" =~ ^[0-9]+$ ]]; then
    echo "[rust] failed to resolve mapped host port for ${POSTGRES_TEST_CONTAINER}" >&2
    exit 1
  fi

  export HOLOLIVE_TEST_POSTGRES_URL="postgresql://${POSTGRES_TEST_USER}:${password}@127.0.0.1:${port}/postgres?sslmode=disable"
  echo "[rust] postgres ready on 127.0.0.1:${port}"
}
