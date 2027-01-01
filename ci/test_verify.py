"""Exercise Verify's local cache boundaries and its two-command runner."""
from contextlib import redirect_stdout
from io import StringIO
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from textwrap import dedent
import unittest

from cache import PRIVATE_FILES, check_evidence, check_private, prepare_parallel
from translation import check_lean
from verify_time import report


class Verify(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name).resolve()
        self.cache = self.root / "cache/verificable"
        self.other = self.root / "parallel-cache"
        self.cache.mkdir(parents=True)

    def test_only_checked_dependencies_are_copied_with_independent_files(self):
        graph = self.cache / "lake-v1-1234"
        tactics = graph / "vrml-v2-5678"
        objects = {"hax": (graph / "packages/hax/Hax.olean",),
                   "vrml": (tactics / "lib/Obligations.olean",)}
        for obj, in objects.values():
            obj.parent.mkdir(parents=True)
            obj.write_bytes(b"ok")
        (tactics / "objects").write_bytes(b"record")
        for relative in ("work/src/lib.rs", "lake-v1-1234/lock", "lake-v1-1234/vrml-v2-old/objects",
                         "lake-v1-old/packages", "credentials.toml"):
            file = self.cache / relative
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(b"private")
        prepare_parallel(self.cache, (objects, [], 0), self.other)
        copy = self.other / "verificable"
        self.assertEqual({p.relative_to(copy) for p in copy.rglob("*") if p.is_file()},
                         {p.relative_to(self.cache) for p in
                          (objects["hax"][0], objects["vrml"][0], tactics / "objects")})
        for obj, in objects.values():
            replica = copy / obj.relative_to(self.cache)
            self.assertEqual(replica.read_bytes(), b"ok")
            replica.write_bytes(b"bad")
            self.assertEqual(obj.read_bytes(), b"ok")

    def test_subject_files_cannot_link_to_a_previous_workspace(self):
        subject = self.root / "warm"
        for name in PRIVATE_FILES:
            path = subject / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.touch()
        check_private(subject)
        old = self.root / "other"
        old.touch()
        for name in ("correspondence.log", "correspondence-replay.log", "spec-replay.log",
                     "proofs/lean/Correspondence.lean", "proofs/lean/.lake/build/lib/lean/Check.olean",
                     "proofs/lean/.lake/build/lib/lean/Correspondence.olean"):
            with self.subTest(file=name):
                path = subject / name
                path.unlink()
                path.symlink_to(old)
                with self.assertRaisesRegex(SystemExit, "escaped"):
                    check_private(subject)
                path.unlink()
                os.link(old, path)
                with self.assertRaisesRegex(SystemExit, "shared"):
                    check_private(subject)
                path.unlink()
                path.touch()

    def test_translation_requires_one_pinned_lean_revision_even_on_first_install(self):
        install = (
            "info: downloading https://releases.lean-lang.org/lean4/v4.36.0/lean-4.36.0-linux.tar.zst\n"
            "info: installing /home/runner/work/_temp/elan/toolchains/leanprover--lean4---v4.36.0\n"
        )
        pinned = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9\n"
        other = "0" * 40 + "\n"
        for prefix in ("", install):
            with self.subTest(prefix=prefix):
                check_lean("packet", prefix + pinned)
            for bad in ("", other, pinned + pinned, other + pinned, pinned + other,
                        "version: " + pinned, "error: failed\n" + pinned):
                with self.subTest(prefix=prefix, bad=bad):
                    with self.assertRaisesRegex(SystemExit, r"packet: expected Lean v4\.36\.0"):
                        check_lean("packet", prefix + bad)

    def test_missing_duplicate_or_swapped_evidence_is_rejected(self):
        logs = {
            "correspondence": [f"RELATED subject.{s}" for s in (
                "increment", "increment.pre", "increment.post", "valid_length", "valid_length.post")],
            "audit": [f"{kind} subject.{name}{suffix}" for name in ("increment", "valid_length")
                      for kind, suffix in (("CHECKED", ".spec.proof propext"), ("SPEC", ""),
                                           ("CORRESPONDENCE", ""), ("SEMANTICS", ""))],
        }
        for log, records in logs.items():
            (self.root / f"{log}.log").write_text("".join(f"VERIFICABLE {s}\n" for s in records))
        for log, module in (("replay", "VerificableProof"), ("correspondence-replay", "Correspondence"),
                            ("spec-replay", "Check")):
            (self.root / f"{log}.log").write_text(f"replaying {module}\n")
        check_evidence(self.root)
        for path in self.root.glob("*.log"):
            original = path.read_text()
            with self.subTest(log=path.name):
                invalid = ["", original + original, "replaying Other\n"]
                if path.name == "audit.log":
                    invalid.extend((original.replace("SEMANTICS subject.increment", "SEMANTICS subject.x"),
                                    original.replace("VERIFICABLE SEMANTICS subject.increment\n", "")))
                for bad in invalid:
                    path.write_text(bad)
                    with self.assertRaises(SystemExit):
                        check_evidence(self.root)
                path.write_text(original)

    def pair(self, left, right):
        return subprocess.run(
            [sys.executable, Path(__file__).with_name("parallel.py").resolve(),
             sys.executable, "left.py", left, "--", sys.executable, "right.py", right],
            cwd=self.root, env=dict(os.environ, RUNNER_TEMP=str(self.root),
                                    XDG_CACHE_HOME=str(self.cache.parent)),
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=15)

    def test_independent_commands_overlap_and_both_failures_reach_the_step(self):
        (self.other / "verificable").mkdir(parents=True)
        for side, other in (("left", "right"), ("right", "left")):
            (self.root / f"{side}.py").write_text(f"""
import os, signal, sys, time
from pathlib import Path
print("{side}", Path(os.environ["XDG_CACHE_HOME"]).name, flush=True)
Path("{side}.started").touch()
deadline = time.monotonic() + 5
while not Path("{other}.started").exists():
    if time.monotonic() >= deadline:
        sys.exit(98)
    time.sleep(0.01)
if sys.argv[1] == "cancel":
    os.kill(os.getpid(), signal.SIGTERM)
sys.exit(int(sys.argv[1]))
""")
        for left, right in (("0", "0"), ("3", "0"), ("0", "1"), ("1", "124"), ("cancel", "0")):
            with self.subTest(left=left, right=right):
                for marker in self.root.glob("*.started"):
                    marker.unlink()
                result = self.pair(left, right)
                self.assertEqual(result.returncode == 0, left == right == "0", result.stdout)
                self.assertIn("left cache\n", result.stdout)
                self.assertIn("right parallel-cache\n", result.stdout)
                for side, code in (("left", left), ("right", right)):
                    self.assertEqual(f"::error file={side}.py::" in result.stdout, code != "0")

    def test_missing_or_aliased_dependency_root_is_not_used(self):
        for linked in (False, True):
            if linked:
                self.other.symlink_to(self.cache.parent, target_is_directory=True)
            result = self.pair("0", "0")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("independent Lake caches", result.stdout)

    def test_integration_requires_both_verdicts_on_every_event(self):
        workflow = Path(__file__).resolve().parents[1] / ".github/workflows/verify.yml"
        gate = workflow.read_text().split("\n  integration:\n", 1)[1]
        self.assertIn("needs: [suites, proofs]", gate)
        self.assertIn("\n    if: always()\n", gate)
        script, = re.findall(r"^        run: \|\n((?:          .*\n)+)", gate, re.M)

        def accepted(env):
            return subprocess.run(["bash", "-eo", "pipefail", "-c", dedent(script)], env=env,
                                  capture_output=True, timeout=10).returncode == 0

        for event in ("pull_request", "push", "workflow_dispatch"):
            pr = event == "pull_request"
            required = "PR_REPLAY" if pr else "LOCAL_REPLAY"
            env = dict(PATH=os.defpath, GITHUB_EVENT_NAME=event, SUITES="success", RUST="true",
                       PROOFS="success" if pr else "skipped", PR_REPLAY="", LOCAL_REPLAY="")
            env[required] = "true"
            self.assertTrue(accepted(env), event)
            for key in ("SUITES", "RUST", "PROOFS", required):
                for bad in {"", "failure", "cancelled", "skipped", "false"} - {env[key]}:
                    with self.subTest(event=event, key=key, value=bad):
                        self.assertFalse(accepted({**env, key: bad}))

    def test_parallel_runner_cost_includes_both_jobs_and_the_gate(self):
        def stamp(second):
            return f"2026-12-29T10:00:{second:02}Z"

        run = dict(id=1, name="Verify", head_sha="abc", event="pull_request", conclusion="failure",
                   status="completed", run_attempt=1, created_at=stamp(0), updated_at=stamp(36))

        def job(name, start, end, result, created=0):
            return dict(name=name, id=start, created_at=stamp(created),
                        started_at=stamp(start), completed_at=stamp(end),
                        conclusion=result, steps=[])

        log = StringIO()
        with redirect_stdout(log):
            report(run, [job("Rust", 2, 22, "success"), job("Proofs", 3, 28, "failure"),
                         job("integration", 30, 35, "failure", created=28),
                         job("unused", 0, 1, "skipped")])
        self.assertIn("queue=2s execution=33s finalize=1s total=36s runner_sum=50s first_job=22s",
                      log.getvalue())
        self.assertIn("Proofs (3) failure start=+3s wait=3s duration=25s", log.getvalue())
        self.assertIn("integration (30) failure start=+30s wait=2s duration=5s", log.getvalue())


if __name__ == "__main__":
    unittest.main()
