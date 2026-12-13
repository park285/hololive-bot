#!/usr/bin/env bash

validate_ephemeral_service() {
  local service="$1" container_prefix="$2" ready_timeout="$3"
  [[ "${container_prefix}" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || {
    echo "[rust] invalid ephemeral $service container prefix" >&2
    exit 1
  }
  [[ "${ready_timeout}" =~ ^[1-9][0-9]*$ ]] || {
    echo "[rust] invalid ephemeral $service ready timeout" >&2
    exit 1
  }
}

ephemeral_password() {
  local generated
  generated="$(openssl rand -hex 24)"
  [[ "${generated}" =~ ^[0-9a-f]{48}$ ]] || {
    echo "[rust] failed to generate ephemeral $1 password" >&2
    exit 1
  }
  printf '%s' "${generated}"
}

issue_ephemeral_tls() {
  local dir="$1" service="$2" name prefix=""
  local -a authorities=(ca)
  if [[ "$service" == postgres ]]; then
    authorities+=(other-ca)
  else
    prefix="valkey "
  fi
  for name in "${authorities[@]}"; do
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
      -subj "/CN=hololive rusttest ${prefix}${name}" -keyout "${dir}/${name}.key" -out "${dir}/${name}.pem" \
      -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" >/dev/null 2>&1
  done
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=localhost" -keyout "${dir}/server.key" -out "${dir}/server.csr" >/dev/null 2>&1
  printf '%s\n' "basicConstraints=critical,CA:FALSE" "keyUsage=critical,digitalSignature" \
    "extendedKeyUsage=serverAuth" "subjectAltName=DNS:localhost" >"${dir}/server.ext"
  openssl x509 -req -in "${dir}/server.csr" -CA "${dir}/ca.pem" -CAkey "${dir}/ca.key" \
    -CAcreateserial -days 2 -extfile "${dir}/server.ext" -out "${dir}/server.pem" >/dev/null 2>&1
  rm -f -- "${dir}/ca.key" "${dir}/other-ca.key" "${dir}/server.csr" "${dir}/server.ext" "${dir}/ca.srl"
}

wait_for_ephemeral_service() {
  local -n mapped_port="$1"
  local service="$2" container="$3" internal_port="$4" ready_timeout="$5"
  local probe="$6"
  shift 6
  local deadline=$((SECONDS + ready_timeout))
  until "$probe" "$container" "$@"; do
    if (( SECONDS >= deadline )); then
      echo "[rust] $service not ready after ${ready_timeout}s" >&2
      podman logs --tail 30 "$container" >&2 2>&1 || true
      exit 1
    fi
    if [[ "$(podman inspect --format '{{.State.Running}}' "$container" 2>/dev/null || true)" != "true" ]]; then
      echo "[rust] $service container exited before becoming ready" >&2
      exit 1
    fi
    sleep 0.2
  done

  local port_line
  port_line="$(podman port "$container" "$internal_port/tcp" 2>/dev/null | head -n1 || true)"
  mapped_port="${port_line##*:}"
  if [[ ! "$mapped_port" =~ ^[0-9]+$ ]]; then
    echo "[rust] failed to resolve mapped host port for $container" >&2
    exit 1
  fi
}
