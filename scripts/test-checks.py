# Run with python3 scripts/test-checks.py. No Cargo build or fixtures needed.
import runpy
from pathlib import Path
import unittest

runner = runpy.run_path(str(Path(__file__).with_name("run-tests.py")))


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


if __name__ == "__main__":
    unittest.main()
