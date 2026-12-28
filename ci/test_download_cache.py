"""Exercise the public download allowlist without contacting a cache service."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from download_cache import ARCHIVES, HAX, transfer


def put(path, data=b"test"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


class DownloadCache(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.store = self.root / "verificable-downloads"
        self.math = self.root / "cache/mathlib"
        self.crate = "one-1.0.0.crate"
        self.locked = {self.crate: hashlib.sha256(b"test").hexdigest()}
        self.archive = self.root / ARCHIVES / self.crate
        self.ltar = self.math / "1234567890abcdef.ltar"
        put(self.archive)
        put(self.root / HAX)
        put(self.ltar)

    def test_only_downloads_round_trip(self):
        for name in ["cargo/credentials.toml", "cargo/git/config", "target/package/release.crate",
                     "cache/verificable/packages/Proof.olean", "cache/hax/tools/bin",
                     "good/audit.log", "good/replay.log", "cache/mathlib/other.ltar"]:
            put(self.root / name)
        put(self.archive.with_name("other-0.0.1.crate"))
        self.archive.with_name("linked.crate").symlink_to(self.archive)
        self.locked["linked.crate"] = self.locked[self.crate]
        transfer(self.root, self.math, self.locked, save=True)
        files = {p.relative_to(self.store).as_posix() for p in self.store.rglob("*") if p.is_file()}
        self.assertEqual(files, {f"crates/{self.crate}", HAX, "mathlib.sha256.json",
                                 f"mathlib/{self.ltar.name}"})
        for f in (self.archive, self.root / HAX, self.ltar):
            f.unlink()
        transfer(self.root, self.math, self.locked, save=False)
        for f in (self.archive, self.root / HAX, self.ltar):
            self.assertEqual(f.read_bytes(), b"test")

    def test_corruption_skips_only_damaged_downloads(self):
        good = self.math / "0000000000000000.ltar"
        put(good)
        transfer(self.root, self.math, self.locked, save=True)
        self.archive.unlink()
        self.ltar.unlink()
        put(self.store / "crates" / self.crate, b"fail")
        for bad in (b"t", b"fail"):
            good.unlink()
            put(self.store / "mathlib" / self.ltar.name, bad)
            transfer(self.root, self.math, self.locked, save=False)
            self.assertFalse(self.archive.exists())
            self.assertFalse(self.ltar.exists())
            self.assertEqual(good.read_bytes(), b"test")

    def test_missing_or_invalid_manifest_is_a_miss(self):
        transfer(self.root, self.math, self.locked, save=True)
        self.ltar.unlink()
        manifest = self.store / "mathlib.sha256.json"
        manifest.unlink()
        for content in (None, "{", "[]", json.dumps({self.ltar.name: None})):
            if content is not None:
                manifest.write_text(content)
            transfer(self.root, self.math, self.locked, save=False)
            self.assertFalse(self.ltar.exists())

    def test_inexact_or_interrupted_restore_cannot_be_saved(self):
        leftover = self.store / "unrelated"
        put(leftover)
        self.assertFalse(transfer(self.root, self.math, self.locked, save=True))
        self.assertEqual(list(self.store.iterdir()), [leftover])
        self.assertEqual(leftover.read_bytes(), b"test")

    def test_windows_only_saves_matching_crates(self):
        put(self.archive, b"fail")
        self.assertFalse(transfer(self.root, None, self.locked, save=True))
        self.assertFalse(list(self.store.iterdir()))


if __name__ == "__main__":
    unittest.main()
