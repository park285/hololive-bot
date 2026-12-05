#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

usage() {
  echo "usage: $0 <module> <tidy|vet|race>" >&2
  exit 2
}

(( $# == 2 )) || usage
module="$1"
stage="$2"

case "${module}" in
  hololive/hololive-api|hololive/hololive-alarm-worker|hololive/hololive-dbtest|hololive/hololive-shared|hololive/hololive-collector)
    ;;
  *)
    echo "unsupported public PR module: ${module}" >&2
    exit 2
    ;;
esac

case "${stage}" in
  tidy|vet|race)
    ;;
  *)
    echo "unsupported public PR stage: ${stage}" >&2
    exit 2
    ;;
esac

module_dir="${ROOT_DIR}/${module}"

[[ -f "${module_dir}/go.mod" ]] || {
  echo "go.mod is missing for public PR module: ${module}" >&2
  exit 1
}

export GOWORK=off
export GOMAXPROCS="${GOMAXPROCS:-2}"
export GOMEMLIMIT="${GOMEMLIMIT:-5GiB}"

cd "${module_dir}"

use_shared_test_database() {
  [[ -z "${TEST_DATABASE_URL:-}" ]] || return 0
  source "${SCRIPT_DIR}/local-ci-integration.sh"
  provision_integration_test_database
}

run_with_failure_tail() {
  local label="$1"
  shift
  local output_file
  output_file="$(mktemp)"
  if ! "$@" >"${output_file}" 2>&1; then
    echo "::error title=${label} failed::module=${module} stage=${stage}"
    tail -n 400 "${output_file}" >&2
    rm -f "${output_file}"
    return 1
  fi
  rm -f "${output_file}"
}

case "${stage}" in
  tidy)
    echo "[public-pr] module=${module} go mod tidy -diff"
    go mod tidy -diff
    ;;
  vet)
    export GOFLAGS="${GOFLAGS:+${GOFLAGS} }-mod=readonly"
    echo "[public-pr] module=${module} go vet ./..."
    go vet ./...
    ;;
  race)
    export GOFLAGS="${GOFLAGS:+${GOFLAGS} }-mod=readonly"
    use_shared_test_database
    echo "[public-pr] module=${module} go test -race -p 2 -count=1 ./..."
    run_with_failure_tail "race tests" go test -race -p 2 -count=1 ./...
    run_with_failure_tail "non-race-only tests" bash "${SCRIPT_DIR}/go-test-nonrace.sh" ./...
    ;;
esac
