#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec sh "${script_dir}/build-rust-artifact.sh" --service hololive-alarm-worker "$@"
