#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if (( $# > 2 )); then
  echo "usage: export-source-bundle.sh [output_dir] [allowlist_file]" >&2
  exit 2
fi

source "${SCRIPT_DIR}/../architecture/lib/git_guard.sh"
require_git_checkout "${SCRIPT_DIR}/../.."
exec bash "${SCRIPT_DIR}/../ci/python-runtime.sh" -I "${SCRIPT_DIR}/review-bundle.py" source "$@"
