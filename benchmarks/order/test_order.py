"""Offline negative controls against the real Lean transcripts."""
from copy import deepcopy
import json
import unittest

from arms import HERE, ROUNDS, ladders
from check import RAW, costs, outcomes, paired_tsv, read, summary, trace
from evidence import PLAN_ERROR, TIMEOUT, evaluate, original, validate, verify_trial


def change_event(row, key, mutate):
    """Change one event while preserving all other logged observations."""
    trial = deepcopy(row)
    messages = [json.loads(s) for s in row["prove"]["log"].splitlines()]
    for msg in messages:
        lines = msg["data"].splitlines()
        for i, line in enumerate(lines):
            if line.startswith("ORDER "):
                event = json.loads(line[6:])
                if key in event:
                    mutate(event)
                    lines[i] = "ORDER " + json.dumps(event)
                    msg["data"] = "\n".join(lines)
                    trial["prove"]["log"] = "\n".join(map(json.dumps, messages))
                    return trial
    raise AssertionError(f"no event with {key}")


class Protocol(unittest.TestCase):
    def test_report_direction_including_losses_and_ties(self):
        closed, opened = {"status": "closed"}, {"status": "open"}
        pairs = [(closed, closed), (opened, opened), (opened, closed), (closed, opened), (closed, opened)]
        self.assertIn("both 1, neither 1, adaptive only 1, identity only 2",
                      outcomes("Closed", pairs, "closed"))
        counts = costs("Attempts", [(1, 1), (4, 2), (1, 3), (1, 2)], int)
        self.assertEqual(counts.split(), ["Attempts", "7", "8", "+1", "1", "1", "2"])

    def test_only_the_selector_differs(self):
        sources = ladders()
        a = sources["identity"].splitlines()
        b = sources["adaptive"].splitlines()
        changes = [(x, y) for x, y in zip(a, b, strict=True) if x != y]
        self.assertEqual(changes, [("  let rungs := if false then suggested else rungs",
                                    "  let rungs := if true then suggested else rungs")])
        self.assertIn("let hint := preferNlinarith", sources["identity"])
        self.assertNotIn("preferNlinarith", sources["upstream"])

    def test_rejected_pilot_cannot_count_as_a_proof(self):
        pilot = read(HERE / "rejected.jsonl.gz")
        setup = pilot[1]
        originals = original(setup, "tuning")
        self.assertEqual(len(pilot[5:]), 3)
        for row in pilot[5:]:
            self.assertEqual(row["prove"]["exit"], 0)
            self.assertEqual([r["exit"] for r in row["replay"]], [1, 0, 0])
            with self.assertRaisesRegex(ValueError, "bad kernel replay"):
                verify_trial(row, setup, originals, {})


class Evidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.records = read(RAW)
        cls.trials = validate(cls.records)
        cls.setup = cls.records[1]
        cls.originals = original(cls.setup, "tuning")
        cls.identity = cls.records[5]
        cls.adaptive = cls.records[6]

    def reject(self, row, reason):
        matching = {}
        verify_trial(self.identity, self.setup, self.originals, matching)
        with self.assertRaisesRegex(ValueError, reason):
            verify_trial(row, self.setup, self.originals, matching)

    def test_published_projections(self):
        self.assertEqual((HERE / "results.txt").read_text(), summary(self.records, self.trials))
        self.assertEqual((HERE / "paired.tsv").read_text(), paired_tsv(self.trials))

    def test_clean_build_reproduces_the_searches(self):
        repeat = read(HERE / "repeat.jsonl.gz")
        self.assertEqual(repeat[0], self.records[0])
        for original_trial, rerun in zip(self.trials, validate(repeat), strict=True):
            for key in ("case", "round", "arm", "kernel", "status"):
                self.assertEqual(original_trial[key], rerun[key])
            for x, y in zip(original_trial["goals"], rerun["goals"], strict=True):
                for key in ("id", "normalized", "expression", "feature", "rungs", "first_success"):
                    self.assertEqual(x[key], y[key])
                for a, b in zip(x["attempts"], y["attempts"], strict=True):
                    self.assertEqual((a["attempt"], a["status"]), (b["attempt"], b["status"]))

    def test_single_goal_trace_keeps_failures_and_upstream(self):
        lines = [s.split() for s in trace(self.trials, "spare_capacity/5").splitlines()]
        attempts = [s[1:3] for s in lines if s and s[0].isdigit() and len(s) == 6
                    and s[2] in ("closed", "failed")]
        self.assertEqual(attempts.count(["nlinarith", "failed"]), ROUNDS)
        self.assertEqual(attempts.count(["grind", "closed"]), 2 * ROUNDS + 1)
        self.assertEqual(lines[-2][:2], ["base", "upstream"])
        with self.assertRaisesRegex(ValueError, "unknown goal"):
            trace(self.trials, "spare_capacity/0")

    def test_real_variants_replay_but_must_not_enter_the_pairs(self):
        for control in self.records[-2:]:
            trial = control["trial"]
            self.assertEqual([r["exit"] for r in trial["replay"]], [0, 0, 0])
            self.reject(trial, PLAN_ERROR)
        control = self.records[-1].copy()
        control["trial"] = change_event(control["trial"], "attempt", lambda e: e.update(heartbeats=0))
        with self.assertRaisesRegex(ValueError, "wrong control change"):
            validate(self.records[:-1] + [control])

    def test_missing_and_duplicate_runs_and_wrong_order(self):
        with self.assertRaisesRegex(ValueError, "unmatched runs"):
            validate(self.records[:5] + self.records[6:])
        for replacement in ([self.identity, self.identity], [self.adaptive, self.identity]):
            with self.assertRaisesRegex(ValueError, "wrong order"):
                validate(self.records[:5] + replacement + self.records[7:])

    def test_each_arm_must_receive_the_same_input_and_features(self):
        for key, value, error in [("goal", "⊢ False", "normalized statement"),
                                  ("expression", "0", "normalized goals"),
                                  ("hint", True, "goal features"),
                                  ("total", 999, "total or declaration"),
                                  ("declaration", 0, "total or declaration")]:
            with self.subTest(key=key):
                self.reject(change_event(self.adaptive, "goal", lambda e: e.update({key: value})), error)
        self.reject(dict(self.adaptive, watchdog_s=121), "watchdog")
        row = deepcopy(self.adaptive)
        row["prove"]["ns"] = 1
        self.reject(row, "attempt times exceed proof time")
        self.reject(dict(self.adaptive, check=self.adaptive["proof"]), "audit changed")
        self.reject(dict(self.adaptive, proof=self.adaptive["check"]), "proof or audit changed")
        setup = deepcopy(self.setup)
        setup["modules"]["Subject/Extraction/Funs.lean"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "generated modules changed"):
            original(setup, "tuning")

    def test_untried_settings_and_permutation_still_matter(self):
        self.reject(change_event(self.adaptive, "goal", lambda e: e["rungs"].pop()), PLAN_ERROR)
        self.reject(change_event(self.adaptive, "goal", lambda e: e["rungs"].reverse()), "permutation")

        def change_syntax(event):
            event["rungs"][-1][1][1] = "grind"

        self.reject(change_event(self.adaptive, "goal", change_syntax), PLAN_ERROR)

    def test_no_late_or_unmetered_success(self):
        for field, value, error in (("limit", 1, "effective limit"),
                                    ("heartbeats", 50000001, "heartbeat status"),
                                    ("ns", 0, "missing cost"), ("status", "failed", "stopped early")):
            with self.subTest(field=field):
                row = change_event(self.adaptive, "attempt", lambda e: e.update({field: value}))
                self.reject(row, error)

    def test_failed_attempts_reduce_the_budget_for_saturation(self):
        row = next(t for t in self.trials if t["case"] == "off_by_one")
        goal = row["goals"][0]
        attempts = deepcopy(goal["attempts"])
        self.assertEqual(attempts[-1]["attempt"], "scalar_saturate")
        spent = sum(a["heartbeats"] for a in attempts[:-1])
        self.assertEqual(attempts[-1]["limit"], goal["total"] - spent)
        attempts[-1]["limit"] = goal["total"]
        event = dict(goal, hint=goal["feature"])
        with self.assertRaisesRegex(ValueError, "effective limit"):
            evaluate(row["case"], row["arm"], event, attempts)

    def test_warnings_reuse_and_missing_replays_fail(self):
        row = deepcopy(self.adaptive)
        row["prove"]["log"] = row["prove"]["log"].replace('"information"', '"warning"', 1)
        self.reject(row, "unexpected warning")
        self.reject(dict(self.adaptive, replay=self.adaptive["replay"][1:]), "missing kernel")
        setup = deepcopy(self.setup)
        setup["cli"]["incremental"]["reused"] = 1
        with self.assertRaisesRegex(ValueError, "fresh CLI"):
            original(setup, "tuning")
        header = self.records[0]
        with self.assertRaisesRegex(ValueError, "CLI options changed"):
            validate([dict(header, cli_flags=header["cli_flags"][1:]), *self.records[1:]])

    def test_duplicate_residuals_cannot_hide_behind_a_complete_run(self):
        row = deepcopy(self.adaptive)
        messages = [json.loads(s) for s in row["prove"]["log"].splitlines()]
        record, = [m for m in messages if "ORDER " in m["data"]]
        entry = next(s for s in record["data"].splitlines() if s.startswith("ORDER "))
        record["data"] = record["data"].replace(entry, entry + "\n" + entry, 1)
        row["prove"]["log"] = "\n".join(map(json.dumps, messages))
        self.reject(row, "unmatched residual goal")

    def test_real_failure_restores_the_goal_before_grind(self):
        selected = [t for t in self.trials if t["case"] == "spare_capacity" and t["round"]]
        self.assertEqual(len(selected), ROUNDS * 2)
        for row in selected:
            self.assertEqual(row["kernel"], "replayed")
            goal = row["goals"][4]
            self.assertTrue(goal["feature"])
            expected = [("grind", "closed")]
            if row["arm"] == "adaptive":
                expected.insert(0, ("nlinarith", "failed"))
            self.assertEqual([(a["attempt"], a["status"]) for a in goal["attempts"]], expected)
            self.assertEqual(goal["first_success"], "grind")

    def test_each_round_reverses_the_first_arm_for_every_case(self):
        for case in {trial["case"] for trial in self.trials}:
            order = [trial["arm"] for trial in self.trials if trial["round"] and trial["case"] == case]
            self.assertEqual(order[:2], order[2:4][::-1])
            self.assertEqual(order[:4], order[4:])

    def test_wrong_exit_or_trace_cannot_verify_a_theorem(self):
        row = deepcopy(self.adaptive)
        row["prove"]["exit"] = 124
        self.reject(row, "unexpected prover exit")
        row = deepcopy(self.adaptive)
        row["prove"]["log"] = row["prove"]["log"].replace("discharged by grind",
                                                          "discharged by omega", 1)
        self.reject(row, "ladder diagnostics disagree")

    def test_unfinished_theorem_does_not_credit_a_kernel_replay(self):
        for case, expected in (("square_growth", "open"), ("off_by_one", "open"), ("timeout", "timeout")):
            selected = [t for t in self.trials if t["case"] == case]
            self.assertEqual(len(selected), 2 * ROUNDS + 1)
            for trial in selected:
                self.assertEqual((trial["status"], trial["kernel"]), (expected, "skipped"))
                self.assertIsNone(trial["audit_ns"])
                self.assertIsNone(trial["replay_ns"])
                self.assertIn(expected, [goal["status"] for goal in trial["goals"]])

    def test_timeout_must_be_a_real_heartbeat_failure(self):
        row = deepcopy(next(t for t in self.records if t.get("case") == "timeout"))
        self.reject(dict(row, replay=self.identity["replay"]), "credited an incomplete proof")
        self.reject(change_event(row, "attempt", lambda e: e.update(status="overrun")),
                    "missing Lean heartbeat exception")
        row["prove"]["log"] = row["prove"]["log"].replace(TIMEOUT, "unrelated error", 1)
        self.reject(row, "ladder diagnostics disagree")


if __name__ == "__main__":
    unittest.main()
