"""Measure a pinned public crate in a disposable directory. Python 3.12+, Unix."""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
from pathlib import Path


HERE = Path(__file__).resolve().parent
PLAN = json.loads((HERE / "plan.json").read_bytes())
SAMPLE = PLAN["sampling"]
LIMITS = PLAN["limits"]
CRATE = f"{PLAN['project']}-{PLAN['version']}"
URL = f"https://static.crates.io/crates/fancy-regex/{CRATE}.crate"
CARGO = ["cargo", "test", "--locked", "--offline", "--lib", "--tests"]
FRESH = ["--fresh", "--json", "--edition", "2021", "--timeout", str(LIMITS["proof_timeout_seconds"])]
FUNCTION = "get_flag_value"
CONTRACT = b"#[hax_lib::ensures(|result| (!flag_value || result == enum_value) && (flag_value || result == 0))]\n"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def measure(metrics, stage, command, cwd, env, expected=0):
    require(shutil.disk_usage(cwd).free >= 8 * 2**30, "less than 8 GiB free")
    print(stage, file=sys.stderr, flush=True)
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic_ns()
        with subprocess.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err) as p:
            _, status, usage = os.wait4(p.pid, 0)
            p.returncode = os.waitstatus_to_exitcode(status)
        metrics[stage] = {
            "exit": p.returncode,
            "wall_ms": round((time.monotonic_ns() - start) / 10**6, 3),
            "max_rss_bytes": usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024),
        }
        out.seek(0)
        err.seek(0)
        stdout, stderr = out.read().decode(), err.read().decode()
    if p.returncode != expected:
        print(stderr[-2000:], stdout[-2000:], file=sys.stderr)
        raise ValueError(f"{stage} exited {p.returncode}, expected {expected}")
    return stdout, stderr


def unpack(root, metrics, env):
    archive = root / "source.crate"
    measure(metrics, "download", [
        "curl", "-fsSL", "--max-time", "60", "--retry", "2", URL, "-o", archive
    ], root, env)
    require(digest(archive.read_bytes()) == PLAN["archive_sha256"], "unexpected crate")
    with tarfile.open(archive) as source:
        source.extractall(root, filter="data")
    crate = root / CRATE
    vcs = json.loads((crate / ".cargo_vcs_info.json").read_bytes())
    require(vcs == {"git": {"sha1": PLAN["revision"]}, "path_in_vcs": ""}, "unexpected revision")
    manifest = tomllib.loads((crate / "Cargo.toml").read_text())
    require(manifest["features"]["default"] == PLAN["environment"]["features"], "features changed")
    require(manifest["package"]["edition"] == "2021", "unexpected edition")
    for path, key in [("LICENSE", "license_sha256"), ("Cargo.lock", "lock_sha256")]:
        require(digest((crate / path).read_bytes()) == PLAN[key], f"unexpected {path}")
    return crate


def baseline(root, env):
    metrics = {}
    start = time.monotonic_ns()
    crate = unpack(root, metrics, env)
    host = re.search(r"^host: (.+)$", subprocess.check_output(
        ["rustc", "-vV"], text=True
    ), re.M)[1]
    measure(metrics, "fetch", ["cargo", "fetch", "--locked", "--target", host], crate, env)
    setup = round((time.monotonic_ns() - start) / 10**6, 3)
    for stage in ("cold_build", "warm_build"):
        measure(metrics, stage, [*CARGO, "--no-run"], crate, env)
    stdout, stderr = measure(
        metrics, "original", [*CARGO, "--", "--test-threads=1"], crate, env
    )
    targets = re.findall(r"Running (?:unittests )?(\S+\.rs) \(", stderr)
    counts = re.findall(
        r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; "
        r"(\d+) measured; (\d+) filtered out;", stdout, re.M
    )
    require(len(targets) == len(counts) == 11, "expected library and ten integrations")
    suites = {}
    for name, values in zip(targets, counts, strict=True):
        passed, failed, ignored, measured, filtered = map(int, values)
        require(failed == measured == filtered == 0, f"incomplete suite {name}")
        suites[name] = {"passed": passed, "failed": failed, "ignored": ignored}
    files = sorted(crate.rglob("*.rs"))
    return crate, {
        "host": host,
        "setup_ms": setup,
        "rust_files": len(files),
        "rust_lines": sum(len(f.read_bytes().splitlines()) for f in files),
        "suites": suites,
        "metrics": metrics,
    }


def environment(root):
    env = dict(os.environ, CARGO_HOME=str(root / "cargo"), CARGO_TARGET_DIR=str(root / "target"),
               CARGO_BUILD_BUILD_DIR=str(root / "target"),
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0",
               CARGO_PROFILE_DEV_STRIP="none", CARGO_PROFILE_TEST_STRIP="none",
               CARGO_INCREMENTAL="0", CARGO_BUILD_JOBS="2", CARGO_TERM_COLOR="never",
               TMPDIR=str(root), VERIFICABLE_INCREMENTAL="off")
    if sys.platform == "darwin":
        # GNU cc on macOS can abort the test harness on the first failed assertion.
        env["CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER"] = "/usr/bin/cc"
    return env


def cli(metrics, stage, args, cwd, env, expected):
    output, _ = measure(metrics, stage, ["cargo", "verificable", *args], cwd, env, expected)
    report = json.loads(output)
    require(report["version"] == PLAN["verificable"]["version"], "unexpected Verificable version")
    require(report["exit_code"] == expected, f"inconsistent exit for {stage}")
    if "--fresh" in args:
        require(report["edition"] == "2021", "unexpected proof or PBT edition")
    return report


def preview(crate, metrics, env):
    report = cli(metrics, "preview", ["generalize", "--test", "regex_options", "--json"],
                 crate, env, 0)
    target, = report["targets"]
    tests = target["tests"]
    require(target["target"] == "regex_options" and not report["changed_files"], "wrong preview")
    selected = {
        t["function"]: {"line": t["line"], "action": t["action"], "reason": t["reason"]}
        for t in tests if t["function"].startswith("check_") and "casing" in t["function"]
    }
    require(selected.keys() == SAMPLE["tests"].keys(), "sample changed")
    for name, row in selected.items():
        require(row["line"] == SAMPLE["tests"][name][0] + 1, f"moved test {name}")
    return {"summary": report["summary"], "selected": selected}


def in_context(crate, metrics, env):
    rows = {}
    for name in SAMPLE["functions_in_src_lib_rs"]:
        report = cli(metrics, name, [*FRESH, "--function", name, "src/lib.rs"], crate, env, 2)
        require(report["error"]["kind"] == "input" and not report["verified"]
                and report["replayed"] == 0, "expected input rejection")
        reason, = [b for b in report["blockers"] if b.startswith(name + ": ")]
        rows[name] = {"status": report["status"], "reason": reason}
    return rows


def prepare(crate, copy, mutant):
    """Use the pinned line ranges. Only the control changes a production byte."""
    shutil.copytree(crate, copy)
    lib = copy / "src/lib.rs"
    lines = lib.read_bytes().splitlines(keepends=True)
    start, end = SAMPLE["functions_in_src_lib_rs"]["RegexOptions::get_flag_value"]
    item = b"".join(lines[start - 1:end])
    require(digest(item) == SAMPLE["isolated_item_sha256"], "unexpected implementation")
    if mutant:
        require(lines[626].strip() == b"0", "wrong mutation site")
        lines[626] = lines[626].replace(b"0", b"1")
        item = b"".join(lines[start - 1:end])
    lib.write_bytes(b"".join(lines) + b"\n#[cfg(test)]\nmod study;\n")
    (copy / "src/item.rs").write_bytes(item)
    shutil.copyfile(HERE / "cases.rs", copy / "src/study.rs")
    tests = (copy / "tests/regex_options.rs").read_text().splitlines()
    patterns = []
    for name, (first, last) in SAMPLE["tests"].items():
        block = "\n".join(tests[first - 1:last])
        require(f"fn {name}()" in block, "unexpected test range")
        pairs = re.findall(r'RegexBuilder::new\(r"([^"]+)"\)\.case_insensitive\((true|false)\)', block)
        patterns.extend(f"({json.dumps(pattern)}, {flag})" for pattern, flag in pairs)
    (copy / "src/patterns.rs").write_text(
        "const PATTERNS: [(&str, bool); 5] = [" + ", ".join(patterns) + "];\n"
    )
    return item


def native(copy, metrics, env, variant):
    expected = 101 if variant == "mutant" else 0
    cargo = ["cargo", "test", "--locked", "--offline"]
    original, _ = measure(metrics, f"{variant}_examples", [
        *cargo, "--test", "regex_options", "--", "casing", "--test-threads=1"
    ], copy, env, expected)
    examples = dict(re.findall(r"^test (\w+) \.\.\. (ok|FAILED)$", original, re.M))
    require(examples.keys() == SAMPLE["tests"].keys(), "incomplete original examples")
    stdout, stderr = measure(metrics, f"{variant}_cases", [
        *cargo, "--lib", "--", "study::", "--test-threads=1", "--nocapture"
    ], copy, env, expected)
    outcomes = dict(re.findall(r"^test study::(\w+) \.\.\. (ok|FAILED)$", stdout, re.M))
    counts = {}
    for row in re.findall(r"^CASE (\w+) (\d+) (\d+) (\d+) (\d+)$", stderr, re.M):
        name, *values = row
        counts[name] = dict(zip(("inputs", "expected", "matched", "mismatches"),
                                map(int, values), strict=True))
        counts[name].update(example=examples[name], property=outcomes[name])
    require(counts.keys() == examples.keys() and len(outcomes) == len(counts) + 2,
            "missing property or link check")
    link, = re.findall(r"^LINK (\d+)$", stderr, re.M)
    flags, = re.findall(r"^FLAGS (\d+) (\d+)$", stderr, re.M)
    require(outcomes["isolated_item_agrees_with_method"] == "ok", "extraction mismatch")
    return {"cases": counts, "link_comparisons": int(link), "flag_inputs": int(flags[0]),
            "flag_mismatches": int(flags[1]), "flag_test": outcomes["assembled_flags"]}


def pbt(root, metrics, env, variant):
    args = ["test", "--pbt", *FRESH, "--function", FUNCTION]
    file = f"{variant}.rs"
    expected = 7 if variant == "mutant" else 6
    report = cli(metrics, f"{variant}_pbt", [
        *args, "--seed", str(LIMITS["pbt_seed"]), "--cases", str(LIMITS["pbt_cases"]), file
    ], root, env, expected)
    target, = report["targets"]
    method, = target["methods"]
    require(target["name"] == FUNCTION and method["name"] == "pbt"
            and not report["verified"] and target["property"] == "contracts"
            and not target["requires"] and report["seed"] == LIMITS["pbt_seed"], "wrong PBT")
    result = {key: method[key] for key in (
        "status", "inputs", "attempts", "duplicates", "filtered", "exhaustive"
    )}
    if variant == "mutant":
        failure = target["failure"]
        replay = cli(metrics, "replay", [*args, "--replay", failure["replay"], file],
                     root, env, 7)
        repeated, = replay["targets"]
        keys = ("kind", "input", "result", "replay")
        require(all(failure[k] == repeated["failure"][k] for k in keys),
                "PBT replay did not reproduce the same witness")
        result["failure"] = {k: failure[k] for k in keys}
        result["replay_status"] = replay["status"]
    return result


def proof(root, metrics, env, variant):
    control = variant == "mutant"
    source = root / f"{variant}.rs"
    with tempfile.TemporaryDirectory(dir=root) as private:
        work = Path(private) / "proof"
        report = cli(metrics, f"{variant}_proof", [*FRESH, "--keep", work, source],
                     root, env, 1 if control else 0)
        # A fresh workspace links the existing packages after acquiring the
        # Lake lock. This interval also includes CLI setup around the lock.
        link = work / "proofs/lean/.lake/packages"
        require(link.is_symlink(), "expected the shared Lake dependency cache")
        gap = link.lstat().st_mtime_ns - (work / "lean.log").stat().st_mtime_ns
        metrics[f"{variant}_proof"]["dependency_gap_ms"] = round(gap / 10**6, 3)
        require((work / "src/lib.rs").read_bytes() == source.read_bytes(), "hax input changed")
        require(report["scope"] == "file" and not report["excluded"] and not report["blockers"]
                and [t["name"] for t in report["targets"]] == [FUNCTION], "wrong proof scope")
        extraction = work / "proofs/lean/Subject/Extraction"
        functions = (extraction / "Funs.lean").read_bytes()
        obligations = (extraction / "ProofObligations.lean").read_bytes()
        contracts = re.findall(rb"^theorem (\w+)\.spec\.proof\b", obligations, re.M)
        require(contracts == [FUNCTION.encode()], "unexpected hax proof obligations")
        branch = b"else ok 1#u32" if control else b"else ok 0#u32"
        require(functions.count(branch) == 1, "wrong extracted branch")
        checks = ["open", work] if control else ["logs", work, FUNCTION]
        subprocess.run([sys.executable, "-B", HERE.parents[1] / "ci/results.py", *checks],
                       check=True)
        require(sorted((work / "correspondence.log").read_text().splitlines()) == [
            f"VERIFICABLE RELATED subject.{FUNCTION}",
            f"VERIFICABLE RELATED subject.{FUNCTION}.post",
        ], "missing body or postcondition correspondence")
        log = (work / "prove.log").read_text()
        goals, = re.findall(rf"^VERIFICABLE GOALS {FUNCTION} (\d+)$", log, re.M)
        modules = []
        if not control:
            for name in ("correspondence-replay", "spec-replay", "replay"):
                line = (work / f"{name}.log").read_text().strip()
                modules.append(line.removeprefix("replaying "))
        return {
            "source_sha256": digest(source.read_bytes()),
            "funs_sha256": digest(functions),
            "specs_sha256": digest((extraction / "Specs.lean").read_bytes()),
            "obligations_sha256": digest(obligations),
            "contract_obligations": len(contracts),
            "goals": int(goals),
            "kernel_replays": modules,
            **{key: report[key] for key in (
                "status", "verified", "file_verified", "theorems", "replayed", "rungs"
            )},
            **({"open_goals": report["open_goals"]} if control else {}),
        }, functions


def trial(root):
    env = environment(root)
    for tool in ("cargo", "rustc"):
        version = subprocess.check_output([tool, "--version"], env=env, text=True).strip()
        require(version == f"{tool} " + PLAN["environment"][tool], f"unexpected {tool}")
    crate, result = baseline(root, env)
    result["verificable_sha256"] = digest(Path(shutil.which("cargo-verificable")).read_bytes())
    metrics = result["metrics"]
    result["preview"] = preview(crate, metrics, env)
    result["in_context"] = in_context(crate, metrics, env)
    variants = ("original", "mutant")
    for variant in variants:
        copy = root / variant
        item = prepare(crate, copy, variant == "mutant")
        (root / f"{variant}.rs").write_bytes(CONTRACT + item)
        result[variant] = native(copy, metrics, env, variant)
        result[variant]["item_sha256"] = digest(item)
    # Release native build space. Verificable isolates its own builds and
    # uses the existing pinned extraction and Lake dependency caches.
    shutil.rmtree(root / "target")
    env.pop("CARGO_HOME")
    extracted = {}
    for variant in variants:
        result[variant]["pbt"] = pbt(root, metrics, env, variant)
        result[variant]["proof"], extracted[variant] = proof(root, metrics, env, variant)
    require(extracted["original"].replace(b"else ok 0#u32", b"else ok 1#u32")
            == extracted["mutant"], "unexpected difference in hax output")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", action="store_true", help="run only the untouched suite once")
    args = parser.parse_args()
    results = []
    for index in range(1 if args.baseline else LIMITS["confirmation_runs"]):
        print(f"Run {index + 1}", file=sys.stderr)
        with tempfile.TemporaryDirectory(prefix="project-") as tmp:
            root = Path(tmp).resolve()
            if args.baseline:
                _, result = baseline(root, environment(root))
                print(json.dumps(result, indent=2))
                return
            results.append(trial(root))
    print(json.dumps({"plan_sha256": digest((HERE / "plan.json").read_bytes()),
                      "runs": results}, indent=2))


if __name__ == "__main__":
    main()
