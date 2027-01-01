"""Check local proof attribution, reached calls and the reviewed inventory.

Run with cargo-verificable from this checkout first on PATH. Add --inventory
for the longer batch and named-retry regression from issue 33.
"""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

SOURCE = """pub fn increment(n: u8) -> u8 { n + 1 }
pub fn price(n: u8) -> u8 { increment(n / 2) }
pub fn quote(n: u8) -> u8 { price(n) }
pub fn independent(n: u8) -> u8 { n }
"""

CALLS = """#[hax_lib::requires(x < 20)]
#[hax_lib::ensures(|r| r == x)]
fn keep(x: u8) -> u8 { x }

#[hax_lib::ensures(|r| r == n)]
pub fn route(n: u8) -> u8 {
    if n < 12 { keep(n) } else if n < 21 { keep(n) } else { n }
}
"""


INDEPENDENT = """#[hax_lib::ensures(|r| r == n)]
pub fn left(n: u8) -> u8 { 0 }
#[hax_lib::ensures(|r| r == n)]
pub fn right(n: u8) -> u8 { 1 }
#[hax_lib::ensures(|r| r == 0)]
pub fn joined(n: u8) -> u8 { if n < 10 { left(n) } else { right(n) } }
"""


def run(root, code, *flags):
    cmd = ["cargo", "verificable", *flags, "--json"]
    result = subprocess.run(cmd, cwd=root, stdout=subprocess.PIPE)
    if result.returncode != code:
        raise SystemExit(f"{cmd} returned {result.returncode}, expected {code}: {result.stdout[:1024]!r}")
    data = json.loads(result.stdout)
    verified = code == 0 and (flags[0] != "inventory" or "--prove" in flags)
    if data["exit_code"] != code or data["verified"] is not verified:
        raise SystemExit(f"wrong verdict for {cmd}")
    print(*flags, data["status"], flush=True)
    return data


def expect(condition, message):
    if not condition:
        raise SystemExit(message)


def locate(text, span):
    return text.encode()[span["start"]:span["end"]].decode()


def inventory(root):
    (root / "Cargo.toml").write_text(
        "[package]\nname='proof_origins'\nversion='0.1.0'\nedition='2024'\n[workspace]\n")
    source = root / "src/lib.rs"
    source.parent.mkdir()
    source.write_text(SOURCE)
    subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=root, check=True)
    flags = ["inventory", "--trusted", "--lib"]
    review = run(root, 0, *flags)["review"]
    (root / "required.json").write_text(json.dumps(review))
    flags.extend(["--prove", "--required", "required.json"])
    failed = run(root, 1, *flags)
    items = {row["name"]: row for row in failed["items"]}
    expect(not failed["required_met"] and failed["replayed"] == 1 and len(items) == 4,
           "an open dependency must block the required review")
    expect(items["independent"]["proved"] and items["independent"]["status"] == "proved",
           "the independent proof was lost")
    chain = ["quote", "price", "increment"]
    for i, name in enumerate(chain):
        row = items[name]
        expect(row["status"] == "open_goals" and not row["proved"] and row["proof"] is None,
               "a failed attempt supplied a theorem")
        goals = row["open_goals"]
        expect(goals["origin"] == ("local" if name == "increment" else "dependency"), goals)
        goal, = goals["obligations"]
        expect(goal["declaration"] == "subject.increment.spec.proof" and goal["path"] == chain[i:],
               "lost the shared open declaration")
        expect(locate(SOURCE, goal["range"]).startswith("pub fn increment"), "wrong declaration span")
        expect([locate(SOURCE, edge["range"]) for edge in goal["via"]] == ["price(n)", "increment(n / 2)"][i:],
               "wrong call chain")
    source.write_text(SOURCE.replace("n + 1", "if n < 255 { n + 1 } else { n }"))
    for repeat in range(2):
        fixed = run(root, 0, *flags)
        expect(fixed["required_met"] and fixed["replayed"] == 4 and fixed["review"] == review,
               "changed the registered review or lost a theorem")
        expect(all(row["proved"] and not row.get("open_goals") for row in fixed["items"]),
               "the fixed report retained an unresolved declaration")
        if repeat:
            expect(fixed["incremental"]["reused_theorems"] == 4 and fixed["incremental"]["replayed_now"] == 0,
                   "changed cache coverage on the second fixed run")


def calls(root):
    source = root / "calls.rs"
    source.write_text(CALLS)
    flags = ["test", "--pbt", "--function", "route"]
    ordinary = run(root, 6, *flags, source.name)
    expect(ordinary["targets"][0]["methods"][0]["inputs"] == 256, "incomplete property control")
    flags.append("--check-calls")
    failure = run(root, 7, *flags, source.name)["targets"][0]["failure"]
    expect(failure["kind"] == "call_requires_violated" and failure["input"] == {"n": "20"},
           "the call must be checked when its branch runs")
    again = run(root, 7, *flags, "--replay", failure["replay"], source.name)
    expect(again["targets"][0]["failure"]["call"] == failure["call"], "replay moved to another call")
    verify = ["--inspect", "--function", "route", source.name]
    failed = run(root, 1, *verify)
    expect("inspection" not in failed and failed["theorems"] == [], "partial evidence escaped")
    goals = failed["open_goals"]
    goal, = goals["obligations"]
    sites = goal["precondition_sites"]
    expect(goals["origin"] == "local" and goal["declaration"] == "subject.route.calls.proof",
           "a call obligation was attributed to the callee")
    start = failure["call"]["start"]
    expect({s["range"]["start"] for s in sites} == {CALLS.index("keep(n)"), CALLS.rindex("keep(n)")}
           and CALLS.rindex("keep(n)") == start, "lost the distinction between the two calls")
    source.write_text(CALLS.replace("n < 21", "n < 20"))
    proof = run(root, 0, *verify)
    expect(not proof["file_verified"] and proof["replayed"] == 2, "expanded a named proof to the file")
    stats = proof["incremental"]
    expect(stats["reused"] == 0 and stats["replayed_now"] == 2, "inspection must be fresh")
    rows = proof["inspection"]["declarations"]
    names = {row["name"]: row for row in rows}
    expect(len(rows) == len(names) and {row["target"] for row in rows} == {"route", "keep"},
           "missing, duplicate or unexpected inspection")
    for name in ("subject.route.calls.proof", "subject.keep.spec.proof", "Verificable.Source.route.correct"):
        row = names[name]
        expect(row["type"] and row["kind"] == "theorem" and row["value"] is None and row["dependencies"],
               "missing inspected theorem")
    expect("20" in names["subject.keep.pre"]["value"], "missing reviewed precondition")


def independent_goals(root):
    source = root / "branches.rs"
    source.write_text(INDEPENDENT)
    failed = run(root, 1, "--function", "joined", "--inspect", source.name)
    expect(failed["replayed"] == 0 and not failed["theorems"] and "inspection" not in failed,
           "a failed component exposed a theorem")
    goals = failed["open_goals"]
    paths = {"left": ["joined", "left"], "right": ["joined", "right"], "joined": ["joined"]}
    rows = goals["obligations"]
    expect(goals["origin"] == "local" and len(rows) == len(paths)
           and {row["target"]: row["path"] for row in rows} == paths,
           "lost an independent helper or the caller's own open goal")
    for row in rows:
        name = row["target"]
        expect(row["declaration"] == f"subject.{name}.spec.proof"
               and f"pub fn {name}(" in locate(INDEPENDENT, row["range"]),
               "attributed an open goal to the wrong declaration")
        calls = [locate(INDEPENDENT, site["range"]) for site in row["via"]]
        expect(calls == ([] if name == "joined" else [f"{name}(n)"]), "wrong branch")


def changed_component(root):
    # The older success must still exist when both equal-length edits are
    # checked. Keep a disjoint theorem ahead of the changed one in the file.
    original = """#[hax_lib::ensures(|r| r == n)]
pub fn carry(n: u8) -> u8 { n }

#[hax_lib::ensures(|r| r <= 5)]
pub fn ceiling(n: u8) -> u8 { if n > 5 { 5 } else { n } }
"""
    path = root / "parts.rs"
    path.write_text(original)
    initial = run(root, 0, "--fresh", path.name)
    stats = initial["incremental"]
    expect(stats["replayed_now"] == 2 and stats["stored"] == 2, "missing two independent proofs")
    for source in (original.replace("<= 5", "<= 4"), original.replace("{ 5 }", "{ 6 }")):
        expect(source != original and len(source) == len(original), "invalid test edit")
        path.write_text(source)
        failed = run(root, 1, path.name)
        stats = failed["incremental"]
        expect([(unit["name"], unit["status"]) for unit in stats["units"]]
               == [("carry", "reused"), ("ceiling", "executed")] and stats["stored"] == 0,
               "the changed component was reused or the unrelated proof was lost")
        obligation, = failed["open_goals"]["obligations"]
        expect(obligation["target"] == "ceiling" and not failed["theorems"] and failed["replayed"] == 0,
               "a stale proof was promoted after a contract or body edit")
    path.write_text(original)
    again = run(root, 0, path.name)
    stats = again["incremental"]
    expect(stats["reused_theorems"] == 2 and stats["replayed_now"] == 0
           and again["theorems"] == initial["theorems"], "restoring the source changed its evidence")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inventory", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        if args.inventory:
            inventory(Path(tmp))
        else:
            calls(Path(tmp))
            independent_goals(Path(tmp))
            changed_component(Path(tmp))
