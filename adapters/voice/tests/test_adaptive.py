"""Portable policy tests. No model download or machine access."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "brownie_voice"))
try:
    import adaptive as policy
finally:
    sys.path.pop(0)


class AdaptiveTests(unittest.TestCase):
    def test_sampling(self):
        self.assertEqual(policy.classify("アイデアを提案して"), "creative")
        self.assertEqual(policy.classify("こんにちは", planned=True), "tool")
        self.assertEqual(policy.classify("", completed=True), "final")
        self.assertEqual(policy.classify("", retry=True, completed=True), "retry")
        self.assertEqual(policy.sample_profile({"adaptive": False, "temp": .2}, "creative")["temp"], .2)
        self.assertEqual(policy.sample_profile({"temp": .2}, "verify")["temp"], 0)
        self.assertEqual(policy.sample_profile({"tokens": 512}, "code")["tokens"], 512)

    def test_approval_targets_leaf(self):
        jobs = [
            dict(id="a", state="done", created=1, updated=2, purpose="接続"),
            dict(id="b", requestId="a", state="approval", created=3, updated=4, files=["c"]),
            dict(id="c", archive=True, state="waiting", created=1, updated=5),
        ]
        group, = policy.request_groups(jobs)
        self.assertEqual((group["id"], group["target"], group["purpose"]), ("a", "b", "接続"))
        self.assertEqual(len(group["members"]), 3)
        self.assertNotIn("target", jobs[1])

    def test_file_reuse_is_not_identity(self):
        jobs = [dict(id=k, state="done", created=1, updated=2, files=["c"]) for k in "ab"]
        self.assertEqual(len(policy.request_groups(jobs)), 2)
