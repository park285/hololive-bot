#!/usr/bin/env python3
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "scripts/build/po-sandbox-manifest.py"
VERIFIER = ROOT / "scripts/deploy/lib/po-sandbox-image.sh"
REVISION = "b" * 40
INSPECT_FORMAT = '{{index .Config.Labels "org.opencontainers.image.revision"}} {{.Os}}/{{.Architecture}} {{.Id}}'


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


class ImageIdentityTests(unittest.TestCase):
    def archive(self, directory):
        config = json.dumps({"architecture": "arm64", "os": "linux"}).encode()
        config_id = digest(config)
        entries = {
            "manifest.json": json.dumps([{"Config": config_id[7:] + ".json", "RepoTags": ["localhost/x:prod"],
                                          "Layers": []}]).encode(),
            config_id[7:] + ".json": config,
        }
        archive = Path(directory) / "image.tar"
        with tarfile.open(archive, "w") as target:
            for name, data in entries.items():
                member = tarfile.TarInfo(name)
                member.size = len(data)
                target.addfile(member, io.BytesIO(data))
        return archive, config_id

    def export_ids(self, archive, image_id):
        return subprocess.run([sys.executable, "-B", str(MANIFEST), "image-ids", str(archive), image_id],
                              capture_output=True, text=True, timeout=10)

    def matches(self, actual, expected):
        return subprocess.run(["bash", "-uc", 'source "$1"; po_image_id_matches "$2" "$3"',
                               "identity-test", str(VERIFIER), actual, expected],
                              capture_output=True, text=True, timeout=10).returncode == 0

    def verify_loaded(self, reported_id, recorded):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "bin").mkdir()
            (root / "bin/sudo").write_text('#!/bin/sh\n[ "$1" != -n ] || shift\nexec "$@"\n')
            (root / "bin" / "podman").write_text(
                '#!/bin/sh\ncase "$4" in\n'
                f"  '{INSPECT_FORMAT}') echo {REVISION} linux/arm64 {reported_id} ;;\n"
                "  *) exit 2 ;;\nesac\n")
            for name in ("sudo", "podman"):
                (root / "bin" / name).chmod(0o755)
            (root / "manifest.json").write_text(json.dumps({"schema_version": 1, "source_revision": REVISION,
                                                            "architecture": "arm64"}))
            (root / "image-id").write_text(recorded + "\n")
            return subprocess.run(["bash", "-uc", 'source "$1"; po_verify_image image:prod "$2" "$3" arm64 "$4"',
                                   "verify-test", str(VERIFIER), str(root / "manifest.json"), REVISION,
                                   str(root / "image-id")],
                                  env=dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}"),
                                  capture_output=True, text=True, timeout=10)

    def test_podman_archive_identity_is_its_config_digest(self):
        with tempfile.TemporaryDirectory() as directory:
            archive, config_id = self.archive(directory)
            result = self.export_ids(archive, config_id)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [config_id])
        self.assertTrue(self.matches(config_id, result.stdout.strip()))
        self.assertFalse(self.matches("sha256:" + "f" * 64, result.stdout.strip()))

    def test_identity_that_is_not_the_archive_config_is_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            archive, _ = self.archive(directory)
            result = self.export_ids(archive, "sha256:" + "0" * 64)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("config digest differs", result.stderr)

    def test_podman_loaded_identity_gains_the_sha256_prefix(self):
        recorded = "sha256:" + "a" * 64
        self.assertEqual(self.verify_loaded("a" * 64, recorded).returncode, 0)
        result = self.verify_loaded("b" * 64, recorded)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("differs from reviewed kapu artifact", result.stderr)

    def test_identity_rejects_malformed_or_extra_entries(self):
        recorded = "sha256:" + "a" * 64
        for expected in ["", "invalid", recorded + "\n" + "sha256:" + "c" * 64]:
            with self.subTest(expected=expected):
                self.assertFalse(self.matches(recorded, expected))


def elf(program_types):
    header = bytearray(64)
    header[:6] = b"\x7fELF\x02\x01"
    header[0x20:0x28] = (64).to_bytes(8, "little")
    header[0x36:0x38] = (56).to_bytes(2, "little")
    header[0x38:0x3A] = len(program_types).to_bytes(2, "little")
    for program_type in program_types:
        header += program_type.to_bytes(4, "little") + bytes(52)
    return bytes(header)


class RootfsManifestTests(unittest.TestCase):
    def create(self, broker):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "rootfs"
            for name in ("app/bin/po-broker", "usr/local/bin/node", "app/po-sandbox/src/worker.mjs",
                         "app/po-sandbox/package.json", "app/po-sandbox/package-lock.json"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(b"")
            (root / "app/bin/po-broker").write_bytes(broker)
            (root / "run/hololive-youtube-po").mkdir(parents=True)
            (root / "run/hololive-youtube-po").chmod(0o770)
            (root / "tmp").mkdir()
            (root / "tmp").chmod(0o1777)
            return subprocess.run([sys.executable, "-B", str(MANIFEST), "create", str(root),
                                   str(Path(directory) / "rootfs-manifest.json"), REVISION, "amd64"],
                                  capture_output=True, text=True, timeout=10)

    def test_static_broker_is_accepted(self):
        result = self.create(elf([6, 1, 1, 7]))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_broker_with_a_program_interpreter_is_rejected(self):
        result = self.create(elf([6, 3, 1, 2]))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("statically linked", result.stderr)

    def test_broker_that_is_not_an_elf_executable_is_rejected(self):
        result = self.create(b"#!/bin/sh\n")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ELF", result.stderr)


if __name__ == "__main__":
    unittest.main()
