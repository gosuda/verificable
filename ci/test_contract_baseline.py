"""Exercise the reviewed CLI against isolated pairs of real Git commits."""
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "ci/contract_baseline.py"
POLICY = runpy.run_path(str(SCRIPT))
REG = POLICY["REGISTRATION"]
EVIDENCE = POLICY["EVIDENCE"]
QUOTA = "demo/quota/quota.rs"


class Replay(unittest.TestCase):
    def test_examples_run_after_failed_proofs_and_cannot_override_them(self):
        evaluate = POLICY["evaluate"]
        args = SimpleNamespace(action="replay", base="a", head="b", pr="1")
        for opened, tests in ((True, 0), (True, 1), (False, 1), (False, 2), (False, 0)):
            with self.subTest(opened=opened, tests=tests), patch.dict(
                evaluate.__globals__, revisions=Mock(), export=Mock(),
                check_files=Mock(side_effect=ValueError("open goals") if opened else None),
            ), patch("subprocess.run") as run:
                run.return_value.returncode = tests
                if opened or tests:
                    with self.assertRaisesRegex(ValueError, "open goals" if opened else "examples failed"):
                        evaluate(args, ROOT)
                else:
                    evaluate(args, ROOT)
                run.assert_called_once_with([
                    sys.executable, "-I", "ci/contract_examples.py", ROOT / "reviewed", ROOT / "proposed",
                ])


class Commits(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.output = self.root.parent / (self.root.name + ".out")
        self.addCleanup(self.output.unlink, missing_ok=True)
        self.summary = self.output.with_suffix(".summary")
        self.addCleanup(self.summary.unlink, missing_ok=True)
        for file in (*POLICY["SOURCES"], *POLICY["EXAMPLES"], REG, POLICY["PACKET_DEMO"], "lean/input.lock",
                     "lean/input.toml", "Cargo.toml", "Cargo.lock", "ci/contract_examples.py"):
            (self.root / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / file, self.root / file)
        for name in ("src/lib.rs", "src/bin/cargo-verificable.rs"):
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            (self.root / name).touch()
        self.git("init", "-q")
        self.base = self.commit()
        self.git("update-ref", "HEAD", self.base)

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Fixture", "-c", "user.email=example@example.com",
             "-c", "core.autocrlf=false", *args], cwd=self.root, text=True,
        ).strip()

    def commit(self):
        self.git("add", "--all")
        return self.git("commit-tree", self.git("write-tree"), "-m", "fixture")

    def edit(self, file, old, new, n=1):
        path = self.root / file
        source = path.read_text()
        self.assertIn(old, source)
        path.write_text(source.replace(old, new, n))
        if file == "cases/packet.rs":
            shutil.copyfile(path, self.root / POLICY["PACKET_DEMO"])

    def inspect(self, review=None, proofs=None, *, base=None, head=None, pr=""):
        head = head or self.commit()
        self.output.unlink(missing_ok=True)
        self.summary.unlink(missing_ok=True)
        run = subprocess.run(
            [sys.executable, "-I", SCRIPT, "inspect", base or self.base, head, "--pr", pr],
            cwd=self.root, capture_output=True, text=True, timeout=90,
            env=dict(os.environ, GITHUB_OUTPUT=str(self.output), GITHUB_STEP_SUMMARY=str(self.summary)),
        )
        log = run.stdout + run.stderr
        if review is None:
            self.assertEqual(run.returncode, 2, log)
            self.assertFalse(self.output.exists())
            self.assertFalse(self.summary.exists())
        else:
            self.assertEqual(run.returncode, 0, log)
            self.assertEqual(self.output.read_text().splitlines(),
                             [f"review={review}".lower(), f"proofs={proofs}".lower()])
            self.assertIn(f"Reviewed base {self.base}\nProposed head {head}", log)
            table = self.summary.read_text()
            self.assertIn(self.base, table)
            self.assertIn(head, table)
            self.assertIn("Logical implication remains unknown", table)
            self.assertEqual(f"Verificable-Approve: {self.base} {head}" in log, review)
        return log

    def test_packet_demo_tracks_the_verified_source(self):
        demo = POLICY["PACKET_DEMO"]
        self.edit(demo, "length < 4097", "length < 4096")
        self.assertIn("differs from cases/packet.rs", self.inspect())
        (self.root / demo).unlink()
        self.assertIn("missing protected files", self.inspect())

    def test_no_op_and_body_only(self):
        self.inspect(False, False, head=self.base)
        self.edit("cases/packet.rs", "length != 0", "length > 0")
        self.inspect(False, True)

    def test_contract_and_regeneration_both_visible(self):
        self.edit(EVIDENCE, "audited > 0", "audited >= 1")
        self.assertIn(REG, self.inspect())
        (self.root / REG).unlink()
        subprocess.run(["cargo-verificable", "init", EVIDENCE], cwd=self.root,
                       check=True, capture_output=True)
        log = self.inspect(True, True)
        self.assertIn(f"Changed {REG}", log)
        self.assertIn(f"Registration | `{REG}`", self.summary.read_text())
        self.assertIn(f"Declarations or tests | `{EVIDENCE}`", self.summary.read_text())
        self.assertIn('"kind": "ensures"', log)

    def test_paired_change_and_missing_state(self):
        self.edit(QUOTA, "amount > 0", "amount > 1", 2)
        self.assertIn("Quota::try_reserve", self.inspect(True, True))
        shutil.copyfile(ROOT / QUOTA, self.root / QUOTA)
        self.edit(QUOTA, "&& future(self).reserved == self.reserved", "")
        self.assertIn('"kind": "ensures"', self.inspect(True, True))

    def test_new_precondition(self):
        self.edit(QUOTA, "#[hax_lib::ensures", "#[hax_lib::requires(amount != 1)]\n    #[hax_lib::ensures")
        self.assertIn('"kind": "requires"', self.inspect(True, True))

    def test_external_and_embedded_assertions(self):
        self.edit("ci/intent.rs", "(true, 4, 1, 1)", "(false, 5, 0, 0)")
        self.assertIn("Changed ci/intent.rs", self.inspect(True, False))
        self.assertIn("Independent examples | `ci/intent.rs`", self.summary.read_text())
        shutil.copyfile(ROOT / "ci/intent.rs", self.root / "ci/intent.rs")
        self.edit(QUOTA, "assert!(!accepted)", "assert!(true)")
        self.assertIn("embedded tests", self.inspect(True, True))

    def test_candidate_policy_cannot_approve_itself(self):
        (self.root / "ci/contract_baseline.py").write_text("raise SystemExit(0)\n")
        self.inspect(True, False)
        (self.root / "tests/packet.rs").unlink()
        self.assertIn("missing protected files", self.inspect())

    def test_only_trusted_groups_appear_in_the_summary(self):
        (self.root / "ci/injection|\nheading.md").write_text("unreviewed\n")
        self.inspect(True, False)
        summary = self.summary.read_text()
        self.assertIn("Tests, policy or build inputs | `ci`", summary)
        self.assertNotIn("injection", summary)

    def test_deleted_replaced_or_linked_registration(self):
        reg = self.root / REG
        reg.unlink()
        self.assertIn(REG, self.inspect())
        reg.write_text("#[test] fn verify_source() {}\n")
        self.assertIn(REG, self.inspect())
        reg.unlink()
        reg.symlink_to("packet.rs")
        self.assertIn("regular file", self.inspect())

    def test_invalid_provenance(self):
        self.assertIn("full commit IDs", self.inspect(head="HEAD"))
        self.assertIn("wrong base", self.inspect(base="0" * 40))

    def test_pr_head_must_match_the_event(self):
        self.git("remote", "add", "origin", str(self.root))
        self.edit("cases/packet.rs", "length != 0", "length > 0")
        head = self.commit()
        self.git("update-ref", "refs/pull/13/head", head)
        self.inspect(False, True, head=head, pr="13")
        self.assertIn("changed during fetch", self.inspect(head=self.base, pr="13"))

    def test_contract_loss_incomplete_coverage_and_missing_target(self):
        packet = "cases/packet.rs"
        self.edit(packet, "#[hax_lib::ensures(|accepted| accepted == (length >= 1 && length <= 4096))]", "")
        self.assertIn("exit 2", self.inspect())  # mixed modes
        self.edit(packet, "#[hax_lib::requires(x < 255)]", "")
        self.edit(packet, "#[hax_lib::ensures(|result| result > x && result == x + 1)]", "")
        self.assertIn("cannot drop a contract", self.inspect())
        self.edit(packet, "pub fn valid_length", "pub async fn valid_length")
        self.assertIn("full coverage", self.inspect())
        self.edit(packet, "pub async fn valid_length", "pub fn renamed")
        self.assertIn("different target set", self.inspect())


if __name__ == "__main__":
    unittest.main()
