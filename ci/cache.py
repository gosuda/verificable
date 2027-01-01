"""Compare independent installed CLI calls on a fresh runner."""
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path


PRIVATE_FILES = [
    "src/lib.rs", "selection.json", "hax.log", "check.log", "extract.log", "dependencies.log",
    "lean.log", "mathlib.log", "build.log", "messages.log", "prove.log", "audit.log", "replay.log",
    "correspondence.log", "correspondence-replay.log", "spec-replay.log",
    "proofs/lean/llbc/subject.llbc",
    *[f"proofs/lean/Subject/Extraction/{name}.lean"
      for name in ("Funs", "Specs", "ProofObligations")],
]
for module in ("Audit", "SpecAudit", "CorrespondenceAudit", "Correspondence",
               "VerificableProof", "Check", "Subject/Extraction"):
    PRIVATE_FILES.extend((f"proofs/lean/{module}.lean",
                          f"proofs/lean/.lake/build/lib/lean/{module}.olean"))


def check(ok, message):
    if not ok:
        raise SystemExit(message)


def check_evidence(workspace):
    related = (workspace / "correspondence.log").read_text().splitlines()
    check(sorted(related) == sorted(f"VERIFICABLE RELATED subject.{name}" for name in (
        "increment", "increment.pre", "increment.post", "valid_length", "valid_length.post",
    )), "missing or unexpected source equalities")
    audit = (workspace / "audit.log").read_text().splitlines()
    for kind in ("SPEC", "CORRESPONDENCE", "SEMANTICS"):
        prefix = f"VERIFICABLE {kind} subject."
        check(sorted(line for line in audit if line.startswith(prefix)) ==
              [prefix + "increment", prefix + "valid_length"], f"missing or unexpected {kind} audit")
    checked = [line.split()[2] for line in audit if line.startswith("VERIFICABLE CHECKED subject.")]
    check(sorted(checked) == ["subject.increment.spec.proof", "subject.valid_length.spec.proof"],
          "missing or unexpected proof audit")
    for log, module in (("correspondence-replay", "Correspondence"),
                        ("spec-replay", "Check"), ("replay", "VerificableProof")):
        check((workspace / f"{log}.log").read_text().splitlines() == [f"replaying {module}"],
              f"missing or unexpected kernel replay of {module}")


def check_private(workspace):
    # This also covers the recovery run. A hard link into a different workspace
    # or the cache shares a file even when resolve() stays inside this one.
    for relative in PRIVATE_FILES:
        path = workspace / relative
        check(path.resolve(strict=True).is_relative_to(workspace),
              f"{relative} escaped the fresh workspace")
        check(path.is_file() and path.stat().st_nlink == 1, f"shared subject data in {relative}")


def run(label, cache_home=None, *, parent=None):
    workspace = (parent or Path(sys.argv[1])) / label
    command = ["cargo", "verificable", "--verbose", "--keep", str(workspace), "cases/packet.rs"]
    external = workspace.parent / "unrelated-lake-store"
    env = os.environ.copy()
    if cache_home is not None:
        env["XDG_CACHE_HOME"] = str(cache_home)
    if label == "warm":
        env.update(LAKE_ARTIFACT_CACHE="true", LAKE_RESTORE_ARTIFACTS="true",
                   LAKE_CACHE_DIR=str(external))
    print("$", *command, flush=True)
    start = time.monotonic()
    output = subprocess.run(command, env=env, text=True, stdout=subprocess.PIPE, check=True).stdout
    print(output, end="")
    print(f"{label} elapsed {time.monotonic() - start:.2f} s", flush=True)
    check(output.count(" mode=contracts\n") == 2, "expected two explicit contract proofs")
    inventory = json.loads((workspace / "selection.json").read_text())
    inc, valid = inventory["targets"]
    check(inc["precondition"] == {"status": "witness", "inputs": [{"name": "x", "value": "0"}]}
          and valid["precondition"] == {"status": "absent"}, "invalid assumption inventory")
    check(not any(t["normalized_postcondition"] for t in inventory["targets"]),
          "existing packet contracts must remain byte-identical")
    check((workspace / "src/lib.rs").read_bytes() == Path("cases/packet.rs").read_bytes(),
          "packet source changed")
    check(not external.exists(), "verification touched the caller's external Lake artifact store")
    build = (workspace / "build.log").read_text()
    for line in build.splitlines():
        if "Built " in line and any(p in line for p in (
            "Subject.Extraction", "Built Audit ", "Vermilion.Obligations", "Built Hax ", "Built Aeneas "
        )):
            print(line)
    for module in ("Subject.Extraction", "Audit", "SpecAudit", "CorrespondenceAudit"):
        check(f"Built {module} " in build, f"expected a fresh {module} module")
    check((workspace / "prove.log").read_text().count("[vrml.ladder] discharged by grind") == 7,
          "missing Vermilion discharges")
    check_private(workspace.resolve())
    check_evidence(workspace)
    return workspace.resolve(), output


def snapshot(workspace, root):
    lake = workspace / "proofs/lean/.lake"
    packages = lake / "packages"
    objects = {
        "hax": packages / "hax/.lake/build/lib/lean/Hax.olean",
        "aeneas": packages / "aeneas/backends/lean/.lake/build/lib/lean/Aeneas.olean",
        "mathlib": packages / "mathlib/.lake/build/lib/lean/Mathlib/Tactic/Linarith.olean",
        "vrml": lake / "build/lib/lean/Vermilion/Obligations.olean",
    }
    result = {}
    for name, path in objects.items():
        resolved = path.resolve(strict=True)
        check(resolved.is_relative_to(root), f"{name} outside the dependency cache")
        stat = path.stat()
        result[name] = (resolved, stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns)
        print(f"{name} {resolved.relative_to(root)} inode={stat.st_ino} "
              f"bytes={stat.st_size} mtime_ns={stat.st_mtime_ns}")
    library = objects["vrml"].resolve(strict=True).parent
    record = library.parent / "objects"
    sources = Path("lean/Vermilion")
    expected = {p.relative_to(sources).with_suffix(".olean") for p in sources.rglob("*.lean")}
    lines = record.read_text().splitlines()
    sizes = {Path(name): int(size) for _, size, name in (line.split() for line in lines)}
    check(len(lines) == len(expected) == 12
          and sizes == {p: (library / p).stat().st_size for p in expected},
          "incomplete shared Vermilion object record")
    return result, lines, record.stat().st_mtime_ns


def tool_links(cache, home):
    # hax checks the tool digests on every use.
    home.mkdir(mode=0o700)
    for tool in ("hax", "mathlib"):
        if (cache.parent / tool).is_dir():
            (home / tool).symlink_to(cache.parent / tool, target_is_directory=True)


def check_recovery(cache, snapshot_before, verdict):
    # Damage only a disposable copy. Keep the original tool downloads and
    # dependency graph under the same lock as the two ordinary runs.
    home = (Path(sys.argv[1]) / "damaged-cache").resolve()
    tool_links(cache, home)
    source = snapshot_before[0]["vrml"][0].parent.parent
    replica = home / "verificable" / source.relative_to(cache)
    shutil.copytree(source, replica)
    for name in ("packages", "lock"):
        (replica.parent / name).symlink_to(source.parent / name, target_is_directory=name == "packages")
    obj = replica / "lib/Obligations.olean"
    data = bytearray(obj.read_bytes())
    data[-1] ^= 1
    obj.write_bytes(data)
    record = replica / "objects"
    original = record.read_bytes()
    workspace, output = run("recovered", home)
    check(output == verdict, "recovery changed the verdict")
    check(obj.read_bytes() == data and record.read_bytes() == original,
          "recovery overwrote the damaged object or record")
    local = workspace / "proofs/lean/.lake/build/lib/lean/Vermilion/Obligations.olean"
    check(local.resolve(strict=True).is_relative_to(workspace)
          and "Built Vermilion.Obligations " in (workspace / "build.log").read_text(),
          "expected a private rebuild after a one-byte change")
    print("Rechecked both theorems after rebuilding tactics privately. Damaged copy unchanged.")


def prepare_parallel(cache, before, home):
    # The verifier holds a writer lock through replay. Clone just the two
    # dependency directories that the cold, warm and recovery checks used.
    # Never copy the lock, work directory, damaged generation or a subject.
    start = time.monotonic()
    tactics = before[0]["vrml"][0].parent.parent
    graph = tactics.parent
    check(graph.parent == cache and graph.name.startswith("lake-v1-")
          and tactics.name.startswith("vrml-v2-"), "unexpected Lake dependency layout")
    tool_links(cache, home)
    replica = home.resolve(strict=True) / "verificable" / graph.name
    replica.mkdir(mode=0o700, parents=True)
    for source in (graph / "packages", tactics):
        check(source.resolve(strict=True) == source, "unexpected dependency link")
    # Preserve Lake timestamps and use copy-on-write where available.
    flags = ["-cpR"] if sys.platform == "darwin" else ["-a", "--reflink=auto"]
    subprocess.run(["/bin/cp", *flags, graph / "packages", tactics, replica], check=True)
    for obj, *_ in before[0].values():
        copy = replica / obj.relative_to(graph)
        check(copy.resolve(strict=True).is_relative_to(replica) and not copy.samefile(obj),
              f"dependency copy still aliases {obj.name}")
        check(copy.read_bytes() == obj.read_bytes(), f"dependency copy changed {obj.name}")
    print(f"Prepared a private Lake dependency copy in {time.monotonic() - start:.2f} s")


def common_objects(cache):
    graphs = list(cache.glob("lake-v1-*"))
    check(len(graphs) == 1, "expected one restored graph")
    graph = graphs[0]
    check(not list(graph.glob("vrml-v2-*")), "tactics must build locally")
    common = {
        "hax": graph / "packages/hax/.lake/build/lib/lean/Hax.olean",
        "aeneas": graph / "packages/aeneas/backends/lean/.lake/build/lib/lean/Aeneas.olean",
    }
    result = {}
    for name, root in common.items():
        check(root.is_file(), f"missing {name} library")
        result[name] = {p: object_stamp(p) for p in root.parent.rglob("*.olean")}
    return result


def object_stamp(path):
    info = path.stat()
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns


def unchanged(objects):
    return sum(path.is_file() and object_stamp(path) == stamp
               for path, stamp in objects.items())


if __name__ == "__main__":
    xdg = Path(os.getenv("XDG_CACHE_HOME", ""))
    cache = ((xdg if xdg.is_absolute() else Path.home() / ".cache") / "verificable").resolve()
    restored = "--restored" in sys.argv[2:]
    if restored:
        check(os.environ.get("GITHUB_EVENT_NAME") in {"pull_request", "workflow_dispatch"}
              and os.environ.get("REGISTRY") == "false"
              and cache.is_relative_to(Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)),
              "only checked job-local CI caches may be restored")
        previous_objects = common_objects(cache)
        print("First proof starts with checked cross-run dependencies.")
    else:
        check(not cache.exists(), "requires a disposable runner with an empty Verificable cache")
        print("First proof starts with an empty Verificable cache.")
    good, first = run("good")
    before = snapshot(good, cache)
    if restored:
        for library, objects in previous_objects.items():
            print(f"{library} modules unchanged after Lake checks: "
                  f"{unchanged(objects)}/{len(objects)}")
    warm, second = run("warm")
    after = snapshot(warm, cache)
    check(before == after, "shared objects or their Vermilion record changed")
    check(first == second, "verification results differ")
    print("Reused four common objects. Both runs built private subjects and checked fresh proofs.")
    check_recovery(cache, before, first)
    check(snapshot(warm, cache) == before, "recovery modified the original cache")
    for previous in (good, warm):
        check_private(previous)
        check_evidence(previous)
    if "--parallel" in sys.argv[2:]:
        prepare_parallel(cache, before, Path(sys.argv[1]) / "parallel-cache")
