#!/usr/bin/env python3
# Usage: scripts/run-tests.py [--with-contract | --contract-only] [--ignored] [--exact] [--jobs N] [SPEC...] [--desktop PATH...]
#
# Local --all runs every ordinary test in one pool. Full CI splits app-core
# from the other packages, including the offline multi-launch journey. The app
# job builds its debug bundle alongside the tests. Real CLI fixtures run separately.
#
# Scoped checks build only the packages and targets requested. Full checks
# reuse the workspace build for the contract and CLI fixtures, so Cargo does
# not rebuild their dependencies with different features. Run each selected
# test in its own process, all targets in one pool of N processes (default:
# the CPU count, at least 12 for the dedicated CI core job and 8 for mixed CI runs). Running
# target binaries one after another, as `cargo test` does, left cores idle
# while the largest binary finished its slowest tests.
#
# SPEC is PACKAGE, PACKAGE/TARGET or either with =PREFIX[,PREFIX...], such as
# app-desktop, app-core/crews or app-core/app_core=codex::,claude::. TARGET is
# Cargo's target name; a library's is the package name with underscores. A
# test runs when a SPEC selects its target and, if the SPEC lists prefixes,
# its name starts with one. No SPEC selects every target. --exact matches the
# listed names exactly and fails when one of them is missing. --ignored runs
# only ignored tests. Failures print a standalone command for each ordinary
# test or Native contract. Never suggest a subscription run.
#
# For live --ignored tests with APP_CODEX_BIN or APP_CLAUDE_BIN set, the
# runner also owns a private temporary directory. It removes the test files
# after a child exits, including a killed child. Run through this script for
# that protection. If the runner dies too, the next live run removes abandoned
# local files after the child exits. Direct cargo tests rely on unwinding.
#
# Reports build, discovery and execution times separately and prints each failure’s tail. Records each test's
# time in target/test-times.tsv and starts the slowest known tests first, so
# the last tests to finish are short ones.
import fcntl
import json
import math
import os
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TIMES = os.path.join(ROOT, "target", "test-times.tsv")
TAIL = 80


def parse(argv):
    ignored = exact = False
    jobs = None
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
    if jobs is None:
        jobs = os.cpu_count() or 4
        # Mock CLI processes spend much of each test waiting for I/O.
        # The dedicated core job has no desktop tests competing for resources.
        if (os.environ.get("GITHUB_ACTIONS") == "true" and not ignored
                and (not specs or any(package == "app-core" for package, _, _ in specs))):
            workspace = os.environ.get("BREMEN_WORKSPACE_TESTS")
            # The app pool shares its runner with the debug bundle build.
            jobs = 4 if workspace == "app" else max(12 if workspace == "core" else 8, jobs)
    return ignored, exact, jobs, specs


def build_targets(packages, specs):
    workspace = os.environ.get("BREMEN_WORKSPACE_TESTS")
    if not specs or workspace:
        if workspace == "core":
            return ["-p", "app-core", "--all-targets"]
        args = ["--workspace", "--all-targets"]
        if workspace in ("native", "app"):
            args.extend(["--exclude", "rust-style"])
        if workspace == "app":
            args.extend(["--exclude", "app-core"])
        return args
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
    if os.environ.get("GITHUB_ACTIONS") == "true":
        targets.extend(["--config", ".github/.cargo/config.toml"])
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
            cases.append((f"{package}/{target} {name}", directory, executable, name, ignored))
    if exact:
        missing = {p for s in specs for p in s[2]} - matched
        if missing:
            kind = "ignored test" if ignored else "test"
            sys.exit(f"No {kind} has these exact names: {', '.join(sorted(missing))}")
    return cases


# --desktop takes paths relative to app-desktop/src. Only narrow leaf
# changes with known coverage. The native contract is selected independently.
DESKTOP_GROUPS = {
    "host/notifications.rs": ("notifications::",),
    "host/diagnostics_report.rs": ("copy_diagnostics_",),
    "folder_probe.rs": ("project_preferences_", "reopening_finds_a_deleted_project",
                        "home_lists_saved_project_folders", "a_folder_check_",
                        "relocating_a_project_", "removing_a_project_"),
    "notification_tests.rs": ("notifications::",),
    "recommendation_tests.rs": ("recommendations::",),
    "quota_tests.rs": ("quotas::",),
    "cli_checks_tests.rs": ("cli_checks::",),
    "account_tests.rs": ("accounts::", "quotas::"),  # quotas imports accounts::remove
    "bremen01_tests.rs": ("bremen01::",),
}


def desktop_cases(cases, paths):
    if not paths or any(path not in DESKTOP_GROUPS for path in paths):
        return cases
    groups = {"app-desktop/app_desktop host::tests::" + prefix
              for path in paths for prefix in DESKTOP_GROUPS[path]}
    if "folder_probe.rs" in paths:
        groups.add("app-desktop/app_desktop folder_probe::tests::")
    # A renamed or deleted test must not silently leave an empty filter.
    if any(not any(case[0].startswith(group) for case in cases) for group in groups):
        return cases
    return [case for case in cases if not case[0].startswith("app-desktop/app_desktop ")
            or case[0].startswith(tuple(groups))]


# Only this offline ignored case may join the ordinary pool. Keep the exact
# name check so a moved test or missing binary fails the check.
CONTRACT = ("app-desktop", "app_desktop", ["host::tests::bremen01::native_contract_matches_the_page"])


JOURNEY = "app-desktop/app_desktop host::tests::offline_team_journey_survives_restart_and_a_large_history"


def scoped_cases(cases):
    # The first-run UI and individual recovery paths run in scoped checks.
    # Replaying the whole team and reopening a paged history belongs to --all.
    return [case for case in cases if case[0] != JOURNEY]


def missing_core_groups(cases, specs):
    # Check every requested module, even when other groups matched.
    prefixes = {prefix for package, target, filters in specs
                if (package, target) == ("app-core", "app_core") for prefix in filters}
    names = [case[3] for case in cases if case[0].startswith("app-core/app_core ")]
    return sorted(prefix for prefix in prefixes if not any(name.startswith(prefix) for name in names))


def reproduce(key):
    target, name = key.split(" ", 1)
    package, binary, names = CONTRACT
    if target == f"{package}/{binary}" and name in names:
        return "./scripts/check-contract.sh"
    return shlex.join(["./scripts/run-tests.py", "--exact", f"{target}={name}"])


def read_times(path):
    times = {}
    try:
        with open(path, encoding="utf-8", errors="replace") as file:
            for line in file:
                value, _, key = line.rstrip("\n").partition("\t")
                try:
                    seconds = float(value)
                except ValueError:
                    continue
                if key and math.isfinite(seconds) and seconds >= 0:
                    times[key] = seconds
    except OSError:
        pass
    return times


def save_times(path, results):
    # The core and offline CLI pools can finish in either order. Merge each
    # pool's measurements with the latest file while holding the writer lock.
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path + ".lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        times = read_times(path)
        for key, seconds, _ in results:
            times[key] = seconds
        with open(path + ".new", "w") as file:
            for key, seconds in sorted(times.items()):
                file.write(f"{seconds:.2f}\t{key}\n")
        os.replace(path + ".new", path)


def order_cases(cases, times):
    # Start the long journey even on a cold runner. New tests may also be slow.
    cases.sort(key=lambda case: (case[0] != JOURNEY, -times.get(case[0], float("inf"))))


LIVE_PREFIX = "bremen-run-"
OWNER = ".bremen-live-owner"


def remove_abandoned_runs():
    for root in Path(tempfile.gettempdir()).glob(LIVE_PREFIX + "*"):
        try:
            info = root.lstat()
            if info.st_uid != os.getuid() or info.st_mode != (stat.S_IFDIR | 0o700):
                continue
            if not stat.S_ISREG((root / OWNER).lstat().st_mode):
                continue
            fd = os.open(root / OWNER, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                shutil.rmtree(root)
            finally:
                os.close(fd)
        except (FileNotFoundError, BlockingIOError):
            continue


@contextmanager
def test_environment(directory, ignored):
    env = {**os.environ, "CARGO_MANIFEST_DIR": directory}
    if not ignored or not (env.get("APP_CODEX_BIN") or env.get("APP_CLAUDE_BIN")):
        yield env, ()
        return

    remove_abandoned_runs()
    with tempfile.TemporaryDirectory(prefix=LIVE_PREFIX) as root:
        # Publish only a locked marker. The test inherits the same lock, so
        # losing the parent alone cannot make a running test look abandoned.
        with open(Path(root) / ".starting", "xb") as owner:
            fcntl.flock(owner, fcntl.LOCK_EX)
            os.rename(owner.name, Path(root) / OWNER)
            try:
                yield {**env, "BREMEN_LIVE_ROOT": root}, (owner.fileno(),)
            finally:
                Path(root, OWNER).unlink(missing_ok=True)


def fixture_tools():
    # The macOS /usr/bin launchers look up the developer tools on every
    # invocation. Resolve them once for fake CLIs and test repo setup.
    tools = {}
    if sys.platform == "darwin" and os.access("/usr/bin/xcrun", os.X_OK):
        for name in ("git", "python3"):
            result = subprocess.run(["/usr/bin/xcrun", "--find", name], capture_output=True, text=True)
            path = result.stdout.strip()
            if result.returncode or not os.path.isabs(path):
                continue
            # A shebang cannot quote an interpreter path containing spaces.
            if name == "python3" and (len(path.split()) != 1 or len(os.fsencode(f"#!{path} -S\n")) > 127):
                continue
            tools["BREMEN_FIXTURE_" + name.upper()] = path
    return tools


def main():
    args = sys.argv[1:]
    contract = args[:1] in (["--with-contract"], ["--contract-only"])
    only = args[:1] == ["--contract-only"]
    if contract:
        args = args[1:]
    paths = []
    if "--desktop" in args:
        index = args.index("--desktop")
        paths = args[index + 1:]
        args = args[:index] + ["app-desktop"]
    ignored, exact, jobs, specs = parse(args)
    if contract and (ignored or exact or not os.environ.get("APP_NATIVE_CONTRACT_CHECK")):
        sys.exit("Use scripts/check-contract.sh for the offline contract")
    targets = specs + [CONTRACT] if contract and (only or specs) else specs
    building = time.monotonic()
    found = binaries(targets)
    discovering = time.monotonic()
    print(f"Test build: {discovering - building:.1f}s", flush=True)
    cases = [] if only else desktop_cases(select(found, ignored, exact, specs), paths)
    if os.environ.get("BREMEN_CHECK_SCOPE") and not (ignored or exact):
        cases = scoped_cases(cases)
        missing = missing_core_groups(cases, specs)
        if missing:
            print("No runnable core tests for " + ", ".join(missing))
            return os.EX_CONFIG  # check.sh reruns the full suite.
    if not specs and not only and not ignored:
        required = {"core": ("app-core",), "app": ("app-desktop", "app-shell")}
        for package in required.get(os.environ.get("BREMEN_WORKSPACE_TESTS"), ("app-core", "app-desktop")):
            if not any(case[0].startswith(package + "/") for case in cases):
                sys.exit(f"No tests found for {package}")
    if not cases and specs == [("app-core", "", [])]:
        sys.exit("No tests found for the requested CI group")
    if contract:
        cases.extend(select(found, True, True, [CONTRACT]))
    print(f"Test discovery: {time.monotonic() - discovering:.1f}s", flush=True)
    times = read_times(TIMES)
    order_cases(cases, times)
    known = sum(case[0] in times for case in cases)

    tools = {} if ignored else fixture_tools()
    running, lock, stopping = {}, threading.Lock(), threading.Event()

    def run(case):
        key, directory, executable, name, run_ignored = case
        if stopping.is_set():
            return key, 0.0, None
        started = time.monotonic()
        with test_environment(directory, run_ignored) as (env, descriptors):
            env.update(tools)
            process = subprocess.Popen(
                [executable, "--exact", name, "--test-threads=1"] + (["--ignored"] if run_ignored else []),
                cwd=directory, env=env, pass_fds=descriptors,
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
    # The bundle rewrites web assets watched by Cargo. All test executables
    # are now built, and the contract has its own bundle in web-contract.
    app = None
    if contract and os.environ.get("BREMEN_WORKSPACE_TESTS") == "app":
        app = subprocess.Popen(["./scripts/build-macos.sh", "--debug"], cwd=ROOT)
        running[app.pid] = app
    started = time.monotonic()
    # No `with`: on interrupt it would wait for every running test.
    pool = ThreadPoolExecutor(jobs)
    try:
        results = list(pool.map(run, cases))
        elapsed = time.monotonic() - started
        if app is not None:
            app.wait()
            running.pop(app.pid)
            if app.returncode:
                print(f"Debug bundle failed (exit {app.returncode})")
    except KeyboardInterrupt:
        stop()
    pool.shutdown()
    failed = [(key, output) for key, _, output in results if output is not None]
    for key, output in failed:
        lines = output.rstrip("\n").split("\n")
        print(f"---- {key}")
        print("\n".join(lines[-TAIL:]))
    save_times(TIMES, results)
    slowest = sorted(results, key=lambda r: -r[1])[:3]
    print(f"{len(results) - len(failed)} passed, {len(failed)} failed in "
          f"{elapsed:.0f}s with {jobs} at once; prior times for {known}/{len(cases)}; slowest: "
          + ", ".join(f"{key.split(' ', 1)[1]} {took:.0f}s" for key, took, _ in slowest))
    for key, _ in failed:
        print(f"FAILED {key}")
        if not ignored:
            print(f"Reproduce: {reproduce(key)}")
    return 1 if failed or (app is not None and app.returncode) else 0


if __name__ == "__main__":
    sys.exit(main())
