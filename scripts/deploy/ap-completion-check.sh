#!/usr/bin/env bash
set -euo pipefail

tool_script="$(realpath -e -- "${BASH_SOURCE[0]}")"
tool_root="$(cd "${tool_script%/*}/../.." && pwd -P)"
REPO_ROOT="${REPO_ROOT:-$tool_root}"
CHANGE_STARTED_AT="${CHANGE_STARTED_AT:-}"
PO_EXPECTED_PRESENCE="${PO_EXPECTED_PRESENCE:-present}"
AP_REQUIRED_UDP_BUFFER_BYTES="${AP_REQUIRED_UDP_BUFFER_BYTES:-7500000}"
NODE_VERSION_LIB="$tool_root/scripts/deploy/lib/youtubejs-node-version.sh"
READINESS_LIB="$tool_root/scripts/deploy/lib/ap-collector-readiness.sh"
PO_NATIVE_LIB="$tool_root/scripts/deploy/lib/ap-host-native-po.sh"

. "$tool_root/scripts/deploy/lib/ap-host.sh"
ap_host_load "$REPO_ROOT" "${1:-}"
slot_collector_unit="${slot_collector_unit:?collector slot preamble required}" slot_host_env="${slot_host_env:?collector slot preamble required}" slot_root="${slot_root:?collector slot preamble required}"

if [[ -n "$CHANGE_STARTED_AT" && ! "$CHANGE_STARTED_AT" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$ ]]; then
  echo "CHANGE_STARTED_AT must be UTC RFC3339 seconds, for example 2026-05-19T18:28:03Z" >&2
  exit 2
fi
if [[ ! "$AP_REQUIRED_UDP_BUFFER_BYTES" =~ ^[0-9]+$ ]]; then
  echo "AP_REQUIRED_UDP_BUFFER_BYTES must be an integer" >&2
  exit 2
fi
case "$PO_EXPECTED_PRESENCE" in
  present|absent) ;;
  *) echo 'PO_EXPECTED_PRESENCE must be present or absent' >&2; exit 2 ;;
esac

remote() {
  "${AP_SSH[@]}" "$@"
}

run_native_completion_check() {
  if [[ ${#AP_SERVICES[@]} -ne 1 || ${#AP_PORTS[@]} -ne 1 ]]; then
    echo "host-native completion check currently supports exactly one AP service per host" >&2
    exit 2
  fi

  local service="${AP_SERVICES[0]}"
  local port="${AP_PORTS[0]}"

  ap_remote_bash "$AP_REQUIRED_UDP_BUFFER_BYTES" "$AP_NAME" < "$tool_root/scripts/deploy/lib/require-quic-udp-buffer.sh"
  {
    printf '%s\n' "$AP_SLOT_PREAMBLE"
    cat "$NODE_VERSION_LIB"
    cat "$READINESS_LIB"
    cat "$PO_NATIVE_LIB"
    cat <<'REMOTE'
set -euo pipefail
service="$1"
port="$2"
change_started_at="$3"
po_expected_presence="$4"
unit="$slot_collector_unit"
current_link="$slot_root/current"
host_env="$slot_host_env"

sudo -n test -r /etc/stack-secrets/hololive-bot/collector.env
sudo -n test -r /etc/stack-secrets/hololive-bot/certs/postgres-ca.pem
sudo -n test -r /etc/stack-secrets/hololive-bot/certs/hololive-h3.crt
sudo -n test -r /etc/stack-secrets/hololive-bot/certs/iris-ca.pem
sudo -n test -r /etc/stack-secrets/hololive-bot/certs/hololive-h3.key
sudo -n test -r "$host_env"
sudo -n test -x "$current_link/bin/healthcheck"
sudo -n test -f "$current_link/youtubejs/src/server.mjs"
require_node_version node

if [[ "$po_expected_presence" == present ]]; then
  po_validate_release "$current_link"
  systemctl is-active --quiet "$po_socket"
  po_issuer_active
  po_wait_ready "$current_link"
  python3 -c 'import json,sys; m=json.load(open(sys.argv[1])); assert (m["source_revision"],m["version"],m.get("architecture") or m.get("go",{}).get("goarch")) == (open(sys.argv[2]).read().strip(),open(sys.argv[3]).read().strip(),"amd64")' \
    "$current_link/manifest.json" "$current_link/po-sandbox/revision" "$current_link/po-sandbox/version"
else
  [[ "$(sudo -n cat "$current_link/rollback-contract/po-unit-presence")" == absent ]]
  sudo -n test ! -e "$po_unit_file"
  sudo -n test ! -e "$po_socket_file"
  [[ "$(systemctl show "$po_service" -p LoadState --value)" == not-found ]]
  [[ "$(systemctl show "$po_socket" -p LoadState --value)" == not-found ]]
fi
systemctl is-active --quiet "$unit"
active_state="$(systemctl show "$unit" -p ActiveState --value)"
sub_state="$(systemctl show "$unit" -p SubState --value)"
environment_files="$(systemctl show "$unit" -p EnvironmentFiles --value)"
[[ "$active_state" == active ]]
[[ "$sub_state" == running ]]
[[ "$environment_files" == *'/etc/stack-secrets/hololive-bot/collector.env'* ]]
[[ "$environment_files" == *"$host_env"* ]]
[[ "$environment_files" != *'compose.env'* ]]

if [[ -n "$change_started_at" ]]; then
  since_epoch="$(date -u -d "$change_started_at" +%s)"
  active_enter="$(systemctl show "$unit" -p ActiveEnterTimestamp --value)"
  active_epoch="$(date -u -d "$active_enter" +%s)"
  [[ "$active_epoch" -ge "$since_epoch" ]]
fi

sudo -n grep -qx 'COLLECTOR_RUNTIME_ALLOWED=true' "$host_env"
sudo -n grep -qx 'POSTGRES_USER=hololive_collector_a' "$host_env"

collector_readiness_fetch() {
  systemctl is-active --quiet "$unit" || return 1
  sudo -n -u hololive env \
    HEALTHCHECK_CA_CERT_FILE=/etc/stack-secrets/hololive-bot/certs/iris-ca.pem \
    HEALTHCHECK_SERVER_NAME=127.0.0.1 \
    "$current_link/bin/healthcheck" --body "https://127.0.0.1:${port}/ready"
}
ready="$(collector_readiness_poll 90 2 collector_readiness_fetch)"
sudo -n -u hololive env \
  HEALTHCHECK_CA_CERT_FILE=/etc/stack-secrets/hololive-bot/certs/iris-ca.pem \
  HEALTHCHECK_SERVER_NAME=127.0.0.1 \
  "$current_link/bin/healthcheck" "https://127.0.0.1:${port}/health" >/dev/null
printf '%s\n' "$ready"
collector_readiness_validate "$ready"
[[ "$(systemctl show "$unit" -p NRestarts --value)" == 0 ]]

if [[ -n "$change_started_at" ]]; then
  journal_since="${change_started_at/T/ }"
  journal_since="${journal_since%Z} UTC"
else
  journal_since="10 minutes ago"
fi
if ! journal_output="$(native_journal "$journal_since" -u "$unit" --no-pager)"; then
  echo "failed to read completion logs for $unit" >&2
  exit 1
fi
grep_status=0
grep -E 'ERR|panic|permission denied|x509|no such file' <<<"$journal_output" >/dev/null || grep_status=$?
if (( grep_status != 1 )); then
  echo 'collector startup journal check failed' >&2
  exit 1
fi
if [[ "$po_expected_presence" == present ]]; then
  po_require_running_without_failure "$journal_since"
fi

echo 'collector AP completion check passed'
REMOTE
  } | ap_remote_bash "$service" "$port" "$CHANGE_STARTED_AT" "$PO_EXPECTED_PRESENCE"
  "${AP_SSH[@]}" "sudo -n python3 - verify-native '$service' '$slot_root/current' '$slot_collector_unit'" \
    < "$tool_root/scripts/deploy/lib/worker-profile-pair.py"
}

run_native_completion_check
