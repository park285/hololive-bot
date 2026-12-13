#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

source "${SCRIPT_DIR}/../architecture/lib/git_guard.sh"
require_git_checkout "${SCRIPT_DIR}/../.."
exec bash "${SCRIPT_DIR}/../ci/python-runtime.sh" -I "${SCRIPT_DIR}/review-bundle.py" full "${1:-}"
