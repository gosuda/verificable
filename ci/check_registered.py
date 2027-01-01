"""Check a missed edit and a repeated five-method PR check in temporary projects.

Put cargo-verificable, cargo-mutants 27.1.0 and the proof tools on PATH.
Pass the unpacked source crate as the only argument. Fetch its dependencies
first. This test runs the full Cargo test suite in each disposable copy.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

CAP = """#[hax_lib::ensures(|r| r <= 5 && r <= n)]
pub fn cap(n: u8) -> u8 { if n > 5 { 5 } else { n } }
"""
LOWER = """#[hax_lib::ensures(|r| r == n)]
pub fn lower(n: i8) -> i8 { n }
"""
MODEL = """use verificable::testing::{cases::Cases, schedule::Model};
struct Step(bool);
impl Model for Step {
    type Id = u8;
    type Failure = &'static str;
    fn runnable(&self) -> Option<Vec<u8>> { self.0.then(|| vec![0]) }
    fn step(&mut self, _: u8) -> Result<(), Self::Failure> {
        self.0 = false;
        @OBSERVATION@
        Ok(())
    }
}
verificable::dst_test!(checked, model, Cases::fixed([()]), |_| Step(true), |s| s.0);
"""


def setup(path, source):
    project = path / "small"
    src = project / "src"
    src.mkdir(parents=True)
    (project / "Cargo.toml").write_text(f"""[package]
name = "small"
version = "0.1.0"
edition = "2021"
[dependencies]
hax-lib = "=0.5.1"
[dev-dependencies]
verificable = {{ path = {json.dumps(str(source), ensure_ascii=False)} }}
[workspace]
""")
    return project, dict(os.environ, CARGO_NET_OFFLINE="true",
                         VERIFICABLE_INCREMENTAL_DIR=str(path / "results"))


def check(path, source):
    project, env = setup(path, source)
    src = project / "src"
    (src / "lib.rs").write_text("pub mod cap;\npub mod lower;\npub mod save;\n")
    (src / "cap.rs").write_text(CAP)
    (src / "lower.rs").write_text(LOWER)
    (src / "save.rs").write_text("pub fn save() -> Result<u8, String> { Ok(1) }\n")
    for args in (["generate-lockfile", "--offline"],
                 ["verificable", "init", "src/cap.rs"],
                 ["verificable", "init", "--test", "src/lower.rs"]):
        subprocess.run(["cargo", *args], cwd=project, env=env, check=True)
    (project / "tests/verificable_dst.rs").write_text(MODEL.replace(
        "@OBSERVATION@", 'if let Ok(n) = small::save::save() { if n != 1 { return Err("wrong stored value") } }'))

    def inputs():
        return {p: p.read_bytes() for p in project.rglob("*")
                if "target" not in p.relative_to(project).parts and p.is_file()}

    before = inputs()
    cmd = ["cargo", "verificable", "check", "--json", "--cases", "20", "--limit", "2"]
    run = subprocess.run(cmd, cwd=project, env=env, stdout=subprocess.PIPE, text=True)
    row = json.loads(run.stdout)
    methods = row["methods"]
    results = {name: (m["passed"], m["failed"]) for name, m in methods.items()}
    edits = methods["mutation"]["evidence"][0]["mutants"]
    print(json.dumps({"cargo": row["cargo"], "counts": results, "elapsed_ms": row["elapsed_ms"],
                      "mutants": [(m["name"], m["status"], m["failed_tests"]) for m in edits]}))
    # Both edits receive the same tests. Zero satisfies this deliberately
    # weak contract. One violates it for n = 0 and the proof must detect it.
    if (run.returncode != 7 or row["exit_code"] != 7 or row["verified"] or row["timed_out"]
            or row["cargo"]["tests"] != 3 or row["cargo"]["exit_code"] != 0
            or results != {"proof": (1, 0), "property": (2, 0), "simulation": (1, 0),
                           "fault": (2, 0), "mutation": (1, 1)}
            or any(m["incomplete"] for m in methods.values())
            or not edits[0]["name"].endswith("replace cap -> u8 with 0")
            or edits[0]["status"] != "missed" or edits[0]["failed_tests"]
            or not edits[1]["name"].endswith("replace cap -> u8 with 1")
            or edits[1]["status"] != "caught" or edits[1]["failed_tests"] != ["verify_source"]
            or inputs() != before):
        raise ValueError(row)


def repeated_diff(path, source):
    project, env = setup(path, source)
    src = project / "src"
    (src / "lib.rs").write_text("pub mod cap;\npub mod save;\n")
    (src / "cap.rs").write_text("#[hax_lib::ensures(|r| r == n)]\npub fn cap(n: u8) -> u8 { n }\n")
    (src / "save.rs").write_text("pub fn save(n: i8) -> Result<i8, String> { Ok(n) }\n")
    tests = project / "tests"
    tests.mkdir()
    (tests / "verificable_dst.rs").write_text(MODEL.replace(
        "@OBSERVATION@", 'if small::cap::cap(3) != 3 { return Err("wrong value") }'))
    (tests / "behavior.rs").write_text("""#[test]
fn accepts_the_response_and_survives_an_error() {
    assert_eq!(small::cap::cap(7), 7);
    if let Ok(n) = small::save::save(-2) { assert_eq!(n, -2); }
}
""")
    subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=project, env=env, check=True)
    patch = path / "changes.diff"
    with patch.open("wb") as changes:
        for file in ("src/cap.rs", "src/save.rs"):
            diff = subprocess.run(["git", "diff", "--no-index", "--src-prefix=a/", "--dst-prefix=b/",
                                   "--unified=0", "--", "/dev/null", file], cwd=project, stdout=changes)
            if diff.returncode != 1:
                raise ValueError("expected an added file")
    cmd = ["cargo", "verificable", "check", "--in-diff", str(patch), "--limit", "5",
           "--timeout", "900", "--incremental", "--json"]
    for warm in (False, True):
        run = subprocess.run(cmd, env=env, cwd=project, stdout=subprocess.PIPE)
        data = json.loads(run.stdout)
        passed = {k: m["passed"] for k, m in data["methods"].items()}
        stats = data["incremental"]
        print(json.dumps(dict(elapsed_ms=data["elapsed_ms"], passed=passed, incremental=stats)), flush=True)
        # Cargo must still run. Its elapsed time must never affect a cache key.
        if (run.returncode != 6 or data["exit_code"] != 6 or data["verified"] or data["timed_out"]
                or data["cargo"]["tests"] != 2 or data["cargo"]["exit_code"] != 0
                or passed != {"proof": 1, "property": 1, "simulation": 1, "fault": 2, "mutation": 5}
                or stats["replayed_now"] != int(not warm) or stats["reused_theorems"] != int(warm)
                or stats["bypassed"] or stats["executed"] != (0 if warm else 12)
                or stats["reused"] != (12 if warm else 0)):
            raise ValueError(data)


if __name__ == "__main__":
    source = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        repeated_diff(Path(tmp).resolve(), source)
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp).resolve(), source)
