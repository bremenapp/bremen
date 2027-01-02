# Run with python3 scripts/test-checks.py. No Cargo build or fixtures needed.
import hashlib
import json
import os
import tarfile
import runpy
import tempfile
from contextlib import redirect_stderr
from io import StringIO
import subprocess
from pathlib import Path
import unittest
from unittest.mock import patch

runner = runpy.run_path(str(Path(__file__).with_name("run-tests.py")))


class Install(unittest.TestCase):
    def test_reinstall_keeps_the_previous_app_until_the_new_one_is_ready(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for name, output in [("uname", 'case "$1" in -m) echo arm64;; *) echo Darwin;; esac'),
                                 ("sw_vers", "echo 26.0")]:
                tool = root / name
                tool.write_text("#!/bin/sh\n" + output + "\n")
                tool.chmod(0o755)
            apps = root / "My Apps"
            binary = Path("Bremen.app/Contents/MacOS/DesktopApp")
            installed = apps / binary
            installed.parent.mkdir(parents=True)
            installed.write_text("original")
            installed.chmod(0o755)
            source = root / binary
            source.parent.mkdir(parents=True)
            archive = root / "Bremen.app.tar.gz"

            def install():
                with tarfile.open(archive, "w:gz") as tar:
                    tar.add(root / "Bremen.app", arcname="Bremen.app")
                digest = hashlib.sha256(archive.read_bytes()).hexdigest()
                (root / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n")
                return subprocess.run(["sh", str(Path(__file__).with_name("install.sh"))],
                    env=dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", BREMEN_APPLICATIONS=str(apps),
                             BREMEN_DOWNLOAD=root.as_uri(), BREMEN_NO_OPEN="1"), capture_output=True)

            self.assertNotEqual(install().returncode, 0)
            self.assertEqual(installed.read_text(), "original")
            source.write_text("updated")
            source.chmod(0o755)
            move = root / "mv"
            move.write_text('#!/bin/sh\ncase "$1" in */.bremen.*/Bremen.app) exit 1;; esac\nexec /bin/mv "$@"\n')
            move.chmod(0o755)
            failed = install()
            self.assertNotEqual(failed.returncode, 0)
            self.assertEqual(installed.read_text(), "original")
            move.unlink()
            result = install()
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(installed.read_text(), "updated")
            self.assertEqual(list(apps.iterdir()), [apps / "Bremen.app"])
            (root / "sw_vers").write_text("#!/bin/sh\necho 15.7\n")
            self.assertIn(b"macOS 26", install().stderr)
            self.assertEqual(installed.read_text(), "updated")


class JobTimes(unittest.TestCase):
    def test_report_counts_overlapping_mac_jobs_but_not_ubuntu(self):
        ci = runpy.run_path(str(Path(__file__).with_name("ci-times.py")))
        run = dict(created_at="2026-01-01T10:00:00Z", updated_at="2026-01-01T10:08:00Z",
                   run_attempt=1, html_url="run", conclusion="success")
        job = dict(id=1, name="core", status="completed", labels=["macos-26"], conclusion="success",
                   created_at=run["created_at"], started_at="2026-01-01T10:00:03Z",
                   completed_at="2026-01-01T10:05:19Z")
        jobs = [job, dict(job, name="app"), dict(job, name="web", labels=["ubuntu-24.04"])]
        log = b"Cache hit for: v0-rust-core\nok  309s  rust-tests\nTest build: 63.4s\nTest discovery: 8.2s\n1045 passed, 0 failed in 233s with 8 at once"
        with patch("subprocess.check_output", side_effect=[log, log + b"\nDebug bundle: 74s"]) as fetch, patch("sys.stdout", StringIO()) as out, \
                patch.dict("os.environ", GITHUB_STEP_SUMMARY=""):
            ci["report"](run, jobs)
            self.assertEqual(fetch.call_count, 2)
            self.assertIn("core | 3s | 316s | hit | 309s | 63.4s | 8.2s | 233s | -", out.getvalue())
            self.assertIn("app | 3s | 316s | hit | 309s | 63.4s | 8.2s | 233s | 74s", out.getvalue())
            self.assertIn("::warning::macOS runner time exceeded 630s (632s)", out.getvalue())
            self.assertNotIn("::warning::Elapsed", out.getvalue())
            ci["report"](dict(run, updated_at="2026-01-01T10:08:01Z"), [])
            self.assertIn("::warning::Elapsed time exceeded 480s", out.getvalue())
        self.assertEqual(ci["rust_details"]("ok  309s  rust-tests\n1045 passed, 0 failed in 233s with 8 at once"),
                         ("-", "309s", "-", "-", "233s", "-"))
        self.assertEqual(ci["rust_details"]("No cache found."), ("miss", "-", "-", "-", "-", "-"))
        self.assertEqual(ci["rust_details"](""), ("-", "-", "-", "-", "-", "-"))


    def test_nonpositive_run_ids_and_attempts_fail_before_gh(self):
        ci = runpy.run_path(str(Path(__file__).with_name("ci-times.py")))
        for argv, message in ((["ci-times.py", "0"], "run_id must be greater than 0"),
                              (["ci-times.py", "-1"], "run_id must be greater than 0"),
                              (["ci-times.py", "1", "0"], "attempt must be greater than 0"),
                              (["ci-times.py", "1", "-1"], "attempt must be greater than 0")):
            with self.subTest(argv=argv), patch("sys.argv", argv), \
                    patch("subprocess.check_output", side_effect=AssertionError("gh must not run")):
                stderr = StringIO()
                with redirect_stderr(stderr), self.assertRaises(SystemExit) as error:
                    ci["main"]()
                self.assertEqual(error.exception.code, 2)
                self.assertIn(message, stderr.getvalue())

    def test_retry_only_when_all_failures_were_unassigned(self):
        ci = runpy.run_path(str(Path(__file__).with_name("ci-times.py")))
        job = dict(id=5, status="completed", conclusion="failure", runner_id=0, steps=[],
                   labels=["macos-26"], created_at="2026-01-01T10:00:00Z", completed_at="2026-01-01T10:15:00Z")
        def notes(_):
            return [{"message": "The job was not acquired by Runner of type hosted even after multiple attempts"}]
        self.assertTrue(ci["retryable"]([job, dict(conclusion="success")], notes))
        self.assertEqual(ci["timings"](job), ("900s", "-"))
        self.assertFalse(ci["retryable"]([job], lambda _: []))
        cancelled = dict(job, conclusion="cancelled")
        self.assertTrue(ci["retryable"]([cancelled], notes))
        self.assertFalse(ci["retryable"]([cancelled], lambda _: []))
        for other in (dict(runner_id=1), dict(steps=[{}]), dict(conclusion="timed_out"), dict(labels=["ubuntu-24.04"])):
            self.assertFalse(ci["retryable"]([job, dict(job, **other)], notes))


    def test_retry_unassigned_job_only_in_a_failed_current_run(self):
        ci = runpy.run_path(str(Path(__file__).with_name("ci-times.py")))
        jobs = '{"total_count":1,"jobs":[{"id":5,"conclusion":"cancelled","runner_id":0,"steps":[],"labels":["macos-26"],"status":"completed","created_at":null,"completed_at":null,"name":"core"}]}'
        notes = '[{"message":"The job was not acquired by Runner of type hosted even after multiple attempts"}]'
        for conclusion in ("failure", "cancelled"):
            run = '{"run_attempt":1,"head_branch":"main","head_sha":"abc","conclusion":"%s"}' % conclusion
            with patch("sys.argv", ["ci-times.py", "8", "--retry-unassigned"]), \
                    patch("subprocess.check_output", side_effect=[jobs, notes, run, '{"commit":{"sha":"abc"}}']), \
                    patch("subprocess.run") as post, patch("sys.stdout", StringIO()):
                ci["main"]()
                if conclusion == "failure":
                    post.assert_called_once_with(["gh", "api", "-X", "POST", "repos/{owner}/{repo}/actions/jobs/5/rerun"], check=True)
                else:
                    post.assert_not_called()

    def test_partial_reruns_do_not_count_an_earlier_attempt(self):
        timings = runpy.run_path(str(Path(__file__).with_name("ci-times.py")))["timings"]
        job = dict(status="completed", created_at="2026-01-01T10:00:00Z", started_at="2026-01-01T10:10:03Z",
                   completed_at="2026-01-01T10:11:03Z", conclusion="success")
        self.assertEqual(timings(job), ("603s", "60s"))
        pending = dict(job, conclusion=None, completed_at=None)
        self.assertEqual(timings(dict(pending, status="queued", started_at=job["created_at"])), ("-", "-"))
        self.assertEqual(timings(dict(pending, status="in_progress")), ("603s", "-"))
        self.assertEqual(timings(dict(job, conclusion="skipped")), ("-", "-"))
        self.assertEqual(timings(dict(job, conclusion="skipped", runner_id=0, steps=[])), ("-", "-"))
        self.assertEqual(timings(dict(job, created_at="2026-01-01T11:00:00Z")), ("-", "-"))


class CheckScope(unittest.TestCase):
    def test_only_skip_the_checker_after_ubuntu_passed(self):
        with patch.dict("os.environ", BREMEN_WORKSPACE_TESTS="native"):
            self.assertEqual(runner["build_targets"]({}, []), ["--workspace", "--all-targets", "--exclude", "rust-style"])
            with patch.dict("os.environ", BREMEN_WORKSPACE_TESTS="all"):
                self.assertEqual(runner["build_targets"]({}, []), ["--workspace", "--all-targets"])

    def test_full_ci_packages_partition_the_native_workspace(self):
        def targets(part):
            with patch.dict("os.environ", BREMEN_WORKSPACE_TESTS=part):
                return runner["build_targets"]({}, [])

        self.assertEqual(targets("core"), ["-p", "app-core", "--all-targets"])
        self.assertEqual(targets("app"), targets("native") + ["--exclude", "app-core"])

    def test_full_ci_pools_share_the_app_runner_with_the_bundle(self):
        parse = runner["parse"]
        with patch("os.cpu_count", return_value=3), patch.dict("os.environ", GITHUB_ACTIONS="true", BREMEN_WORKSPACE_TESTS="core"):
            self.assertEqual(parse([])[2], 12)
            self.assertEqual(parse(["--jobs", "4"])[2], 4)
            self.assertEqual(parse(["--ignored", "app-core"])[2], 3)
            with patch.dict("os.environ", BREMEN_WORKSPACE_TESTS="app"):
                self.assertEqual(parse([])[2], 4)
                self.assertEqual(parse(["--jobs", "8"])[2], 8)

    def test_scoped_ci_pool(self):
        parse = runner["parse"]
        with patch("os.cpu_count", return_value=3), patch.dict("os.environ", GITHUB_ACTIONS="true"):
            self.assertEqual(parse([])[2], 8)
            self.assertEqual(parse(["app-core"])[2], 8)
            self.assertEqual(parse(["app-core/orchestration"])[2], 8)
            self.assertEqual(parse(["--jobs", "2", "app-core"])[2], 2)
            self.assertEqual(parse(["--ignored", "app-core"])[2], 3)
            self.assertEqual(parse(["app-desktop"])[2], 3)
        with patch("os.cpu_count", return_value=3), patch.dict("os.environ", GITHUB_ACTIONS="false"):
            self.assertEqual(parse(["app-core"])[2], 3)

    def scope(self, *paths):
        command = """
            changed=$1
            . ./scripts/check-scope.sh
            echo "$suite ${app_lint:+clippy-app} ${contract:+contract} ${web:+web}"
            if [ -n "$core_tests" ] && [ -n "$test_only" ] && [ "$suite" = native ]; then echo integration; fi
        """
        result = subprocess.run(
            ["sh", "-eu", "-c", command, "scope", "\n".join(paths)],
            cwd=Path(__file__).resolve().parents[1], capture_output=True, text=True, check=True,
        )
        return result.stdout.split()

    def test_native_code_and_the_contract_need_macos(self):
        self.assertEqual(self.scope("apps/web/src/app/model.ts"), ["portable", "web"])
        for path in ("scripts/analyze-task.py", "scripts/test-checks.py", "tools/rust-style/src/main.rs",
                     "tools/rust-style/Cargo.toml", "rustfmt.toml", ".github/workflows/retry-runner.yml"):
            self.assertEqual(self.scope(path), ["portable"])
            self.assertEqual(self.scope(path, "crates/app-core/src/accounts.rs"), ["native", "clippy-app"])
        self.assertEqual(self.scope("tools/rust-style/src/main.rs", "apps/web/src/native/host.ts"),
                         ["portable", "web"])
        self.assertEqual(self.scope("apps/web/src/native/host.ts", "crates/app-core/src/accounts.rs"),
                         ["native", "clippy-app", "web"])
        for path in ("apps/web/src/native/requests.ts", "apps/web/src/native/schema.ts",
                     "apps/web/contract/check.ts", "apps/web/package-lock.json"):
            self.assertEqual(self.scope(path), ["native", "contract", "web"])
        self.assertEqual(self.scope("scripts/check.sh"), ["native", "contract"])
        self.assertEqual(self.scope("scripts/check.sh", "crates/app-core/src/accounts.rs"), ["native", "clippy-app", "contract"])

    def test_only_standalone_integration_tests_narrow_clippy(self):
        integration = "crates/app-core/tests/orchestration.rs"
        self.assertEqual(self.scope(integration), ["native", "integration"])
        self.assertEqual(self.scope(integration, "crates/app-core/src/accounts.rs"), ["native", "clippy-app"])
        self.assertEqual(self.scope("apps/shell/src/main.rs", integration), ["native"])

    def test_stale_cli_version_fails_without_starting_a_binary(self):
        capture = Path(__file__).resolve().parents[1] / "crates/app-core/tests/cli_contracts/capture.py"
        check = runpy.run_path(str(capture))["check_versions"]
        original = Path.read_text

        def stale(path):
            text = original(path)
            if path.name != "sources.json":
                return text
            sources = json.loads(text)
            sources["codex"]["captured_version"] = "0.0.0"
            return json.dumps(sources)

        with patch.object(Path, "read_text", stale), self.assertRaisesRegex(SystemExit, "@openai/codex.*recapture"):
            check()

    def test_cli_updates_keep_offline_checks_and_mixed_changes_run_everything(self):
        paths = ["tools/test-cli/package.json", "tools/test-cli/package-lock.json",
                 "crates/app-core/tests/cli_contracts/output.json"]
        self.assertEqual(self.scope(*paths), ["cli"])
        self.assertEqual(self.scope(*paths, "apps/web/src/app/model.ts")[0], "full")
        self.assertEqual(self.scope("apps/web/src/app/model.ts", *paths)[0], "full")

    def test_full_checks_take_priority_over_a_mixed_change(self):
        mixed = ["crates/app-core/src/accounts.rs", "crates/app-desktop/src/tests.rs"]
        self.assertEqual(self.scope(*mixed), ["native", "clippy-app", "contract"])
        self.assertEqual(self.scope(), ["full"])
        self.assertEqual(self.scope(".github/workflows/core.yml")[0], "full")
        self.assertEqual(self.scope("crates/app-core/src/store.rs")[0], "full")
        for path in ("crates/app-core/src/store.rs", "crates/app-core/tests/support/mod.rs", "tools/test-cli/package-lock.json", "unknown file"):
            self.assertEqual(self.scope(*mixed, path)[0], "full")


class CoreSelection(unittest.TestCase):
    def test_fixture_tools_keep_the_launcher_when_lookup_or_shebang_fails(self):
        def result(path, code=0):
            return subprocess.CompletedProcess([], code, path + "\n")

        with patch("sys.platform", "darwin"), patch("os.access", return_value=True), \
                patch("subprocess.run", side_effect=[
                    result("/Xcode/usr/bin/git"), result("/Xcode/usr/bin/python3"),
                    result("", 1), result("/Xcode Beta/usr/bin/python3"),
                    result("", 1), result("/" + "x" * 128 + "/python3"),
                ]):
            self.assertEqual(runner["fixture_tools"](), {
                "BREMEN_FIXTURE_GIT": "/Xcode/usr/bin/git",
                "BREMEN_FIXTURE_PYTHON3": "/Xcode/usr/bin/python3",
            })
            self.assertEqual(runner["fixture_tools"](), {})
            self.assertEqual(runner["fixture_tools"](), {})


    def test_next_run_removes_only_abandoned_live_roots(self):
        with tempfile.TemporaryDirectory() as tmp, patch("tempfile.tempdir", tmp), patch.dict("os.environ", APP_CODEX_BIN="fixture"):
            other = Path(tmp, "bremen-run-unmarked")
            other.mkdir(mode=0o700)
            linked = Path(tmp, "bremen-run-linked")
            linked.mkdir(mode=0o700)
            (linked / runner["OWNER"]).symlink_to(other)
            with runner["test_environment"](".", True) as (env, descriptors):
                root = Path(env["BREMEN_LIVE_ROOT"])
                runner["remove_abandoned_runs"]()
                self.assertTrue(root.exists())
                child = subprocess.Popen(["python3", "-c", "input()"], stdin=subprocess.PIPE,
                                         env=env, pass_fds=descriptors)
                # Simulate losing the parent's handle without unwinding the fixture.
                abandoned = Path(tmp, "bremen-run-abandoned")
                root.rename(abandoned)
            try:
                runner["remove_abandoned_runs"]()
                self.assertTrue(abandoned.exists())
            finally:
                child.communicate(b"done\n", timeout=10)
            self.assertEqual(child.returncode, 0)
            with runner["test_environment"](".", True):
                self.assertFalse(abandoned.exists())
                self.assertTrue(other.exists())
                self.assertTrue(linked.exists())

    def test_killed_live_process_leaves_no_temporary_index(self):
        with tempfile.TemporaryDirectory() as tmp, patch("tempfile.tempdir", tmp), patch.dict("os.environ", APP_CODEX_BIN="fixture"):
            with runner["test_environment"](".", True) as (env, descriptors):
                root = Path(env["BREMEN_LIVE_ROOT"])
                child = subprocess.run(["python3", "-c",
                    "import os, pathlib, signal; "
                    "pathlib.Path(os.environ['BREMEN_LIVE_ROOT'], 'index').touch(); "
                    "os.kill(os.getpid(), signal.SIGKILL)"], env=env, pass_fds=descriptors)
                self.assertLess(child.returncode, 0)
                self.assertTrue((root / "index").is_file())
            self.assertFalse(root.exists())

    def test_history_changes_order_only_and_ignores_invalid_durations(self):
        cases = [("fast",), ("slow",), ("new",), (runner["JOURNEY"],)]
        with patch("builtins.open", return_value=StringIO(
                "0.2\tfast\nbroken\nnan\tnew\n-1\tnew\n12\tslow\n99\tremoved\n")):
            times = runner["read_times"]("test-times.tsv")
        self.assertEqual(times, {"fast": 0.2, "slow": 12, "removed": 99})
        runner["order_cases"](cases, times)
        self.assertEqual(cases, [(runner["JOURNEY"],), ("new",), ("slow",), ("fast",)])

    def test_each_pool_updates_only_its_own_test_times(self):
        with tempfile.TemporaryDirectory() as root:
            path = str(Path(root) / "target" / "test-times.tsv")
            runner["save_times"](path, [("core", 3, None), ("cli", 7, None)])
            runner["save_times"](path, [("cli", 4, None)])
            runner["save_times"](path, [("core", 2, None)])
            self.assertEqual(runner["read_times"](path), {"core": 2, "cli": 4})

    def test_reproduce_selects_one_test_and_keeps_the_contract_setup(self):
        import shlex
        command = runner["reproduce"]("app-core/orchestration quiet_role")
        script, *args = shlex.split(command)
        self.assertEqual(script, "./scripts/run-tests.py")
        ignored, exact, _, specs = runner["parse"](args)
        self.assertTrue(exact)
        self.assertFalse(ignored)
        self.assertEqual(specs, [("app-core", "orchestration", ["quiet_role"])])
        package, binary, names = runner["CONTRACT"]
        self.assertEqual(runner["reproduce"](f"{package}/{binary} {names[0]}"), "./scripts/check-contract.sh")

    def test_empty_core_job_fails_with_or_without_worker_limit(self):
        main = runner["main"]
        for options in ([], ["--jobs", "4"]):
            with self.subTest(options=options), patch("sys.argv", ["run-tests.py", *options, "app-core"]), \
                    patch.dict(main.__globals__, binaries=lambda specs: []):
                with self.assertRaisesRegex(SystemExit, "No tests found"):
                    main()

    def test_each_ci_part_rejects_missing_packages(self):
        main = runner["main"]
        for part, present, missing in (("core", "app-desktop", "app-core"),
                                       ("app", "app-desktop", "app-shell"),
                                       ("app", "app-shell", "app-desktop")):
            with self.subTest(part=part, missing=missing), patch("sys.argv", ["run-tests.py"]), \
                    patch.dict("os.environ", BREMEN_WORKSPACE_TESTS=part), \
                    patch.dict(main.__globals__, binaries=lambda specs: [],
                               select=lambda *args: [(present + "/lib test",)]):
                with self.assertRaisesRegex(SystemExit, f"No tests found for {missing}"):
                    main()

    def test_full_run_requires_both_native_packages_before_adding_the_contract(self):
        main = runner["main"]
        for present, missing in (("app-core", "app-desktop"), ("app-desktop", "app-core")):
            with self.subTest(missing=missing), patch("sys.argv", ["run-tests.py"]), \
                    patch.dict(main.__globals__, binaries=lambda specs: [],
                               select=lambda *args: [(present + "/lib test",)]):
                with self.assertRaisesRegex(SystemExit, f"No tests found for {missing}"):
                    main()

    def test_each_changed_module_needs_a_runnable_test_in_the_core_library(self):
        cases = [("app-core/app_core abc::tests::one", ".", "", "abc::tests::one"),
                 ("app-desktop/app_desktop store::test", ".", "", "store::test")]
        missing = runner["missing_core_groups"]
        self.assertEqual(missing(cases, [("app-core", "app_core", ["abc::", "store::"])]), ["store::"])
        self.assertEqual(missing(cases, [("app-core", "app_core", ["abc::"])]), [])
        self.assertEqual(missing([], [("app-core", "app_core", ["new::"])]), ["new::"])
        self.assertEqual(missing(cases, [("app-core", "other", ["other::"])]), [])


class DesktopSelection(unittest.TestCase):
    def test_only_the_full_journey_waits_for_the_full_suite(self):
        journey = ("app-desktop/app_desktop host::tests::offline_team_journey_survives_restart_and_a_large_history",)
        recovery = ("app-desktop/app_desktop host::tests::reopening_finds_a_deleted_project_without_losing_its_task",)
        self.assertEqual(runner["scoped_cases"]([journey, recovery]), [recovery])

    def test_keep_related_groups_and_other_targets(self):
        groups = [(f"app-desktop/app_desktop host::tests::{group}::test",)
                  for group in ("accounts", "quotas", "notifications", "bremen01")]
        other = [("app-desktop/diagnostics test",), ("app-core/app_core test",)]
        cases = groups + other
        select = runner["desktop_cases"]
        self.assertEqual(select(cases, ["account_tests.rs", "host/notifications.rs"]), groups[:3] + other)
        for shared in ("tests.rs", "host/app_host.rs", "new.rs"):
            self.assertEqual(select(cases, ["notification_tests.rs", shared]), cases)
        self.assertEqual(select(cases, ["folder_probe.rs"]), cases)
        probe = [("app-desktop/app_desktop folder_probe::tests::links",)]
        probe.extend((f"app-desktop/app_desktop host::tests::{prefix}test",)
                     for prefix in runner["DESKTOP_GROUPS"]["folder_probe.rs"])
        self.assertEqual(select(groups + probe, ["folder_probe.rs"]), probe)
        self.assertEqual(select(cases, []), cases)


class ContractSelection(unittest.TestCase):
    def test_only_the_offline_contract_joins_the_pool(self):
        package, target, names = runner["CONTRACT"]
        found = [(package, target, ".", "binary")]
        def listing(command, **kwargs):
            tests = [names[0], "subscription"]
            if "--ignored" not in command:
                tests.append("ordinary")
            return runner["subprocess"].CompletedProcess(command, 0, "".join(f"{t}: test\n" for t in tests))

        select = runner["select"]
        with patch("subprocess.run", listing):
            cases = select(found, False, False, [])
            cases.extend(select(found, True, True, [runner["CONTRACT"]]))
            self.assertEqual([case[-2:] for case in cases], [("ordinary", False), (names[0], True)])
            with self.assertRaises(SystemExit):
                select([], True, True, [runner["CONTRACT"]])


if __name__ == "__main__":
    unittest.main()
