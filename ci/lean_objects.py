"""Transfer shared Lake objects between trusted builds in private directories.

The caller pins both package checkouts and discards any incomplete destination.
The index detects damage. It cannot authenticate the producer of the cache.
"""
import hashlib
import json
import os
from pathlib import Path
import re
import stat


PACKAGES = {
    Path("packages/hax"): ("Hax", "CoreModels"),
    Path("packages/aeneas/backends/lean"): ("Aeneas", "AeneasMeta"),
}
# Keep the same order as TACTICS in src/project.rs and its objects record.
VERMILION = (
    "Metadata", "Obligations", "Prelude", "Types", "Vstd/Bytes", "Vstd/Map",
    "Vstd/Multiset", "Vstd/Rotate", "Vstd/Seq", "Vstd/SeqLib", "Vstd/Set", "Vstd/Wrapping",
)
GRAPH = re.compile(r"lake-v1-[0-9a-f]{16}")
TACTICS = re.compile(r"vrml-v2-[0-9a-f]{16}")
HASH = re.compile(rb"[0-9a-f]{16}")
PRIVATE_MODULES = {
    "Subject", "Audit", "SpecAudit", "CorrespondenceAudit", "Correspondence", "VerificableProof",
    "Check", "Diagnostics",
}
PRIVATE_PATH = re.compile(
    rb"/(?:Users|home|private|tmp|var/folders|__w|github/workspace|\.cache/verificable)/"
    rb"|Subject[./]Extraction"
)
INDEX = Path("index.json")
# The pinned build has about 4,800 files and 300 MiB, with no file over 9 MiB.
MAX_FILES = 8192
MAX_FILE = 64 << 20
MAX_TOTAL = 1 << 30
MAX_INDEX = 2 << 20
MAX_TRACE = 128 << 10


def _directory(path):
    if ".." in path.parts:
        raise ValueError("invalid cache directory")
    for parent in (*reversed(path.parents), path):
        if not stat.S_ISDIR(parent.lstat().st_mode):
            raise ValueError("expected a directory without links")


def _open_input(path, flags):
    # Keep final-component link substitution from redirecting a checked read.
    return os.open(path, flags | os.O_NOFOLLOW | os.O_NONBLOCK)


def _size(path, limit=MAX_FILE):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_mode & 0o111
            or not 0 < info.st_size <= limit):
        raise ValueError("invalid Lean cache file")
    return info.st_size


def _read(path, limit):
    size = _size(path, limit)
    with open(path, "rb", opener=_open_input) as file:
        data = file.read(size + 1)
    if len(data) != size:
        raise ValueError("Lean cache file changed during read")
    return data


def _json(data):
    def unique(pairs):
        obj = dict(pairs)
        if len(obj) != len(pairs):
            raise ValueError("duplicate Lean cache field")
        return obj

    try:
        value = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    except RecursionError as error:
        raise ValueError("invalid Lean cache JSON") from error
    if not isinstance(value, dict):
        raise ValueError("expected a Lean cache JSON object")
    return value


def _encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def _check_key(key):
    if not isinstance(key, str) or not re.fullmatch(r"[A-Za-z0-9_.-]{1,512}", key):
        raise ValueError("invalid Lean cache key")


def _index(stage, key):
    _check_key(key)
    _directory(stage)
    raw = _read(stage / INDEX, MAX_INDEX)
    index = _json(raw)
    if (set(index) != {"key", "graph", "files"} or index["key"] != key
            or not isinstance(index["graph"], str) or not GRAPH.fullmatch(index["graph"])
            or not isinstance(index["files"], list) or not 0 < len(index["files"]) <= MAX_FILES):
        raise ValueError("invalid Lean cache index")
    return index


def graph_name(stage: Path, key: str) -> str:
    """Read only the exact key's graph name before preparing the pinned checkouts."""
    return _index(stage, key)["graph"]


def _modules(package, namespaces):
    # Enumerate the pinned library sources, never the files offered by the cache.
    _directory(package)
    pending = []
    for name in namespaces:
        _size(package / f"{name}.lean")
        yield name
        pending.append(package / name)
    while pending:
        directory = pending.pop()
        _directory(directory)
        for path in directory.iterdir():
            if path.is_symlink():
                raise ValueError("linked Lean source")
            if path.is_dir():
                pending.append(path)
            elif path.suffix == ".lean":
                module = path.relative_to(package).with_suffix("")
                if any(p in PRIVATE_MODULES or not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]*", p)
                       for p in module.parts):
                    raise ValueError("invalid Lean module name")
                _size(path)
                yield module.as_posix()


def _module(files, source, lib, ir, name, *, modern, saving):
    for parent in ((lib / name).parent, (ir / name).parent):
        _directory(source / parent)

    def artifact(suffix):
        path = (ir if suffix == "c" else lib) / f"{name}.{suffix}"
        sidecar = path.with_name(path.name + ".hash")
        digest = _read(source / sidecar, 16)
        if not HASH.fullmatch(digest):
            raise ValueError("invalid Lake artifact hash")
        files[path] = None
        files[sidecar] = digest
        return digest.decode("ascii") + "." + suffix

    outputs = {"m": modern, "o": [artifact("olean")], "i": artifact("ilean"), "c": artifact("c")}
    if modern:
        outputs["o"].extend([artifact("olean.server"), artifact("olean.private")])
        outputs.update(r=artifact("ir"), rs=artifact("ir.sig"))
    path = lib / f"{name}.trace"
    raw = _read(source / path, MAX_TRACE)
    trace = _json(raw)
    dep = trace.get("depHash")
    if (trace.get("schemaVersion") != "2025-09-10" or not isinstance(dep, str)
            or not re.fullmatch(r"[0-9a-f]{16}", dep) or trace.get("outputs") != outputs
            or trace["outputs"]["m"] is not modern):
        raise ValueError("incomplete Lake trace")
    # Lake 4.36 defaults inputs and log to empty. Both can contain absolute paths.
    files[path] = _encode({"schemaVersion": "2025-09-10", "depHash": dep, "outputs": outputs})
    if not saving and files[path] != raw:
        raise ValueError("unexpected data in saved Lake trace")


def _inventory(source, graph, *, saving):
    tactics = [p.name for p in source.iterdir() if p.name.startswith("vrml-v2-")]
    if len(tactics) != 1 or not TACTICS.fullmatch(tactics[0]):
        raise ValueError("expected one Vermilion generation")
    vrml = Path(tactics[0])
    _directory(source / vrml)
    files = {}
    for package, namespaces in PACKAGES.items():
        build = package / ".lake/build"
        for name in _modules(graph / package, namespaces):
            _module(files, source, build / "lib/lean", build / "ir", name,
                    modern=True, saving=saving)
            if len(files) > MAX_FILES:
                raise ValueError("too many Lean objects")

    record = _read(source / vrml / "objects", 4096)
    lines = record.splitlines(keepends=True)
    if len(lines) != len(VERMILION):
        raise ValueError("incomplete Vermilion record")
    for name, line in zip(VERMILION, lines):
        _module(files, source, vrml / "lib", vrml / "ir", name, modern=False, saving=saving)
        size = _size(source / vrml / "lib" / f"{name}.olean")
        if not HASH.fullmatch(line[:16]) or line[16:] != f" {size} {name}.olean\n".encode():
            raise ValueError("invalid Vermilion record")
    files[vrml / "objects"] = record
    if len(files) > MAX_FILES or sum(_size(source / p) for p in files) > MAX_TOTAL:
        raise ValueError("oversized Lean cache")
    return vrml, files


def _check_stage(stage, files):
    # Reject any extra entries, including empty directories and unlisted links.
    expected = {INDEX, *files}
    directories = {parent for name in files for parent in name.parents}
    for directory in directories:
        for entry in (stage / directory).iterdir():
            relative = entry.relative_to(stage)
            if relative not in directories and relative not in expected:
                raise ValueError("unexpected Lean cache entry")


def _stream(path, output, digest):
    size = _size(path)
    header = {".c": b"// Lean compiler output", ".ilean": b"{"}.get(path.suffix, b"olean")
    with open(path, "rb", opener=_open_input) as file:
        if not file.peek(len(header)).startswith(header):
            raise ValueError("unexpected Lean artifact format")
        tail = b""
        while block := file.read(256 << 10):
            if output.tell() + len(block) > size:
                raise ValueError("Lean object grew during transfer")
            # Check common job and home paths even across a block boundary.
            if PRIVATE_PATH.search(block) or PRIVATE_PATH.search(tail + block[:32]):
                raise ValueError("unexpected private path in Lean artifact")
            tail = block[-32:]
            digest.update(block)
            output.write(block)
    if output.tell() != size:
        raise ValueError("truncated Lean object")


def _copy(source, dest, files, expected=None):
    rows = []
    for path in sorted(files, key=str):
        data = files[path]
        target = dest / path
        target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        digest = hashlib.sha256()
        with target.open("xb") as output:
            if data is None:
                _stream(source / path, output, digest)
            else:
                digest.update(data)
                output.write(data)
            row = {"path": path.as_posix(), "size": output.tell(), "sha256": digest.hexdigest()}
        if expected is not None and row != expected[len(rows)]:
            raise ValueError("Lean object checksum mismatch")
        rows.append(row)
    return rows


def save(graph: Path, stage: Path, key: str) -> int:
    """Create a fresh stage containing only complete shared build products."""
    _check_key(key)
    _directory(graph)
    _directory(stage.parent)
    if not GRAPH.fullmatch(graph.name) or stage.absolute().is_relative_to(graph.absolute()):
        raise ValueError("invalid Lean cache locations")
    _, files = _inventory(graph, graph, saving=True)
    stage.mkdir(mode=0o700)
    rows = _copy(graph, stage, files)
    raw = _encode({"key": key, "graph": graph.name, "files": rows})
    if len(raw) > MAX_INDEX:
        raise ValueError("oversized Lean cache index")
    with (stage / INDEX).open("xb") as output:
        output.write(raw)
    return len(rows)


def restore(stage: Path, graph: Path, key: str) -> int:
    """Copy a complete cache into a separate, unpublished graph without replacing files."""
    index = _index(stage, key)
    _directory(graph)
    if (graph.name != index["graph"] or graph.absolute().is_relative_to(stage.absolute())
            or stage.absolute().is_relative_to(graph.absolute())):
        raise ValueError("unexpected Lean graph")
    vrml, files = _inventory(stage, graph, saving=False)
    _check_stage(stage, files)
    rows = index["files"]
    if len(rows) != len(files):
        raise ValueError("incomplete Lean cache index")
    for path, row in zip(sorted(files, key=str), rows):
        if (not isinstance(row, dict) or set(row) != {"path", "size", "sha256"}
                or row["path"] != path.as_posix()
                or type(row["size"]) is not int or row["size"] != _size(stage / path)
                or not isinstance(row["sha256"], str)
                or not re.fullmatch(r"[0-9a-f]{64}", row["sha256"])):
            raise ValueError("invalid Lean cache entry")
    for package in PACKAGES:
        (graph / package / ".lake").mkdir(mode=0o700)
    (graph / vrml).mkdir(mode=0o700)
    _copy(stage, graph, files, rows)
    return len(rows)
