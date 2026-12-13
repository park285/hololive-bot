#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "${script_dir}/../.." && pwd)"
. "${script_dir}/python-runtime.sh"
# shellcheck source=scripts/deploy/lib/postgres-capacity.sh
. "${root}/scripts/deploy/lib/postgres-capacity.sh"
repo_python_init
if (( $# > 2 )); then
    echo "usage: $0 [quadlet-unit-dir] [policy-file]" >&2
    exit 2
fi
unit_dir="${1:-${root}/deploy/quadlet/hololive-bot}"
policy_file="${2:-${root}/scripts/ci/postgres-capacity-policy.tsv}"
tmp="$(mktemp -d)"
trap 'rm -rf "${tmp}"' EXIT

: >"${tmp}/quadlet-defaults.env"
postgres_capacity_assert_policy_target "${policy_file}" "${tmp}/quadlet-defaults.env"

"${CI_PYTHON_BIN}" -I "${script_dir}/check-postgres-capacity.py" "${unit_dir}" "${policy_file}" "${root}/deploy/postgres/role-limits.sql"
