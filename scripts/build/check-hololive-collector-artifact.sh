#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec sh "${script_dir}/check-rust-artifact.sh" "$@" --package hololive-collector \
  --bin hololive-collector:hololive-collector \
  --bin hololive-collector-healthcheck:healthcheck
