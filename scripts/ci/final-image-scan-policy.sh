# shellcheck shell=bash
# shellcheck disable=SC2034 # source하는 쪽에서 사용한다.
readonly FINAL_IMAGE_TRIVY_VERSION=0.77.0 \
  FINAL_IMAGE_TRIVY_LINUX_AMD64_SHA256=c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6
# shellcheck disable=SC2034
readonly -a FINAL_IMAGE_TRIVY_ARGS=(
  image
  --config /dev/null
  --ignorefile /dev/null
  --ignore-unfixed=false
  --exit-code 1
  --no-progress
  --scanners vuln
  --severity "UNKNOWN,LOW,MEDIUM,HIGH,CRITICAL"
)
