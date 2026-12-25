#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

step() {
  echo "[architecture] $1"
  shift
  "$@"
  echo
}

step "tracked local artifacts" "${SCRIPT_DIR}/check-tracked-local-artifacts.sh"
source "${SCRIPT_DIR}/../ci/python-runtime.sh"
repo_python_init
step "SQL ownership" "$CI_PYTHON_BIN" "$SCRIPT_DIR/check-sql-ownership.py"
step "topology consumer parity" "$CI_PYTHON_BIN" -I "$SCRIPT_DIR/check-topology-parity.py"

echo "[architecture] passed"
