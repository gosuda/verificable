"""Check archive contents against the exact committed tree and extract README samples."""
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import tomllib
from pathlib import Path


def git(*args):
    return subprocess.check_output(["git", *args])


def check(condition, reason):
    if not condition:
        raise SystemExit(reason)


archive = Path(sys.argv[1])
release = "0.8.0"
prefix = f"verificable-{release}/"
tracked = git("ls-tree", "-r", "--name-only", "HEAD", "--", "src", "tests", "lean",
              "cases", "examples/network.rs", "examples/turmoil", "examples/lean_schedule",
              "examples/refund_schedule", "examples/tokio_refund.rs", "examples/fault_refund.rs",
              "examples/minimal_scenario.rs", "examples/refund_history.rs",
              "examples/refund_recovery.rs", "examples/schedule_cost.rs", "examples/schedule_cost",
              "examples/storage_crash.rs", "examples/storage_crash_paths.rs",
              "examples/transactions.rs", "examples/transactions", "examples/allocation", "examples/evidence",
              "examples/distribution.rs", "examples/stateful_refunds.rs", "examples/targeted.rs",
              "skills/verificable",
              "demo/challenge", "demo/quota/quota.rs", "demo/quota/reproduce.sh",
              "demo/check.sh", "demo/grid", "demo/packet", "demo/refund", "demo/seller-balance",
              "README.md", "Cargo.lock", "LICENSE", "NOTICE").decode().splitlines()
tracked = [path for path in tracked if path != "examples/lean_schedule/.gitignore"]
with tarfile.open(archive, "r:gz") as package:
    members = package.getmembers()
    check(all(m.isfile() and m.name.startswith(prefix) for m in members), "invalid entry")
    # Windows must produce the same archive checksum as the publishing host.
    for member in members:
        check(member.mode & 0o111 == 0,
              f"{member.name} has executable bits that Windows packages cannot preserve")
    names = [m.name[len(prefix):] for m in members]
    # An inventory derived only from HEAD cannot catch a module missing from
    # both the commit and the crate. Keep these proof inputs mandatory.
    correspondence = {
        "lean/Source.lean", "lean/SpecAudit.lean", "lean/CorrespondenceAudit.lean", "lean/Inspect.lean",
        "lean/Semantics.lean", "lean/SemanticsAudit.lean", "lean/SemanticsTests.lean",
        "src/correspondence/semantics.rs", "src/correspondence/semantics/lower.rs",
        "src/correspondence/semantics/tests.rs", "tests/semantics.rs",
        "src/boolean_contracts.rs", "tests/boolean_post.rs",
        "src/inspect.rs", "src/bin/output/claims.rs", "src/bin/output/goals.rs",
        "src/proof/open.rs", "src/preconditions/diagnostics.rs",
        "src/correspondence.rs", "src/correspondence/eval.rs", "src/correspondence/types.rs",
        "src/correspondence/state.rs", "src/correspondence/state/layout.rs",
        "src/correspondence/state/tests.rs", "src/selection/semantics.rs",
        "src/correspondence/borrow.rs", "src/input/borrow.rs", "src/methods/fields.rs",
        "tests/borrow.rs", "tests/borrow/amount.rs",
        "src/input/minmax.rs", "src/project/minmax.rs", "lean/MinMax.lean",
        "src/loops/balance.rs", "src/correspondence/eval/balance.rs", "tests/balance.rs",
    }
    nonempty = {m.name[len(prefix):] for m in members if m.size}
    missing = correspondence - nonempty
    check(not missing, f"missing or empty source correspondence modules: {sorted(missing)}")
    testing = {
        "src/testing/distribution.rs", "src/testing/distribution/report.rs", "tests/distribution.rs",
        "src/testing/search.rs", "src/testing/search/guide.rs", "tests/search.rs",
        "src/testing/multiple.rs", "src/testing/harness/rt/many.rs", "tests/multiple.rs",
        "src/testing/harness/rt/many/feedback.rs", "src/testing/multiple/expressions.rs",
        "src/testing/multiple/objectives.rs", "src/bin/testing/search.rs",
        "tests/objectives.rs", "tests/objectives/inputs.rs",
        "src/bin/testing/examples.rs", "src/testing/corpus/examples.rs",
        "src/testing/corpus/examples/directory.rs", "src/testing/corpus/examples/replay.rs",
        "src/testing/corpus/examples/snapshot.rs", "src/testing/corpus/examples/storage.rs",
        "tests/example_database.rs", "tests/example_database_incremental.rs",
        "tests/example_database_storage.rs", "tests/examples_cli.rs",
        "tests/corpus_choice.rs", "src/bin/evidence/input.rs", "src/testing/corpus/import.rs",
        "src/testing/stateful.rs", "src/testing/stateful/reduce.rs", "tests/stateful.rs",
        "src/testing/coverage.rs", "src/testing/coverage/llvm.rs",
        "src/testing/coverage/mapping.rs", "src/testing/coverage/contracts.rs", "src/bin/testing/coverage.rs",
        "tests/coverage/helper.rs", "tests/fault_resume_inputs.rs",
        "tests/coverage_cli.rs", "tests/coverage/branch.rs", "tests/coverage/mixed.rs",
        "src/testing/behavior.rs", "src/testing/behavior/events.rs", "tests/behavior.rs",
        "src/bin/mutate/sandbox/toolchain.rs", "src/bin/mutate/sandbox/guard.rs",
        "tests/fork_sandbox.rs", "tests/cargo_build_failures.rs",
        "src/bin/mutate/cargo/diagnostic.rs",
        "src/bin/check/mod.rs", "src/bin/check/report.rs", "src/bin/check/options.rs",
        "src/testing/project/check.rs", "tests/check.rs", "tests/fault_workspace.rs",
        "src/bin/fault/members.rs", "src/bin/fault/report.rs", "src/bin/fault/resume.rs",
        "src/bin/fault/runner/binaries.rs", "tests/fault_observations.rs",
        "src/bin/init/automation/workflow/check.rs", "src/bin/init/automation/workflow/fault.rs",
        "src/incremental.rs", "src/incremental/lean.rs", "src/incremental/storage.rs",
        "src/incremental/trials.rs", "src/environment.rs", "src/settings.rs", "src/workspace.rs",
        "src/testing/incremental.rs", "src/testing/project/dst/cache.rs",
        "src/bin/mutate/incremental.rs", "src/bin/fault/incremental.rs",
        "src/testing/schedule/reduction.rs", "src/testing/calls.rs", "examples/schedule_cost.rs",
        "src/testing/harness/shuttle.lock", "src/testing/harness/tokio.rs",
        "src/testing/harness/tokio.lock", "src/testing/harness/tokio_pbt.rs",
        "src/testing/dst/runtime.rs", "src/testing/sim/mod.rs", "src/testing/sim/select.rs",
        "examples/tokio_refund.rs", "examples/fault_refund.rs", "src/testing/fault.rs",
        "src/bin/mutate/mod.rs", "src/bin/mutate/evidence.rs", "src/bin/mutate/discover.rs",
        "src/bin/mutate/sandbox.rs", "tests/mutate.rs", "tests/fault_refund.rs",
    }
    check(testing <= nonempty, f"missing or empty testing files: {sorted(testing - nonempty)}")
    expected = tracked + [".cargo_vcs_info.json", "Cargo.toml.orig", "Cargo.toml"]
    check(sorted(names) == sorted(expected), f"archive inventory mismatch: {set(names) ^ set(expected)}")

    def read(name):
        return package.extractfile(prefix + name).read()

    vcs = json.loads(read(".cargo_vcs_info.json"))
    check(vcs["git"]["sha1"] == git("rev-parse", "HEAD").decode().strip()
          and not vcs["git"].get("dirty") and not vcs["path_in_vcs"], "wrong source revision")
    for path in tracked + ["Cargo.toml.orig"]:
        original = "Cargo.toml" if path == "Cargo.toml.orig" else path
        check(read(path) == git("show", f"HEAD:{original}"), f"unexpected package bytes for {path}")
    manifest = tomllib.loads(read("Cargo.toml").decode())
    metadata = manifest["package"]
    check(metadata["name"] == "verificable" and metadata["version"] == release
          and metadata["description"] == "Verify Rust contracts with Lean 4. Find bugs with property-based testing, deterministic simulation, mutation testing, and fault injection. Replay failing cases."
          and metadata["license"] == "Apache-2.0" and metadata["build"] is False,
          "unexpected package metadata")
    lock = tomllib.loads(read("Cargo.lock").decode())
    roots = [p for p in lock["package"] if p["name"] == "verificable"]
    check(len(roots) == 1 and roots[0]["version"] == release and "source" not in roots[0],
          "Cargo.lock must identify the packaged Verificable release")
    check(manifest["lib"]["path"] == "src/lib.rs" and len(manifest["bin"]) == 1
          and manifest["bin"][0]["path"] == "src/bin/cargo-verificable.rs", "unexpected targets")
    tests = {t["name"]: t["path"] for t in manifest["test"]}
    check(tests.get("refund") == "tests/refund.rs" and tests.get("network") == "tests/network/main.rs"
          and tests.get("generalize") == "tests/generalize/main.rs"
          and tests.get("testing") == "tests/testing/main.rs"
          and all(path in names for path in tests.values()),
          "missing refund, network, generalization or property test or packaged test source")
    examples = {e["name"]: e["path"] for e in manifest.get("example", [])}
    check(examples.get("network") == "examples/network.rs"
          and examples.get("lean_schedule") == "examples/lean_schedule/main.rs"
          and examples.get("schedule_cost") == "examples/schedule_cost.rs"
          and examples.get("minimal_scenario") == "examples/minimal_scenario.rs"
          and examples.get("refund_schedule") == "examples/refund_schedule/main.rs"
          and all(path in names for path in examples.values()),
          "missing network, Lean or refund example or packaged example source")
    check("cases/refund_history.rs" in names, "missing sequential refund contract")
    for name in ("tokio_refund", "fault_refund", "refund_history", "refund_recovery",
                 "storage_crash", "storage_crash_paths", "transactions"):
        check(any(e["name"] == name and e["path"] == f"examples/{name}.rs"
                  and e.get("required-features") == ["tokio"] for e in manifest["example"]),
              f"expected {name} behind the tokio feature")
    check(any(e["name"] == "allocation" and e["path"] == "examples/allocation/main.rs"
              and e.get("required-features") == ["tokio"] for e in manifest["example"]),
          "expected the allocation service behind the tokio feature")
    check(manifest["dependencies"]["hax-lib"]["version"] == "=0.5.1",
          "the evidence contracts require the pinned hax-lib dependency")
    features = manifest.get("features", {})
    tokio = manifest["dependencies"].get("tokio", {})
    adapters = ("turmoil", "turmoil-net", "turmoil-fs", "turmoil-io-uring")
    check(set(features.get("tokio", [])) == {f"dep:{name}" for name in ("tokio", *adapters)}
          and "tokio" not in features.get("default", [])
          and {"net", "io-util"}.issubset(tokio.get("features", []))
          and tokio.get("optional") is True and tokio.get("version") == "1.26",
          "expected Tokio 1.26 or compatible as an opt-in dependency")
    unix = manifest["target"]["cfg(unix)"]["dependencies"]
    for name in adapters:
        unix_only = name in ("turmoil-fs", "turmoil-io-uring")
        dep = (unix if unix_only else manifest["dependencies"])[name]
        check(dep.get("optional") is True and (not unix_only or name not in manifest["dependencies"]),
              f"unexpected scope for {name}")
    check("fs" in unix["turmoil-io-uring"]["features"], "ring runtime needs the fs feature")
    check("proptest" not in manifest["dependencies"]
          and manifest["dev-dependencies"]["proptest"]["default-features"] is False
          and manifest["dev-dependencies"]["proptest"]["features"] == ["std"],
          "expected proptest only as a minimal development dependency")
    readme = read("README.md").decode()
    check(not re.search(r"[\u2013\u2014]|&(?:[mn]dash|#821[12]|#x201[34]);", readme, re.I),
          "use plain hyphens in the README")
    comparison = readme.partition("\n## References and comparisons with other testing libraries\n")[2]
    for name in ("Rattle", "AnTT"):
        check(any(line.startswith(f"| [{name}](https://github.com/anthropics/rattle/")
                  for line in comparison.splitlines()), f"missing comparison row for {name}")
    for name in ("QuickCheck", "Hypothesis", "turmoil"):
        check(comparison.count(f"| [{name}](https://github.com/") == 1,
              f"missing comparison row for {name}")
    intro, _, rest = readme.partition("## Why Verificable?")
    formula = ("Lean + Property Based Testing + Deterministic Simulation Testing "
               "+ Mutation Testing + Fault Injection == Verificable")
    header, _, badges = intro.partition('<p align="center">')
    title, _, contents = header.partition("<details>\n<summary><strong>Table of contents</strong></summary>\n")
    sections = re.findall(r"^## (.+)$", readme, re.M)
    links = [f"- [{section}](#{section.lower().replace(' ', '-').rstrip('?')})"
             for section in sections]
    check(sections and contents.strip() == "\n".join(links) + "\n\n</details>",
          "expected a collapsed link to each README section in order above the badges")
    headings = re.findall(r"^#{1,6} (.+)$", readme, re.M)
    labels = [re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", heading) for heading in headings]
    anchors = {re.sub(r"[^\w -]", "", label.lower()).replace(" ", "-") for label in labels}
    missing = set(re.findall(r"\]\(#([^)]+)\)", readme)) - anchors
    check(not missing, f"missing README headings for links to {sorted(missing)}")
    badge_block, _, after_badges = badges.partition("</p>")
    rows = badge_block.split("<br>")
    check(title.strip() == f"# Verificable\n\n**{formula}**"
          and [re.findall(r'alt="([^"]+)"', row) for row in rows]
          == [["Verify", "crates.io"], ["Built with Depot"]],
          "expected the Verificable equation, Verify and crates.io, then Built with Depot")
    check(f"**Verificable {release}**" in intro and "experimental branch" not in intro
          and all(token in intro for token in ("₩7,000", "₩10,000", "₩3,000", "₩14,000",
                                               "4/6", "0/6", "0/2", "1/2", "2/2",
                                               "100 cents", "200 cents",
                                               "[Mutation testing](#mutation-testing)",
                                               "[Fault injection](#fault-injection)"))
          and "Give your agent a Rust project or file." in intro,
          "missing refund introduction or project/file guidance")
    why = rest.partition("## Agent Skill")[0]
    check("cargo verificable --json demo/seller-balance/policy.rs" in why
          and any(all(name in panel for name in ("`added_cells`", "`savings`", "`bulk_savings`"))
                  for panel in re.findall(r"<details>(.*?)</details>", why, re.S)),
          "missing seller balance proof or collapsed tactic comparison")
    # The packaged README must work without a checkout. Keep the recordings in Git.
    repo = "https://github.com/gosuda/verificable"
    checkout = f"{repo}/tree/v{release}"
    raw = "https://raw.githubusercontent.com/gosuda/verificable"
    gif_revision = "8b5b785871b85590de841f66dec432a98409b16f"
    panels = re.findall(r"<details>(.*?)</details>", intro, re.S)
    balance = readme.partition("### When the balance looks right after two refunds")[2].split("### ", 1)[0]
    check("<details" not in badge_block.lower()
          and "](#inject-faults-into-ordinary-cargo-tests)" in intro
          and not any(path.startswith("demo/asciinema/") for path in names),
          "expected a visible fault demo with Git-only recordings")

    def recording(name, section, alt, first, title, duration, size, digest, cast_digest):
        folder = f"demo/asciinema/{name}/"
        image = f'<img src="{raw}/{gif_revision}/{folder}{name}.gif" alt="{alt}">'
        check(readme.count(f"{name}.gif") == 1 and
              re.match(r'\s*<p align="center">\s*' + re.escape(image)
                       + r"\s*</p>\s*" + re.escape(first), section),
              f"expected one visible centered {name} GIF before {first}")
        check(f"<summary>Replay the {title} locally ({duration} seconds)</summary>" in section
              and f"]({raw}/v{release}/{folder}{name}.cast)" in section
              and f"asciinema play {folder}{name}.cast" in section
              and "Git checkout only" in section
              and f"]({repo}/blob/v{release}/{folder}README.md)" in readme,
              f"missing instructions for {name}")
        # Shallow CI checkouts have only HEAD. Hash both artifacts before
        # checking the frame delays and the exact asciicast timeline.
        gif = git("show", f"HEAD:{folder}{name}.gif")
        cast = git("show", f"HEAD:{folder}{name}.cast")
        check(gif.startswith(b"GIF89a") and hashlib.sha256(gif).hexdigest() == digest
              and hashlib.sha256(cast).hexdigest() == cast_digest,
              f"{name} differs from the pinned recording")
        delays = re.findall(rb"\x21\xf9\x04.(..).\x00", gif, re.S)
        check(sum(int.from_bytes(d, "little") for d in delays) == 100 * duration,
              f"wrong {name} playback length")
        header, *events = map(json.loads, cast.splitlines())
        check(header["version"] == 2 and header["duration"] == duration
              and (header["width"], header["height"]) == size
              and events and events[0][0] == 0 and events[-1][0] == duration
              and all(event[1] == "o" for event in events), f"invalid {name} recording")

    recording("lost-reply", after_badges,
              "The test passes. A lost reply makes a retry pay 200 cents for one 100-cent refund. "
              "Paying only on the first use of the ID keeps the total at 100 cents.",
              "The refund test passed.", "lost reply", 30, (54, 15),
              "9aa10ec4ddec6700de7e486498959f16ec75637db699225db9aa93700924fc7b",
              "3a1069d082c9d5d5af63c184abd45cf723ffc1867f2cf262380135acfc3652d1")
    recording("refunds", balance,
              "Both buyers read ₩10,000 and write ₩3,000. Four split schedules approve both "
              "₩7,000 requests. All CAS and mutex schedules approve just one.",
              "Two buyers", "double refund", 24, (56, 13),
              "5729e277f7e089830b7fa2713eb0a47e7931faafb28b55863ede03624a0f2860",
              "460ef77e3d8648bd2b910352cbcce44625526db747088678d9753a7e40c65897")
    command = "cargo run --locked --quiet --example refund_schedule"
    check(any(f"]({checkout})" in p and f"]({checkout}/examples/refund_schedule)" in p
              and "3 fixed and 32 generated inputs" in p
              and all(f"{command} -- {op} refunds.json" in p for op in ("record", "replay"))
              for p in panels), "missing tagged checkout or refund replay commands")
    recordings = "2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/"
    inline = f"https://raw.githubusercontent.com/gosuda/verificable/{recordings}comparison.gif"
    viewer = f"https://github.com/gosuda/verificable/blob/{recordings}"
    check(readme.count("comparison.gif") == 1
          and any("stale cancellation" in p and f'<img src="{inline}" width="100%"' in p
                  and "TESTS PASSED / BUG UNDETECTED" in p for p in panels),
          "missing pinned cancellation comparison")
    for file in ["verificable-on.gif", "verificable-off.gif", "comparison.cast",
                 "verificable-on.cast", "verificable-off.cast"]:
        check(readme.count(f"]({viewer}{file})") == 1 and readme.count(file) == 1,
              f"expected one pinned GitHub file link for {file}")
    prompts = ("A shopper", "Check packet.rs", "Set up Verificable", "Review the entire repository")
    check("## Agent Skill" in readme and "## Why Verificable?" in readme
          and all(f"```text\n$verificable {start}" in readme for start in prompts),
          "missing skill prompts or README anchors")
    # tests/documentation.rs runs the examples for loops and async functions.
    plain, reading, sample, insert, bank, consumer, weak = re.findall(
        r"^```rust\n(.*?)^```$", readme, flags=re.S | re.M)
    check(weak.count("#[hax_lib::ensures(|r| r <= paid)]") == 2
          and all(f"cargo verificable test --pbt --function {name} weak.rs" in readme
                  and f"pub fn {name}(" in weak for name in ("refund_zero", "refund_full")),
          "missing the weak refund contract or one of its implementations")
    snippets = re.findall(r"^~~~rust\n(.*?)^~~~$", readme, flags=re.S | re.M)
    echo, = (s for s in snippets if "pub async fn echo(" in s)
    identity, = (s for s in snippets if "pub fn id<T" in s)
    replies, = (s for s in snippets if "live_reply" in s and "sim_reply" in s)
    refund = "cargo run --locked --features tokio --example tokio_refund"
    check("tokio::select!" in echo and "cargo verificable test --json echo.rs" in readme
          and "cargo verificable test --function 'id::<u8>' id.rs" in readme
          and refund in readme,
          "missing the Tokio, concrete generic or refund example command")
    check(any(tomllib.loads(block).get("dev-dependencies", {}).get("verificable")
              == {"version": f"={release}", "features": ["tokio"]}
              for block in re.findall(r"^```toml\n(.*?)^```$", readme, flags=re.S | re.M)),
          "missing opt-in Tokio dev-dependency in README")
    check(plain.encode() == read("cases/plain.rs").split(b"\n#[cfg(test)]")[0],
          "README plain function drifted from tested source")
    check(reading.encode() == read("cases/reading.rs"), "README getter drifted from tested source")
    check(sample.encode() == read("cases/packet.rs"), "README example drifted from tested source")
    check(read("demo/packet/packet.rs") == read("cases/packet.rs"),
          "packet demo differs from the verified packet source")
    seller = "demo/seller-balance/README.md"
    link = f"https://github.com/gosuda/verificable/blob/main/{seller}"
    check(f"]({link})" in readme and f"]({link}#benchmark)" in readme
          and b"## Benchmark" in read(seller), "missing seller demo or benchmark link")
    skill = read("skills/verificable/SKILL.md").decode()
    for name, doc in (("README", readme), ("skill", skill)):
        check(doc.count("```text\n$verificable generalize ") == 2,
              f"{name} must include both generalize prompts")
        for pattern in (r"--version '=([^']+)' verificable\b", r"verificable@=([\w.+-]+)",
                        r"cargo update -p verificable --precise ([\w.+-]+)"):
            check(set(re.findall(pattern, doc)) == {release},
                  f"{name} install and upgrade commands must target {release}")
        check("demo/refund/refund.rs" in doc and "cargo test --locked --test refund" in doc,
              "missing refund scenarios or their Cargo command")
    check(f"# Check Rust with Verificable {release}\n" in skill
          and "Rust project or file" in skill and "scan individual source files" in skill,
          "missing skill guidance on file-by-file project scope")
    check("cargo run --locked --example network" in skill and refund in skill
          and "cargo run --locked --example lean_schedule -- replay" in skill
          and all(f"{command} -- {op} refunds.json" in skill for op in ("record", "replay"))
          and "testing::threads::compile" in skill and "schedule::replay" in skill,
          "missing library simulation or replay guidance in the skill")
    for guide in (readme, skill):
        check(all(command in guide for command in (
            "cargo verificable generalize --all-tests --write",
            "cargo verificable mutate --list --file src/lib.rs",
            "cargo run --locked --features tokio --example fault_refund",
            "cargo verificable test --pbt --function NAME FILE.rs",
            "cargo verificable check", "verificable.check.v1",
            "cargo verificable init --automation --check",
            "cargo verificable fault --run --workspace",
            "cargo verificable fault --run --resume",
            "cargo verificable test --coverage", "code_coverage",
        )), "missing guidance on a packaged CLI command")
        check("cargo verificable compare --baseline old.rs --behavior" in guide.lower(),
              "missing behavior comparison guidance")
    verified, invariant, retry, registered = re.findall(
        r"^```rust\n(.*?)^```$", skill, flags=re.S | re.M)
    check(verified == sample and invariant in bank, "Agent Skill example drifted from tested source")
    check("#[test]\nfn replay_duplicate_debit()" in retry and "cargo test --test retry" in skill
          and "requires!(" in retry and ".accepts(saved.input())" in retry,
          "missing standalone consumer test for case replay")
    fixture = "examples/refund_schedule/mutex.rs"
    check(registered.count("verificable::dst_test!(") == 2
          and f"]({repo}/blob/v{release}/{fixture})" in skill
          and "cargo verificable test --dst-replay TOKEN" in skill
          and all(f"cargo verificable generalize --all-tests --{op}" in skill
                  for op in ("write", "replace")),
          "missing registered simulations, replay or generalization guidance")
    if len(sys.argv) > 2:
        dest = Path(sys.argv[2])
        (dest / "src").mkdir(parents=True)
        (dest / "tests/fixtures").mkdir(parents=True)
        (dest / "tests/retry.rs").write_text(retry)
        (dest / "tests/verificable_dst.rs").write_text(registered)
        (dest / "tests/fixtures/withdraw.rs").write_bytes(read(fixture))
        (dest / "packet.rs").write_text(sample)
        (dest / "plain.rs").write_text(plain)
        (dest / "weak.rs").write_text(weak)
        (dest / "insert.rs").write_text(insert)
        (dest / "echo.rs").write_text(echo)
        (dest / "id.rs").write_text(identity)
        (dest / "tokio.rs").write_text(replies)
        (dest / "turmoil.rs").write_bytes(read("examples/turmoil/refund.rs"))
        (dest / "src/main.rs").write_text(consumer)
print("verified", len(names), "files at", vcs["git"]["sha1"])
print("archive sha256", hashlib.sha256(archive.read_bytes()).hexdigest())
