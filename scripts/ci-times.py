#!/usr/bin/env python3
"""Print runner wait and execution times from GitHub's recorded job timestamps.

Run python3 scripts/ci-times.py RUN_ID [ATTEMPT] from the checkout with gh
signed in. Pass the numeric ID in the Actions run URL. The first attempt is
the default. Fetch one attempt at a time because a rerun can mix timestamps
from different attempts. Overlapping jobs must not be added together.
"""
import argparse
from datetime import datetime
import json
import subprocess


def duration(start, end):
    if not start or not end:
        return "-"
    seconds = (datetime.fromisoformat(end.replace("Z", "+00:00")) -
               datetime.fromisoformat(start.replace("Z", "+00:00"))).total_seconds()
    return f"{seconds:.0f}s" if seconds >= 0 else "-"


def timings(job):
    # Queued jobs may have a placeholder started_at equal to created_at.
    if job["status"] not in ("in_progress", "completed"):
        return "-", "-"
    waited = duration(job["created_at"], job["started_at"])
    # GitHub can carry a previous result into a partial rerun. Its old
    # start predates the new job record, so neither interval belongs here.
    if waited == "-" or job["conclusion"] == "skipped":
        return "-", "-"
    return waited, duration(job["started_at"], job["completed_at"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_id", type=int)
    parser.add_argument("attempt", nargs="?", type=int, default=1)
    args = parser.parse_args()
    url = f"repos/{{owner}}/{{repo}}/actions/runs/{args.run_id}/attempts/{args.attempt}/jobs?per_page=100"
    data = json.loads(subprocess.check_output(["gh", "api", url]))
    if data["total_count"] != len(data["jobs"]):
        raise SystemExit("The run has more jobs than this page contains.")
    print("Job\tWait\tRun\tResult")
    for job in data["jobs"]:
        waited, ran = timings(job)
        print(job["name"], waited, ran, job["conclusion"] or job["status"], sep="\t")


if __name__ == "__main__":
    main()
