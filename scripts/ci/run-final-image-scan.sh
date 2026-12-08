#!/usr/bin/env bash
set -euo pipefail

root_dir="$(git rev-parse --show-toplevel)"
[[ "$#" -le 1 ]] || { echo "usage: $0 [manifest]" >&2; exit 2; }
manifest="${1:-$root_dir/scripts/ci/final-image-scan-manifest.txt}"
. "$root_dir/scripts/ci/final-image-scan-policy.sh"
report_dir="$(mktemp -d "${TMPDIR:-/tmp}/hololive-image-scan.XXXXXX")"
echo "final image scan evidence: $report_dir"

if [[ "$(trivy --version | sed -n 's/^Version: //p')" != "$FINAL_IMAGE_TRIVY_VERSION" ]]; then
  echo "final image scan requires Trivy $FINAL_IMAGE_TRIVY_VERSION" >&2
  exit 1
fi

record_scan() {
  local label="$1" status
  shift
  set +e
  "$@" </dev/null
  status=$?
  set -e
  if (( status != 0 )); then
    echo "scan failed: $label (exit $status)" >&2
    failed=1
  fi
}


scan_image() (
  set -e
  [[ -n "$source" && -n "$platform" && -n "$image" ]] || {
    echo "incomplete final image scan manifest entry" >&2
    exit 1
  }
  scan_args=("${FINAL_IMAGE_TRIVY_ARGS[@]}")
  [[ "$platform" == linux/arm64 ]] || {
    echo "unsupported final image scan platform: $platform" >&2
    exit 1
  }
  case "$source" in
    local)
      metadata="$(podman image inspect --format '{{.Os}}/{{.Architecture}} {{.Id}}' "$image")"
      read -r actual_platform image_id <<< "$metadata"
      [[ -n "$image_id" && "$actual_platform" == "$platform" ]] || {
        echo "final image platform mismatch: $image is $actual_platform, want $platform" >&2
        exit 1
      }
      scan_args+=(--image-src podman --platform "$platform")
      image="$image_id"
      ;;
    *)
      echo "unsupported final image scan source: $source" >&2
      exit 1
      ;;
  esac
  echo "trivy image: $source $platform $image"
  report="$report_dir/$image_index.trivy.json"
  status=0
  trivy "${scan_args[@]}" --format json --output "$report" "$image" || status=$?
  [[ "$status" == 0 || "$status" == 1 ]] || exit "$status"
  jq -e '.SchemaVersion == 2 and (.Results | type == "array" and length > 0)
    and all(.Results[]; (.Target | type == "string") and (.Type | type == "string")
      and (.Vulnerabilities == null or (.Vulnerabilities | type == "array")))' "$report" >/dev/null
  count="$(jq '[.Results[].Vulnerabilities[]?] | length' "$report")"
  if [[ "$status" == 0 && "$count" != 0 || "$status" == 1 && "$count" == 0 ]]; then
    echo "inconsistent Trivy exit/report: $image" >&2
    exit 1
  fi
  if [[ "$count" != 0 ]]; then
    echo "vulnerability finding: $report" >&2
    exit 1
  fi
)

failed=0
image_index=0
while IFS='|' read -r source platform image || [[ -n "$source$platform$image" ]]; do
  [[ -n "$source$platform$image" ]] || continue
  image_index=$((image_index + 1))
  record_scan "$image" scan_image
done <"$manifest"
[[ "$image_index" -gt 0 ]] || { echo "empty final image scan manifest" >&2; exit 1; }
exit "$failed"