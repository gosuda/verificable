"""Regressions for kernel replay counts in Cargo registration logs."""
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from repository import registration, self_accounting, test_log as check_log


class Registration(unittest.TestCase):
    def test_current_and_previous_checks_add_up(self):
        for fresh in range(4):
            rows = [f"replayed {fresh} theorem(s)", f"reused {3 - fresh} theorem(s)"]
            registration(rows, 3, allow_reuse=True)
            if fresh < 3:
                with self.assertRaises(SystemExit):
                    registration(rows, 3, allow_reuse=False)
            else:
                registration(rows, 3, allow_reuse=False)

    def test_legacy_total_alone_cannot_establish_a_new_replay(self):
        header = "---- verify_source stdout ----"
        legacy = "replayed 3 theorem(s)"
        end = "successes:"
        hit = "verificable: incremental executed=0 reused=3 bypassed=0 stored=0 replayed_now=0 reused_theorems=3"
        full = "verificable: incremental executed=1 reused=0 bypassed=0 stored=1 replayed_now=3 reused_theorems=0"
        self_accounting([header, full, legacy, end], False)
        self_accounting([header, hit, legacy, end], True)
        with self.assertRaises(SystemExit):
            self_accounting([header, hit, legacy, end], False)
        for lines in ([legacy], [header, legacy], [header, legacy, end, full],
                      [header, legacy, hit, hit], [header, legacy, hit.replace("reused=3", "reused=0")],
                      [header, legacy, full.replace("replayed_now=3", "replayed_now=0")]):
            with self.assertRaises(SystemExit):
                self_accounting(lines, True)

    def test_only_the_registration_can_supply_kernel_evidence(self):
        schedules = [
            "---- refund_history stdout ----",
            "replayed 7 decisions and matched all observations",
            "replayed 5 decisions and matched the observations",
            "successes:",
        ]
        evidence = [
            "verificable: incremental executed=3 reused=0 bypassed=0 stored=3 replayed_now=3 reused_theorems=0",
            "accumulate_goals precondition=witness accumulated=0 additional=0",
            "subject.accumulate_goals.spec.proof goals=4 closed_by=vrml",
            "subject.complete_records.spec.proof goals=8 closed_by=vrml",
            "subject.complete_trace.spec.proof goals=5 closed_by=vrml",
            "replayed 3 theorem(s)",
        ]
        header = ["test verify_source ... ok", "---- verify_source stdout ----"]
        with tempfile.TemporaryDirectory() as tmp, patch("repository.os") as host:
            path = Path(tmp) / "cargo.log"

            def verify(lines):
                path.write_text("\n".join(lines), encoding="utf-8")
                check_log(path, allow_reuse=True)

            host.name = "posix"
            verify(schedules + header + evidence + ["successes:"] + schedules)
            for i, line in enumerate(evidence):
                rest = evidence[:i] + evidence[i + 1:]
                with self.subTest(displaced=line), self.assertRaises(SystemExit):
                    verify(header + rest + schedules + [line])
            with self.assertRaises(SystemExit):
                verify(header + evidence + ["successes:", evidence[-1]])
            with self.assertRaises(SystemExit):
                verify(header + evidence + ["reused 3 theorem(s)"])
            host.name = "nt"
            notice = ["test registration_requires_wsl ... ok",
                      "registration checked. Run proofs in Linux under WSL."]
            verify(schedules + notice)
            with self.assertRaises(SystemExit):
                verify(schedules + notice + [evidence[-1]])

    def test_unqualified_legacy_or_contradictory_output_is_insufficient(self):
        full = "replayed 3 theorem(s)"
        none = "reused 0 theorem(s)"
        for rows in ([], [full], [full, none, none], [none, full],
                     [full, "reused 3 theorem(s)"], [full, "reused -0 theorem(s)"],
                     ["replayed 1 theorem(s)", none]):
            with self.subTest(rows=rows), self.assertRaises(SystemExit):
                registration(rows, 3, allow_reuse=True)


if __name__ == "__main__":
    unittest.main()
