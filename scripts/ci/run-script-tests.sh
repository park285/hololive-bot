#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT_DIR}"

if (( $# == 0 )); then
    set -- --tests
fi

cargo test --locked -p hololive-scripttest "$@" -- --test-threads=4
