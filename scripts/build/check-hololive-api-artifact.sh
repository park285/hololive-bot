#!/bin/sh
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH='' cd -- "${script_dir}/../.." && pwd)
if [ -z "${CI_PYTHON_BIN:-}" ]; then
  CI_PYTHON_BIN=$("${repo_root}/scripts/ci/python-runner.sh" --print-interpreter)
  CI_PYTHON_RUNTIME_ROOT=${repo_root}
fi
if [ "${CI_PYTHON_RUNTIME_ROOT:-}" != "${repo_root}" ] || [ ! -f "${CI_PYTHON_BIN}" ] || [ ! -x "${CI_PYTHON_BIN}" ]; then
  echo "python-runtime: selected interpreter does not belong to this repository" >&2
  exit 1
fi
actual_python_version=$("${CI_PYTHON_BIN}" -I -S -c 'import platform; print(platform.python_version())')
if [ "${actual_python_version}" != "3.15.2" ]; then
  echo "python-runtime: expected Python 3.15.2, got ${actual_python_version:-unknown}" >&2
  exit 1
fi
export CI_PYTHON_BIN CI_PYTHON_RUNTIME_ROOT

usage() {
  echo "usage: $0 <output-dir> --version <version> --revision <40-lower-hex> --target <triple> --target-cpu <cpu> [--glibc-max <major.minor>]" >&2
  exit 2
}

[ $# -eq 9 ] || [ $# -eq 11 ] || usage
output_dir=$1
shift
expected_version=
expected_revision=
expected_target=
expected_cpu=
glibc_max=
while [ $# -gt 0 ]; do
  case "$1" in
    --version) expected_version=$2 ;;
    --revision) expected_revision=$2 ;;
    --target) expected_target=$2 ;;
    --target-cpu) expected_cpu=$2 ;;
    --glibc-max) glibc_max=$2 ;;
    *) usage ;;
  esac
  shift 2
done

case "${output_dir}" in
  /*) ;;
  *)
    echo "output-dir must be an absolute path" >&2
    exit 2
    ;;
esac

binaries="bin/hololive-api bin/healthcheck bin/db-migrate bin/source-observation-replay-epoch bin/bot-durable-admin"
for required in manifest.json sha256sums.txt ${binaries}; do
  [ -f "${output_dir}/${required}" ] || {
    echo "artifact file missing: ${output_dir}/${required}" >&2
    exit 1
  }
done
for binary in ${binaries}; do
  [ -x "${output_dir}/${binary}" ] || { echo "binary is not executable: ${output_dir}/${binary}" >&2; exit 1; }
done

glibc_for() {
  readelf -V --wide "${output_dir}/$1" | sed -n 's/.*Name: GLIBC_\([0-9.]*\).*/\1/p' | sort -u | tr '\n' ' '
}

api_glibc=$(glibc_for bin/hololive-api)
health_glibc=$(glibc_for bin/healthcheck)
migrate_glibc=$(glibc_for bin/db-migrate)
replay_glibc=$(glibc_for bin/source-observation-replay-epoch)
durable_glibc=$(glibc_for bin/bot-durable-admin)
toolchain=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "${repo_root}/rust-toolchain.toml")

"${CI_PYTHON_BIN}" - \
  "${output_dir}" "${expected_version}" "${expected_revision}" \
  "${expected_target}" "${expected_cpu}" "${glibc_max}" "${toolchain}" \
  "${api_glibc}" "${health_glibc}" "${migrate_glibc}" "${replay_glibc}" "${durable_glibc}" <<'PY'
import hashlib
import json
import re
import struct
import sys
from pathlib import Path

output_dir = Path(sys.argv[1])
expected_version, expected_revision, expected_target, expected_cpu = sys.argv[2:6]
glibc_max, toolchain = sys.argv[6:8]
artifact_names = (
    "bin/hololive-api",
    "bin/healthcheck",
    "bin/db-migrate",
    "bin/source-observation-replay-epoch",
    "bin/bot-durable-admin",
)
glibc_needs = {name: sys.argv[8 + idx].split() for idx, name in enumerate(artifact_names)}

ARCHITECTURES = {
    "x86_64-unknown-linux-gnu": ("amd64", 0x3E),
    "aarch64-unknown-linux-gnu": ("arm64", 0xB7),
}
LOCK_SECTION = ".hololive.cargo-lock"
IDENTITY_SECTION = ".hololive.bin"


def file_sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def elf_machine_and_sections(data: bytes) -> tuple[int, dict[str, bytes]]:
    if data[:4] != b"\x7fELF" or data[4] != 2 or data[5] != 1:
        raise ValueError("not a little-endian ELF64 file")
    machine = struct.unpack_from("<H", data, 18)[0]
    shoff = struct.unpack_from("<Q", data, 40)[0]
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 58)
    headers = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + index * shentsize) for index in range(shnum)]
    names_offset = headers[shstrndx][4]
    sections = {}
    for name, _, _, _, offset, size, *_ in headers:
        end = data.index(b"\0", names_offset + name)
        label = data[names_offset + name:end].decode()
        if label in (LOCK_SECTION, IDENTITY_SECTION):
            sections[label] = data[offset:offset + size]
    return machine, sections


def embedded(sections: dict[str, bytes], name: str) -> str | None:
    value = sections.get(name)
    return None if value is None else value.decode(errors="replace").strip()


def version_tuple(text: str) -> tuple[int, ...]:
    return tuple(int(part) for part in text.split("."))


errors: list[str] = []
manifest = json.loads((output_dir / "manifest.json").read_text(encoding="utf-8"))
architecture, machine = ARCHITECTURES.get(expected_target, ("", -1))
if not architecture:
    errors.append("expected target")
if not re.fullmatch(r"[0-9a-f]{40}", expected_revision):
    errors.append("expected revision format")
if glibc_max and not re.fullmatch(r"[0-9]+\.[0-9]+", glibc_max):
    errors.append("glibc-max format")
rust = manifest.get("rust") if isinstance(manifest.get("rust"), dict) else {}
binaries = {
    "bin/hololive-api": {"package": "hololive-api", "bin": "hololive-api"},
    "bin/healthcheck": {"package": "hololive-api", "bin": "hololive-api-healthcheck"},
    "bin/db-migrate": {"package": "hololive-api", "bin": "db-migrate"},
    "bin/source-observation-replay-epoch": {
        "package": "hololive-api",
        "bin": "source-observation-replay-epoch",
    },
    "bin/bot-durable-admin": {"package": "hololive-api", "bin": "bot-durable-admin"},
}
checks = {
    "schema_version": manifest.get("schema_version") == 2,
    "source_revision": manifest.get("source_revision") == expected_revision,
    "version": manifest.get("version") == expected_version,
    "architecture": manifest.get("architecture") == architecture,
    "rust toolchain": rust.get("toolchain") == toolchain,
    "rust target": rust.get("target") == expected_target,
    "rust target_cpu": rust.get("target_cpu") == expected_cpu,
    "binary manifest metadata": manifest.get("binaries") == binaries,
}
errors.extend(name for name, ok in checks.items() if not ok)
lock_sha = rust.get("cargo_lock_sha256")
if not isinstance(lock_sha, str) or not re.fullmatch(r"[0-9a-f]{64}", lock_sha):
    errors.append("cargo_lock_sha256 format")

files = manifest.get("files")
if not isinstance(files, dict) or set(files) != set(artifact_names):
    errors.append("manifest file set")
    files = {}
actual_hashes = {name: file_sha256(output_dir / name) for name in artifact_names}
for name, actual in actual_hashes.items():
    if files.get(name) != actual:
        errors.append(f"{name} manifest checksum")
    data = (output_dir / name).read_bytes()
    try:
        found_machine, sections = elf_machine_and_sections(data)
    except (ValueError, struct.error, IndexError) as error:
        errors.append(f"{name} ELF: {error}")
        continue
    if found_machine != machine:
        errors.append(f"{name} ELF machine")
    if embedded(sections, LOCK_SECTION) != lock_sha:
        errors.append(f"{name} embedded Cargo.lock hash")
    identity = binaries[name]
    if embedded(sections, IDENTITY_SECTION) != f"{identity['package']}/{identity['bin']}":
        errors.append(f"{name} package identity")
    if glibc_max:
        newest = max((version_tuple(need) for need in glibc_needs[name]), default=(0,))
        if newest > version_tuple(glibc_max):
            errors.append(f"{name} needs GLIBC_{'.'.join(map(str, newest))} above {glibc_max}")

sums_lines = (output_dir / "sha256sums.txt").read_text(encoding="utf-8").splitlines()
if sums_lines != [f"{actual_hashes[name]}  {name}" for name in artifact_names]:
    errors.append("sha256sums.txt")

if errors:
    raise SystemExit("api artifact disagree: " + ", ".join(errors))
PY
