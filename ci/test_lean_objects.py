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
    HAX: ("Hax", "Hax/Tactic", "CoreModels", "CoreModels/Core/Funs"),
    AENEAS: ("Aeneas", "Aeneas/Std", "AeneasMeta", "AeneasMeta/Async"),
}
HAX_LIB = HAX / ".lake/build/lib/lean"
AENEAS_LIB = AENEAS / ".lake/build/lib/lean"
SOURCES = Path(__file__).resolve().parents[1] / "lean/Vermilion"
TACTICS = sorted(p.relative_to(SOURCES).with_suffix("").as_posix() for p in SOURCES.rglob("*.lean"))
PRIVATE = b"/home/runner/work/private/Subject/Extraction"
ERRORS = (OSError, ValueError)


def put(path, data=PRIVATE):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def checkout(graph):
    for package, names in MODULES.items():
        for name in names:
            put(graph / package / f"{name}.lean")
    return graph


def build(graph):
    """Model Lake's module and legacy output profiles, including local diagnostics."""
    files = set()

    def write(path, data):
        put(graph / path, data)
        files.add(path)

    def module(lib, ir, name, modern):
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

        objects = [artifact("olean")]
        outputs = {"o": objects, "m": modern, "c": artifact("c"), "i": artifact("ilean")}
        if modern:
            objects.extend([artifact("olean.server"), artifact("olean.private")])
            outputs.update(r=artifact("ir"), rs=artifact("ir.sig"))
        trace = {"schemaVersion": "2025-09-10", "depHash": "abcd" * 4, "outputs": outputs,
                 "log": [{"message": PRIVATE.decode()}], "inputs": [[PRIVATE.decode(), "123"]],
                 "synthetic": False}
        write(lib / f"{name}.trace", json.dumps(trace).encode())
        put(graph / ir / f"{name}.setup.json")

    for package, names in MODULES.items():
        for name in names:
            module(package / ".lake/build/lib/lean", package / ".lake/build/ir", name, True)
    record = []
    for name in TACTICS:
        module(VRML / "lib", VRML / "ir", name, False)
        size = (graph / VRML / "lib" / f"{name}.olean").stat().st_size
        record.append(f"0123456789abcdef {size} {name}.olean\n")
    write(VRML / "objects", "".join(record).encode())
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
            VRML / "lib/SpecAudit.olean", VRML / "ir/Check.c", VRML / "lib/Obligations.lean",
        ]:
            put(self.graph / private)
        self.assertEqual(len(TACTICS), 12)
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

    def test_incomplete_builds_and_invalid_records_are_not_saved(self):
        for relative in (HAX_LIB / "Hax.olean", HAX_LIB / "CoreModels/Core/Funs.ir.sig",
                         AENEAS_LIB / "Aeneas.olean", AENEAS_LIB / "AeneasMeta/Async.trace",
                         AENEAS_LIB / "Aeneas.olean.server.hash", AENEAS_LIB / "Aeneas.olean.private",
                         VRML / "objects", VRML / "lib/Vstd/Map.olean", VRML / "lib/Obligations.trace",
                         VRML / "ir/Types.c"):
            path = self.graph / relative
            data = path.read_bytes()
            path.unlink()
            with self.subTest(file=relative), self.assertRaises(ERRORS):
                self.save()
            path.write_bytes(data)
        path = self.graph / VRML / "objects"
        data = path.read_bytes()
        for bad in (data[:-1], data + data, b"z" + data[1:], data.replace(b"Metadata", b"../Check"),
                    data[:17] + b"0" + data[17:]):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                self.save()
        self.assertFalse(self.stage.exists())

    def test_trace_and_artifact_hashes_must_agree(self):
        for relative, bad in [(HAX_LIB / "Hax.olean.hash", b"0" * 16),
                              (HAX_LIB / "Hax.ir.hash", b"g" * 16),
                              (AENEAS_LIB / "Aeneas.trace", b"{}"),
                              (VRML / "lib/Prelude.trace", b"[]")]:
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
            (AENEAS_LIB / "Aeneas.ir", b"\x7fELF"),
            (VRML / "ir/Types.c", b"int main(void) {}"),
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

    def test_restore_rejects_reindexed_trace_logs(self):
        self.save()
        path = VRML / "lib/Prelude.trace"
        data = (self.graph / path).read_bytes()
        put(self.stage / path, data)
        index = json.loads(self.index.read_bytes())
        row = next(row for row in index["files"] if row["path"] == str(path))
        row.update(size=len(data), sha256=hashlib.sha256(data).hexdigest())
        self.change_index(index)
        self.reject()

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
                      VRML / "ir/Vstd/Map.setup.json", VRML / "lib/Subject.olean"):
            path = self.stage / extra
            if extra == "empty":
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
        for relative in ("index.json", HAX_LIB / "Hax.olean", VRML / "objects"):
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
        for path in (self.graph / VRML, self.graph / HAX_LIB / "Hax.olean",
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
        for path in (self.stage / VRML, self.stage / AENEAS_LIB, self.graph / HAX,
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

    def test_limits_and_ambiguous_tactic_generations_fail_closed(self):
        for limit in ("MAX_TOTAL", "MAX_FILES", "MAX_TRACE"):
            with patch.object(lean_objects, limit, 1), self.assertRaises(ValueError):
                self.save()
        (self.graph / "vrml-v2-ffff0000ffff0000").mkdir()
        with self.assertRaises(ValueError):
            self.save()
        self.assertFalse(self.stage.exists())


if __name__ == "__main__":
    unittest.main()
