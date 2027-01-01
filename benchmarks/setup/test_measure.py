"""Offline counter, pairing and failure controls."""

import copy
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

measure = runpy.run_path(str(Path(__file__).with_name("measure.py")))
report = runpy.run_path(str(Path(__file__).with_name("summarize.py")))


class Measurements(unittest.TestCase):
    def test_committed_results_recompute_and_bind_to_their_trials(self):
        base = Path(__file__).parent
        trials = report["read"](base / "trials.jsonl")
        probes = report["read"](base / "closures.jsonl")
        compare = report["closure_summary"]
        self.assertEqual(len(compare(trials, probes)), 6)
        for invalid in (probes[:-1], probes + probes[:1]):
            with self.assertRaises(ValueError):
                compare(trials, invalid)
        for edit in (lambda p: p.update(source_modified=True),
                     lambda p: p.update(source="0" * 40),
                     lambda p: p["samples"][0].update(cache_get_s=float("nan")),
                     lambda p: p["median"].update(cache_get_s=0)):
            broken = copy.deepcopy(probes)
            edit(broken[0])
            with self.assertRaises(ValueError):
                compare(trials, broken)

    def test_each_non_loopback_link_is_counted_once(self):
        self.assertEqual(measure["linux_rx"]("one\ntwo\nlo: 900 3\neth0: 42 1\n"), {"eth0": 42})
        self.assertEqual(measure["darwin_rx"](
            "Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\n"
            "lo0 16384 <Link#1> 1 0 400 1 0 400 0\n"
            "en0 1500 <Link#2> 00:00 12 0 100 3 0 120 0\n"
            "en0 1500 10 10.0.0.1 12 0 100 3 0 120 0\n"
            "en1* 1500 <Link#3> 4 1 40 1 0 500 0\n"), {"en0": 100, "en1": 40})

    def test_partial_counters_cannot_be_mistaken_for_zero_downloads(self):
        for before, after in (({}, {}), ({"a": 5}, {"a": 3}), ({"a": 5}, {"b": 7})):
            with self.assertRaises(ValueError):
                measure["received"](before, after)
        self.assertEqual(measure["received"]({"a": 2, "b": 4}, {"a": 3, "b": 11}), 8)

    def test_failed_operation_is_not_a_completed_stage(self):
        rows = {}
        with TemporaryDirectory() as tmp, self.assertRaisesRegex(RuntimeError, "incomplete"):
            with measure["phase"](Path(tmp), rows, "good"):
                raise RuntimeError("incomplete")
        self.assertEqual(rows, {})

    def test_exact_pairs_and_identical_inputs(self):
        pins = {k: "a" * 40 for k in ("rust", "nightly", "hax", "lean")}
        pins.update(manifest="e" * 64, lock="f" * 64)
        rows = [dict(schema=1, host=host, trial=trial, revision="b" * 40, cli="verificable",
                     pins=dict(pins), packet="c" * 64,
                     phases={p: dict(ms=trial, received_bytes=100, before_bytes=0, after_bytes=20)
                             for p in report["PHASES"]})
                for host in report["HOSTS"] for trial in (1, 2)]
        output = list(report["summary"](list(reversed(rows))))
        self.assertEqual(len(output), 18)
        self.assertEqual(output[0]["seconds"], [0.001, 0.002])
        for partial in (rows[:-1], rows + rows[:1], rows[2:]):
            with self.assertRaises(ValueError):
                report["checked"](partial)
        for change in (lambda r: r["pins"].update(rust="d" * 40),
                       lambda r: r.update(packet="d" * 64), lambda r: r["phases"].pop("warm"),
                       lambda r: r["phases"]["warm"].update(ms=-1)):
            invalid = copy.deepcopy(rows)
            change(invalid[-1])
            with self.assertRaises(ValueError):
                report["checked"](invalid)


if __name__ == "__main__":
    unittest.main()
