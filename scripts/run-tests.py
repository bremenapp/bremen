#!/usr/bin/env python3
# Usage: scripts/run-tests.py [--ignored] [--exact] [--jobs N] [SPEC...]
#
# Main CI splits by measured runtime. One job runs app-core/app_core alone,
# the other uses --except-core-lib to run every remaining target. Both keep
# one process per test. Local --all runs both groups in one pool.
#
# Scoped checks build only the packages and targets requested. Full checks
# reuse the workspace build for the contract and CLI fixtures, so Cargo does
# not rebuild their dependencies with different features. Run each selected
# test in its own process, all targets in one pool of N processes (default:
# the CPU count). Running target binaries one after another, as `cargo test`
# does, left cores idle while the largest binary finished its slowest tests.
#
# SPEC is PACKAGE, PACKAGE/TARGET or either with =PREFIX[,PREFIX...], such as
# app-desktop, app-core/crews or app-core/app_core=codex::,claude::. TARGET is
# Cargo's target name; a library's is the package name with underscores. A
# test runs when a SPEC selects its target and, if the SPEC lists prefixes,
# its name starts with one. No SPEC selects every target. --exact matches the
# listed names exactly and fails when one of them is missing. --ignored runs
# only ignored tests.
#
# Prints each failure's output tail and one summary line. Records each test's
# time in target/test-times.tsv and starts the slowest known tests first, so
# the last tests to finish are short ones.
import json
import os
import signal
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TIMES = os.path.join(ROOT, "target", "test-times.tsv")
TAIL = 80


def parse(argv):
    ignored = exact = False
    jobs = os.cpu_count() or 4
    specs = []
    args = iter(argv)
    for arg in args:
        if arg == "--ignored":
            ignored = True
        elif arg == "--exact":
            exact = True
        elif arg == "--jobs":
            jobs = int(next(args))
        elif arg.startswith("-"):
            sys.exit(f"Unknown option {arg}")
        else:
            target, _, prefixes = arg.partition("=")
            package, _, name = target.partition("/")
            specs.append((package, name, [p for p in prefixes.split(",") if p]))
    return ignored, exact, jobs, specs


def build_targets(packages, specs):
    if not specs or os.environ.get("BREMEN_WORKSPACE_TESTS"):
        return ["--workspace", "--all-targets"]
    args = []
    targets = set()
    for name in sorted({s[0] for s in specs}):
        if name not in packages:
            sys.exit(f"Unknown test package: {name}")
        args.extend(["-p", name])
        requested = {target for package, target, _ in specs if package == name}
        for target in packages[name]["targets"]:
            if "" not in requested and target["name"] not in requested:
                continue
            kind = target["kind"][0]
            if kind == "lib":
                targets.add(("--lib",))
            elif kind in ("bin", "test", "bench", "example"):
                targets.add((f"--{kind}", target["name"]))
    if not targets:
        sys.exit("No matching test targets")
    return args + [arg for target in sorted(targets) for arg in target]


def binaries(specs):
    """(package, target, package dir, executable) of every test target."""
    packages = json.loads(subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout)["packages"]
    targets = build_targets({p["name"]: p for p in packages}, specs)
    by_manifest = {p["manifest_path"]: p["name"] for p in packages}
    build = subprocess.run(
        ["cargo", "test", *targets, "--locked", "--no-run",
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True,
    )
    if build.returncode:
        sys.exit(build.returncode)
    found = []
    for line in build.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message.get("executable") \
                and message["profile"]["test"]:
            manifest = message["manifest_path"]
            found.append((by_manifest[manifest], message["target"]["name"],
                          os.path.dirname(manifest), message["executable"]))
    return found


def select(found, ignored, exact, specs):
    cases, matched = [], set()
    for package, target, directory, executable in found:
        rules = [s for s in specs if s[0] == package and s[1] in ("", target)]
        if specs and not rules:
            continue
        def names(*only):
            listed = subprocess.run(
                [executable, "--list", "--format", "terse", *only],
                cwd=directory, check=True, capture_output=True, text=True,
            ).stdout
            return [line[: -len(": test")] for line in listed.splitlines()
                    if line.endswith(": test")]

        # --list includes ignored tests unless --ignored narrows it to them.
        skipped = set() if ignored else set(names("--ignored"))
        for name in names("--ignored") if ignored else names():
            if name in skipped:
                continue
            prefixes = [p for rule in rules for p in rule[2]]
            hits = [p for p in prefixes if (name == p if exact else name.startswith(p))]
            if prefixes and not hits:
                continue
            matched.update(hits)
            cases.append((f"{package}/{target} {name}", directory, executable, name))
    if exact:
        missing = {p for s in specs for p in s[2]} - matched
        if missing:
            kind = "ignored test" if ignored else "test"
            sys.exit(f"No {kind} has these exact names: {', '.join(sorted(missing))}")
    return cases


def main():
    rest = sys.argv[1:] == ["--except-core-lib"]
    ignored, exact, jobs, specs = parse([] if rest else sys.argv[1:])
    core = ("app-core", "app_core")
    core_only = sys.argv[1:] == ["/".join(core)]
    found = binaries(specs)
    if rest:
        found = [target for target in found if target[:2] != core]
    cases = select(found, ignored, exact, specs)
    if (rest or core_only) and not cases:
        sys.exit("No tests found for the requested CI group")
    times = {}
    try:
        with open(TIMES) as file:
            for line in file:
                seconds, _, key = line.rstrip("\n").partition("\t")
                times[key] = float(seconds)
    except (OSError, ValueError):
        pass
    # Unknown tests first: a new test may be slow.
    cases.sort(key=lambda case: -times.get(case[0], float("inf")))

    running, lock, stopping = {}, threading.Lock(), threading.Event()

    def run(case):
        key, directory, executable, name = case
        if stopping.is_set():
            return key, 0.0, None
        started = time.monotonic()
        process = subprocess.Popen(
            [executable, "--exact", name, "--test-threads=1"] + (["--ignored"] if ignored else []),
            cwd=directory, env={**os.environ, "CARGO_MANIFEST_DIR": directory},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        with lock:
            running[process.pid] = process
        output = process.stdout.read().decode(errors="replace")
        process.wait()
        with lock:
            running.pop(process.pid, None)
        took = time.monotonic() - started
        passed = process.returncode == 0 and " 1 passed;" in output
        return key, took, None if passed else output

    def stop(*_):
        stopping.set()
        with lock:
            for pid in list(running):
                subprocess.run(["pkill", "-TERM", "-P", str(pid)], check=False)
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
        sys.exit(130)

    signal.signal(signal.SIGTERM, stop)
    started = time.monotonic()
    # No `with`: on interrupt it would wait for every running test.
    pool = ThreadPoolExecutor(jobs)
    try:
        results = list(pool.map(run, cases))
    except KeyboardInterrupt:
        stop()
    pool.shutdown()
    failed = [(key, output) for key, _, output in results if output is not None]
    for key, output in failed:
        lines = output.rstrip("\n").split("\n")
        print(f"---- {key}")
        print("\n".join(lines[-TAIL:]))
    for key, took, _ in results:
        times[key] = took
    os.makedirs(os.path.dirname(TIMES), exist_ok=True)
    with open(TIMES + ".new", "w") as file:
        for key, seconds in sorted(times.items()):
            file.write(f"{seconds:.2f}\t{key}\n")
    os.replace(TIMES + ".new", TIMES)
    slowest = sorted(results, key=lambda r: -r[1])[:3]
    print(f"{len(results) - len(failed)} passed, {len(failed)} failed in "
          f"{time.monotonic() - started:.0f}s with {jobs} at once; slowest: "
          + ", ".join(f"{key.split(' ', 1)[1]} {took:.0f}s" for key, took, _ in slowest))
    for key, _ in failed:
        print(f"FAILED {key}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
