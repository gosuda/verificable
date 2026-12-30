"""Exercise the advisory report with real Git revisions and controlled CLI output."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from textwrap import dedent
import unittest


SCRIPT = Path(__file__).resolve().with_name("mutation.py")
WORKFLOW = SCRIPT.parents[1] / ".github/workflows/mutation.yml"


def result(*outcomes):
    summary = {key: outcomes.count(key) for key in (
        "caught", "missed", "unviable", "timeout", "unstable", "error", "not_run", "skipped")}
    selected = len(outcomes) - summary["skipped"]
    summary.update(discovered=len(outcomes), selected=selected,
                   attempted=selected - summary["not_run"])
    status, code = ("missed", 7) if summary["missed"] else ("caught", 0)
    if selected != summary["caught"] + summary["missed"] and not summary["missed"]:
        status, code = "incomplete", 8
    return dict(status=status, exit_code=code, command="mutate", schema="verificable.mutate.v1",
                baseline={"status": "passed"}, summary=summary, mutants=[
        dict(status=kind, file="private.rs", line=1, reason="private", replay="private")
        for kind in outcomes if kind != "skipped"])


class Report(unittest.TestCase):
    def render(self, code, data):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "report.json"
            path.write_bytes(data if isinstance(data, bytes) else json.dumps(data).encode())
            text = subprocess.check_output(
                [sys.executable, "-I", SCRIPT, "report", str(code), path], text=True)
        self.assertNotIn("private", text)
        return text

    def test_only_fixed_labels_and_counts_are_public(self):
        report = self.render(7, result("caught", "missed", "skipped"))
        self.assertIn("survived", report)
        self.assertIn("| 3 | 2 | 2 | 1 |", report)
        self.assertIn("| 1 | 1 | 0 | 0 | 0 | 0 | 0 |", report)
        report = self.render(8, result("unviable", "timeout", "unstable", "error", "not_run"))
        self.assertIn("incomplete", report)
        self.assertIn("| 0 | 0 | 1 | 1 | 1 | 1 | 1 |", report)
        self.assertIn("caught the attempted", self.render(0, result("caught")))

    def test_no_attempts_and_no_output_are_inconclusive(self):
        for code in (0, 8):
            for data in (result(), result("skipped"), result("not_run")):
                data.update(status="empty" if code == 8 else "caught", exit_code=code)
                self.assertIn("No coverage result", self.render(code, data))
        for code, reason in ((2, "input"), (3, "tool"), (124, "timed out"), (101, "Unexpected")):
            report = self.render(code, b"private")
            self.assertIn(reason, report)
            self.assertIn("unavailable", report)

    def test_only_confirmed_rows_with_the_same_id_can_be_reused(self):
        data = result("caught", "missed")
        units = []
        for row, activity in zip(data["mutants"], ("reused", "executed")):
            row["id"] = f"{len(units):064x}"
            units.append(dict(name=row["id"], status=activity, method="mutate"))
        data["incremental"] = dict(schema=1, mode="reuse", truncated=False, units=units,
                                   executed=1, reused=1, bypassed=0, stored=0)
        self.assertIn("Reused catches: 1. Fresh attempts: 1.", self.render(7, data))
        units[0]["status"], units[1]["status"] = "executed", "reused"
        self.assertIn("unavailable", self.render(7, data))
        units.reverse()
        self.assertIn("unavailable", self.render(7, data))

    def test_missing_inconsistent_and_unsafe_counts_cannot_report_detection(self):
        bad = [None, b"", b"\xff", {}, result("missed"), result(*(["caught"] * 6)),
               dict(result("caught"), exit_code=7), dict(result("caught"), mutants=[]),
               dict(result("caught"), status="tool_error"),
               dict(result("caught"), baseline={"status": "unstable"}),
               dict(result("caught"), command="test"), dict(result("caught"), schema="wrong")]
        for key, value in (("caught", True), ("selected", -1), ("attempted", 1.0),
                           ("timeout", "private"), ("discovered", 0)):
            data = result("caught")
            data["summary"][key] = value
            bad.append(data)
        for data in bad:
            with self.subTest(data=data):
                self.assertIn("No reliable", self.render(0, data))
        self.assertIn("No reliable", self.render(7, result("caught")))

    def test_all_outcomes_must_agree_with_the_selected_rows(self):
        for key, value in (("attempted", 1), ("not_run", 1), ("unviable", 1),
                           ("skipped", 1), ("selected", 3)):
            data = result("missed", "timeout")
            data["summary"][key] = value
            with self.subTest(key=key):
                self.assertIn("No reliable", self.render(7, data))
        for extra in ("unknown", "not_run", "unviable"):
            self.assertIn("No reliable", self.render(0, result("caught", extra)))


class PullRequest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.runner = Path(work.name).resolve()
        self.root = self.runner / "repo"
        self.root.mkdir()
        self.env = dict(PATH=os.environ["PATH"], HOME=str(self.runner),
                        GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="Test", GIT_COMMITTER_NAME="Test",
                        GIT_AUTHOR_EMAIL="test@example.org", GIT_COMMITTER_EMAIL="test@example.org")
        self.git("init", "--quiet")
        self.write("src/old file.rs", "fn first() {}\nfn second() {}\nfn third() {}\n")
        self.write("src/remove.rs", "fn gone() {}\n")
        self.base = self.commit()

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, env=self.env, text=True).strip()

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "--quiet", "-m", "Snapshot")
        return self.git("rev-parse", "HEAD")

    def diff(self):
        path = self.runner / "scope.diff"
        text = subprocess.check_output(
            [sys.executable, "-I", SCRIPT, "diff", self.base, self.commit(), path],
            cwd=self.root, env=self.env, text=True)
        return text, path.read_text()

    def test_added_lines_in_edited_renames_and_literal_paths(self):
        self.git("mv", "src/old file.rs", "src/new file.rs")
        self.write("src/new file.rs", "fn first() {}\nfn second() {}\nfn changed() {}\n")
        self.write("src/[x].rs", "fn private() {}\n")
        self.write("src/@user|\nprivate.rs", "fn hidden() {}\n")
        self.write("tests/check.rs", "fn integration() {}\n")
        (self.root / "src/remove.rs").unlink()
        text, patch = self.diff()
        self.assertIn("Changed Rust files (5)", text)
        self.assertIn("`src/new file.rs`", text)
        self.assertNotIn("private", text)
        self.assertNotIn("@user", text)
        self.assertIn("rename from src/old file.rs", patch)
        self.assertIn("+++ b/src/new file.rs", patch)
        self.assertIn("+fn private()", patch)
        self.assertIn("@@ -3 +3 @@", patch)
        for excluded in ("fn first", "integration", "src/remove.rs"):
            self.assertNotIn(excluded, patch)

    def test_only_the_pull_request_side_of_a_divergence_is_sampled(self):
        self.write("src/main_change.rs", "fn unrelated() {}\n")
        main = self.commit()
        self.git("checkout", "--quiet", "--detach", self.base)
        self.base = main
        self.write("src/lib.rs", "fn proposed() {}\n")
        text, patch = self.diff()
        self.assertNotIn("main_change", text + patch)
        self.assertIn("+fn proposed()", patch)

    def test_deletions_blank_lines_moves_and_tests_have_no_library_hunks(self):
        self.git("mv", "src/old file.rs", "src/moved.rs")
        (self.root / "src/remove.rs").unlink()
        self.write("src/bin/tool.rs", "fn main() {}\n")
        self.write("tests/sample.rs", "fn integration() {}\n")
        text, patch = self.diff()
        self.assertEqual(patch, "")
        self.assertIn("Zero mutants attempted", text)
        self.base = self.git("rev-parse", "HEAD")
        self.write("src/moved.rs", "fn first() {}  \n\nfn second() {}\n")
        text, patch = self.diff()
        self.assertEqual(patch, "")
        self.assertIn("No coverage result", text)

    def test_wrong_checkout_cannot_produce_a_scope(self):
        self.write("src/lib.rs", "fn proposed() {}\n")
        self.commit()
        patch = self.runner / "scope.diff"
        for head in (self.base, "--help"):
            command = [sys.executable, "-I", SCRIPT, "diff", self.base, head, patch]
            step = subprocess.run(command, cwd=self.root, env=self.env, capture_output=True)
            self.assertNotEqual(step.returncode, 0)
            self.assertFalse(patch.exists())

    def test_workflow_is_read_only_and_advisory(self):
        workflow = WORKFLOW.read_text()
        self.assertIn("on:\n  pull_request:\n    branches: [main]", workflow)
        self.assertIn("permissions:\n  contents: read\n\n", workflow)
        self.assertIn("continue-on-error: true", workflow)
        self.assertIn("ref: ${{ github.event.pull_request.head.sha }}", workflow)
        self.assertIn("persist-credentials: false", workflow)
        self.assertIn("fetch-depth: 0", workflow)
        self.assertNotRegex(workflow, r"pull_request_target|secrets\.|github\.token|: write")
        checkout, restore, save = re.findall(r"uses: (\S+)", workflow)
        self.assertEqual(restore, "./.github/actions/incremental")
        self.assertEqual(save, restore)
        self.assertEqual(workflow.count("advisory-pr: 'true'"), 2)
        self.assertRegex(checkout, r"^actions/checkout@[0-9a-f]{40}$")
        self.assertIn(checkout, WORKFLOW.with_name("verify.yml").read_text())

    def test_workflow_keeps_the_sample_offline_and_reports_a_survivor(self):
        self.write("src/lib.rs", "fn private() {}\n")
        self.write("ci/mutation.py", SCRIPT.read_text())
        head = self.commit()
        tools = self.runner / "tools"
        tools.mkdir()
        for name, script in {
            "rustup": 'if [ "$1" = run ]; then echo "$RUNNER_TEMP/tools"; fi',
            "timeout": 'shift 3; exec "$@"',
            "cargo": """
                test -z "$GITHUB_STEP_SUMMARY$GITHUB_TOKEN$GITHUB_ENV"
                test "$CARGO_HOME" = "$(dirname "$HOME")/cargo"
                test "$RUSTUP_HOME" = "$(dirname "$HOME")/rustup"
                echo "$*" >> "$HOME/commands"
                if [ "$1" = verificable ]; then
                    test "$CARGO_NET_OFFLINE" = true
                    test "$VERIFICABLE_INCREMENTAL_DIR" = "$(dirname "$HOME")/receipts"
                    echo private >&2
                    cat "$HOME/../response"
                    exit 7
                fi
            """,
        }.items():
            binary = tools / "bin" / name
            binary.parent.mkdir(exist_ok=True)
            binary.write_text("#!/bin/sh\nset -e\n" + script + "\n")
            binary.chmod(0o755)
        (self.runner / "response").write_text(json.dumps(result("missed")))
        summary = self.runner / "summary"
        env = dict(self.env, BASE_SHA=self.base, HEAD_SHA=head, RUNNER_TEMP=str(self.runner),
                   CARGO_HOME=str(self.runner / "cargo"), RUSTUP_HOME=str(self.runner / "rustup"),
                   PATH=f"{tools}/bin:{self.env['PATH']}", GITHUB_STEP_SUMMARY=str(summary),
                   GITHUB_TOKEN="private", GITHUB_ENV="private",
                   VERIFICABLE_INCREMENTAL_DIR=str(self.runner / "receipts"))
        run, = re.findall(r"^        run: \|\n((?:          .*\n|\n)+)", WORKFLOW.read_text(), re.M)

        def sample():
            summary.write_text("")
            step = subprocess.run(["bash", "-eo", "pipefail", "-c", dedent(run)], env=env,
                                  cwd=self.root, capture_output=True, text=True, timeout=15)
            self.assertEqual(step.returncode, 0, step.stderr)
            self.assertNotIn("private", step.stdout + step.stderr + summary.read_text())

        sample()
        self.assertIn("survived", summary.read_text())
        self.assertEqual((self.runner / "home/commands").read_text().splitlines(), [
            "install --locked --debug --version =27.1.0 cargo-mutants", "fetch --locked",
            f"build --locked --offline --bin cargo-verificable --target-dir {self.runner}/build",
            f"verificable mutate --incremental --in-diff {self.runner}/library.diff "
            "--limit 5 --lib --timeout 180 --json",
        ])
        # An integration test change never installs Rust or starts Cargo.
        self.write("tests/new.rs", "fn integration() {}\n")
        env.update(BASE_SHA=head, HEAD_SHA=self.commit())
        sample()
        self.assertIn("Zero mutants attempted", summary.read_text())
        self.assertEqual(len((self.runner / "home/commands").read_text().splitlines()), 4)


if __name__ == "__main__":
    unittest.main()
