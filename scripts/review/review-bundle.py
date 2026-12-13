from __future__ import annotations

import fnmatch
import hashlib
import os
import stat
import subprocess
import sys
import tarfile
import tempfile
from datetime import UTC, datetime
from pathlib import Path

root_dir = Path(__file__).resolve().parents[2]
manifest_relpath = "BUNDLE_MANIFEST.txt"

LEGACY_BUNDLE_EXCLUDES = [
    ".git",
    ".worktrees",
    ".tasklists",
    ".runlogs",
    ".codex",
    ".claude",
    ".serena",
    ".gemini",
    "artifacts",
    "logs",
    "node_modules",
    "dist",
    "coverage",
    "*.tar.gz",
    "BUNDLE_MANIFEST.txt",
    ".idea",
    ".vscode",
    ".omc",
]

V1_BUNDLE_EXCLUDES = [
    ".git",
    ".worktrees",
    ".tasklists",
    ".runlogs",
    ".codex",
    ".claude",
    ".serena",
    ".gemini",
    "artifacts",
    "backups",
    "data",
    "logs",
    "runtime-config",
    ".env",
    ".env.*",
    "**/.env",
    "**/.env.*",
    "*.key",
    "*.key.*",
    "*.pem",
    "*.pem.*",
    "node_modules",
    "dist",
    "coverage",
    "*.tar.gz",
    "BUNDLE_MANIFEST.txt",
    ".idea",
    ".vscode",
    ".omc",
]

def fail(message: str) -> None:
    print(f"FAIL: {message}", file=sys.stderr)
    raise SystemExit(1)

def git_output(*args: str) -> str:
    return subprocess.check_output(
        ["git", "-C", str(root_dir), *args],
        text=True,
        stderr=subprocess.DEVNULL,
    ).strip()

def git_paths(*args: str) -> list[str]:
    output = subprocess.check_output(
        ["git", "-C", str(root_dir), *args],
        stderr=subprocess.DEVNULL,
    )
    if not output:
        return []
    return [path.decode("utf-8") for path in output.rstrip(b"\0").split(b"\0")]

def is_legacy_excluded_path(path: str) -> bool:
    exact_prefixes = (
        ".git",
        ".worktrees",
        ".tasklists",
        ".runlogs",
        ".codex",
        ".claude",
        ".serena",
        ".gemini",
        "artifacts",
        "logs",
        "node_modules",
        "dist",
        "coverage",
    )
    local_metadata = (".idea", ".vscode", ".omc")
    if any(path == item or path.startswith(f"{item}/") for item in exact_prefixes):
        return True
    if path == manifest_relpath:
        return True
    if fnmatch.fnmatchcase(path, "*.tar.gz"):
        return True
    return any(
        path == item
        or path.startswith(f"{item}/")
        or path.endswith(f"/{item}")
        or f"/{item}/" in path
        for item in local_metadata
    )

def is_v1_excluded_path(path: str) -> bool:
    parts = path.split("/")
    root_prefixes = (
        ".git",
        ".worktrees",
        ".tasklists",
        ".runlogs",
        ".codex",
        ".claude",
        ".serena",
        ".gemini",
        "artifacts",
        "backups",
        "data",
        "logs",
        "runtime-config",
    )
    nested_dirs = ("node_modules", "dist", "coverage", ".idea", ".vscode", ".omc")
    if path == manifest_relpath:
        return True
    if parts[0] in root_prefixes:
        return True
    if any(part in nested_dirs for part in parts):
        return True
    if any(part == ".env" or part.startswith(".env.") for part in parts):
        return True
    if path.endswith(".key") or ".key." in path:
        return True
    if path.endswith(".pem") or ".pem." in path:
        return True
    return fnmatch.fnmatchcase(path, "*.tar.gz")

def validate_path(path: str) -> None:
    if not path or path.startswith("/"):
        fail(f"unsafe tar member path before extraction: {path}")
    if "\n" in path or "\r" in path:
        fail(f"unsafe tar member path before extraction: {path}")
    parts = path.split("/")
    if any(part in ("", ".", "..") for part in parts):
        fail(f"unsafe tar member path before extraction: {path}")


def read_members(archive_path: Path) -> list[str]:
    seen = set()
    try:
        with tarfile.open(archive_path, "r:gz") as archive:
            for member in archive:
                validate_path(member.name)
                if member.name in seen:
                    fail(f"duplicate tar member before extraction: {member.name}")
                if member.mode & stat.S_ISUID:
                    fail(f"unsafe tar member mode before extraction: {member.name}")
                if not member.isfile():
                    fail(f"unsafe tar member type before extraction: {member.name}")
                seen.add(member.name)
    except tarfile.TarError as exc:
        fail(f"cannot inspect tar before extraction: {exc}")
    if manifest_relpath not in seen:
        fail("bundle manifest missing")
    return sorted(seen)

def parse_manifest_lines(lines: list[str]) -> tuple[dict[str, str], list[str]]:
    fields: dict[str, str] = {}
    file_lines: list[str] = []
    in_files = False
    for line in lines:
        if in_files:
            file_lines.append(line)
            continue
        if line == "files:":
            in_files = True
            continue
        if ": " in line:
            key, value = line.split(": ", 1)
            fields[key] = value
    return fields, file_lines if in_files else []

def read_manifest(extract_dir: Path) -> tuple[dict[str, str], list[str]]:
    manifest_path = extract_dir / manifest_relpath
    if not manifest_path.is_file() or manifest_path.is_symlink():
        fail("bundle manifest missing")
    return parse_manifest_lines(manifest_path.read_text(encoding="utf-8").splitlines())

def sha256_file(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()

def payload_path(extract_dir: Path, path: str) -> Path:
    candidate = extract_dir / path
    if not candidate.is_file() or candidate.is_symlink():
        fail(f"bundle member is not a regular file after extraction: {path}")
    return candidate

def parse_manifest_hash_entries(
    file_lines: list[str],
    expected_count: int | None,
    source_label: str,
) -> dict[str, str]:
    manifest_hashes: dict[str, str] = {}
    for line in file_lines:
        if not line:
            continue
        digest, separator, path = line.partition("  ")
        if not separator or len(digest) != 64 or any(char not in "0123456789abcdef" for char in digest):
            fail(f"invalid {source_label} file entry: {line}")
        if path == manifest_relpath:
            fail(f"{source_label} must not list itself")
        if path in manifest_hashes:
            fail(f"duplicate {source_label} file entry: {path}")
        manifest_hashes[path] = digest

    if expected_count is not None and expected_count != len(manifest_hashes):
        fail(f"{source_label} file_count mismatch: expected {expected_count}, got {len(manifest_hashes)}")
    return manifest_hashes

def source_files(allowlist: str = "") -> list[str]:
    paths = set(git_paths("ls-files", "-z", "--cached"))
    extra = set()
    if allowlist:
        path = Path(allowlist)
        if not path.is_file():
            fail(f"allowlist file not found: {allowlist}")
        for line in path.read_bytes().decode().split("\n"):
            if line and not line.startswith("#"):
                extra.add(line.removeprefix("./"))

    selected = []
    for name in sorted(paths | extra):
        validate_path(name)
        current = root_dir
        for part in Path(name).parts[:-1]:
            current /= part
            if current.is_symlink():
                fail(f"current checkout tracked path has a symlink component: {name}")
        if is_v1_excluded_path(name):
            continue
        source = root_dir / name
        if allowlist and name not in extra and not source.is_symlink() and not source.exists():
            continue
        if source.is_symlink() or not source.is_file():
            fail(f"current checkout source file is unsafe or missing: {name}")
        selected.append(name)
    return selected


def full_files(include_untracked: bool) -> list[str]:
    paths = set(git_paths("ls-files", "-z", "--cached"))
    if include_untracked:
        paths.update(git_paths("ls-files", "-z", "--others", "--exclude-standard"))
    return sorted(path for path in paths if not is_legacy_excluded_path(path) and (root_dir / path).exists())


def read_trusted_reference_hashes(trusted_reference_path: Path) -> dict[str, str]:
    if not trusted_reference_path.is_file() or trusted_reference_path.is_symlink():
        fail(f"trusted reference not found: {trusted_reference_path}")

    lines = trusted_reference_path.read_text(encoding="utf-8").splitlines()
    fields, file_lines = parse_manifest_lines(lines)
    if fields.get("format") == "hololive-review-bundle-v1":
        try:
            reference_count = int(fields["file_count"])
        except (KeyError, ValueError) as exc:
            raise SystemExit("FAIL: invalid trusted manifest file_count") from exc
        return parse_manifest_hash_entries(file_lines, reference_count, "trusted manifest")

    hashes: dict[str, str] = {}
    for line in lines:
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 1)
        if len(parts) != 2:
            fail(f"invalid trusted checksum entry: {line}")
        digest, path = parts
        if len(digest) != 64 or any(char not in "0123456789abcdef" for char in digest):
            fail(f"invalid trusted checksum entry: {line}")
        if path == manifest_relpath:
            fail("trusted checksum must not list bundle manifest")
        if path in hashes:
            fail(f"duplicate trusted checksum entry: {path}")
        hashes[path] = digest
    if not hashes:
        fail("trusted reference has no file checksums")
    return hashes

def compare_hash_sets(actual: dict[str, str], expected: dict[str, str], expected_label: str) -> None:
    actual_paths = sorted(actual)
    expected_paths = sorted(expected)
    if actual_paths != expected_paths:
        if expected_label == "current checkout":
            fail("bundle contents differ from current checkout export policy")
        fail(f"bundle contents differ from {expected_label}")

    for path in expected_paths:
        if actual[path] != expected[path]:
            if expected_label == "current checkout":
                fail(f"bundle file contents differ from current checkout: {path}")
            fail(f"bundle file contents differ from {expected_label}: {path}")

def validate_v1_manifest(
    members: list[str], fields: dict[str, str], file_lines: list[str],
    extract_dir: Path, trusted_reference_path: Path | None,
) -> str:
    required = {
        "format",
        "mode",
        "policy",
        "tracked_only",
        "allowlist_file",
        "file_count",
        "excluded_patterns",
    }
    missing = sorted(required - fields.keys())
    if missing:
        fail(f"bundle manifest schema drift: {', '.join(missing)} missing")
    if fields["format"] != "hololive-review-bundle-v1":
        fail(f"unsupported bundle manifest format: {fields['format']}")
    if fields["mode"] != "source":
        fail(f"unsupported bundle mode: {fields['mode']}")
    if fields["policy"] not in {"tracked-only", "tracked-plus-allowlist"}:
        fail(f"unsupported bundle policy: {fields['policy']}")
    if fields["policy"] == "tracked-only" and fields["tracked_only"] != "true":
        fail(f"invalid tracked_only value: {fields['tracked_only']}")
    if fields["policy"] == "tracked-plus-allowlist" and fields["tracked_only"] != "false":
        fail(f"invalid tracked_only value: {fields['tracked_only']}")
    if fields["excluded_patterns"] != ",".join(V1_BUNDLE_EXCLUDES):
        fail("bundle manifest excluded_patterns drift")

    payload_members = sorted(path for path in members if path != manifest_relpath)
    for path in payload_members:
        if is_v1_excluded_path(path):
            fail(f"excluded path found in bundle: {path}")

    try:
        manifest_count = int(fields["file_count"])
    except ValueError as exc:
        raise SystemExit(f"FAIL: invalid bundle manifest file_count: {fields['file_count']}") from exc
    if manifest_count != len(payload_members):
        fail(f"bundle manifest file_count mismatch: expected {manifest_count}, got {len(payload_members)}")

    manifest_hashes = parse_manifest_hash_entries(file_lines, manifest_count, "bundle manifest")
    if sorted(manifest_hashes) != payload_members:
        fail("bundle contents differ from manifest file set")

    actual_hashes = {name: sha256_file(payload_path(extract_dir, name)) for name in payload_members}
    compare_hash_sets(actual_hashes, manifest_hashes, "manifest")

    if trusted_reference_path is None:
        if fields["policy"] != "tracked-only":
            fail("trusted manifest required for non-tracked-only bundle verification")
        expected_hashes = {name: sha256_file(root_dir / name) for name in source_files()}
        expected_label = "current checkout"
    else:
        expected_hashes = read_trusted_reference_hashes(trusted_reference_path)
        expected_label = "trusted reference"
    compare_hash_sets(actual_hashes, expected_hashes, expected_label)
    return expected_label

def legacy_content_sha256(base_dir: Path, paths: list[str]) -> str:
    outer = hashlib.sha256()
    for path in paths:
        digest = sha256_file(base_dir / path)
        outer.update(f"{digest}  {path}\n".encode("utf-8"))
    return outer.hexdigest()

def validate_legacy_manifest(extract_dir: Path, members: list[str], fields: dict[str, str]) -> None:
    required = {
        "mode",
        "tracked_only",
        "branch",
        "commit",
        "included_files",
        "excluded_patterns",
        "content_sha256",
    }
    missing = sorted(required - fields.keys())
    if missing:
        fail(f"bundle manifest schema drift: {', '.join(missing)} missing")
    if fields["mode"] != "full":
        fail(f"unsupported bundle mode: {fields['mode']}")

    expected_excluded_patterns = ",".join(LEGACY_BUNDLE_EXCLUDES)
    if fields["excluded_patterns"] != expected_excluded_patterns:
        fail("bundle manifest excluded_patterns drift")
    if fields["commit"] != git_output("rev-parse", "HEAD"):
        fail("bundle manifest commit does not match current checkout")
    if fields["branch"] != git_output("rev-parse", "--abbrev-ref", "HEAD"):
        fail("bundle manifest branch does not match current checkout")

    if fields["tracked_only"] not in {"true", "false"}:
        fail(f"invalid tracked_only value: {fields['tracked_only']}")
    expected_files = full_files(fields["tracked_only"] == "false")
    actual_files = sorted(path for path in members if path != manifest_relpath)

    for path in actual_files:
        if is_legacy_excluded_path(path):
            fail(f"excluded path found in bundle: {path}")

    if fields["included_files"] != str(len(actual_files)):
        fail(f"bundle manifest included_files mismatch: expected {fields['included_files']}, got {len(actual_files)}")
    if expected_files != actual_files:
        fail("bundle contents differ from current checkout export policy")

    expected_content_sha256 = legacy_content_sha256(root_dir, expected_files)
    actual_content_sha256 = legacy_content_sha256(extract_dir, actual_files)
    if fields["content_sha256"] != expected_content_sha256:
        fail("bundle manifest content_sha256 does not match current checkout")
    if fields["content_sha256"] != actual_content_sha256:
        fail("bundle file contents differ from manifest content hash")

def verify(archive: Path, reference: Path | None) -> None:
    members = read_members(archive)
    with tempfile.TemporaryDirectory() as work:
        extract_dir = Path(work)
        subprocess.run([
            "tar", "--extract", "--gzip", "--file", archive, "--directory", extract_dir,
            "--no-same-owner", "--no-same-permissions",
        ], check=True)
        fields, file_lines = read_manifest(extract_dir)
        if fields.get("format") == "hololive-review-bundle-v1":
            label = validate_v1_manifest(members, fields, file_lines, extract_dir, reference)
        else:
            validate_legacy_manifest(extract_dir, members, fields)
            label = "in-repo export policy"
    print(f"OK: full bundle matches manifest and {label}")


def export(mode: str, directory: str = "", allowlist: str = "") -> None:
    output = root_dir / (directory or "artifacts/review")
    output.mkdir(parents=True, exist_ok=True)
    now = datetime.now(UTC)
    metadata = [
        f"generated_at: {now:%Y-%m-%dT%H:%M:%SZ}",
        f"branch: {git_output('rev-parse', '--abbrev-ref', 'HEAD')}",
        f"commit: {git_output('rev-parse', 'HEAD')}",
    ]
    if mode == "source":
        prefix = "hololive-bot-source"
        paths = source_files(allowlist)
        lines = [
            "format: hololive-review-bundle-v1",
            "mode: source",
            f"policy: {'tracked-plus-allowlist' if allowlist else 'tracked-only'}",
            f"tracked_only: {str(not allowlist).lower()}",
            f"allowlist_file: {allowlist or '<none>'}",
            *metadata,
            f"file_count: {len(paths)}",
            f"excluded_patterns: {','.join(V1_BUNDLE_EXCLUDES)}",
            "files:",
        ]
        lines.extend(f"{sha256_file(root_dir / name)}  {name}" for name in paths)
    else:
        prefix = "hololive-bot-review-bundle-full"
        include_untracked = os.environ.get("INCLUDE_UNTRACKED") == "true"
        paths = full_files(include_untracked)
        lines = [
            f"repo_root: {root_dir}",
            "mode: full",
            f"tracked_only: {str(not include_untracked).lower()}",
            *metadata,
            f"included_files: {len(paths)}",
            f"excluded_patterns: {','.join(LEGACY_BUNDLE_EXCLUDES)}",
            f"content_sha256: {legacy_content_sha256(root_dir, paths)}",
        ]

    destination = output / f"{prefix}-{now:%Y%m%dT%H%M%SZ}.tar.gz"
    with tempfile.TemporaryDirectory(dir=output) as work:
        manifest = Path(work) / manifest_relpath
        manifest.write_text("\n".join(lines) + "\n", encoding="utf-8")
        archive = Path(work) / destination.name
        subprocess.run([
            "tar", "--create", "--gzip", "--file", archive, "--directory", root_dir,
            "--no-recursion", "--null", "--files-from=-", "--directory", work, manifest_relpath,
        ], input=b"".join(name.encode() + b"\0" for name in paths), check=True)
        if mode == "source":
            verify(archive, manifest if allowlist else None)
        archive.replace(destination)
    print(destination)


if sys.argv[1] == "verify":
    verify(Path(sys.argv[2]), Path(sys.argv[3]) if len(sys.argv) > 3 and sys.argv[3] else None)
elif sys.argv[1] in {"source", "full"}:
    export(sys.argv[1], *sys.argv[2:])
else:
    sys.exit(2)
