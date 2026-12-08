#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec sh "${script_dir}/check-rust-artifact.sh" "$@" --package hololive-api \
  --bin hololive-api:hololive-api \
  --bin hololive-api-healthcheck:healthcheck \
  --bin db-migrate:db-migrate:deployment-only \
  --bin source-observation-replay-epoch:source-observation-replay-epoch \
  --bin bot-durable-admin:bot-durable-admin
