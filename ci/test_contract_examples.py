"""Exercise the reviewed examples CLI on an unprivileged disposable runner."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "ci/contract_examples.py"
QUOTA = "demo/quota/quota.rs"
REFUND = "invariants::a_single_unit_then_full_capacity_can_each_be_refunded_only_once"


class Examples(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.candidate = Path(scratch.name) / "candidate"
        cases = ("account", "calls", "names", "packet", "plain", "reading", "references")
        for relative in (QUOTA, "demo/grid/grid.rs", *(f"cases/{name}.rs" for name in cases)):
            target = self.candidate / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / relative, target)

    def replace(self, file, old, new, count=1):
        path = self.candidate / file
        text = path.read_text()
        self.assertEqual(text.count(old), count)
        path.write_text(text.replace(old, new))

    def check(self, code, *failures, reviewed=ROOT, env=None, reason=None):
        run = subprocess.run(
            [sys.executable, "-IBS", SCRIPT, reviewed, self.candidate],
            cwd=self.candidate, env=env, capture_output=True, text=True, timeout=240,
        )
        self.assertEqual(run.returncode, code, run.stdout + run.stderr)
        if code == 2:
            self.assertIn(reason, run.stderr)
            self.assertEqual(run.stdout, "")
        else:
            self.assertEqual(run.stdout.splitlines(), [
                f"Reviewed examples: 13 run, {len(failures)} failed",
                *(f"FAILED {name}" for name in failures),
            ])

    def test_grid_must_include_the_new_corner(self):
        self.replace("demo/grid/grid.rs", "- rows * columns", "- rows * columns - 1")
        self.check(1, "invariants::a_grid_extension_counts_the_corner_once")

    def test_body_only_change_ignores_candidate_build_and_test_files(self):
        self.replace("cases/packet.rs", "length != 0", "length > 0")
        for relative in ("Cargo.toml", ".cargo/config.toml", "build.rs", "lean/input.toml",
                         "tests/packet.rs", "ci/intent.rs", "cases/extra.rs"):
            path = self.candidate / relative
            path.parent.mkdir(exist_ok=True)
            path.write_text("invalid if used!\n")
        self.check(0)

    def test_moving_both_boundaries_and_deleting_candidate_examples(self):
        self.assertFalse((self.candidate / "tests").exists())
        self.assertFalse((self.candidate / "ci").exists())
        self.replace(QUOTA, "amount > 0", "amount > 1", 2)
        self.check(1, "intent::one_unit_is_enough", REFUND)

    def test_rejection_must_preserve_an_occupied_slot(self):
        self.replace(QUOTA, "            false\n",
                     "            self.reserved = 0;\n            false\n")
        self.check(1, "intent::rejected_requests_preserve_the_slot")

    def test_replayed_cancel_must_not_release_the_new_reservation(self):
        self.replace(QUOTA, "if accepted {", "if releasable {")
        self.check(1, "intent::replaying_an_old_cancel_keeps_the_new_reservation", REFUND)

    def test_test_only_behavior_cannot_mask_the_production_boundary(self):
        self.replace("cases/packet.rs", "length < 4097",
                     "length < if cfg!(test) { 4097 } else { 4096 }")
        self.check(1, "packet::valid_length_accepts_the_entire_inclusive_range")

    def test_reviewed_tests_must_all_run_under_their_own_names(self):
        reviewed = self.candidate.parent / "reviewed"
        for name in ("lean/input.toml", "lean/input.lock", "ci/intent.rs",
                     "tests/invariants.rs", "tests/packet.rs"):
            target = reviewed / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / name, target)
        path = reviewed / "ci/intent.rs"
        original = path.read_text()
        for before, after, reason in [
            ("#[test]", "", "unexpected reviewed test inventory"),
            ("one_unit_is_enough", "different_test", "unexpected reviewed test inventory"),
            ("#[test]", "#[test] #[ignore]", "incomplete run"),
        ]:
            with self.subTest(change=after):
                path.write_text(original.replace(before, after, 1))
                self.check(2, reviewed=reviewed, reason=reason)

    def test_input_tool_and_build_errors_do_not_count_as_counterexamples(self):
        self.check(2, env={**os.environ, "PATH": ""}, reason="cargo")
        path = self.candidate / "cases/reading.rs"
        path.unlink()
        self.check(2, reason="missing regular file")
        path.symlink_to(ROOT / "cases/reading.rs")
        self.check(2, reason="unexpected link")
        path.unlink()
        path.write_text("this is not Rust\n")
        self.check(2, reason="could not compile")

    def test_unexpected_panic_is_not_a_reviewed_assertion(self):
        self.replace("cases/packet.rs", "    x + 1\n",
                     '    panic!("panicked at tests/packet.rs:10:9:")\n')
        self.check(2, reason="outside a reviewed assertion")

    def test_early_exit_is_not_a_pass(self):
        self.replace("cases/packet.rs", "    x + 1\n", "    std::process::exit(0)\n")
        self.check(2, reason="incomplete run")


if __name__ == "__main__":
    unittest.main()
