"""Regressions for kernel replay counts in Cargo registration logs."""
import unittest

from repository import registration, self_accounting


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
                      [header, hit, hit], [header, hit.replace("reused=3", "reused=0")],
                      [header, full.replace("replayed_now=3", "replayed_now=0")]):
            with self.assertRaises(SystemExit):
                self_accounting(lines, True)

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
