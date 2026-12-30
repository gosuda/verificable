"""Exercise the shared Lake cache with small, synthetic jobs and no network."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import lean_objects
from lean_objects import graph_name, restore, save


KEY = "lean_Linux-4.36.0-123abc"
GRAPH = "lake-v1-1234567890abcdef"
VRML = Path("vrml-v2-fedcba0987654321")
HAX = Path("packages/hax")
AENEAS = Path("packages/aeneas/backends/lean")
MODULES = {
    HAX: ("Hax", "Hax/Tactic", "CoreModels", "CoreModels/Core/Funs", "CoreModels/Core/Types",
          "CoreModels/Spec/RustPrimitives/Arithmetic"),
    AENEAS: ("Aeneas", "Aeneas/Std", "AeneasMeta/Async"),
}
LOCAL = ("CoreModels/RustPrimitives/Funs", "CoreModels/RustPrimitives/Types",
         "CoreModels/Core/FunsEpilogue", "CoreModels/Core/FunsPrologue")
HAX_LIB = HAX / ".lake/build/lib/lean"
HAX_IR = HAX / ".lake/build/ir"
AENEAS_LIB = AENEAS / ".lake/build/lib/lean"
PRIVATE = b"/home/runner/work/private/Subject/Extraction"
ERRORS = (OSError, ValueError)


def put(path, data=PRIVATE):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def checkout(graph):
    put(graph / AENEAS / "AeneasMeta.lean")
    for package, names in MODULES.items():
        for name in names:
            put(graph / package / f"{name}.lean")
    for name in LOCAL:
        put(graph / HAX / f"{name}.lean")
    return graph


def build(graph, *, include_local=False):
    """Model the pinned Lake package outputs, including local diagnostics."""
    files = set()

    def write(path, data):
        put(graph / path, data)
        files.add(path)

    def module(lib, ir, name):
        def artifact(suffix):
            root = ir if suffix == "c" else lib
            data = {"c": b"// Lean compiler output\n", "ilean": b"{}"}.get(suffix, b"olean")
            if suffix != "ilean":
                data += name.encode()
            if name == "Hax" and suffix == "olean":
                data += b"x" * 270000
            digest = hashlib.sha256(data).hexdigest()[:16]
            write(root / f"{name}.{suffix}", data)
            write(root / f"{name}.{suffix}.hash", digest.encode())
            return f"{digest}.{suffix}"

        objects = [artifact(suffix) for suffix in ("olean", "olean.server", "olean.private")]
        outputs = {"o": objects, "m": True, "c": artifact("c"), "i": artifact("ilean"),
                   "r": artifact("ir"), "rs": artifact("ir.sig")}
        trace = {"schemaVersion": "2025-09-10", "depHash": "abcd" * 4, "outputs": outputs,
                 "log": [{"message": PRIVATE.decode()}], "inputs": [[PRIVATE.decode(), "123"]],
                 "synthetic": False}
        write(lib / f"{name}.trace", json.dumps(trace).encode())
        put(graph / ir / f"{name}.setup.json")

    for package, names in MODULES.items():
        for name in names:
            module(package / ".lake/build/lib/lean", package / ".lake/build/ir", name)
    if include_local:
        for name in LOCAL:
            module(HAX_LIB, HAX_IR, name)
    return files


@unittest.skipIf(os.name == "nt", "Lake uses shared objects on Unix only")
class LeanObjects(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.graph = checkout(self.root / "previous" / GRAPH)
        self.files = build(self.graph)
        self.stage = self.root / "stage"
        self.index = self.stage / "index.json"
        self.dest = checkout(self.root / "next" / GRAPH)

    def save(self):
        return save(self.graph, self.stage, KEY)

    def reject(self):
        with self.assertRaises(ERRORS):
            restore(self.stage, self.dest, KEY)

    def change_index(self, value):
        self.index.write_text(json.dumps(value, sort_keys=True, separators=(",", ":")))

    def test_only_shared_objects_round_trip_and_traces_omit_paths(self):
        for private in [
            "lock", "work/src/lib.rs", "work/proofs/lean/VerificableProof.lean", "audit.log",
            "packages/mathlib/.lake/build/lib/lean/Mathlib.olean", "packages/mathlib/archive.ltar",
            HAX / ".git/config", HAX / ".lake/lakefile.olean", HAX / ".lake/build/bin/hax",
            HAX_LIB / "Subject/Extraction/Funs.olean", HAX_LIB / "Hax/Subject.olean",
            HAX_LIB / "Audit.olean", HAX_LIB / "Hax.olean.bak", AENEAS_LIB / "lib.so",
            AENEAS_LIB / "aeneas_AeneasMeta.dylib.trace", AENEAS / ".lake/build/ir/Aeneas.c.o.export",
        ]:
            put(self.graph / private)
        self.assertEqual(self.save(), len(self.files))
        self.assertEqual(graph_name(self.stage, KEY), GRAPH)
        index = json.loads(self.index.read_bytes())
        self.assertEqual(index["key"], KEY)
        self.assertEqual([row["path"] for row in index["files"]], sorted(map(str, self.files)))
        self.assertEqual({p.relative_to(self.stage) for p in self.stage.rglob("*") if p.is_file()},
                         self.files | {Path("index.json")})
        self.assertEqual(restore(self.stage, self.dest, KEY), len(self.files))
        for row in index["files"]:
            path = Path(row["path"])
            old, staged, new = (base / path for base in (self.graph, self.stage, self.dest))
            data = staged.read_bytes()
            self.assertEqual(row["sha256"], hashlib.sha256(data).hexdigest())
            self.assertEqual(row["size"], len(data))
            self.assertEqual(new.read_bytes(), data)
            self.assertFalse(new.samefile(staged) or old.samefile(staged))
            self.assertNotIn(PRIVATE, data)
            if path.suffix == ".trace":
                original = json.loads(old.read_bytes())
                self.assertIn(PRIVATE, old.read_bytes())
                self.assertEqual(json.loads(data), {k: original[k] for k in
                                                    ("schemaVersion", "depHash", "outputs")})
            else:
                self.assertEqual(data, old.read_bytes())
        self.assertEqual((self.dest / HAX / "Hax.lean").read_bytes(), PRIVATE)
        self.assertFalse((self.dest / "lock").exists())

    def test_ci_skips_the_optional_meta_root_and_preserves_its_children(self):
        optional = self.graph / AENEAS_LIB / "AeneasMeta.olean"
        self.assertFalse(optional.exists())
        self.assertEqual(self.save(), len(self.files))
        self.assertTrue((self.stage / AENEAS_LIB / "AeneasMeta/Async.olean").is_file())
        put(optional, PRIVATE)
        self.stage = self.root / "with-meta"
        self.assertEqual(self.save(), len(self.files))
        self.assertFalse((self.stage / AENEAS_LIB / "AeneasMeta.olean").exists())

    def test_rebuild_path_dependent_modules_and_the_entire_vermilion_generation(self):
        local = build(self.graph, include_local=True) - self.files
        self.assertEqual(len(local), 4 * 15)
        # Even clean copies of these modules must stay out of a portable cache.
        put(self.graph / HAX_LIB / f"{LOCAL[0]}.olean", b"olean/Users/builder/source")
        put(self.graph / VRML / "lib/Vstd/Seq.olean", b"olean/private/var/job")
        put(self.graph / VRML / "lib/Obligations.olean", b"olean")
        put(self.graph / VRML / "ir/Obligations.c", b"// Lean compiler output")
        put(self.graph / VRML / "objects", b"local record")
        self.assertEqual(self.save(), len(self.files))
        self.assertEqual(restore(self.stage, self.dest, KEY), len(self.files))
        rows = json.loads(self.index.read_bytes())["files"]
        self.assertEqual({Path(row["path"]) for row in rows}, self.files)
        for root in (self.stage, self.dest):
            self.assertFalse(list(root.glob("vrml-v2-*")))
            self.assertFalse(list(root.rglob("objects")))
            self.assertFalse(any((root / path).exists() for path in local))
            self.assertTrue((root / HAX_LIB / "CoreModels/Core/Funs.olean").is_file())
            self.assertTrue((root / HAX_LIB / "CoreModels/Core/Types.trace").is_file())
            self.assertTrue((root / HAX_IR / "CoreModels/Spec/RustPrimitives/Arithmetic.c").is_file())
        self.assertEqual((self.graph / VRML / "objects").read_bytes(), b"local record")

    def test_restoring_cannot_reintroduce_local_outputs_through_the_index(self):
        self.save()
        original = self.index.read_bytes()
        for path in (HAX_LIB / "CoreModels/Core/FunsPrologue.trace",
                     HAX_IR / "CoreModels/Core/FunsEpilogue.c.hash", VRML / "objects"):
            data = b"0123456789abcdef"
            put(self.stage / path, data)
            index = json.loads(original)
            index["files"].append({"path": str(path), "size": len(data),
                                   "sha256": hashlib.sha256(data).hexdigest()})
            index["files"].sort(key=lambda row: row["path"])
            self.change_index(index)
            with self.subTest(path=path):
                self.reject()
            (self.stage / path).unlink()
        self.assertFalse((self.dest / HAX / ".lake").exists())
        self.assertFalse((self.dest / VRML).exists())

    def test_key_and_graph_must_be_exact(self):
        for invalid in ("", "a/b", "key\n", "a b", "a" * 513, "é", None):
            with self.subTest(key=invalid), self.assertRaises(ValueError):
                save(self.graph, self.stage, invalid)
        self.save()
        for key in ("", KEY.lower(), KEY + "-", KEY[:-1], None):
            with self.subTest(key=key), self.assertRaises(ValueError):
                graph_name(self.stage, key)
            with self.assertRaises(ValueError):
                restore(self.stage, self.dest, key)
        with self.assertRaises(ValueError):
            restore(self.stage, checkout(self.root / "lake-v1-0000000000000000"), KEY)
        index = json.loads(self.index.read_bytes())
        for name in ("../" + GRAPH, GRAPH.upper(), GRAPH[:-1], "/tmp", None, []):
            self.change_index(dict(index, graph=name))
            with self.subTest(name=name), self.assertRaises(ValueError):
                graph_name(self.stage, KEY)

    def test_corrupt_or_truncated_objects_cannot_be_reused(self):
        self.save()
        path = self.stage / HAX_LIB / "Hax.olean"
        data = path.read_bytes()
        for bad in (b"", data[:-1], data + b"x", data[:-1] + b"y"):
            with self.subTest(size=len(bad)):
                path.write_bytes(bad)
                self.reject()
        self.assertEqual((self.graph / HAX_LIB / "Hax.olean").read_bytes(), data)
        self.assertEqual(path.read_bytes(), data[:-1] + b"y")

    def test_incomplete_shared_builds_are_not_saved(self):
        for relative in (HAX_LIB / "Hax.olean", HAX_LIB / "CoreModels/Core/Funs.ir.sig",
                         AENEAS_LIB / "Aeneas.olean", AENEAS_LIB / "AeneasMeta/Async.trace",
                         AENEAS_LIB / "Aeneas.olean.server.hash", AENEAS_LIB / "Aeneas.olean.private",
                         HAX_LIB / "CoreModels/Core/Funs.trace", HAX_IR / "CoreModels/Core/Types.c"):
            path = self.graph / relative
            data = path.read_bytes()
            path.unlink()
            with self.subTest(file=relative), self.assertRaises(ERRORS):
                self.save()
            path.write_bytes(data)
        self.assertFalse(self.stage.exists())

    def test_trace_and_artifact_hashes_must_agree(self):
        for relative, bad in [(HAX_LIB / "Hax.olean.hash", b"0" * 16),
                              (HAX_LIB / "Hax.ir.hash", b"g" * 16),
                              (AENEAS_LIB / "Aeneas.trace", b"{}"),
                              (HAX_LIB / "CoreModels/Core/Funs.trace", b"[]")]:
            path = self.graph / relative
            data = path.read_bytes()
            path.write_bytes(bad)
            with self.subTest(path=relative), self.assertRaises(ValueError):
                self.save()
            path.write_bytes(data)

    def test_paths_and_unrelated_bytes_in_an_eligible_file_cannot_be_published(self):
        for number, (path, data) in enumerate([
            (HAX_LIB / "Hax.olean", b"olean".ljust((256 << 10) - 3) + PRIVATE),
            (HAX_LIB / "Hax.ilean", b'{"name":"Subject.Extraction.Funs"}'),
            (HAX_LIB / "CoreModels/Core/Funs.olean", b"olean/Users/builder/source"),
            (HAX_LIB / "CoreModels/Core/Types.olean", b"olean/private/var/job"),
            (AENEAS_LIB / "Aeneas.ir", b"\x7fELF"),
            (HAX_IR / "CoreModels/Core/Types.c", b"int main(void) {}"),
        ]):
            original = (self.graph / path).read_bytes()
            put(self.graph / path, data)
            stage = self.root / f"failed-{number}"
            with self.subTest(path=path), self.assertRaises(ValueError):
                save(self.graph, stage, KEY)
            self.assertFalse((stage / "index.json").exists())
            put(self.graph / path, original)

    def test_even_a_complete_subject_module_inside_a_library_is_rejected(self):
        with patch.dict(MODULES, {HAX: (*MODULES[HAX], "Hax/Subject/Extraction/Funs")}):
            build(checkout(self.graph))
        with self.assertRaises(ValueError):
            self.save()
        self.assertFalse(self.stage.exists())

    def test_restore_rejects_reindexed_trace_logs_and_private_paths(self):
        self.save()
        original = self.index.read_bytes()
        trace = HAX_LIB / "CoreModels/Core/Funs.trace"
        for path, data, reason in [
            (trace, (self.graph / trace).read_bytes(), "unexpected data in saved Lake trace"),
            (HAX_LIB / "CoreModels/Core/Funs.olean", b"olean/Users/builder/data", "private path"),
        ]:
            before = (self.stage / path).read_bytes()
            put(self.stage / path, data)
            index = json.loads(original)
            row = next(row for row in index["files"] if row["path"] == str(path))
            row.update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
            self.change_index(index)
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, reason):
                restore(self.stage, self.dest, KEY)
            put(self.stage / path, before)

    def test_invalid_index_types_duplicates_and_escapes_are_rejected(self):
        self.save()
        raw = self.index.read_bytes()
        index = json.loads(raw)
        rows = index["files"]
        for bad in (b"", b"{}", b"null", b"\xff", raw[:-1], b"[" * 2000,
                    b'{"key":"' + KEY.encode() + b'",' + raw[1:]):
            self.index.write_bytes(bad)
            self.reject()
        for bad in (None, [], rows[:-1], rows[::-1], [rows[1]] + rows[1:], [None] + rows[1:]):
            self.change_index(dict(index, files=bad))
            self.reject()
        for field, bad in (("path", "../escape"), ("path", str(self.root / "escape")),
                           ("path", "packages//hax/./Hax.olean"), ("path", "Subject.olean"),
                           ("size", -1), ("size", 2**55), ("size", 1.0), ("size", True),
                           ("sha256", "z" * 64), ("sha256", None), ("sha256", "f" * 63)):
            with self.subTest(field=field, value=bad):
                self.change_index(dict(index, files=[dict(rows[0], **{field: bad})] + rows[1:]))
                self.reject()
        self.assertFalse((self.root / "escape").exists())
        self.assertFalse((self.dest / HAX / ".lake").exists())

    def test_omitting_a_whole_module_from_both_index_and_stage_still_fails(self):
        self.save()
        index = json.loads(self.index.read_bytes())
        missing = [row for row in index["files"] if "/CoreModels/Core/Funs." in row["path"]]
        self.assertEqual(len(missing), 15)
        for row in missing:
            (self.stage / row["path"]).unlink()
            index["files"].remove(row)
        self.change_index(index)
        self.reject()

    def test_even_unlisted_files_and_directories_reject_the_stage(self):
        self.save()
        for extra in ("lock", "empty", "packages/.git", HAX_LIB / "Hax/Extra.olean",
                      HAX_IR / "Hax.setup.json", HAX_LIB / "Subject.olean",
                      HAX_LIB / "CoreModels/Core/FunsPrologue.olean", VRML):
            path = self.stage / extra
            if extra in ("empty", VRML):
                path.mkdir()
            else:
                put(path)
            with self.subTest(extra=extra):
                self.reject()
            if path.is_dir():
                path.rmdir()
            else:
                path.unlink()

    def test_links_and_special_files_are_never_read_as_objects(self):
        self.save()
        for relative in ("index.json", HAX_LIB / "Hax.olean", AENEAS_LIB / "Aeneas.trace"):
            path = self.stage / relative
            outside = self.root / path.name
            path.rename(outside)
            for method in (lambda: path.symlink_to(outside), lambda: os.link(outside, path),
                           lambda: os.mkfifo(path), lambda: path.mkdir()):
                method()
                self.reject()
                if path.is_dir():
                    path.rmdir()
                else:
                    path.unlink()
            outside.rename(path)
            path.chmod(0o755)
            self.reject()
            path.chmod(0o600)
        self.assertFalse((self.dest / HAX / ".lake").exists())

    def test_save_cannot_read_external_objects_even_through_a_parent_link(self):
        for path in (self.graph / AENEAS_LIB, self.graph / HAX_LIB / "Hax.olean",
                     self.graph / HAX / "CoreModels/Core"):
            outside = self.root / "outside"
            path.rename(outside)
            path.symlink_to(outside)
            with patch.object(lean_objects, "_read", wraps=lean_objects._read) as read:
                with self.assertRaises(ERRORS):
                    self.save()
                for call in read.call_args_list:
                    self.assertFalse(call.args[0].is_relative_to(path))
            path.unlink()
            outside.rename(path)
        self.assertFalse(self.stage.exists())

    def test_linked_directories_and_preexisting_destinations_are_rejected(self):
        self.save()
        with self.assertRaises(FileExistsError):
            self.save()
        for path in (self.stage / HAX_IR, self.stage / AENEAS_LIB, self.graph / HAX,
                     self.dest / "packages", self.stage):
            outside = self.root / "outside"
            path.rename(outside)
            path.symlink_to(outside, target_is_directory=True)
            if path.is_relative_to(self.graph):
                with self.assertRaises(ERRORS):
                    save(self.graph, self.root / "another", KEY)
            else:
                self.reject()
            path.unlink()
            outside.rename(path)
        outside = self.root / "outside"
        outside.mkdir()
        lake = self.dest / HAX / ".lake"
        lake.symlink_to(outside, target_is_directory=True)
        self.reject()
        self.assertFalse(list(outside.iterdir()))
        lake.unlink()
        existing = self.dest / HAX_LIB / "Hax.olean"
        put(existing)
        self.reject()
        self.assertEqual(existing.read_bytes(), PRIVATE)

    def test_cache_limits_fail_closed(self):
        for limit in ("MAX_TOTAL", "MAX_FILES", "MAX_TRACE"):
            with patch.object(lean_objects, limit, 1), self.assertRaises(ValueError):
                self.save()
        self.assertFalse(self.stage.exists())


if __name__ == "__main__":
    unittest.main()
