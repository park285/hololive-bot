#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"
export GOTOOLCHAIN="${GOTOOLCHAIN-auto}"
source "${SCRIPT_DIR}/go-tooling.sh"
cd "${ROOT_DIR}"

SCRIPTTEST_PACKAGES=()
source "${SCRIPT_DIR}/local-ci-packages.sh"

LOCAL_CI_GO_SCOPE="${LOCAL_CI_GO_SCOPE:-all}"

run_step() {
    local name="$1"
    shift

    echo "[LOCAL CI] ${name}"
    "$@"
    echo
}

check_scripttest_module() (
    cd scripts/scripttest
    export GOWORK=off
    run_step "go mod tidy -diff: scripts/scripttest" go mod tidy -diff
    if (( ${#SCRIPTTEST_PACKAGES[@]} )); then
        run_step "go vet: scripts/scripttest" go vet "${SCRIPTTEST_PACKAGES[@]}"
    fi
)

check_golangci_lint() {
    local golangci_lint_bin
    if (( ${#SCRIPTTEST_PACKAGES[@]} == 0 )); then
        echo "[LOCAL CI] Skip golangci-lint: no script test packages in scope"
        echo
        return 0
    fi
    golangci_lint_bin="$(ensure_golangci_lint)"
    (
        cd scripts/scripttest
        export GOWORK=off
        run_step "golangci-lint: scripts/scripttest" "${golangci_lint_bin}" run -c "${ROOT_DIR}/.golangci.yml" "${SCRIPTTEST_PACKAGES[@]}"
    )
}

build_rust_artifact() {
    local service="$1" out revision version status=0
    out="$(mktemp -d)"
    revision="$(git -C "${ROOT_DIR}" rev-parse --verify 'HEAD^{commit}')"
    version="${HOLO_BOT_VERSION:-$(git -C "${ROOT_DIR}" rev-parse --short=12 HEAD)}"
    sh "${ROOT_DIR}/scripts/build/build-${service}.sh" --output-dir "${out}" \
        --version "${version}" --revision "${revision}" \
        --target x86_64-unknown-linux-gnu --target-cpu x86-64 &&
        sh "${ROOT_DIR}/scripts/build/check-${service}-artifact.sh" "${out}" \
            --version "${version}" --revision "${revision}" \
            --target x86_64-unknown-linux-gnu --target-cpu x86-64 || status=$?
    rm -rf "${out}"
    return "${status}"
}

run_local_ci() {
    local run_collector_js="$1" run_rust="${2:-true}"
    configure_scripttest_packages
    echo "[LOCAL CI] script test scope: ${LOCAL_CI_GO_SCOPE} (${#SCRIPTTEST_PACKAGES[@]} package patterns)"

    run_step "Architecture gates" ./scripts/architecture/ci-boundary-gate.sh
    if [[ "${run_rust}" == true ]]; then
        run_step "Rust workspace gate" bash scripts/ci/rust-gate.sh
    fi
    run_step "Go toolchain" go env GOVERSION
    check_scripttest_module
    check_golangci_lint
    if [[ "${run_collector_js}" == true ]]; then
        run_step "collector YouTube.js dependencies" bash scripts/ci/public-pr-collector-helper-install.sh
    fi
    run_step "collector production build" build_rust_artifact hololive-collector
    run_step "hololive-api production build" build_rust_artifact hololive-api
    run_step "alarm-worker production build" build_rust_artifact hololive-alarm-worker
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
    if [[ "${LOCAL_CI_GO_SCOPE}" == changed ]]; then
        head_ref="${HEAD_REF:-HEAD}"
        require_checkout_head "${head_ref}"
        if base="$(git merge-base "${BASE_REF:-origin/main}" "${head_ref}")"; then
            load_changed_files "${base}..${head_ref}"
        else
            echo "[LOCAL CI] No merge base; checking every script test package" >&2
            LOCAL_CI_GO_SCOPE=all
        fi
    fi
    run_local_ci false
fi
