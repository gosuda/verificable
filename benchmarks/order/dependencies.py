"""Use a prepared set of Lake packages without updating or copying them.

The CLI always requests cache get, build and env. In a private PATH, map those
three requests to local object checks, direct Lean compilation and exec. No
other command is accepted. The real lean and leanchecker do all the checking.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
BUILD = Path(".lake/build/lib/lean")
TARGETS = ["Subject.Extraction", "Vermilion.Obligations", "Audit", "SpecAudit", "CorrespondenceAudit"]


def library_paths(packages):
    manifest = json.loads((ROOT / "lean/lake-manifest.json").read_text())
    paths = []
    for package in manifest["packages"]:
        repo = packages / package["name"]
        rev = subprocess.check_output(["git", "-C", repo, "rev-parse", "HEAD"], text=True)
        if rev.strip() != package["rev"]:
            raise ValueError(f"wrong revision for {repo.name}")
        paths.append(repo / (package["subDir"] or "") / BUILD)
    return paths


def lean_path(paths):
    return os.pathsep.join(str(p.resolve()) for p in paths)


def module_path(name):
    return Path(*name.split("."))


def compile_local(name, compiled):
    if name in compiled:
        return
    source = module_path(name).with_suffix(".lean")
    for dep in re.findall(r"^(?:public )?import ([\w.]+)", source.read_text(), re.M):
        if module_path(dep).with_suffix(".lean").is_file():
            compile_local(dep, compiled)
    obj = BUILD / source.with_suffix(".olean")
    obj.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    subprocess.run(["lean", "-o", obj, source], check=True)
    compiled.add(name)


def dispatch(packages, args):
    if Path("lake-manifest.json").read_bytes() != (ROOT / "lean/lake-manifest.json").read_bytes():
        raise ValueError("unexpected Lake manifest")
    libraries = library_paths(packages)
    os.environ["LEAN_PATH"] = lean_path([BUILD, *libraries])
    if args == ["exe", "cache", "get", *(ROOT / "lean/mathlib-modules").read_text().split()]:
        for name in args[3:]:
            obj = module_path(name).with_suffix(".olean")
            if not any((lib / obj).is_file() for lib in libraries):
                raise ValueError(f"missing prepared object for {name}")
        print("Using prebuilt Mathlib objects from the pinned checkout")
    elif args == ["build", *TARGETS]:
        compiled = set()
        for name in TARGETS:
            compile_local(name, compiled)
    elif args[:2] in (["env", "lean"], ["env", "leanchecker"]):
        os.execvp(args[1], args[1:])
    else:
        raise ValueError(f"unrecognized Lake command {args}")


if __name__ == "__main__":
    dispatch(Path(sys.argv[1]).resolve(), sys.argv[2:])
