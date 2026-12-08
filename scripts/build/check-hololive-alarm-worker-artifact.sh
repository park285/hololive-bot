#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec sh "${script_dir}/check-rust-artifact.sh" "$@" --package hololive-alarm-worker \
  --bin hololive-alarm-worker:alarm-worker \
  --bin hololive-alarm-worker-healthcheck:healthcheck
