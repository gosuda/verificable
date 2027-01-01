"""Tests for the independent consumer. Run python3 -B examples/evidence/test_review.py."""
from contextlib import redirect_stdout
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import review


ROOT = Path(__file__).resolve().parent


def fixture(name):
    return review.load(ROOT / "fixtures" / (name + ".json"))


def render(*documents):
    out = StringIO()
    with redirect_stdout(out):
        for data in documents:
            review.review(data)
    return out.getvalue()


class Review(unittest.TestCase):
    def test_refund_keeps_the_policy_the_history_and_the_gaps(self):
        result = render(*(fixture(k) for k in ("policy", "pbt", "model", "history", "mutation", "fault")))
        for fragment in ("proof verified replayed=1/1", "pbt passed inputs=16/18", "model_only",
                         "dst failed failures=6/10", "controlled_path", "mutation missed",
                         "caught=1/2", "fault_observation not_reached", "tested=1/2"):
            self.assertIn(fragment, result)
        self.assertNotIn("7000", result)
        self.assertNotIn("dst2-", result)

    def test_equal_subjects_keep_both_methods(self):
        proof, pbt = fixture("policy"), fixture("pbt")
        before = deepcopy([proof, pbt])
        review.join([proof, pbt])
        self.assertEqual(before, [proof, pbt])
        self.assertIn("proof", pbt["records"][0]["uncovered"])
        self.assertIn("running_service", proof["records"][0]["uncovered"])
        pbt["records"][0]["assumptions"].append("requires")
        with self.assertRaises(review.Invalid):
            review.join([proof, pbt])

    def test_direct_pbt_counts_keep_replays_private(self):
        doc = fixture("pbt")
        doc["report"].update(status="failed", exit_code=7)
        row = doc["records"][0]
        kinds = ["function_panicked", "function_panicked", "ensures_violated"]
        failures = [{"kind": kind, "input": {"x": str(i)}, "replay": f"PRIVATE{i}",
                     "reproduced": True, "from_example": i == 2} for i, kind in enumerate(kinds)]
        row.update(status="failed", target_status="failed", limits={"max_failures": 3},
                   reasons=["function_panicked", "ensures_violated", "unstable"],
                   private={"failures": failures})
        row["counts"].update(failures=3, function_panicked=2, ensures_violated=1,
                             unstable=1, unconfirmed=0, examples_replayed=2, example_failures=1)
        review.validate(doc)
        result = render(doc)
        for detail in ("max_failures=3", "failures=3", "function_panicked=2",
                       "ensures_violated=1", "unstable=1", "example_failures=1"):
            self.assertIn(detail, result)
        self.assertNotIn("PRIVATE", result)

    def test_retries_do_not_cancel_failures_or_grant_schedule_control(self):
        replay, failed, retry = (fixture(k) for k in ("history-replay", "tokio", "tokio-retry"))
        result = render(replay, failed, retry)
        self.assertIn("controlled_path retry=same_failure", result)
        self.assertIn("input_only retry=passed", result)
        self.assertIn("not_reproduced", result)
        self.assertEqual(failed["report"]["exit_code"], 7)
        self.assertEqual(retry["report"]["exit_code"], 8)
        self.assertEqual(retry["records"][-1]["target_status"], "incomplete")
        self.assertEqual(retry["records"][-1]["counts"]["paths"], 0)

    def test_mismatched_and_unknown_identifiers_never_join(self):
        proof = fixture("policy")
        for name in ("changed", "model", "history", "mutation", "fault"):
            with self.subTest(name=name), self.assertRaises(review.Invalid):
                review.join([proof, fixture(name)])
        for section, changes in (
            ("context", {"project": "other", "revision": "r2", "build_sha256": "a"*64,
                         "requirement": "R-2", "tools": {"verificable": "0.5.0"},
                         "limits": {"cases": 2}}),
            ("subject", {"file_id": "b"*64, "target_id": "c"*64, "source_sha256": "d"*64,
                         "mode": "panic_freedom", "edition": "2021", "line": 12, "start": 154}),
            ("report", {"settings_sha256": "e"*64, "scope": "file"}),
        ):
            for key, value in changes.items():
                other = deepcopy(proof)
                part = other["records"][0]["subject"] if section == "subject" else other[section]
                part[key] = value
                with self.subTest(field=key), self.assertRaises(review.Invalid):
                    review.join([proof, other])
                if key not in ("tools", "limits"):
                    part[key] = None
                    with self.subTest(missing=key), self.assertRaises(review.Invalid):
                        review.join([other, deepcopy(other)])

    def test_inconsistent_counts_replays_and_fake_proofs(self):
        for path, value in (("counts.failures", 11), ("counts.inputs", True),
                            ("replay.schedule_controlled", False), ("replay.mode", "input_only"),
                            ("subject.mode", "turmoil"), ("replay.outcome", "same_failure")):
            doc = fixture("history")
            parent, key = path.split(".")
            doc["records"][-1][parent][key] = value
            with self.subTest(path=path), self.assertRaises(review.Invalid):
                review.validate(doc)
        doc = fixture("history")
        doc["records"].pop()
        with self.assertRaises(review.Invalid):
            review.validate(doc)
        doc = fixture("pbt")
        doc["report"].update(status="verified", exit_code=0)
        with self.assertRaises(review.Invalid):
            review.validate(doc)
        doc = fixture("policy")
        doc["records"][0]["counts"]["replayed"] = 0
        with self.assertRaises(review.Invalid):
            review.validate(doc)
        doc = fixture("model")
        doc["records"][0]["subject"]["boundary"] = "source"
        with self.assertRaises(review.Invalid):
            review.validate(doc)
        doc = fixture("pbt")
        doc["records"] = fixture("policy")["records"]
        with self.assertRaises(review.Invalid):
            review.validate(doc)

    def test_invalid_json_duplicate_keys_and_unknown_major(self):
        for name in ("truncated.json.txt", "unknown-major.json"):
            path = ROOT / "invalid" / name
            with self.subTest(path=path.name), self.assertRaises(ValueError):
                review.load(path)
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "ambiguous.json"
            text = json.dumps(fixture("policy"))
            for duplicate in ('"goals": 0, "goals": 10', '"goals": 10, "other": NaN'):
                path.write_text(text.replace('"goals": 10', duplicate), encoding="utf-8")
                with self.assertRaises(ValueError):
                    review.load(path)

    def test_foreign_proofs_and_private_extensions_are_inert(self):
        doc = fixture("policy")
        doc["producer"].update(name="example", language="other")
        row = doc["records"][0]
        row["private"] = {"input": "PRIVATE", "replay": "PRIVATE"}
        with TemporaryDirectory() as tmp:
            marker = Path(tmp) / "PRIVATE"
            doc["command"] = f"touch {marker}"
            path = Path(tmp) / "foreign.json"
            path.write_text(json.dumps(doc), encoding="utf-8")
            result = render(review.load(path))
            self.assertFalse(marker.exists())
        self.assertNotIn("PRIVATE", result)
        self.assertIn("review_producer_semantics", result)
        with self.assertRaises(review.Invalid):
            review.join([doc, doc])


if __name__ == "__main__":
    unittest.main()
