import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tomllib
from pathlib import Path

def usage() -> None:
    print(f"usage: {sys.argv[1]} <output-dir> (--service <name> | --package <crate> [--bin <cargo-bin>:<artifact>[:<features>]]...) --version <version> --revision <40-lower-hex> --target <triple> --target-cpu <cpu> [--glibc-max <major.minor>]", file=sys.stderr)
    raise SystemExit(2)


def parse_arguments(args: list[str]) -> tuple[Path, dict[str, str], list[str], bool]:
    options = dict.fromkeys(("--package", "--version", "--revision", "--target", "--target-cpu"), "")
    specs = []
    service = False
    directory = ""
    tokens = iter(args)
    for arg in tokens:
        if arg == "--bin":
            specs.append(next(tokens, ""))
        elif arg in ("--package", "--service"):
            if options["--package"] or not (package := next(tokens, "")):
                usage()
            options["--package"] = package
            service = arg == "--service"
        elif arg in options or arg == "--glibc-max":
            if (value := next(tokens, None)) is None:
                usage()
            options[arg] = value
        elif arg.startswith("-") or directory:
            usage()
        else:
            directory = arg
    partial = bool(specs)
    if not partial:
        with Path(__file__).with_name("rust-artifacts.json").open(encoding="utf-8") as catalog:
            specs = json.load(catalog).get(options["--package"], [])
    elif service:
        usage()
    if not directory or not isinstance(specs, list) or not specs or any(not v for k, v in options.items() if k != "--glibc-max"):
        usage()
    if not Path(directory).is_absolute():
        print("output-dir must be an absolute path", file=sys.stderr)
        raise SystemExit(2)
    return Path(directory), options, specs, partial


output_dir, options, specs, partial = parse_arguments(sys.argv[2:])
package = options["--package"]
expected_version = options["--version"]
expected_revision = options["--revision"]
expected_target = options["--target"]
expected_cpu = options["--target-cpu"]
glibc_max = options.get("--glibc-max", "")
with (Path(__file__).resolve().parents[2] / "rust-toolchain.toml").open("rb") as config:
    toolchain = tomllib.load(config)["toolchain"]["channel"]
binaries = {}
for spec in specs:
    if not isinstance(spec, str) or not re.fullmatch(r"[A-Za-z0-9_-]+:[A-Za-z0-9_-]+(?::[A-Za-z0-9_-]+(?:,[A-Za-z0-9_-]+)*)?", spec):
        usage()
    cargo_bin, rest = spec.split(":", 1)
    artifact, _, features = rest.partition(":")
    if package == "hololive-api" and cargo_bin == "db-migrate" and features != "deployment-only":
        usage()
    name = f"bin/{artifact}"
    if name in binaries:
        usage()
    binaries[name] = {"package": package, "bin": cargo_bin}
    if features:
        binaries[name]["features"] = features
artifact_names = tuple(binaries)

for required in ("manifest.json", "sha256sums.txt", *artifact_names):
    if not (output_dir / required).is_file():
        raise SystemExit(f"artifact file missing: {output_dir / required}")
for name in artifact_names:
    if not os.access(output_dir / name, os.X_OK):
        raise SystemExit(f"binary is not executable: {output_dir / name}")

ARCHITECTURES = {
    "x86_64-unknown-linux-gnu": ("amd64", 0x3E),
    "aarch64-unknown-linux-gnu": ("arm64", 0xB7),
}
LOCK_SECTION = ".hololive.cargo-lock"
IDENTITY_SECTION = ".hololive.bin"


def file_sha256(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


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


def glibc_needs(path: Path) -> list[str]:
    listing = subprocess.run(
        ["readelf", "-V", "--wide", str(path)], check=True, capture_output=True, text=True
    ).stdout
    return sorted(set(re.findall(r"Name: GLIBC_([0-9]+(?:\.[0-9]+)*)", listing)))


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
declared = manifest.get("binaries")
if not isinstance(declared, dict):
    raise SystemExit("invalid binary manifest metadata")
checks = {
    "schema_version": manifest.get("schema_version") == 2,
    "source_revision": manifest.get("source_revision") == expected_revision,
    "version": manifest.get("version") == expected_version,
    "architecture": manifest.get("architecture") == architecture,
    "rust toolchain": rust.get("toolchain") == toolchain,
    "rust target": rust.get("target") == expected_target,
    "rust target_cpu": rust.get("target_cpu") == expected_cpu,
    "binary manifest metadata": all(declared.get(name) == identity for name, identity in binaries.items()) if partial else declared == binaries,
}
errors.extend(name for name, ok in checks.items() if not ok)
lock_sha = rust.get("cargo_lock_sha256")
if not isinstance(lock_sha, str) or not re.fullmatch(r"[0-9a-f]{64}", lock_sha):
    errors.append("cargo_lock_sha256 format")

files = manifest.get("files")
if not isinstance(files, dict) or files.keys() != declared.keys() or not files.keys() >= binaries.keys():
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
    expected_identity = f"{identity['package']}/{identity['bin']}"
    if "features" in identity:
        expected_identity += f":{identity['features']}"
    if embedded(sections, IDENTITY_SECTION) != expected_identity:
        errors.append(f"{name} package identity")
    newest = max((version_tuple(need) for need in glibc_needs(output_dir / name)), default=None)
    if newest is None:
        errors.append(f"{name} GLIBC version scan is empty")
    elif glibc_max and newest > version_tuple(glibc_max):
        errors.append(f"{name} needs GLIBC_{'.'.join(map(str, newest))} above {glibc_max}")

sums_lines = (output_dir / "sha256sums.txt").read_text(encoding="utf-8").splitlines()
if partial:
    sums_ok = sorted(sums_lines) == sorted(f"{digest}  {name}" for name, digest in files.items())
else:
    sums_ok = sums_lines == [f"{actual_hashes[name]}  {name}" for name in artifact_names]
if not sums_ok:
    errors.append("sha256sums.txt")

if errors:
    raise SystemExit(f"{package} artifact disagree: " + ", ".join(errors))
