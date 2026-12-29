import unittest
from cts import selection, verify


def result(name, status="Pass"):
    return [f"#beginTestCaseResult {name}\n", f'<TestCaseResult CasePath="{name}">',
            f'<Result StatusCode="{status}"/></TestCaseResult>', "#endTestCaseResult\n"]


class Reports(unittest.TestCase):
    def test_profiles(self):
        for version, count in [("1.3", 6), ("1.4", 8)]:
            cases = selection(version)
            self.assertEqual(len(set(cases)), count)
            verify((line for name in cases for line in result(name)), cases)

    def test_refuses_incomplete_and_failed_runs(self):
        for lines in [[], result("a")[:-1], result("b"), result("a") * 2,
                      result("a", "NotSupported"), result("a", "Fail"),
                      result("a") + ["#terminateTestCaseResult"]]:
            with self.assertRaises(ValueError):
                verify(lines, ["a"])


if __name__ == "__main__":
    unittest.main()
