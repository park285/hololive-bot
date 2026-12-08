#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"
export GOTOOLCHAIN="${GOTOOLCHAIN-auto}"
cd "${ROOT_DIR}"

SCRIPTTEST_PACKAGES=()
source "${SCRIPT_DIR}/local-ci-packages.sh"

LOCAL_CI_SCRIPTTEST_SCOPE="${LOCAL_CI_SCRIPTTEST_SCOPE:-all}"

run_step() {
    local name="$1"
    shift

    echo "[LOCAL CI] ${name}"
    "$@"
    echo
}

check_scripttest_crate() {
    if (( ${#SCRIPTTEST_PACKAGES[@]} == 0 )); then
        return 0
    fi
    run_step "cargo fmt --check: hololive-scripttest" cargo fmt -p hololive-scripttest -- --check
    run_step "clippy: hololive-scripttest" bash scripts/ci/python-runner.sh -- scripts/ci/cargo-clippy-gate.py . --package hololive-scripttest
}

run_local_ci() {
    local run_collector_js="$1" run_rust="${2:-true}"
    configure_scripttest_packages
    echo "[LOCAL CI] script test scope: ${LOCAL_CI_SCRIPTTEST_SCOPE} (${#SCRIPTTEST_PACKAGES[@]} cargo test selectors)"

    run_step "Architecture gates" ./scripts/architecture/ci-boundary-gate.sh
    if [[ "${run_rust}" == true ]]; then
        run_step "Rust workspace gate" bash scripts/ci/rust-gate.sh
    fi
    check_scripttest_crate
    if [[ "${run_collector_js}" == true ]]; then
        run_step "collector YouTube.js dependencies" bash scripts/ci/public-pr-collector-helper-install.sh
    fi
    run_step "collector production build" bash scripts/ci/check-release-artifact.sh hololive-collector
    run_step "hololive-api production build" bash scripts/ci/check-release-artifact.sh hololive-api
    run_step "alarm-worker production build" bash scripts/ci/check-release-artifact.sh hololive-alarm-worker
    run_step "X Spaces helper tests" bash scripts/ci/public-pr-x-spaces-helper-gate.sh
    run_step "PostgreSQL capacity gate" ./scripts/ci/check-postgres-capacity.sh
    if (( ${#SCRIPTTEST_PACKAGES[@]} )); then
        run_step "Deploy/runtime script tests" bash scripts/ci/run-script-tests.sh "${SCRIPTTEST_PACKAGES[@]}"
    fi
    if [[ "${run_collector_js}" == true ]]; then
        run_step "YouTube.js typecheck" npm --prefix hololive/hololive-collector/youtubejs run typecheck
        run_step "YouTube.js tests" npm --prefix hololive/hololive-collector/youtubejs test
        run_step "Event Grade helper tests" npm --prefix hololive/hololive-collector/eventgrade test
    fi
    echo "[LOCAL CI] Passed"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    if (( $# > 0 )); then
        echo "usage: $0" >&2
        exit 2
    fi
    if [[ "${LOCAL_CI_SCRIPTTEST_SCOPE}" == changed ]]; then
        head_ref="${HEAD_REF:-HEAD}"
        require_checkout_head "${head_ref}"
        if base="$(git merge-base "${BASE_REF:-origin/main}" "${head_ref}")"; then
            load_changed_files "${base}..${head_ref}"
        else
            echo "[LOCAL CI] No merge base; checking every script test package" >&2
            LOCAL_CI_SCRIPTTEST_SCOPE=all
        fi
    fi
    run_local_ci false
fi
