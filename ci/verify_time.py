"""Read completed Verify runs, e.g. python3 ci/verify_time.py 52492242524 52498035403."""
from datetime import datetime
import json
import subprocess
import sys


def seconds(start, end):
    def timestamp(value):
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    return int((timestamp(end) - timestamp(start)).total_seconds())


def report(run, jobs):
    if run["name"] != "Verify" or run["status"] != "completed" or run["run_attempt"] != 1:
        raise SystemExit("Select a completed first attempt of Verify for comparable queue times")
    origin = run["created_at"]
    active = [job for job in jobs if job["conclusion"] != "skipped"]
    if not active or any(not j["started_at"] or not j["completed_at"] for j in active):
        raise SystemExit("Incomplete job timestamps")
    start = min(j["started_at"] for j in active)
    finish = max(j["completed_at"] for j in active)
    verdicts = [j["completed_at"] for j in active if j["conclusion"] in ("success", "failure")]
    cost = sum(seconds(j["started_at"], j["completed_at"]) for j in active)
    signal = f"{seconds(origin, min(verdicts))}s" if verdicts else "none"
    print(f'{run["id"]} {run["head_sha"]} {run["event"]} {run["conclusion"]}')
    print(f'  queue={seconds(origin, start)}s execution={seconds(start, finish)}s '
          f'finalize={seconds(finish, run["updated_at"])}s total={seconds(origin, run["updated_at"])}s '
          f'runner_sum={cost}s first_job={signal}')
    for job in sorted(active, key=lambda j: j["started_at"]):
        print(f'  {job["name"]} ({job["id"]}) {job["conclusion"]} '
              f'start=+{seconds(origin, job["started_at"])}s '
              f'wait={seconds(job["created_at"], job["started_at"])}s '
              f'duration={seconds(job["started_at"], job["completed_at"])}s')
        for step in job["steps"]:
            if step["conclusion"] != "skipped" and step["started_at"] and step["completed_at"]:
                duration = seconds(step["started_at"], step["completed_at"])
                offset = seconds(origin, step["completed_at"])
                print(f'    {duration:4}s  +{offset:4}s  {step["conclusion"]:9} {step["name"]}')


def fetch(endpoint):
    return json.loads(subprocess.check_output(["gh", "api", "--method", "GET", endpoint]))


if __name__ == "__main__":
    if len(sys.argv) < 2 or not all(s.isdecimal() for s in sys.argv[1:]):
        sys.exit(__doc__)
    for run_id in sys.argv[1:]:
        path = f"repos/{{owner}}/{{repo}}/actions/runs/{run_id}"
        workflow = fetch(path)
        response = fetch(f"{path}/attempts/{workflow['run_attempt']}/jobs?per_page=100")
        if len(response["jobs"]) != response["total_count"]:
            sys.exit("Incomplete Verify job list")
        report(workflow, response["jobs"])
