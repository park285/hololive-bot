#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec bash "$script_dir/../ci/python-runtime.sh" -I "$script_dir/check-topology-parity.py"
