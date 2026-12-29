"""Run from the trusted base checkout with the job's read-only GH_TOKEN.

python3 -I ci/contract_review.py [--pair-only] OWNER/REPO PR_NUMBER BASE_SHA HEAD_SHA
The workflow uses --pair-only when the comparison needs no review or the
repository has disabled independent approval. Always check both live SHAs.
"""

from contextlib import closing
import http.client
import json
import os
import re
import sys

SHA = re.compile(r"[0-9a-f]{40}")


def require(condition):
    if not condition:
        raise ValueError


def get(repo, path):
    # Never follow redirects or send credentials to a URL from an API response.
    with closing(http.client.HTTPSConnection("api.github.com", timeout=15)) as connection:
        connection.request("GET", f"/repos/{repo}/{path}", headers={
            "Accept": "application/vnd.github+json",
            "Authorization": "Bearer " + os.environ["GH_TOKEN"],
            "User-Agent": "verificable-contract-review",
            "X-GitHub-Api-Version": "2026-03-10",
        })
        response = connection.getresponse()
        require(response.status == 200)
        return json.load(response), 'rel="next"' in response.getheader("Link", "")


def identifier(value):
    require(type(value) is int and value > 0)
    return value


def author(repo, number, base, head):
    pr, _ = get(repo, f"pulls/{number}")
    require(identifier(pr["number"]) == int(number) and pr["state"] == "open")
    require(pr["base"]["repo"]["full_name"].lower() == repo.lower())
    require(pr["base"]["ref"] == "main" and pr["base"]["sha"] == base)
    require(pr["head"]["sha"] == head)
    return identifier(pr["user"]["id"])


def decisions(repo, number, author_id, base, head):
    # GitHub returns reviews chronologically. A new decision replaces the
    # previous one even when it lacks the marker or refers to an older commit.
    latest = {}
    seen = set()
    page = 1
    marker = f"Verificable-Approve: {base} {head}"
    accepted = (marker, marker + "\n", marker + "\r\n")
    while True:
        reviews, more = get(repo, f"pulls/{number}/reviews?per_page=100&page={page}")
        require(isinstance(reviews, list) and len(reviews) <= 100 and (reviews or not more))
        for review in reviews:
            rid = identifier(review["id"])
            require(rid not in seen)
            seen.add(rid)
            state = review["state"]
            if state in ("COMMENTED", "PENDING"):
                continue
            require(state in ("APPROVED", "CHANGES_REQUESTED", "DISMISSED"))
            user = review["user"]
            if user is None or user["type"] != "User":
                continue
            uid = identifier(user["id"])
            if uid == author_id:
                continue
            if state == "DISMISSED":
                latest.pop(uid, None)
                continue
            login = user["login"]
            require(re.fullmatch(r"[A-Za-z0-9_-]+", login))
            if state == "APPROVED":
                # An exact one-line review excludes quotations and code examples.
                body = review["body"]
                require(body is None or isinstance(body, str))
                require(SHA.fullmatch(review["commit_id"]))
                if review["commit_id"] != head or body not in accepted:
                    latest.pop(uid, None)
                    continue
            latest[uid] = (rid, login, state)
        # Also probe after a full page if the Link header was stripped.
        if not more and len(reviews) < 100:
            return latest
        page += 1


def check(repo, number, base, head, *, pair_only):
    require(re.fullmatch(r"[A-Za-z0-9_-]+/[\w.-]+", repo, re.ASCII))
    require(repo.split("/")[1] not in (".", ".."))
    require(re.fullmatch(r"[1-9][0-9]*", number))
    require(all(SHA.fullmatch(sha) for sha in (base, head)))
    require(re.fullmatch(r"[!-~]+", os.environ["GH_TOKEN"]))
    author_id = author(repo, number, base, head)
    if pair_only:
        print(f"Current pull request revisions {base} {head}")
        return 0
    latest = decisions(repo, number, author_id, base, head)
    for rid, _, state in latest.values():
        if state == "CHANGES_REQUESTED":
            print(f"Changes requested by review {rid}")
            return 5
    for uid, (rid, login, _) in latest.items():
        permission, _ = get(repo, f"collaborators/{login}/permission")
        if permission["permission"] in ("none", "read", "triage"):
            continue
        require(permission["permission"] in ("write", "maintain", "admin"))
        user = permission["user"]
        require(identifier(user["id"]) == uid and user["type"] == "User")
        require(user["login"].lower() == login.lower())
        approval = rid
        break
    else:
        print("Independent approval required")
        return 5
    # A dismissal, a new decision or a push during pagination must fail closed.
    if decisions(repo, number, author_id, base, head) != latest:
        print("Reviews changed during approval check")
        return 5
    require(author(repo, number, base, head) == author_id)
    print(f"Approved by review {approval} for {base} {head}")
    return 0


def main(args):
    try:
        pair_only = args[:1] == ["--pair-only"]
        if pair_only:
            args = args[1:]
        require(len(args) == 4)
        return check(*args, pair_only=pair_only)
    except (OSError, http.client.HTTPException, KeyError, TypeError, ValueError,
            AttributeError, RecursionError):
        # API responses, exceptions, and command-line input can contain secrets.
        print("Invalid arguments, target mismatch or GitHub API failure", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
