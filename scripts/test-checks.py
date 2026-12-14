# Run with python3 scripts/test-checks.py. No Cargo build or fixtures needed.
import runpy
from pathlib import Path
import unittest
from unittest.mock import patch

runner = runpy.run_path(str(Path(__file__).with_name("run-tests.py")))


class CoreSelection(unittest.TestCase):
    def test_empty_core_job_fails_with_or_without_worker_limit(self):
        main = runner["main"]
        for options in ([], ["--jobs", "4"]):
            with self.subTest(options=options), patch("sys.argv", ["run-tests.py", *options, "app-core"]), \
                    patch.dict(main.__globals__, binaries=lambda specs: []):
                with self.assertRaisesRegex(SystemExit, "No tests found"):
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
