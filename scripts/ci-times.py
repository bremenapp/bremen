#!/usr/bin/env python3
"""Print runner wait and execution times from GitHub's recorded job timestamps.

Run python3 scripts/ci-times.py RUN_ID [ATTEMPT] from the checkout with gh
signed in. Pass the numeric ID in the Actions run URL. The first attempt is
the default. Fetch one attempt at a time because a rerun can mix timestamps
from different attempts. Overlapping jobs must not be added together.
The recovery workflow uses --retry-unassigned on the first failed attempt.
It retries only if every unsuccessful job was refused a hosted macOS runner.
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
    if job["conclusion"] == "skipped":
        return "-", "-"
    if job.get("runner_id") == 0 and not job.get("steps"):
        return duration(job["created_at"], job["completed_at"]), "-"
    waited = duration(job["created_at"], job["started_at"])
    # GitHub can carry a previous result into a partial rerun. Its old
    # start predates the new job record, so neither interval belongs here.
    if waited == "-":
        return "-", "-"
    return waited, duration(job["started_at"], job["completed_at"])


def unsuccessful(jobs):
    return [job for job in jobs if job["conclusion"] not in ("success", "skipped")]


def retryable(jobs, annotations):
    failed = unsuccessful(jobs)
    # The run fails even when GitHub marks its unassigned job cancelled.
    # A cancellation alone never qualifies without the runner annotation.
    return bool(failed) and all(
        job["conclusion"] in ("failure", "cancelled") and job.get("runner_id") == 0
        and job.get("steps") == [] and "macos-26" in job["labels"]
        and any(note["message"] == "The job was not acquired by Runner of type hosted even after multiple attempts"
                for note in annotations(job["id"]))
        for job in failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_id", type=int)
    parser.add_argument("attempt", nargs="?", type=int, default=1)
    parser.add_argument("--retry-unassigned", action="store_true")
    args = parser.parse_args()
    if args.run_id <= 0:
        parser.error("run_id must be greater than 0")
    if args.attempt <= 0:
        parser.error("attempt must be greater than 0")
    url = f"repos/{{owner}}/{{repo}}/actions/runs/{args.run_id}/attempts/{args.attempt}/jobs?per_page=100"
    data = json.loads(subprocess.check_output(["gh", "api", url]))
    if data["total_count"] != len(data["jobs"]):
        raise SystemExit("The run has more jobs than this page contains.")
    if args.retry_unassigned and args.attempt == 1:
        def annotations(job_id):
            return json.loads(subprocess.check_output([
                "gh", "api", f"repos/{{owner}}/{{repo}}/check-runs/{job_id}/annotations"]))

        if retryable(data["jobs"], annotations):
            run = f"repos/{{owner}}/{{repo}}/actions/runs/{args.run_id}"
            current = json.loads(subprocess.check_output(["gh", "api", run]))
            # An old PR rerun could cancel checks for a newer push.
            from urllib.parse import quote
            branch = quote(current["head_branch"], safe="")
            latest = json.loads(subprocess.check_output(["gh", "api", f"repos/{{owner}}/{{repo}}/branches/{branch}"]))
            if (current["run_attempt"] == 1 and current["conclusion"] == "failure"
                    and latest["commit"]["sha"] == current["head_sha"]):
                failed = unsuccessful(data["jobs"])
                endpoint = (f"repos/{{owner}}/{{repo}}/actions/jobs/{failed[0]['id']}/rerun"
                            if len(failed) == 1 else run + "/rerun-failed-jobs")
                subprocess.run(["gh", "api", "-X", "POST", endpoint], check=True)
    print("Job\tWait\tRun\tResult")
    for job in data["jobs"]:
        waited, ran = timings(job)
        print(job["name"], waited, ran, job["conclusion"] or job["status"], sep="\t")


if __name__ == "__main__":
    main()
