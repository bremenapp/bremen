#!/usr/bin/env python3
"""Print runner wait and execution times from GitHub's recorded job timestamps.

Run python3 scripts/ci-times.py RUN_ID [ATTEMPT] from the checkout with gh
signed in. Pass the numeric ID in the Actions run URL. The first attempt is
the default. Fetch one attempt at a time because a rerun can mix timestamps
from different attempts. Overlapping jobs must not be added together.
Use --report for the main run summary and non-blocking time warnings.
The recovery workflow uses --retry-unassigned on the first failed attempt.
It retries only if every unsuccessful job was refused a hosted macOS runner.
"""
import argparse
from datetime import datetime
import json
import os
import re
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


def rust_details(log):
    # Only include fixed labels and numeric measurements from the job log.
    cache = "-"
    if "Cache hit for:" in log:
        cache = "hit"
    elif "No cache found." in log:
        cache = "miss"
    stage = re.search(r"ok +([0-9]+s) +rust-tests", log)
    build = re.search(r"Test build: ([0-9]+(?:[.][0-9]+)?s)", log)
    discovery = re.search(r"Test discovery: ([0-9]+(?:[.][0-9]+)?s)", log)
    tests = re.search(r"[0-9]+ passed, [0-9]+ failed in ([0-9]+s) with", log)
    bundle = re.search(r"Debug bundle: ([0-9]+s)", log)
    return cache, *(m[1] if m else "-" for m in (stage, build, discovery, tests, bundle))


def report(run, jobs):
    elapsed = duration(run["created_at"], run["updated_at"])
    rows = ["| macOS job | Wait | Run | Rust cache | Rust stage | Test build | Discovery | Test execution | Debug bundle |",
            "|---|---:|---:|---|---:|---:|---:|---:|---:|"]
    total = 0
    for job in jobs:
        if "macos-26" not in job["labels"]:
            continue
        wait, ran = timings(job)
        details = rust_details("")
        if ran != "-":
            total += int(ran[:-1])
            try:
                log = subprocess.check_output([
                    "gh", "api", "--allow-escape-sequences",
                    f"repos/{{owner}}/{{repo}}/actions/jobs/{job['id']}/logs"])
                details = rust_details(log.decode(errors="replace"))
            except subprocess.CalledProcessError:
                print("::warning::Could not read macOS job logs.")
        rows.append("| " + " | ".join([job["name"], wait, ran, *details]) + " |")
    attempt = run["run_attempt"]
    summary = [f"## [Core checks]({run['html_url']}) · {run['conclusion']}",
               f"Elapsed since creation: {elapsed}. macOS runner time in attempt {attempt}: {total}s.",
               "", *rows, "", "The Rust stage includes the test build, test discovery, contract setup and execution. The debug bundle overlaps test execution. Both are included in the app Rust stage."]
    for label, value, limit in [("Elapsed", elapsed, 480), ("macOS runner", f"{total}s", 630)]:
        if value != "-" and int(value[:-1]) > limit:
            warning = f"{label} time exceeded {limit}s ({value})."
            print("::warning::" + warning)
            summary.append("- " + warning)
    print("\n".join(summary))
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as file:
            print("\n".join(summary), file=file)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_id", type=int)
    parser.add_argument("attempt", nargs="?", type=int, default=1)
    parser.add_argument("--retry-unassigned", action="store_true")
    parser.add_argument("--report", action="store_true")
    args = parser.parse_args()
    if args.run_id <= 0:
        parser.error("run_id must be greater than 0")
    if args.attempt <= 0:
        parser.error("attempt must be greater than 0")
    url = f"repos/{{owner}}/{{repo}}/actions/runs/{args.run_id}/attempts/{args.attempt}/jobs?per_page=100"
    data = json.loads(subprocess.check_output(["gh", "api", url]))
    if data["total_count"] != len(data["jobs"]):
        raise SystemExit("The run has more jobs than this page contains.")
    if args.report:
        endpoint = f"repos/{{owner}}/{{repo}}/actions/runs/{args.run_id}/attempts/{args.attempt}"
        report(json.loads(subprocess.check_output(["gh", "api", endpoint])), data["jobs"])
        return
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
