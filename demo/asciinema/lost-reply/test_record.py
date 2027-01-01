"""Negative controls for the recording. Start with real campaigns and traces."""
from copy import deepcopy
from difflib import unified_diff
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

import record


class Recording(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            cls.before, cls.after = record.collect(work)
            cls.data = record.make_cast(cls.before, cls.after)
            trace = work / "before" / ("trace.exe" if os.name == "nt" else "trace")
            cls.output = record.run(trace, "--exact", "trace_lost_reply", "--show-output")

    def test_only_the_payout_changes(self):
        self.assertEqual(self.before.code.split("#[test]")[1], self.after.code.split("#[test]")[1])
        guide = (record.HERE / "README.md").read_text(encoding="utf-8")
        shown = guide.split("```diff\n")[1].split("```")[0].splitlines()
        actual = unified_diff(self.before.code.splitlines(), self.after.code.splitlines(), n=0)
        self.assertEqual(list(actual)[3:], shown)
        self.assertEqual(self.before.paid, (100, 200))
        self.assertEqual(self.after.paid, (100, 100))
        self.assertEqual(self.before.request, self.after.request)
        header, *events = map(json.loads, self.data.splitlines())
        self.assertEqual((header["version"], header["duration"], events[-1][0]), (2, 30, 30))
        self.assertTrue(all(event[1] == "o" for event in events))
        text = "".join(event[2] for event in events)
        self.assertEqual(text.count("cargo verificable fault --run --json"), 2)
        self.assertLess(text.index("200 cents"), text.index("if self.seen.insert(id)"))
        self.assertLess(text.index("if self.seen.insert(id)"), text.index("100 -> 100 cents"))

    def test_bad_campaign_evidence(self):
        for path, value in [
            (("exit_code",), 6),
            (("original_tests",), True),
            (("sites", 0, "function"), "Other::refund"),
            (("observations", 0, "successful"), 0),
            (("summary", "incomplete"), 1),
            (("summary", "tested"), 0),
            (("timed_out",), True),
            (("observations", 0, "calls_sha256"), None),
            (("timing", "attempt_ms"), [0, None]),
            (("resume", "restored_attempts"), 1),
            (("remaining",), [{"nth": 2}]),
            (("attempts", 0, "status"), "not_reached"),
            (("attempts", 1, "id"), "0" * 64),
            (("attempts", 1, "failed_tests"), ["suite 1: unrelated"]),
        ]:
            with self.subTest(path=path), self.assertRaises(SystemExit):
                report = deepcopy(self.before.report)
                item = report
                for key in path[:-1]:
                    item = item[key]
                item[path[-1]] = value
                record.validate_campaign(report, self.before.code, self.before.test, False)
        incomplete = deepcopy(self.after.report)
        incomplete["attempts"].pop()
        with self.assertRaises(SystemExit):
            record.validate_campaign(incomplete, self.after.code, self.after.test, True)
        with self.assertRaises(SystemExit):
            record.run(sys.executable, "-c", "raise SystemExit(8)", expect=7)

    def test_bad_plan_evidence(self):
        for token in ("id=7", "paid=100", "paid=200", "ResponseLost", "trace_lost_reply"):
            with self.subTest(token=token), self.assertRaises(SystemExit):
                record.measure(self.output.replace(token, token + "0"), False)
        with self.assertRaises(SystemExit):
            record.measure(self.output, True)

    def test_damaged_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            files = ("refund.rs", "trace.rs", "lost-reply.cast", "lost-reply.gif", "SHA256SUMS")
            for name in files:
                shutil.copyfile(record.HERE / name, directory / name)
            record.verify_files(directory, self.data)
            for name in files:
                path = directory / name
                original = path.read_bytes()
                path.write_bytes(original[:-2])
                with self.subTest(name=name), self.assertRaises(SystemExit):
                    record.verify_files(directory, self.data)
                path.write_bytes(original)


if __name__ == "__main__":
    unittest.main()
