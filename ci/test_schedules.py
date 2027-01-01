"""Exercise the Linux process boundary and the schedule report's failure accounting."""
import json
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import patch


runner = runpy.run_path(str(Path(__file__).with_name("schedules.py")))
jobs, execute = runner["jobs"], runner["execute"]


def sample():
    job = next(j for j in jobs(False, [0]) if j["broken"] and j["first_of"] == 39 and j["policy"] == "seeded")
    witness = dict(path=54, path_seed=53 << 32, outcome="last_worker_first",
                   decisions=[[[0, 1, 2], 2]], observations=[[], [], [3]], values=[3],
                   discovery_ns=200, confirmed_ns=220)
    metrics = dict(status="sampled", attempted=65, completed=65, distinct=63, revisits=2,
                   seeded=65, samples=65, steps=577, trace_steps=577, failures=1, blocked=0,
                   step_limited=0, replayed=1, replay_mismatches=0, pruned=0, context_cutoffs=0,
                   exploration_ns=400, replay_ns=20, shrink_ns=None, first=witness,
                   truncated=False, fallback=False, max_switches=None,
                   observations=[["complete", [1]], ["last_worker_first", [3]]])
    return dict(job=job, metrics=metrics)


def result(data, code=0, timeout=False):
    timing = dict(wall_ns=800, peak_rss_kib=1000, exit_code=code, timed_out=timeout)
    with patch.dict(execute.__globals__, child=lambda *_: (timing, json.dumps(data).encode())):
        return execute("example", sample()["job"], 5, 128)


class Schedules(unittest.TestCase):
    def test_equal_budgets_and_paired_controls(self):
        groups = {}
        for job in jobs(True, [0, 42]):
            key = (str(job["workload"]), job["first_of"], job["seed"], job["paths"] + job["samples"])
            groups.setdefault(key, []).append((job["policy"], job["broken"]))
            if job["policy"] == "dpor":
                self.assertEqual(job["samples"], 0)
        for key, pairs in groups.items():
            modes = ("systematic", "dpor") if key[-1] == 369600 else runner["POLICIES"]
            self.assertCountEqual(pairs, [(p, b) for p in modes for b in (False, True)])
        counts = {runner["exact_paths"](j) for j in jobs(True, [0])}
        self.assertTrue({6, 20, 1680, 369600, None} <= counts)

    def test_checked_in_sweep_has_every_seed_and_replayed_controls(self):
        report = runpy.run_path(str(Path(__file__).with_name("schedule_report.py")))
        data = report["read"](report["ARCHIVE"])
        self.assertEqual(data["suite"], "full")
        self.assertEqual(data["seeds"], [0, 1, 7, 42, 2026])
        report["check"](data)
        rows = data["rows"]
        self.assertTrue(all(r["status"] in runner["VALID"] for r in rows))
        self.assertTrue(any(r.get("matches_systematic") and r["exact_paths"] == 369600 for r in rows))
        self.assertFalse(any(r["detected"] for r in rows if not r["job"]["broken"]))
        self.assertTrue(any(r["detected"] and r["status"] == "interrupted" for r in rows))
        self.assertEqual(sum(group[8] for group in report["aggregate"](rows)), len(rows))
        pair = next(r for r in rows if r.get("matches_systematic"))
        pair["metrics"]["observations"] = []
        with self.assertRaises(ValueError):
            report["check"](data)
        rows.pop()
        with self.assertRaises(ValueError):
            report["check"](data)

    def test_invalid_or_incomplete_replays_cannot_count(self):
        for key, value in [("attempted", 0), ("distinct", True), ("replayed", 0),
                           ("replay_mismatches", 1), ("first", None), ("status", "exhaustive")]:
            with self.subTest(key=key):
                data = sample()
                data["metrics"][key] = value
                self.assertEqual(result(data)["status"], "invalid")
        data = sample()
        data["metrics"]["first"]["decisions"][0][0].pop()
        self.assertFalse(result(data)["detected"])
        data["metrics"].update(first=None, replayed=0, replay_mismatches=1)
        self.assertEqual(result(data)["status"], "replay_mismatch")
        data["job"]["seed"] = 42
        self.assertEqual(result(data)["status"], "invalid")

    def test_counters_and_the_recorded_path_must_agree_with_the_model(self):
        for field in ("missing_worker", "wrong_log", "wrong_value", "wrong_steps", "false_miss"):
            with self.subTest(field=field):
                data = sample()
                m = data["metrics"]
                if field == "missing_worker":
                    m["first"]["decisions"][0][0].pop(0)
                elif field == "wrong_log":
                    m["first"]["observations"][2] = [1]
                elif field == "wrong_value":
                    m["first"]["values"] = [1]
                elif field == "wrong_steps":
                    m.update(steps=585, trace_steps=585)
                else:
                    m.update(first=None, replayed=0, failures=0, replay_ns=0)
                row = result(data)
                self.assertEqual(row["status"], "invalid")
                self.assertFalse(row["detected"])

    def test_limits_and_zero_detections_stay_in_the_denominator(self):
        missed = sample()
        missed["metrics"].update(first=None, replayed=0, failures=0, replay_ns=0,
                                 steps=585, trace_steps=585, observations=[["complete", [1]]])
        rows = [result(sample()), result(missed), result(sample(), 1), result(sample(), -9, True)]
        group, = runner["summary"](rows)
        self.assertEqual((group["runs"], group["detected"], group["no_failure"]), (4, 1, 1))
        self.assertEqual(group["statuses"], {"sampled": 2, "timed_out": 1, "error": 1})

    def test_failed_control_and_different_terminal_observations_are_errors(self):
        control = sample()
        control["job"]["broken"] = False
        self.assertEqual(runner["validate"](control["job"], control), "control_failure")
        raw, reduced = sample(), sample()
        raw["job"]["policy"] = "systematic"
        reduced["job"]["policy"] = "dpor"
        raw["status"], reduced["status"] = "bounded", "classes_exhaustive"
        reduced["metrics"]["observations"].pop()
        runner["compare"]([raw, reduced])
        self.assertNotIn("matches_systematic", reduced)
        raw["status"] = "exhaustive"
        runner["compare"]([reduced, raw])
        self.assertEqual(reduced["status"], "observation_mismatch")
        self.assertFalse(reduced["detected"])

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux process limits")
    def test_peak_memory_limits_and_timeout_are_per_child(self):
        child = runner["child"]
        command = [sys.executable, "-I", "-c"]
        parent = bytearray(48 << 20)
        timing, raw = child(command + ["import resource as r; print(r.getrlimit(r.RLIMIT_AS)[0])"], 5, 128)
        self.assertEqual(int(raw), 128 << 20)
        self.assertGreater(timing["peak_rss_kib"], 0)
        self.assertLess(timing["peak_rss_kib"], len(parent) // 1024)
        self.assertEqual(timing["exit_code"], 0)
        timeout, _ = child(command + ["import signal; signal.pause()"], .1, 128)
        self.assertTrue(timeout["timed_out"])
        self.assertNotEqual(timeout["exit_code"], 0)


if __name__ == "__main__":
    unittest.main()
