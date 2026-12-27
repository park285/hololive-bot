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

test_args=()
if [[ "${RUST_GATE_PACKAGES:-all}" == all ]]; then
  selection=(--workspace)
  test_args=(--exclude hololive-scripttest)
  mapfile -t packages < <(cargo metadata --locked --no-deps --format-version 1 | jq -er '.packages[].name')
  wait "$!"
else
  read -r -a packages <<< "${RUST_GATE_PACKAGES//$'\n'/ }"
  (( ${#packages[@]} )) || usage
  selection=("${packages[@]/#/--package=}")
fi

needs_postgres=false
needs_valkey=false
for pkg in "${packages[@]}"; do
  case "$pkg" in
    hololive-shared) test_args+=(--features "hololive-shared/iris") ;;
    hololive-store) test_args+=(--features "hololive-store/sender,hololive-store/templates") ;;
    hololive-collector-core) test_args+=(--features "hololive-collector-core/helper-process,hololive-collector-core/provider-http") ;;
  esac
  cargo clippy --locked --all-targets -p "$pkg" -- -D warnings
  case "$pkg" in
    hololive-bot-durability | hololive-process | hololive-po-broker | hololive-render | hololive-render-schedule | hololive-render-calendar | hololive-model | hololive-shared | hololive-youtube-reconcile | hololive-collector-core | hololive-holodex) ;;
    hololive-valkey) needs_valkey=true ;;
    *) needs_postgres=true; needs_valkey=true ;;
  esac
done
cargo clippy --locked --all-targets "${selection[@]}" --all-features -- -D warnings

if [[ "$needs_valkey" == true ]]; then
  if [[ "${GITHUB_ACTIONS:-}" == true ]]; then
    test "$(podman info --format '{{.Host.Security.Rootless}}')" = true
  fi
  source scripts/ci/lib/ephemeral-postgres.sh
  source scripts/ci/lib/ephemeral-valkey.sh
  cleanup_ephemeral_services() {
    cleanup_ephemeral_valkey
    cleanup_ephemeral_postgres
  }
  trap '(( ${BASH_SUBSHELL:-0} > 0 )) || cleanup_ephemeral_services' EXIT
  trap 'cleanup_ephemeral_services; exit 130' INT
  trap 'cleanup_ephemeral_services; exit 143' TERM
  if [[ "$needs_postgres" == true ]]; then
    start_ephemeral_postgres "${POSTGRES_TEST_IMAGE:-}" "hololive-rusttest" "${POSTGRES_TEST_READY_TIMEOUT:-90}"
  fi
  start_ephemeral_valkey "${VALKEY_TEST_IMAGE:-}" "hololive-rusttest-valkey" "${VALKEY_TEST_READY_TIMEOUT:-60}"
fi
cargo test --locked "${selection[@]}" "${test_args[@]}"
