#!/bin/sh
set -eu

usage() {
  echo "usage: $0 --output-dir <abs> --version <non-empty> --revision <40-lower-hex> --target <x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu> --target-cpu <cpu>" >&2
  echo "  optional: --allow-unknown-revision (local/dev only; accepts revision=unknown)" >&2
  echo "  optional: --auditable (embed the dependency list with cargo auditable)" >&2
  exit 2
}

output_dir=
version=
revision=
target=
target_cpu=
allow_unknown=0
auditable=0

while [ $# -gt 0 ]; do
  case "$1" in
    --output-dir|--version|--revision|--target|--target-cpu)
      [ $# -ge 2 ] || usage
      case "$1" in
        --output-dir) output_dir=$2 ;;
        --version) version=$2 ;;
        --revision) revision=$2 ;;
        --target) target=$2 ;;
        --target-cpu) target_cpu=$2 ;;
      esac
      shift 2
      ;;
    --allow-unknown-revision)
      allow_unknown=1
      shift
      ;;
    --auditable)
      auditable=1
      shift
      ;;
    *)
      usage
      ;;
  esac
done

[ -n "${output_dir}" ] && [ -n "${version}" ] && [ -n "${revision}" ] && [ -n "${target}" ] && [ -n "${target_cpu}" ] || usage

case "${output_dir}" in
  /*) ;;
  *)
    echo "output-dir must be an absolute path" >&2
    exit 2
    ;;
esac

case "${version}" in
  *[!A-Za-z0-9._+-]*|'')
    echo "version must contain only ASCII letters, digits, dot, underscore, plus, or hyphen" >&2
    exit 2
    ;;
esac

revision_ok=0
case "${revision}" in
  *[!0-9a-f]*) ;;
  *)
    if [ "${#revision}" -eq 40 ]; then
      revision_ok=1
    fi
    ;;
esac
if [ "${revision_ok}" -eq 0 ] && [ "${allow_unknown}" -eq 1 ] && [ "${revision}" = "unknown" ]; then
  revision_ok=1
fi
if [ "${revision_ok}" -eq 0 ]; then
  echo "revision must be 40 lowercase hex digits" >&2
  exit 2
fi

case "${target}" in
  x86_64-unknown-linux-gnu) architecture=amd64 ;;
  aarch64-unknown-linux-gnu) architecture=arm64 ;;
  *)
    echo "target is unsupported: ${target}" >&2
    exit 2
    ;;
esac

case "${target_cpu}" in
  *[!a-z0-9._-]*|'')
    echo "target-cpu is invalid" >&2
    exit 2
    ;;
esac

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root_dir=$(CDPATH='' cd -- "${script_dir}/../.." && pwd)
[ -f "${root_dir}/hololive/hololive-api/Cargo.toml" ] || {
  echo "hololive-api crate is missing under ${root_dir}" >&2
  exit 1
}

channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "${root_dir}/rust-toolchain.toml")
toolchain=$(cd "${root_dir}" && rustc --version | cut -d ' ' -f 2)
if [ -z "${channel}" ] || [ "${channel}" != "${toolchain}" ]; then
  echo "rust-toolchain.toml selects ${channel:-nothing} but rustc is ${toolchain}" >&2
  exit 1
fi

command -v sha256sum >/dev/null 2>&1 || {
  echo "sha256sum is required" >&2
  exit 1
}
objcopy_bin=${OBJCOPY:-objcopy}
command -v "${objcopy_bin}" >/dev/null 2>&1 || {
  echo "${objcopy_bin} is required" >&2
  exit 1
}
command -v readelf >/dev/null 2>&1 || {
  echo "readelf is required" >&2
  exit 1
}

tmp_dir=$(mktemp -d)
trap 'rm -rf "${tmp_dir}"' EXIT

target_dir=${CARGO_TARGET_DIR:-${root_dir}/target}
lock_sha=$(sha256sum "${root_dir}/Cargo.lock")
lock_sha=${lock_sha%% *}

echo "[api-build] target=${target} target-cpu=${target_cpu} toolchain=${toolchain} version=${version} revision=${revision}"

run_cargo() {
  (
    cd "${root_dir}"
    export HOLOLIVE_BUILD_VERSION="${version}"
    export HOLOLIVE_BUILD_REVISION="${revision}"
    export CARGO_TARGET_DIR="${target_dir}"
    export RUSTFLAGS="-C target-cpu=${target_cpu}"
    if [ "${auditable}" -eq 1 ]; then
      cargo auditable build "$@"
    else
      cargo build "$@"
    fi
  )
}

run_cargo --locked --release --target "${target}" -p hololive-api \
  --bin hololive-api \
  --bin hololive-api-healthcheck \
  --bin source-observation-replay-epoch \
  --bin bot-durable-admin

printf '%s\n' "${lock_sha}" >"${tmp_dir}/cargo-lock.sha256"
release_dir="${target_dir}/${target}/release"

stamp_binary() {
  bin_name=$1
  out_name=$2
  printf 'hololive-api/%s\n' "${bin_name}" >"${tmp_dir}/${out_name}.identity"
  "${objcopy_bin}" --add-section ".hololive.cargo-lock=${tmp_dir}/cargo-lock.sha256" \
    --set-section-flags .hololive.cargo-lock=noload,readonly \
    --add-section ".hololive.bin=${tmp_dir}/${out_name}.identity" \
    --set-section-flags .hololive.bin=noload,readonly \
    "${release_dir}/${bin_name}" "${tmp_dir}/${out_name}"
}

stamp_binary "hololive-api" "hololive-api"
stamp_binary "hololive-api-healthcheck" "healthcheck"
stamp_binary "source-observation-replay-epoch" "source-observation-replay-epoch"
stamp_binary "bot-durable-admin" "bot-durable-admin"

run_cargo --locked --release --target "${target}" -p hololive-api \
  --features deployment-only --bin db-migrate
stamp_binary "db-migrate" "db-migrate"

glibc_max=2.39
for name in hololive-api healthcheck db-migrate source-observation-replay-epoch bot-durable-admin; do
  needs=$(readelf -V --wide "${tmp_dir}/${name}")
  newest=$(printf '%s\n' "${needs}" | sed -n 's/.*Name: GLIBC_\([0-9.]*\).*/\1/p' | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
  [ -n "${newest}" ] || {
    echo "${name} declares no GLIBC version needs" >&2
    exit 1
  }
  highest=$(printf '%s\n%s\n' "${newest}" "${glibc_max}" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
  [ "${highest}" = "${glibc_max}" ] || {
    echo "${name} needs GLIBC_${newest} above ${glibc_max}" >&2
    exit 1
  }
done

install_file() {
  src=$1
  dest=$2
  mode=$3
  dest_dir=$(dirname -- "${dest}")
  mkdir -p "${dest_dir}"
  tmp_dest=$(mktemp "${dest_dir}/.tmp.XXXXXX")
  cp "${src}" "${tmp_dest}"
  chmod "${mode}" "${tmp_dest}"
  mv -f "${tmp_dest}" "${dest}"
}

for name in hololive-api healthcheck db-migrate source-observation-replay-epoch bot-durable-admin; do
  install_file "${tmp_dir}/${name}" "${output_dir}/bin/${name}" 0755
done

sha_for() {
  sum=$(sha256sum "${output_dir}/bin/$1")
  printf '%s' "${sum%% *}"
}

api_sha=$(sha_for hololive-api)
health_sha=$(sha_for healthcheck)
migrate_sha=$(sha_for db-migrate)
replay_sha=$(sha_for source-observation-replay-epoch)
durable_sha=$(sha_for bot-durable-admin)

printf '%s\n' \
  '{' \
  '  "schema_version": 2,' \
  "  \"source_revision\": \"${revision}\"," \
  "  \"version\": \"${version}\"," \
  "  \"architecture\": \"${architecture}\"," \
  '  "rust": {' \
  "    \"toolchain\": \"${toolchain}\"," \
  "    \"target\": \"${target}\"," \
  "    \"target_cpu\": \"${target_cpu}\"," \
  "    \"cargo_lock_sha256\": \"${lock_sha}\"" \
  '  },' \
  '  "binaries": {' \
  '    "bin/hololive-api": {' \
  '      "package": "hololive-api",' \
  '      "bin": "hololive-api"' \
  '    },' \
  '    "bin/healthcheck": {' \
  '      "package": "hololive-api",' \
  '      "bin": "hololive-api-healthcheck"' \
  '    },' \
  '    "bin/db-migrate": {' \
  '      "package": "hololive-api",' \
  '      "bin": "db-migrate"' \
  '    },' \
  '    "bin/source-observation-replay-epoch": {' \
  '      "package": "hololive-api",' \
  '      "bin": "source-observation-replay-epoch"' \
  '    },' \
  '    "bin/bot-durable-admin": {' \
  '      "package": "hololive-api",' \
  '      "bin": "bot-durable-admin"' \
  '    }' \
  '  },' \
  '  "files": {' \
  "    \"bin/hololive-api\": \"${api_sha}\"," \
  "    \"bin/healthcheck\": \"${health_sha}\"," \
  "    \"bin/db-migrate\": \"${migrate_sha}\"," \
  "    \"bin/source-observation-replay-epoch\": \"${replay_sha}\"," \
  "    \"bin/bot-durable-admin\": \"${durable_sha}\"" \
  '  }' \
  '}' >"${tmp_dir}/manifest.json"

{
  printf '%s  %s\n' "${api_sha}" "bin/hololive-api"
  printf '%s  %s\n' "${health_sha}" "bin/healthcheck"
  printf '%s  %s\n' "${migrate_sha}" "bin/db-migrate"
  printf '%s  %s\n' "${replay_sha}" "bin/source-observation-replay-epoch"
  printf '%s  %s\n' "${durable_sha}" "bin/bot-durable-admin"
} >"${tmp_dir}/sha256sums.txt"

install_file "${tmp_dir}/manifest.json" "${output_dir}/manifest.json" 0644
install_file "${tmp_dir}/sha256sums.txt" "${output_dir}/sha256sums.txt" 0644
