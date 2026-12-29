import unittest

from release_checks import ready


def check(name, conclusion="success"):
    return dict(name=name, id=10, status="completed" if conclusion else "queued",
                conclusion=conclusion, html_url="https://example.test/run")


class ReleaseChecks(unittest.TestCase):
    def test_requires_main_checks_and_honors_optional_scans(self):
        runs = [check("CI"), check("CodeQL"), check("Coverage")]
        self.assertFalse(ready(runs[:-1], None))
        self.assertTrue(ready(runs + [check("SonarQube", "skipped")], None))
        self.assertFalse(ready(runs + [check("Screenshots", None)], None))
        with self.assertRaisesRegex(RuntimeError, "Screenshots"):
            ready(runs + [check("Screenshots", "failure")], None)

    def test_only_queued_mac_coverage_can_be_pending(self):
        runs = [check("CI"), check("CodeQL"), check("Coverage", None)]
        linux = check("Rust coverage (ubuntu-26.04)")
        mac = check("Rust coverage (macos-15)", None)
        self.assertTrue(ready(runs, lambda _: [linux, mac]))
        unavailable = dict(check("Rust coverage (macos-15)", "cancelled"), runner_id=0)
        self.assertTrue(ready(runs, lambda _: [linux, unavailable]))
        self.assertFalse(ready(runs, lambda _: [linux, dict(unavailable, runner_id=10)]))
        self.assertFalse(ready(runs, lambda _: [mac]))
        self.assertFalse(ready(runs, lambda _: [linux, check("other", None)]))
        with self.assertRaisesRegex(RuntimeError, "Coverage"):
            ready(runs[:-1] + [check("Coverage", "failure")],
                  lambda _: [linux, check("Rust coverage (macos-15)", "failure")])
