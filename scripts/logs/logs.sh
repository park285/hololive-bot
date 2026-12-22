#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

usage() {
  cat <<USAGE
Usage: ./scripts/logs/logs.sh <command> [args]

Commands:
  query <service> [--since 1h] [--limit 1000] [--grep pattern] [--quiet]
  tail <service> [--since 1h] [--tail 200]
  backfill <service> [--since 24h] [--limit 5000] [--output path] [--stdout]
  prune
  help
USAGE
}

source "${REPO_ROOT}/scripts/deploy/lib/compose-services.sh"
source "${SCRIPT_DIR}/lib/compose.sh"
source "${SCRIPT_DIR}/lib/query.sh"
source "${SCRIPT_DIR}/lib/prune.sh"

main() {
  local command="${1:-help}"

  case "${command}" in
    query)
      shift
      cmd_query "$@"
      ;;
    tail)
      shift
      cmd_tail "$@"
      ;;
    backfill)
      shift
      cmd_backfill "$@"
      ;;
    prune)
      shift
      cmd_prune "$@"
      ;;
    help|-h|--help)
      usage
      ;;
    *)
      echo "ERROR: unknown command: ${command}" >&2
      usage
      exit 1
      ;;
  esac
}

main "$@"
