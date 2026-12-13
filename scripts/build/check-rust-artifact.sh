#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec bash "${script_dir}/../ci/python-runtime.sh" -I "${script_dir}/check-rust-artifact.py" "$0" "$@"
