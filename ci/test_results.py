"""Offline regressions for the JSON and logs produced by the installed CLI."""
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from contract_baseline import replayed
from results import check_logs, check_open, check_result
from tokio_consumer import check_pbt


class PropertyResults(unittest.TestCase):
    def test_exhaustive_boolean_inputs_do_not_establish_a_proof_or_schedule_coverage(self):
        pbt = dict(name="pbt", status="passed", inputs=2, exhaustive=True)
        skipped = dict(status="not_applicable", inputs=0, reason="outside the controlled model",
                       orders=None, dropped_waits=None)
        schedules = dict(skipped, name="schedules")
        cancel = dict(skipped, name="cancellation")
        target = dict(name="echo", property="contracts", status="tested", failure=None, missing=[],
                      methods=[pbt, schedules, cancel])
        report = dict(status="tested", exit_code=6, verified=False, file_verified=False,
                      targets=[target], error=None)
        check_pbt(report, "echo", 2)
        for item, field, value in ((report, "verified", True), (pbt, "inputs", 0), (pbt, "inputs", 2.0),
                                   (schedules, "status", "passed"), (cancel, "dropped_waits", 1)):
            with self.subTest(field=field), patch.dict(item, {field: value}):
                with self.assertRaises(ValueError):
                    check_pbt(report, "echo", 2)


class ProofResults(unittest.TestCase):
    def test_packet_needs_precondition_equality_only_for_increment(self):
        names = ["increment", "valid_length"]
        proofs = [{
            "target": name, "name": f"subject.{name}.spec.proof", "mode": "contracts",
            "precondition": ({"status": "witness", "inputs": [{"name": "x", "value": "0"}]}
                             if name == "increment" else {"status": "absent"}),
            "goals": goals, "closed_by": "vrml", "axioms": ["Quot.sound"],
            "correspondence": {
                "body": f"Verificable.Source.{name}.body_eq",
                "pre": "Verificable.Source.increment.pre_eq" if name == "increment" else None,
                "post": f"Verificable.Source.{name}.post_eq",
                "spec": f"subject.{name}.spec.correspondence", "layout": None,
            },
        } for name, goals in zip(names, (4, 3))]
        result = {
            "status": "verified", "exit_code": 0, "scope": "file", "verified": True,
            "file_verified": True, "strict": False, "blockers": [], "excluded": [],
            "targets": [{"name": n} for n in names], "theorems": proofs, "replayed": 2,
            "rungs": ["grind"] * 7, "error": None,
        }
        check_result("packet", result)
        boundary = dict(result, status="open_goals", exit_code=1, verified=False, file_verified=False,
                        theorems=[], replayed=0, rungs=[], error={"kind": "open_goals"})
        check_result("boundary", boundary)
        with self.assertRaisesRegex(ValueError, "replay"):
            check_result("boundary", dict(boundary, theorems=proofs, replayed=2))
        proofs[0]["correspondence"]["pre"] = None
        with self.assertRaisesRegex(ValueError, "correspondence"):
            check_result("packet", result)

    def test_partial_proof_needs_correspondence_and_exact_replay_count(self):
        name = "create_tx_sequence"
        proof = {
            "target": name, "name": "subject.create_tx_sequence.spec.proof",
            "mode": "panic-freedom", "precondition": {"status": "absent"},
            "goals": 0, "closed_by": "hax_mvcgen", "axioms": ["propext"],
            "correspondence": {
                "body": "Verificable.Source.create_tx_sequence.body_eq",
                "pre": None, "post": "Verificable.Source.create_tx_sequence.post_eq",
                "spec": "subject.create_tx_sequence.spec.correspondence", "layout": None,
            },
        }
        result = {
            "status": "partial", "exit_code": 4, "scope": "partial", "verified": False,
            "file_verified": False, "strict": False, "blockers": [], "excluded": [{}],
            "targets": [{"name": name}], "theorems": [proof], "replayed": 1,
            "rungs": [], "error": {"kind": "partial"},
        }
        check_result("mixed", result)
        for count in (True, 1.0, 0, 2, None):
            with self.subTest(count=count), self.assertRaisesRegex(ValueError, "replay"):
                check_result("mixed", dict(result, replayed=count))
        for field in ("pre", "layout"):
            wrong = dict(proof["correspondence"], **{field: "unexpected"})
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "correspondence"):
                check_result("mixed", dict(result, theorems=[dict(proof, correspondence=wrong)]))
        del proof["correspondence"]
        with self.assertRaisesRegex(ValueError, "correspondence"):
            check_result("mixed", result)

    def test_recheck_needs_each_equality_for_the_scanned_method(self):
        name = "Account::increment"
        wrapper = "verificable_method_4163636f756e74_increment"
        expected = {name: {"mode": "contracts", "extracted": wrapper,
                           "requires": True, "method": "Account.increment"}}
        evidence = {
            "body": f"Verificable.Source.{wrapper}.body_eq",
            "pre": f"Verificable.Source.{wrapper}.pre_eq",
            "post": f"Verificable.Source.{wrapper}.post_eq",
            "spec": f"subject.{wrapper}.spec.correspondence",
            "layout": f"Verificable.Source.layout_{wrapper}",
        }
        proof = {"target": name, "mode": "contracts", "name": f"subject.{wrapper}.spec.proof",
                 "correspondence": evidence}
        result = {"status": "verified", "replayed": 1, "theorems": [proof]}
        replayed(result, expected)
        for key, value in evidence.items():
            missing = evidence.copy()
            del missing[key]
            for invalid in (missing, dict(evidence, **{key: value.replace(wrapper, "another")})):
                with self.subTest(key=key), self.assertRaisesRegex(ValueError, "correspondence"):
                    replayed(dict(result, theorems=[dict(proof, correspondence=invalid)]), expected)
        for bad in (dict(result, replayed=True), dict(result, theorems=[])):
            with self.assertRaisesRegex(ValueError, "replay"):
                replayed(bad, expected)


class ProofLogs(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.names = ["increment", "valid_length"]
        targets = [{"name": name, "extracted": name, "requires": name == "increment"}
                   for name in self.names]
        (self.root / "selection.json").write_text(json.dumps({"targets": targets}))
        self.logs = {
            "correspondence.log": [
                "VERIFICABLE RELATED subject.valid_length",
                "VERIFICABLE RELATED subject.valid_length.post",
                "VERIFICABLE RELATED subject.increment",
                "VERIFICABLE RELATED subject.increment.pre",
                "VERIFICABLE RELATED subject.increment.post",
            ],
            "audit.log": [
                "VERIFICABLE CHECKED subject.increment.spec.proof propext",
                "VERIFICABLE SPEC subject.increment",
                "VERIFICABLE CORRESPONDENCE subject.increment",
                "VERIFICABLE CHECKED subject.valid_length.spec.proof propext",
                "VERIFICABLE SPEC subject.valid_length",
                "VERIFICABLE CORRESPONDENCE subject.valid_length",
            ],
            "correspondence-replay.log": ["replaying Correspondence"],
            "spec-replay.log": ["replaying Check"],
            "replay.log": ["replaying VerificableProof"],
        }
        for path, lines in self.logs.items():
            (self.root / path).write_text("\n".join(lines) + "\n")

    def test_no_missing_duplicate_or_substituted_records(self):
        check_logs(self.root, self.names)
        for log, lines in self.logs.items():
            path = self.root / log
            original = path.read_bytes()
            path.unlink()
            with self.subTest(log=log), self.assertRaises(FileNotFoundError):
                check_logs(self.root, self.names)
            for index, line in enumerate(lines):
                for replacement in ([], [line, line], [line + "_other"]):
                    changed = lines[:index] + replacement + lines[index + 1:]
                    path.write_text("\n".join(changed))
                    with self.subTest(log=log, line=line, replacement=replacement), self.assertRaises(ValueError):
                        check_logs(self.root, self.names)
            path.write_bytes(original)

    def test_open_goal_must_not_have_an_audit_or_any_replay(self):
        forbidden = [path for path in self.logs if path != "correspondence.log"]
        for path in forbidden:
            (self.root / path).unlink()
        (self.root / "prove.log").write_text("DIAGNOSTICS CLEAN\n")
        with self.assertRaises(ValueError):
            check_open(self.root)
        (self.root / "prove.log").write_text("DIAGNOSTICS OPEN\n")
        check_open(self.root)
        for path in forbidden:
            (self.root / path).touch()
            with self.subTest(path=path), self.assertRaises(ValueError):
                check_open(self.root)
            (self.root / path).unlink()


if __name__ == "__main__":
    unittest.main()
