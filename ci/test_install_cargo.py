"""Exercise the pinned Cargo installer without network access."""
import hashlib
import io
import os
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import install_cargo
from install_cargo import ARCHIVES, BANNER, check, executable, install, unpack


def tar(path, members):
    with tarfile.open(path, "w:gz") as archive:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    return hashlib.sha256(path.read_bytes()).hexdigest()


class InstallCargo(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.dest = executable(self.root)
        self.archive = self.root / "cargo.tar.gz"

    def test_a_matching_archive_installs_one_executable(self):
        digest = tar(self.archive, [("cargo", b"binary")])
        unpack(self.archive, digest, self.dest)
        self.assertEqual([p.name for p in self.dest.parent.iterdir()], [self.dest.name])
        self.assertEqual(self.dest.read_bytes(), b"binary")
        self.assertTrue(os.access(self.dest, os.X_OK))

    def test_a_checksum_mismatch_installs_nothing(self):
        digest = tar(self.archive, [("cargo", b"binary")])
        data = bytearray(self.archive.read_bytes())
        data[-1] ^= 1
        self.archive.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            unpack(self.archive, digest, self.dest)
        self.assertFalse(self.dest.parent.exists())

    def test_unexpected_members_are_rejected(self):
        for members in ([("../cargo", b"x")], [("cargo", b"x"), ("rustc", b"x")], [("cargo", b"")], []):
            with self.subTest(members=members):
                digest = tar(self.archive, members)
                with self.assertRaisesRegex(ValueError, "expected only"):
                    unpack(self.archive, digest, self.dest)
        windows = self.root / "cargo.zip"
        for names in (["cargo.exe", "rustc.exe"], ["cargo"]):
            with zipfile.ZipFile(windows, "w") as package:
                for name in names:
                    package.writestr(name, b"x")
            with self.assertRaisesRegex(ValueError, "expected only"):
                unpack(windows, hashlib.sha256(windows.read_bytes()).hexdigest(), self.dest)
        self.assertFalse(self.dest.parent.exists())

    def test_every_tested_host_has_its_own_pin(self):
        self.assertEqual(len(ARCHIVES), 4)
        self.assertEqual(len({digest for _, digest in ARCHIVES.values()}), 4)
        with patch("platform.system", return_value="Linux"), \
                patch("platform.machine", return_value="riscv64"), \
                self.assertRaisesRegex(ValueError, "no pinned Cargo"):
            install(self.root)

    @unittest.skipIf(os.name == "nt", "uses shell scripts as stand-ins")
    def test_check_rejects_another_cargo_or_an_active_updater(self):
        def script(path, output):
            path.parent.mkdir(exist_ok=True)
            path.write_text(f"#!/bin/sh\necho '{output}'\n")
            path.chmod(0o755)
        script(self.dest, f"cargo 1.102.0 {BANNER}")
        script(self.dest.with_name("rustup"), f"cargo 1.102.0 {BANNER}")
        other = self.root / "other/cargo"
        script(other, "cargo 1.100.1 (3acc79c0c 2026-11-05)")
        fork = f"{self.dest.parent}{os.pathsep}{os.environ['PATH']}"
        env = {**install_cargo.SETTINGS, "PATH": fork}
        with patch.dict(os.environ, env):
            check(self.root)
        with patch.dict(os.environ, {**env, "PATH": f"{other.parent}{os.pathsep}{fork}"}), \
                self.assertRaisesRegex(ValueError, "instead of the pinned Cargo"):
            check(self.root)
        for name in install_cargo.SETTINGS:
            with self.subTest(name), patch.dict(os.environ, {**env, name: "1"}), \
                    self.assertRaisesRegex(ValueError, name):
                check(self.root)
        # The path can be right while a child of rustup still finds another Cargo.
        script(self.dest.with_name("rustup"), "cargo 1.100.1 (3acc79c0c 2026-11-05)")
        with patch.dict(os.environ, env), self.assertRaisesRegex(ValueError, install_cargo.VERSION):
            check(self.root)


if __name__ == "__main__":
    unittest.main()
