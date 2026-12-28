"""Exercise the compiled dependency allowlist without a cache service."""
import os
import tarfile
import tempfile
import unittest
from pathlib import Path

from build_cache import LAST_USE, digest, locked_names, paths, restore, save

NAMES = {"syn", "hax-lib"}
SYN = "debug/build/syn/0123456789abcdef"
HAX = "release/build/hax-lib/fedcba9876543210"


class BuildCache(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.shared = self.root / "cargo/targets/shared-deps"
        self.archive, self.record, self.started = paths(self.root)
        self.restore(found=False)
        self.age(self.started)
        for unit in (SYN, HAX):
            self.unit(unit)

    def age(self, path):
        os.utime(path, ns=(10**18, 10**18))

    def unit(self, name):
        for file in ("out/lib.rlib", "fingerprint/lib", LAST_USE):
            path = self.shared / name / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
        return self.shared / name

    def save(self):
        return save(self.root, self.shared, NAMES)

    def restore(self, found=True, names=NAMES):
        return restore(self.root, self.shared, names, found=found)

    def next_job(self):
        self.shared.rename(self.root / "previous")

    def units(self):
        return {p.relative_to(self.shared).as_posix() for p in self.shared.glob("*/build/*/*")}

    def test_only_used_registry_units_round_trip(self):
        for name in ("debug/build/verificable/0123456789abcdef", "debug/build/subject/0123456789abcdef",
                     "debug/incremental/syn/0123456789abcdef", "debug/build/syn/other",
                     "nightly/build/syn/0123456789abcdef"):
            self.unit(name)
        self.age(self.unit("debug/build/syn/00000000000000aa") / LAST_USE)
        if os.name != "nt":
            (self.unit("debug/build/syn/00000000000000bb") / "out/link").symlink_to(self.root)
        for private in ("cargo/credentials.toml", "cargo/targets/subject-01234567/debug/build/x"):
            path = self.root / private
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("private")
        executable = self.shared / SYN / "out/build-script"
        executable.write_text("run")
        executable.chmod(0o755)
        os.utime(executable, ns=(10**18 + 1, 10**18 + 1))
        self.assertTrue(self.save())
        with tarfile.open(self.archive) as package:
            self.assertTrue(all(n.startswith((SYN, HAX)) for n in package.getnames()))
        self.next_job()
        self.assertTrue(self.restore())
        self.assertEqual(self.units(), {SYN, HAX})
        self.assertEqual((self.shared / SYN / "out/lib.rlib").read_bytes(), SYN.encode())
        restored = self.shared / SYN / "out/build-script"
        self.assertTrue(os.access(restored, os.X_OK))
        self.assertLess(abs(restored.stat().st_mtime_ns - 10**18), 1000)

    def test_a_restored_unit_is_saved_again_only_after_use(self):
        self.save()
        self.next_job()
        self.restore()
        self.assertFalse(self.save())
        used = self.shared / SYN / LAST_USE
        os.utime(used, ns=(used.stat().st_mtime_ns + 10**9,) * 2)
        self.assertTrue(self.save())
        with tarfile.open(self.archive) as package:
            self.assertTrue(all(n.startswith(SYN) for n in package.getnames()))

    def test_damaged_or_missing_entries_compile_from_scratch(self):
        self.save()
        self.next_job()
        archive, record = self.archive.read_bytes(), self.record.read_text()
        flipped = bytearray(archive)
        flipped[len(flipped) // 2] ^= 1
        for data, checksum in ((bytes(flipped), record), (archive[:-512], record), (b"", record),
                               (archive, ""), (archive, None), (None, record), (None, None)):
            with self.subTest(size=data and len(data), checksum=checksum):
                self.archive.parent.mkdir(exist_ok=True)
                if data is not None:
                    self.archive.write_bytes(data)
                if checksum is not None:
                    self.record.write_text(checksum)
                self.assertFalse(self.restore())
                self.assertFalse(self.shared.exists() or self.archive.parent.exists())
                self.assertFalse((self.root / "verificable-builds-unpacked").exists())

    def test_unexpected_entries_reject_the_whole_archive(self):
        self.next_job()
        for name, kind in ((f"{SYN}/../../../../escape", tarfile.REGTYPE), ("/escape", tarfile.REGTYPE),
                           ("debug/build/syn", tarfile.DIRTYPE), (f"{SYN}/out/link", tarfile.SYMTYPE)):
            with self.subTest(name=name):
                self.archive.parent.mkdir()
                with tarfile.open(self.archive, "w") as package:
                    package.addfile(tarfile.TarInfo(f"{HAX}/out/valid"))
                    info = tarfile.TarInfo(name)
                    info.type, info.linkname = kind, "/"
                    package.addfile(info)
                self.record.write_text(digest(self.archive))
                self.assertFalse(self.restore())
                self.assertFalse(self.shared.exists())
                self.assertFalse(any(p.name == "escape" for p in self.root.rglob("*")))

    def test_dependencies_removed_from_the_lockfiles_are_not_restored(self):
        self.save()
        self.next_job()
        self.assertTrue(self.restore(names={"syn"}))
        self.assertEqual(self.units(), {SYN})

    def test_existing_builds_are_never_replaced(self):
        self.save()
        self.assertFalse(self.restore())
        self.assertEqual(self.units(), {SYN, HAX})

    def test_the_repository_and_subject_crates_are_not_eligible(self):
        names = locked_names()
        self.assertTrue({"syn", "hax-lib"} <= names)
        self.assertFalse({"verificable", "subject"} & names)


if __name__ == "__main__":
    unittest.main()
