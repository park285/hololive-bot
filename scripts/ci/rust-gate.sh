#!/usr/bin/env bash
set -euo pipefail
unset CDPATH

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT_DIR}"

usage() {
  echo "usage: $0 [--audit]" >&2
  exit 2
}

if (( $# )); then
  [[ $# == 1 && $1 == --audit ]] || usage
  echo "[rust] cargo audit"
  cargo audit -D warnings
  echo "[rust] cargo deny"
  cargo deny --locked check -D warnings
  exit
fi

echo "[rust] cargo fmt --check"
cargo fmt --all -- --check

packages=()
if [[ -n "${RUST_GATE_PACKAGES:-}" && "${RUST_GATE_PACKAGES}" != "all" ]]; then
  read -r -a packages <<<"${RUST_GATE_PACKAGES}"
fi

clippy_args=()
test_args=(--locked)
needs_services=true
if (( ${#packages[@]} > 0 )); then
  needs_services=false
  for pkg in "${packages[@]}"; do
    clippy_args+=(--package "${pkg}")
    test_args+=(-p "${pkg}")
    case "${pkg}" in
      hololive-process | hololive-po-broker | hololive-render | hololive-render-schedule | hololive-render-calendar) ;;
      *) needs_services=true ;;
    esac
  done
else
  test_args+=(--workspace --exclude hololive-scripttest)
fi

echo "[rust] clippy gate"
bash scripts/ci/python-runner.sh -- scripts/ci/cargo-clippy-gate.py . "${clippy_args[@]}"

if [[ "${needs_services}" == true ]]; then
  source scripts/ci/lib/ephemeral-postgres.sh
  source scripts/ci/lib/ephemeral-valkey.sh
  cleanup_ephemeral_services() {
    cleanup_ephemeral_valkey
    cleanup_ephemeral_postgres
  }
  trap '(( ${BASH_SUBSHELL:-0} > 0 )) || cleanup_ephemeral_services' EXIT
  trap 'cleanup_ephemeral_services; exit 130' INT
  trap 'cleanup_ephemeral_services; exit 143' TERM
  start_ephemeral_postgres "${POSTGRES_TEST_IMAGE:-}" "hololive-rusttest" "${POSTGRES_TEST_READY_TIMEOUT:-90}"
  start_ephemeral_valkey "${VALKEY_TEST_IMAGE:-}" "hololive-rusttest-valkey" "${VALKEY_TEST_READY_TIMEOUT:-60}"
fi
echo "[rust] cargo test ${test_args[*]}"
cargo test "${test_args[@]}"
