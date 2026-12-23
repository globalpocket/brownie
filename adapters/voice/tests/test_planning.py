"""No hardware, model, network or execution permissions required."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "brownie_voice"))
try:
    import planning as p
finally:
    sys.path.pop(0)


class Planning(unittest.TestCase):
    def test_fast(self):
        for q in ("今何時？", "こんにちは", "Safariを開いて", "音量を30%にして"):
            self.assertEqual(p.request_mode(q), "fast")

    def test_preview_dominates(self):
        for mode in p.MODES:
            self.assertEqual(p.request_mode("実行せずに計画だけ見せて", mode), "plan")
        self.assertEqual(p.request_mode("Safariを開いて", "plan"), "plan")

    def test_escalation(self):
        self.assertEqual(p.request_mode("原因を調べて", "fast"), "work")
        self.assertEqual(p.request_mode("よく考えて"), "deep")
        self.assertFalse(p.needs_plan("clock"))
        for kw in ({"previous": 1}, {"batch": 2}, {"failed": True}):
            self.assertTrue(p.needs_plan("clock", **kw))

    def test_unknown_never_fast(self):
        for name in ("terminal", "write_file", "extension_call", "unknown"):
            self.assertTrue(p.needs_plan({"name": name, "args": {}}))
        for level in (30, 70, 71, -1, True, None):
            self.assertEqual(
                p.needs_plan({"name": "set_volume", "args": {"level": level}}),
                type(level) is not int or not 0 <= level <= 70,
            )

    def test_validate(self):
        ok = ["アプリの状態確認", "起動結果の確認"]
        self.assertEqual(p.validate_plan(ok), ok)
        for rows in ([], ok[:1], ok * 2, ok + ["<script>"], ok + ["秘密\\n情報".replace("\\n", "\n")]):
            with self.assertRaises(ValueError):
                p.validate_plan(rows)


if __name__ == "__main__":
    unittest.main()
