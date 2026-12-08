#!/usr/bin/env bash
set -euo pipefail

if (( $# != 1 )); then
    echo "usage: $0 <hololive-api|hololive-alarm-worker|hololive-collector>" >&2
    exit 2
fi

service=$1
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
limits=()
case "${service}" in
    hololive-api | hololive-alarm-worker) ;;
    hololive-collector)
        glibc_max="$(sed -n 's/^AP_GLIBC_MAX=//p' "${ROOT_DIR}/scripts/deploy/ap-hosts/osaka.conf")"
        if [[ ! "${glibc_max}" =~ ^[0-9]+\.[0-9]+$ ]]; then
            echo "scripts/deploy/ap-hosts/osaka.conf has no AP_GLIBC_MAX" >&2
            exit 1
        fi
        limits=(--glibc-max "${glibc_max}")
        ;;
    *)
        echo "unknown release artifact: ${service}" >&2
        exit 2
        ;;
esac

out="$(mktemp -d)"
trap 'rm -rf "${out}"' EXIT
revision="$(git -C "${ROOT_DIR}" rev-parse --verify 'HEAD^{commit}')"
version="${HOLO_BOT_VERSION:-$(git -C "${ROOT_DIR}" rev-parse --short=12 HEAD)}"
target=(--version "${version}" --revision "${revision}" --target x86_64-unknown-linux-gnu --target-cpu x86-64)
sh "${ROOT_DIR}/scripts/build/build-${service}.sh" --output-dir "${out}" "${target[@]}"
sh "${ROOT_DIR}/scripts/build/check-${service}-artifact.sh" "${out}" "${target[@]}" "${limits[@]}"
