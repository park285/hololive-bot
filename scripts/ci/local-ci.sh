#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"
cd "${ROOT_DIR}"

run_step() {
    local name="$1"
    shift

    echo "[LOCAL CI] ${name}"
    "$@"
    echo
}

run_helper() (
    cd "hololive/$1" && node --run "$2"
)

run_local_ci() {
    local run_collector_js="$1" run_rust="${2:-true}"

    run_step "Architecture gates" ./scripts/architecture/ci-boundary-gate.sh
    run_step "PostgreSQL capacity gate" ./scripts/ci/check-postgres-capacity.sh
    if [[ "${run_rust}" == true ]]; then
        run_step "Rust workspace gate" bash scripts/ci/rust-gate.sh
        if [[ -n "${RUST_GATE_PACKAGES:-}" && "$RUST_GATE_PACKAGES" != all && " $RUST_GATE_PACKAGES " != *" hololive-scripttest "* ]]; then
            run_step "clippy: hololive-scripttest" cargo clippy --locked --all-targets --all-features -p hololive-scripttest -- -D warnings
        fi
    fi
    if [[ "${run_collector_js}" == true ]]; then
        run_step "collector YouTube.js dependencies" run_helper hololive-collector/youtubejs ci:install
    fi
    run_step "collector production build" bash scripts/ci/check-release-artifact.sh hololive-collector
    run_step "hololive-api production build" bash scripts/ci/check-release-artifact.sh hololive-api
    run_step "alarm-worker production build" bash scripts/ci/check-release-artifact.sh hololive-alarm-worker
    run_step "X Spaces dependencies" run_helper hololive-alarm-worker/xspaces ci:install
    run_step "X Spaces helper tests" run_helper hololive-alarm-worker/xspaces test
    run_step "Deploy/runtime script tests" cargo test --locked -p hololive-scripttest --tests -- --test-threads=4
    if [[ "${run_collector_js}" == true ]]; then
        run_step "YouTube.js typecheck and tests" run_helper hololive-collector/youtubejs check
        run_step "Event Grade helper tests" run_helper hololive-collector/eventgrade test
    fi
    echo "[LOCAL CI] Passed"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    if (( $# > 0 )); then
        echo "usage: $0" >&2
        exit 2
    fi
    run_local_ci false
fi
