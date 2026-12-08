#!/bin/sh
set -eu

usage() {
  echo "usage: $0 --package <crate> --bin <cargo-bin>:<artifact>[:<features>]... --output-dir <abs> --version <non-empty> --revision <40-lower-hex> --target <x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu> --target-cpu <cpu>" >&2
  echo "  optional: --allow-unknown-revision (local/dev only; accepts revision=unknown)" >&2
  echo "  optional: --auditable (embed the dependency list with cargo auditable)" >&2
  exit 2
}

package=
specs=
output_dir=
version=
revision=
target=
target_cpu=
allow_unknown=0
auditable=0

while [ $# -gt 0 ]; do
  case "$1" in
    --package|--bin|--output-dir|--version|--revision|--target|--target-cpu)
      [ $# -ge 2 ] || usage
      case "$1" in
        --package) package=$2 ;;
        --bin)
          case "$2" in
            *[!A-Za-z0-9:,_-]*|'') usage ;;
          esac
          specs="${specs} $2"
          ;;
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

[ -n "${package}" ] && [ -n "${specs}" ] && [ -n "${output_dir}" ] && [ -n "${version}" ] && [ -n "${revision}" ] && [ -n "${target}" ] && [ -n "${target_cpu}" ] || usage

case "${package}" in
  *[!a-z0-9-]*) usage ;;
esac

spec_fields() {
  spec_bin=${1%%:*}
  spec_rest=${1#*:}
  [ "${spec_rest}" != "$1" ] || usage
  spec_artifact=${spec_rest%%:*}
  spec_features=
  case "${spec_rest}" in
    *:*) spec_features=${spec_rest#*:} ;;
  esac
  [ -n "${spec_bin}" ] && [ -n "${spec_artifact}" ] || usage
  case "${spec_features}" in
    *:*) usage ;;
  esac
}

artifacts=" "
feature_sets=
for spec in ${specs}; do
  spec_fields "${spec}"
  case "${artifacts}" in
    *" ${spec_artifact} "*) usage ;;
  esac
  artifacts="${artifacts}${spec_artifact} "
  if [ -n "${spec_features}" ]; then
    case " ${feature_sets} " in
      *" ${spec_features} "*) ;;
      *) feature_sets="${feature_sets} ${spec_features}" ;;
    esac
  fi
done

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
[ -f "${root_dir}/hololive/${package}/Cargo.toml" ] || {
  echo "${package} crate is missing under ${root_dir}" >&2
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
printf '%s\n' "${lock_sha}" >"${tmp_dir}/cargo-lock.sha256"
release_dir="${target_dir}/${target}/release"

echo "[${package}-build] target=${target} target-cpu=${target_cpu} toolchain=${toolchain} version=${version} revision=${revision}"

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

stamp_binary() {
  printf '%s/%s\n' "${package}" "${spec_bin}" >"${tmp_dir}/${spec_artifact}.identity"
  "${objcopy_bin}" --add-section ".hololive.cargo-lock=${tmp_dir}/cargo-lock.sha256" \
    --set-section-flags .hololive.cargo-lock=noload,readonly \
    --add-section ".hololive.bin=${tmp_dir}/${spec_artifact}.identity" \
    --set-section-flags .hololive.bin=noload,readonly \
    "${release_dir}/${spec_bin}" "${tmp_dir}/${spec_artifact}"
}

build_feature_set() {
  group=$1
  set --
  for spec in ${specs}; do
    spec_fields "${spec}"
    if [ "${spec_features}" = "${group}" ]; then
      set -- "$@" --bin "${spec_bin}"
    fi
  done
  [ $# -gt 0 ] || return 0
  if [ -n "${group}" ]; then
    set -- --features "${group}" "$@"
  fi
  run_cargo --locked --release --target "${target}" -p "${package}" "$@"
  for spec in ${specs}; do
    spec_fields "${spec}"
    if [ "${spec_features}" = "${group}" ]; then
      stamp_binary
    fi
  done
}

build_feature_set ""
for feature_set in ${feature_sets}; do
  build_feature_set "${feature_set}"
done

glibc_max=2.39
for spec in ${specs}; do
  spec_fields "${spec}"
  needs=$(readelf -V --wide "${tmp_dir}/${spec_artifact}")
  newest=$(printf '%s\n' "${needs}" | sed -n 's/.*Name: GLIBC_\([0-9.]*\).*/\1/p' | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
  [ -n "${newest}" ] || {
    echo "${spec_artifact} declares no GLIBC version needs" >&2
    exit 1
  }
  highest=$(printf '%s\n%s\n' "${newest}" "${glibc_max}" | sort -t. -k1,1n -k2,2n -k3,3n | tail -n 1)
  [ "${highest}" = "${glibc_max}" ] || {
    echo "${spec_artifact} needs GLIBC_${newest} above ${glibc_max}" >&2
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

binaries_json=
files_json=
separator=
: >"${tmp_dir}/sha256sums.txt"
for spec in ${specs}; do
  spec_fields "${spec}"
  install_file "${tmp_dir}/${spec_artifact}" "${output_dir}/bin/${spec_artifact}" 0755
  sum=$(sha256sum "${output_dir}/bin/${spec_artifact}")
  sum=${sum%% *}
  binaries_json="${binaries_json}${separator}
    \"bin/${spec_artifact}\": {
      \"package\": \"${package}\",
      \"bin\": \"${spec_bin}\"
    }"
  files_json="${files_json}${separator}
    \"bin/${spec_artifact}\": \"${sum}\""
  printf '%s  %s\n' "${sum}" "bin/${spec_artifact}" >>"${tmp_dir}/sha256sums.txt"
  separator=,
done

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
  "  \"binaries\": {${binaries_json}" \
  '  },' \
  "  \"files\": {${files_json}" \
  '  }' \
  '}' >"${tmp_dir}/manifest.json"

install_file "${tmp_dir}/manifest.json" "${output_dir}/manifest.json" 0644
install_file "${tmp_dir}/sha256sums.txt" "${output_dir}/sha256sums.txt" 0644
