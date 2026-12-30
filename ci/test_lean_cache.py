"""The CI transport must never turn a cache miss into proof evidence."""
import io
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from contextlib import redirect_stdout

import lean_cache as cache
from cache import common_objects, unchanged


class CrossRunCache(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.xdg = self.root / "incoming"
        self.cache = self.xdg / "verificable"
        self.stage = self.root / "verificable-lean-objects"
        self.graph = "lake-v1-1234567890abcdef"
        self.out = self.root / "outputs"
        env = patch.dict(os.environ, {
            "REGISTRY": "false", "CI": "true", "GITHUB_REF": "refs/pull/12/merge",
            "GITHUB_EVENT_NAME": "pull_request", "GITHUB_OUTPUT": str(self.out),
            "XDG_CACHE_HOME": str(self.xdg), "RUNNER_TEMP": str(self.root),
            "START": "1", "RUNNER_ARCH": "test",
        })
        env.start()
        self.addCleanup(env.stop)
        self.key = cache.cache_key()
        os.environ["KEY"] = self.key

    def test_configuration_changes_the_key_but_project_changes_do_not(self):
        other = self.root / "other"
        for relative in cache.KEY_FILES:
            path = other / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(cache.REPO / relative, path)
        shutil.copytree(cache.REPO / "lean/Vermilion", other / "lean/Vermilion")
        (other / "src/lib.rs").write_text("different subject")
        self.assertEqual(cache.cache_key(other), self.key)
        for path in [other / name for name in cache.KEY_FILES] + [other / "lean/Vermilion/Seq.lean"]:
            original = path.read_bytes() if path.is_file() else None
            path.write_bytes(b"changed")
            self.assertNotEqual(cache.cache_key(other), self.key)
            if original is None:
                path.unlink()
            else:
                path.write_bytes(original)
        with patch.dict(os.environ, RUNNER_ARCH="other"):
            self.assertNotEqual(cache.cache_key(), self.key)
        with patch.dict(os.environ):
            del os.environ["CI"]
            self.assertNotEqual(cache.cache_key(), self.key)

    def test_only_checked_main_push_jobs_can_prepare_uploads(self):
        with patch.object(cache, "stage_builds", return_value=4) as stage:
            for event, ref in [("pull_request", "refs/heads/main"), ("push", "refs/heads/dev"),
                               ("workflow_dispatch", "refs/heads/main")]:
                with patch.dict(os.environ, GITHUB_EVENT_NAME=event, GITHUB_REF=ref):
                    with self.assertRaises(ValueError):
                        cache.main("save")
            stage.assert_not_called()
            with patch.dict(os.environ, GITHUB_EVENT_NAME="push", GITHUB_REF="refs/heads/main"):
                cache.main("save")
            stage.assert_called_once_with(self.stage, self.cache, self.key)
            self.assertEqual(self.out.read_text().strip(), "ready=true")

    def test_registry_outside_paths_and_changed_keys_do_not_read_or_write(self):
        for fields in ({"REGISTRY": "true"}, {"KEY": "old"}, {"XDG_CACHE_HOME": "/"},
                       {"XDG_CACHE_HOME": "relative"}):
            with patch.dict(os.environ, fields):
                for mode in ("save", "restore"):
                    with self.assertRaises(ValueError):
                        cache.main(mode)
        self.assertFalse(self.stage.exists())
        self.assertFalse(self.cache.exists())

    def test_only_publish_a_complete_graph_after_both_pinned_checkouts(self):
        def restore(stage, graph, key):
            self.assertEqual((stage, graph.name, key), (self.stage, self.graph, self.key))
            self.assertFalse(self.cache.exists())
            for rel in ("hax/.lake/build/lib/lean/Hax.olean",
                        "aeneas/backends/lean/.lake/build/lib/lean/Aeneas.olean"):
                module = graph / "packages" / rel
                module.parent.mkdir(parents=True)
                module.write_bytes(b"olean")
            return 2

        with patch.object(cache.lean_objects, "graph_name", return_value=self.graph), \
                patch.object(cache, "checkout") as checkout, \
                patch.object(cache.lean_objects, "restore", side_effect=restore):
            cache.main("restore")
        self.assertEqual(self.out.read_text().strip(), "ready=true")
        self.assertEqual([(c.args[1], c.args[2]) for c in checkout.call_args_list],
                         list(cache.pins().items()))
        modules = common_objects(self.cache)
        self.assertEqual(set(modules), {"hax", "aeneas"})
        root = next(iter(modules["hax"]))
        leaf = root.parent / "Leaf.olean"
        leaf.write_bytes(b"module")
        before = common_objects(self.cache)["hax"]
        self.assertEqual(unchanged(before), 2)
        root.write_bytes(root.read_bytes() + b"rebuilt")
        self.assertEqual(unchanged(before), 1)
        leaf.unlink()
        self.assertEqual(unchanged(before), 0)
        self.assertEqual(list(self.xdg.iterdir()), [self.cache])
        self.assertEqual(set(p.name for p in self.cache.iterdir()), {self.graph})

    def test_a_broken_download_or_checkout_can_only_leave_a_cold_cache(self):
        with patch.object(cache.lean_objects, "graph_name", return_value=self.graph), \
                patch.object(cache, "checkout") as checkout, \
                patch.object(cache.lean_objects, "restore") as restore:
            for error in (ValueError("untrusted content"), OSError("untrusted content"),
                          subprocess.TimeoutExpired("untrusted content", 45)):
                with self.subTest(error=type(error)):
                    checkout.side_effect = error if isinstance(error, subprocess.SubprocessError) else None
                    restore.side_effect = error
                    with redirect_stdout(io.StringIO()) as stdout:
                        cache.main("restore")
                    self.assertNotIn("untrusted content", stdout.getvalue())
                    self.assertFalse(self.cache.exists())
                    self.assertFalse(list(self.xdg.iterdir()))
        self.assertEqual(self.out.read_text().splitlines(), ["ready=false"] * 3)

    def test_a_partial_job_never_replaces_a_working_cache(self):
        self.cache.mkdir(parents=True)
        sentinel = self.cache / "subject"
        sentinel.write_bytes(b"private")
        cache.main("restore")
        self.assertEqual(sentinel.read_bytes(), b"private")
        self.assertIn("ready=false", self.out.read_text())

    def test_windows_and_registry_smoke_tests_stay_independent(self):
        name = "./.github/actions/lean-cache"
        workflows = cache.REPO / ".github/workflows"
        for workflow in ("verify", "platforms"):
            text = (workflows / f"{workflow}.yml").read_text()
            self.assertEqual(text.count(name), 2)
            self.assertIn("if: " + "$" + "{{ !inputs.registry }}\n        uses: " + name, text)
            self.assertIn("github.event_name == 'push' && steps.lean.outputs.missing-key != ''", text)
        for workflow in ("windows", "mutation"):
            self.assertNotIn(name, (workflows / f"{workflow}.yml").read_text())
        composite = (cache.REPO / ".github/actions/lean-cache/action.yml").read_text()
        self.assertNotIn("restore-keys:", composite)
        self.assertIn("steps.restore.outputs.cache-matched-key == steps.identity.outputs.key", composite)
        self.assertIn("lookup-only: " + "$" + "{{ github.event_name == 'push' }}", composite)
        self.assertEqual(composite.count("github.ref == 'refs/heads/main'"), 2)


if __name__ == "__main__":
    unittest.main()
