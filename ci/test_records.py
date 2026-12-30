"""Validate result transfer separately from the CLI's decision checks."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
ACTION = ROOT / ".github/actions/incremental"
api = runpy.run_path(str(ACTION / "records.py"))
trust, save, restore = (api[k] for k in ("trust", "save", "restore"))


def record(n=1):
    key = f"{n:064x}"
    body = b'{"inputs":256,"method":"pbt","status":"passed"}'
    digest = hashlib.sha256()
    for part in (b"verificable-result-v1", key.encode(), body):
        digest.update(len(part).to_bytes(8, "little") + part)
    return json.dumps(dict(schema=1, key=key, result=json.loads(body), checksum=digest.hexdigest()),
                      separators=(",", ":")).encode()


class Isolation(unittest.TestCase):
    env = dict(REPO="123", DEFAULT_BRANCH="main", GITHUB_REF="refs/heads/main",
               GITHUB_EVENT_NAME="push", ADVISORY="false", PHASE="restore", SCOPE="proofs",
               GITHUB_JOB="suites", RUNNER_OS="Linux", RUNNER_ARCH="X64",
               GITHUB_RUN_ID="112", GITHUB_RUN_ATTEMPT="1")

    def test_only_default_pushes_or_the_same_advisory_pr(self):
        pinned = trust(self.env)
        self.assertTrue(pinned)
        for key, value in (("GITHUB_REF", "refs/heads/dev"), ("GITHUB_EVENT_NAME", "workflow_dispatch")):
            self.assertFalse(trust(dict(self.env, **{key: value})))
        pr = dict(self.env, PR_REPO="123", PR_NUMBER="18", PR_BASE="2" * 40,
                  GITHUB_EVENT_NAME="pull_request", GITHUB_REF="refs/pull/18/merge")
        self.assertFalse(trust(pr))
        pr.update(ADVISORY="true")
        self.assertTrue(trust(pr))
        self.assertNotEqual(pinned, trust(pr))
        self.assertNotEqual(trust(pr), trust(dict(pr, PR_BASE="3" * 40)))
        for key, value in (("PR_REPO", "124"), ("PR_NUMBER", "19"), ("PR_BASE", "bad"),
                           ("GITHUB_EVENT_NAME", "pull_request_target")):
            self.assertFalse(trust(dict(pr, **{key: value})))

    def test_one_archive_per_job_and_configuration_with_distinct_save_keys(self):
        def run(**changes):
            with tempfile.TemporaryDirectory() as tmp:
                out, env = Path(tmp) / "out", Path(tmp) / "env"
                with patch.dict(os.environ, GITHUB_OUTPUT=str(out), GITHUB_ENV=str(env)):
                    fields = dict(self.env, RUNNER_TEMP=tmp, **changes)
                    api["scope"](fields)
                    path = env.read_text().rstrip().split("=", 1)[1]
                    self.assertTrue(Path(path).is_dir())
                    original = out.read_bytes()
                    out.write_bytes(b"")
                    api["scope"](dict(fields, PHASE="save", VERIFICABLE_INCREMENTAL_DIR=path))
                    self.assertEqual(original, out.read_bytes())
                    return dict(line.split("=", 1) for line in out.read_text().splitlines())
        first = run()
        again = run(GITHUB_RUN_ATTEMPT="2")
        self.assertEqual(first["prefix"], again["prefix"])
        self.assertNotEqual(first["key"], again["key"])
        for key in ("GITHUB_JOB", "RUNNER_ARCH", "RUNNER_OS", "SCOPE", "REPO"):
            self.assertNotEqual(first["prefix"], run(**{key: "44"})["prefix"])
        with self.assertRaises(ValueError):
            run(SCOPE="../bad")

    def test_both_workflows_use_pinned_transport_around_the_cli(self):
        action = (ACTION / "action.yml").read_text()
        self.assertEqual(action.count("actions/cache/"), 2)
        self.assertNotIn("secrets.", action)
        for name in ("verify", "mutation"):
            script = (ROOT / f".github/workflows/{name}.yml").read_text()
            self.assertEqual(script.count("uses: ./.github/actions/incremental"), 2)
            self.assertLess(script.index("phase: restore"), script.index("phase: save"))
            self.assertEqual("advisory-pr:" in script, name == "mutation")


class Transfer(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.bundle, self.live, self.dest = root / "bundle", root / "live", root / "dest"
        self.live.mkdir()
        self.dest.mkdir()

    def test_all_or_nothing_round_trip_and_unchanged_skip(self):
        self.assertFalse(save(self.bundle, self.live))
        for n in (1, 2):
            (self.live / f"{n:064x}.json").write_bytes(record(n))
        self.assertTrue(save(self.bundle, self.live))
        self.assertEqual(restore(self.bundle, self.dest), 2)
        self.assertFalse(save(self.bundle, self.dest))
        for path in self.dest.iterdir():
            self.assertEqual(path.read_bytes(), (self.live / path.name).read_bytes())

    def test_corruption_duplicates_wrong_schema_and_truncation_are_cold(self):
        for tail in (record(1), record(2).replace(b"256", b"123"), record(2)[:42],
                     record(2).replace(b'"schema":1', b'"schema":2'), b"{}",
                     record(2) + b" ", b"x" * (api["RECORD_LIMIT"] + 1)):
            self.bundle.write_bytes(record() + b"\n" + tail + b"\n")
            with self.assertRaises((OSError, ValueError)):
                restore(self.bundle, self.dest)
            self.assertFalse(list(self.dest.iterdir()))

    def test_no_oversized_bundles_or_misnamed_entries(self):
        self.bundle.write_bytes((record() + b"\n") * (api["COUNT_LIMIT"] + 1))
        with self.assertRaises(ValueError):
            restore(self.bundle, self.dest)
        with self.bundle.open("wb") as out:
            out.truncate(api["BUNDLE_LIMIT"] + 1)
        with self.assertRaises(ValueError):
            restore(self.bundle, self.dest)
        (self.live / f"{2:064x}.json").write_bytes(record(1))
        with self.assertRaises(ValueError):
            save(self.bundle, self.live)

    def test_external_links_and_nested_paths_do_not_enter_an_archive(self):
        outside = self.bundle.with_name("external")
        outside.write_bytes(record())
        name = self.live / f"{1:064x}.json"
        for create in (lambda: name.symlink_to(outside), lambda: os.link(outside, name), name.mkdir):
            create()
            with self.assertRaises((ValueError, OSError)):
                save(self.bundle, self.live)
            name.rmdir() if name.is_dir() else name.unlink()
        self.bundle.symlink_to(outside)
        with self.assertRaises(OSError):
            restore(self.bundle, self.dest)
        self.assertEqual(outside.read_bytes(), record())


if __name__ == "__main__":
    unittest.main()
