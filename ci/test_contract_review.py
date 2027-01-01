"""Offline CLI regressions: python3 -I ci/test_contract_review.py"""

from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
from textwrap import dedent
import unittest
from unittest.mock import Mock, patch


SCRIPT = str(Path(__file__).with_name("contract_review.py"))
WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/contracts.yml"
BASE, HEAD = "a" * 40, "b" * 40
ARGS = ["owner/repo", "7", BASE, HEAD]
TOKEN = "private-test-value"
MARKER = f"Verificable-Approve: {BASE} {HEAD}"
PR = {
    "number": 7, "state": "open", "user": {"id": 1}, "body": MARKER,
    "base": {"repo": {"full_name": "Owner/Repo"}, "ref": "main", "sha": BASE},
    "head": {"sha": HEAD},
}
USER = {"login": "reviewer", "id": 2, "type": "User"}
VOTE = {"id": 42, "user": USER, "state": "APPROVED", "commit_id": HEAD, "body": MARKER}
PERMISSION = {"user": USER, "permission": "write"}


def response(data, status=200, link=""):
    result = Mock(status=status)
    result.read.return_value = data if isinstance(data, bytes) else json.dumps(data).encode()
    result.getheader.return_value = link
    return result


class ReviewCLI(unittest.TestCase):
    def cli(self, code, *replies, args=ARGS, token=TOKEN):
        log = io.StringIO()
        with (
            patch("http.client.HTTPSConnection") as https,
            patch.dict(os.environ, {"GH_TOKEN": token} if token else {}, clear=True),
            patch.object(sys, "argv", [SCRIPT, *args]),
            redirect_stdout(log), redirect_stderr(log), self.assertRaises(SystemExit) as exit_,
        ):
            api = https.return_value
            api.getresponse.side_effect = [
                response(r) if isinstance(r, (dict, list)) else r for r in replies
            ]
            runpy.run_path(SCRIPT, run_name="__main__")
        self.assertEqual(exit_.exception.code, code)
        self.assertEqual(api.request.call_count, len(replies))
        for call in https.call_args_list:
            self.assertEqual(call.args, ("api.github.com",))
        for call in api.request.call_args_list:
            self.assertEqual(call.args[0], "GET")
            self.assertEqual(call.kwargs["headers"]["Authorization"], "Bearer " + TOKEN)
        for private in (TOKEN, MARKER, USER["login"], "sensitive", "Traceback"):
            self.assertNotIn(private, log.getvalue())
        if code == 0:
            for value in (BASE, HEAD) if args[0] == "--pair-only" else (BASE, HEAD, "42"):
                self.assertIn(value, log.getvalue())
        return [call.args[1] for call in api.request.call_args_list]

    def decision(self, setting=None, *, code=0, **overrides):
        # Run the two decision scripts with the runner's Bash options. Capture
        # the command so the real CLI can use the offline GitHub replies above.
        job = WORKFLOW.read_text().split("\n  decision:\n", 1)[1]
        guard, review = re.findall(r"^        run: \|\n((?:          .*\n)+)", job, re.M)
        env = dict(PATH=os.defpath, GITHUB_REPOSITORY=ARGS[0], PR_NUMBER=ARGS[1],
                   BASE_SHA=BASE, HEAD_SHA=HEAD, INSPECTION="success", REPLAY="success",
                   REVIEW="true", PROOFS="false")
        if setting is not None:
            env["REQUIRE_APPROVAL"] = setting
        env.update(overrides)

        def run(script):
            return subprocess.run(["bash", "-eo", "pipefail", "-c", script], env=env,
                                  text=True, capture_output=True, timeout=10)

        result = run(dedent(guard))
        if result.returncode:
            return result
        return run(f'python3() {{ printf "%s\\n" "$@" >&2; return {code}; }}\n' + dedent(review))

    def test_summary_distinguishes_revision_checks_from_approval(self):
        for review, policy, code, expected in (
            ("false", "true", 0, "No review flagged"),
            ("true", "false", 0, "Independent approval was not checked"),
            ("true", "true", 0, "Independent approval confirmed"),
            ("true", "true", 5, "Approval requirement was not met"),
            ("true", "false", 2, "Could not validate"),
            ("true", "true", 2, "Could not validate"),
        ):
            with self.subTest(review=review, policy=policy, code=code), tempfile.TemporaryDirectory() as d:
                summary = Path(d) / "review.md"
                run = self.decision(policy, code=code, REVIEW=review, GITHUB_STEP_SUMMARY=str(summary))
                self.assertEqual(run.returncode, code, run.stderr)
                text = summary.read_text()
                self.assertIn(BASE, text)
                self.assertIn(HEAD, text)
                self.assertIn(expected, text)
                self.assertEqual("approval confirmed" in text, policy == review == "true" and code == 0)

    def test_only_the_actions_variable_controls_the_approval_setting(self):
        job = WORKFLOW.read_text().split("\n  decision:\n", 1)[1]
        self.assertEqual(re.findall(r"^ +REQUIRE_APPROVAL: (.*)$", job, re.M),
                         ["${{ vars.VERIFICABLE_REQUIRE_INDEPENDENT_APPROVAL }}"])
        proposed = {**PR, "body": "VERIFICABLE_REQUIRE_INDEPENDENT_APPROVAL=false"}
        for setting in (None, "", "true", "False", "FALSE", "0", "no", " false", "false ", "false\n"):
            with self.subTest(setting=setting):
                run = self.decision(setting)
                self.assertEqual(run.returncode, 0, run.stderr)
                self.assertEqual(run.stderr.splitlines(), ["-I", "ci/contract_review.py", *ARGS])
                self.cli(5, proposed, [], args=run.stderr.splitlines()[2:])
        args = self.decision("true").stderr.splitlines()[2:]
        self.cli(0, PR, [VOTE], PERMISSION, [VOTE], PR, args=args)

    def test_optional_approval_keeps_the_warning_and_live_revision_check(self):
        run = self.decision("false")
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("::warning::", run.stdout)
        self.assertEqual(run.stderr.splitlines(), ["-I", "ci/contract_review.py", "--pair-only", *ARGS])
        args = run.stderr.splitlines()[2:]
        self.assertEqual(self.cli(0, PR, args=args), ["/repos/owner/repo/pulls/7"])
        self.cli(2, {**PR, "base": {**PR["base"], "sha": HEAD}}, args=args)
        self.cli(2, {**PR, "head": {"sha": BASE}}, args=args)
        self.cli(2, {**PR, "state": "closed"}, args=args)
        for setting in ("true", "false"):
            run = self.decision(setting, REVIEW="false", PROOFS="true")
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertNotIn("::warning::", run.stdout)
            self.assertEqual(run.stderr.splitlines()[2:], args)

    def test_an_approval_setting_cannot_rescue_a_failed_or_incomplete_job(self):
        for setting in ("true", "false"):
            for field, value in (("INSPECTION", "failure"), ("REPLAY", "failure"),
                                 ("REPLAY", "skipped"), ("REVIEW", ""), ("PROOFS", "unknown")):
                with self.subTest(setting=setting, field=field, value=value):
                    run = self.decision(setting, **{field: value})
                    self.assertNotEqual(run.returncode, 0)
                    self.assertEqual(run.stderr, "")

    def test_body_only_changes_still_require_current_revisions(self):
        args = ["--pair-only", *ARGS]
        paths = self.cli(0, PR, args=args)
        self.assertEqual(paths, ["/repos/owner/repo/pulls/7"])
        self.cli(2, {**PR, "base": {**PR["base"], "sha": HEAD}}, args=args)
        self.cli(2, {**PR, "head": {"sha": BASE}}, args=args)
        self.cli(2, {**PR, "state": "closed"}, args=args)
        self.cli(2, args=["--other", *ARGS])
        self.cli(5, PR, [])  # The default path requires approval.

    def test_paginated_latest_decision_and_current_permission(self):
        first = response([{**VOTE, "id": 8, "state": "CHANGES_REQUESTED"}],
                         link='<https://example.invalid/>; rel="next"')
        for role, ending in (("write", ""), ("maintain", "\r\n"), ("admin", "\n")):
            second = [{**VOTE, "body": MARKER + ending}, {**VOTE, "id": 9, "state": "COMMENTED"}]
            paths = self.cli(0, PR, first, second, {**PERMISSION, "permission": role},
                             first, second, PR)
            pr = "/repos/owner/repo/pulls/7"
            pages = [f"{pr}/reviews?per_page=100&page={p}" for p in (1, 2)]
            permission = "/repos/owner/repo/collaborators/reviewer/permission"
            self.assertEqual(paths, [pr, *pages, permission, *pages, pr])

    def test_a_later_page_can_cancel_approval(self):
        page = [VOTE] + [{**VOTE, "id": i, "state": "COMMENTED"} for i in range(101, 200)]
        self.cli(5, PR, page, [{**VOTE, "id": 200, "state": "DISMISSED"}])
        self.cli(2, PR, page, response(b"sensitive", 503))

    def test_only_a_current_independent_approval_counts(self):
        self.cli(5, PR, [])
        for change in (
            {"user": {**USER, "id": 1}}, {"user": {**USER, "type": "Bot"}},
            {"user": None}, {"state": "COMMENTED"}, {"state": "PENDING"},
            {"commit_id": BASE}, {"body": None}, {"body": "sensitive"},
            {"body": f"> {MARKER}"}, {"body": f"example:\n```\n{MARKER}\n```"},
            {"body": MARKER + " extra"}, {"body": MARKER.replace(BASE, HEAD)},
            {"body": MARKER.replace(HEAD, BASE)},
        ):
            self.cli(5, PR, [{**VOTE, **change}])
        for level in ("read", "triage", "none"):
            self.cli(5, PR, [VOTE], {**PERMISSION, "permission": level, "role_name": "admin"})

    def test_another_reviewers_vote_is_independent(self):
        reader = {**USER, "id": 3, "login": "reader"}
        votes = [{**VOTE, "user": reader, "id": 8}, VOTE]
        self.cli(0, PR, votes, {"permission": "read", "user": reader}, PERMISSION, votes, PR)
        self.cli(5, PR, votes, {"permission": "none", "user": None},
                 {**PERMISSION, "permission": "read"})

    def test_later_decisions_do_not_resurrect_an_old_approval(self):
        for change in (
            {"state": "DISMISSED"}, {"state": "CHANGES_REQUESTED"},
            {"body": "sensitive"}, {"commit_id": BASE},
        ):
            self.cli(5, PR, [VOTE, {**VOTE, "id": 43, **change}])
        objection = {**VOTE, "id": 43, "state": "CHANGES_REQUESTED",
                     "user": {**USER, "id": 3, "login": "other"}}
        self.cli(5, PR, [objection, VOTE])
        self.cli(5, PR, [VOTE, objection])
        self.cli(5, PR, [VOTE], PERMISSION, [VOTE, objection])
        self.cli(5, PR, [VOTE], PERMISSION, [{**VOTE, "state": "DISMISSED"}])

    def test_target_and_identity_must_still_match(self):
        for change in (
            {"state": "closed"}, {"number": 8}, {"head": {"sha": BASE}},
            {"base": {**PR["base"], "ref": "other"}}, {"base": {**PR["base"], "sha": HEAD}},
            {"base": {**PR["base"], "repo": {"full_name": "other/repo"}}},
        ):
            self.cli(2, {**PR, **change})
            self.cli(2, PR, [VOTE], PERMISSION, [VOTE], {**PR, **change})
        self.cli(2, PR, [VOTE], {**PERMISSION, "user": {**USER, "id": 3}})

    def test_invalid_inputs_and_api_failures_do_not_print_secrets(self):
        for args in ([], ["sensitive/../other", *ARGS[1:]], [ARGS[0], "0", BASE, HEAD],
                     [*ARGS[:2], BASE[:7], HEAD], [*ARGS[:3], "sensitive"]):
            self.cli(2, args=args)
        self.cli(2, token=None)
        self.cli(2, token="sensitive\n")
        for status in (301, 401, 403, 404, 429, 500):
            self.cli(2, response(b"sensitive", status))
        self.cli(2, TimeoutError("sensitive"))
        self.cli(2, PR, response(b"sensitive"))
        self.cli(2, PR, {"message": "sensitive"})
        self.cli(2, PR, [VOTE, VOTE])
        for change in ({"id": True}, {"user": {**USER, "login": "../sensitive"}},
                       {"body": {}}, {"commit_id": 1}, {"state": "unknown"}):
            self.cli(2, PR, [{**VOTE, **change}])
        self.cli(2, PR, [VOTE], response(b"sensitive", 403))
        self.cli(2, PR, [VOTE], {"permission": "unknown"})


if __name__ == "__main__":
    unittest.main()
