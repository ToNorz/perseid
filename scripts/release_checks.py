"""Gate release-branch publication on checks for the same main commit."""

import json
import os
import subprocess
import sys
import time


def api(path):
    repo = os.environ["GH_REPO"]
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/actions/{path}"]))


def coverage_ready(jobs):
    if not any(j["name"] == "Rust coverage (ubuntu-26.04)" and
               j["conclusion"] == "success" for j in jobs):
        return False
    for job in jobs:
        if job["conclusion"] == "success":
            continue
        if job["name"] != "Rust coverage (macos-15)":
            return False
        if job["status"] == "queued":
            continue
        if job["conclusion"] == "cancelled" and job["runner_id"] == 0:
            continue
        return False
    return True


def ready(runs, jobs):
    required = {"CI", "CodeQL", "Coverage"}
    for run in runs:
        name = run["name"]
        if name == "SonarQube" and run["conclusion"] == "skipped":
            continue
        if name == "Coverage" and run["conclusion"] != "success":
            # A hosted macOS 15 queue must not hold the other platforms.
            if coverage_ready(jobs(run["id"])):
                required.discard(name)
                continue
        if run["status"] != "completed":
            return False
        if run["conclusion"] != "success":
            raise RuntimeError(f"{name} did not pass: {run['html_url']}")
        required.discard(name)
    return not required


if __name__ == "__main__":
    sha = sys.argv[1]
    while not ready(
        api(f"runs?branch=main&event=push&head_sha={sha}&per_page=100")["workflow_runs"],
        lambda run: api(f"runs/{run}/jobs")["jobs"],
    ):
        print(f"Waiting for main checks on {sha}", flush=True)
        time.sleep(30)
