#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if (( $# < 1 || $# > 2 )); then
  echo "usage: verify-full-bundle.sh <bundle.tar.gz> [trusted_manifest_or_checksum_file]" >&2
  exit 2
fi

source "${SCRIPT_DIR}/../architecture/lib/git_guard.sh"
require_git_checkout "${SCRIPT_DIR}/../.."
exec bash "${SCRIPT_DIR}/../ci/python-runtime.sh" -I "${SCRIPT_DIR}/review-bundle.py" verify "$@"
