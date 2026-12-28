"""Offline CLI regressions: python3 -I ci/test_contract_review.py"""

from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import Mock, patch


SCRIPT = str(Path(__file__).with_name("contract_review.py"))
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
