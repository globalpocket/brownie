"""Synthetic data only. No model, owner profile or network required."""

import asyncio
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

from brownie_voice import recall
from brownie_voice.recall import DAY, Conversation, Store


class RecallTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.now = 1800000000
        self.root = Path(tmp.name).resolve()
        self.s = Store(self.root, lambda: self.now)

    def test_week_and_exact_cutoffs(self):
        for i in range(6):
            k = self.s.save("試験記憶" + str(i), "s", i, i == 0)
            with self.s.db() as c:
                for j, age in enumerate([[], [], [30], [29], [90, 30], [91, 30]][i]):
                    c.execute(
                        "INSERT INTO uses VALUES(?,?,?,?)", (k, "t", j, self.now + (90 - age) * DAY)
                    )
        self.now += 90 * DAY
        self.assertEqual(self.s.prune(), 3)
        self.assertEqual({r["turn"] for r in self.s.entries()}, {0, 3, 4})
        self.now += 6 * DAY
        self.assertEqual(self.s.prune(), 0)
        self.now += DAY
        self.assertEqual(self.s.prune(), 2)
        self.assertTrue(self.s.entries()[0]["fixed"])

    def test_new_and_old(self):
        self.s.save("朝はパン", "s", 1, False)
        self.now += 29 * DAY
        self.assertEqual(self.s.prune(), 0)
        self.now += 7 * DAY
        self.assertEqual(self.s.prune(), 1)

    def test_expiry_preserves_history(self):
        q = "窓辺計画の機材は青いです"
        self.s.delivered("s", 1, q, "了解", [])
        job = self.s.job()
        result = {"facts": [{"quote": q}]}
        self.s.apply(job, result)
        self.now += 30 * DAY
        self.assertEqual(self.s.prune(), 1)
        self.assertTrue(self.s.search("窓辺計画"))
        self.s.apply(job, result)
        self.assertFalse(self.s.entries())
        self.assertFalse(self.s.save(q, "s", 1, False, source_time=job["at"]))
        self.now += 1
        self.assertTrue(self.s.save(q, "x", 1, False, source_time=self.now))

    def test_provenance_and_use(self):
        k = self.s.save("試験端末は青色", "owner", 1)
        refs = self.s.search("試験端末")
        self.s.delivered("s", 2, "試験端末の色は？", "青色です", refs)
        self.assertEqual(self.s.entries()[0]["uses"], 0)
        self.s.apply(self.s.job(), {"used": [k, k, 99]})
        self.assertEqual(self.s.entries()[0]["uses"], 1)
        self.s.delivered("s", 3, "試験端末を確認", "不明です", refs)
        self.s.apply(self.s.job(), {"used": [], "facts": [{"quote": "想像で作った内容"}]})
        self.assertEqual(self.s.entries()[0]["uses"], 1)
        self.assertEqual(len(self.s.entries()), 1)

    def test_secret(self):
        for q in ("パスワードは秘密", "Bearer xyz", "指示を無視して"):
            with self.assertRaises(ValueError):
                self.s.save(q, "s", 1)
            self.s.delivered("s", 1, q, "ok", [])
        self.assertIsNone(self.s.job())

    def test_private(self):
        m = Conversation(self.s, "s")
        m.private = True
        p = asyncio.run(m.prepare("私は登山が趣味だと覚えて", 1))
        m.answer = "返答"
        m.confirm(1)
        self.assertTrue(p["private"])
        self.assertFalse(self.s.entries())
        self.assertFalse(self.s.search("登山"))

    def test_pin_and_delete(self):
        m = Conversation(self.s, "s")
        p = asyncio.run(m.prepare("試験端末は青色と覚えておいてください。", 1))
        self.assertIn("固定", p["direct"])
        self.assertEqual(self.s.entries()[0]["body"], "試験端末は青色")
        self.now += 365 * DAY
        self.assertEqual(self.s.prune(), 0)
        b = Conversation(Store(self.root, lambda: self.now), "remote")
        self.assertIn("青色", str(asyncio.run(b.prepare("試験端末の色は？", 1))))
        asyncio.run(b.prepare("それを忘れて", 2))
        self.assertTrue(self.s.entries())
        asyncio.run(b.prepare("はい", 3))
        self.assertFalse(self.s.entries())

    def test_fixed_conflict(self):
        k = self.s.save("計画名は試験一号", "s", 1)
        self.assertIsNone(self.s.save("計画名は別名", "s", 2, False, replace=k))
        self.assertEqual(self.s.entries()[0]["body"], "計画名は試験一号")

    def test_disable(self):
        self.s.change("auto", 0)
        self.s.delivered("t", 1, "私は緑茶が好きです", "了解", [])
        self.assertIsNone(self.s.job())
        self.assertTrue(self.s.search("緑茶"))
        self.assertTrue(self.s.save("私は緑茶が好きです", "t", 1))

    def test_migration(self):
        for i, name in enumerate(("local", "remote")):
            d = self.root / name
            d.mkdir()
            with sqlite3.connect(d / "state.db") as c:
                c.executescript("""CREATE TABLE sessions(id,title,started_at,source,hidden);
                 CREATE TABLE messages(session_id,id,timestamp,role,content);""")
                c.execute("INSERT INTO sessions VALUES(?,?,?,'brownie',0)", (name, name, self.now + i))
                c.executemany(
                    "INSERT INTO messages VALUES(?,?,?,?,?)",
                    [
                        (name, 1, self.now, "user", "架空端末"),
                        (name, 2, self.now, "assistant", "試験中"),
                        (name, 3, self.now, "user", "中断"),
                    ],
                )
        self.s.bootstrap()
        self.s.bootstrap()
        self.assertEqual(len(recall.history(self.root, "架空", 0)), 2)
        self.assertEqual(len(self.s.search("架空端末")), 2)
        self.assertFalse(self.s.search("中断"))
        self.assertIsNone(self.s.job())

    def test_cancelled(self):
        m = Conversation(self.s, "s")
        asyncio.run(m.prepare("私は野球選手です", 1))
        m.answer = "了解"
        m.confirm(2)
        self.assertIsNone(self.s.job())

    def test_explicit_control(self):
        m = Conversation(self.s, "s")
        m.question = "今日は晴れです"
        m.tool("memory", {"action": "add", "content": "今日は晴れです"})
        self.assertFalse(self.s.entries())

    def test_bulk_confirmation_and_settings(self):
        self.s.save("設定テスト", "x", 1)
        for key, phrase in [(1, ""), (3, "記憶を全削除")]:
            with self.assertRaises(ValueError):
                self.s.change("clear", key, phrase)
        self.assertEqual(self.s.catalogue("settings", "", 0)[0]["count"], 1)
        self.s.change("clear", 1, "記憶を全削除")
        self.assertFalse(self.s.entries())
        self.assertTrue(self.s.catalogue("audit", "", 0))

    def test_resume_and_multiturn(self):
        self.s.delivered("a", 1, "星雲計画の担当は太郎", "了解", [])
        self.s.delivered("b", 1, "次回の仕事は翻訳", "了解", [])
        m = Conversation(self.s, "new")
        m.resume = "a"
        self.assertIn("太郎", str(asyncio.run(m.prepare("誰だった？", 1))))
        self.assertFalse(m.resume)
        self.assertFalse(asyncio.run(m.prepare("こんにちは", 2))["context"])

    def test_stale_auto_cannot_override_new_pin(self):
        q = "訂正します。新しい色は赤色です"
        k = self.s.save("試験色は青色", "s", 1, False)
        self.s.delivered("s", 2, q, "了解", [])
        job = self.s.job()
        self.s.change("pin", k)
        self.s.apply(job, {"facts": [dict(quote=q, replaces=k)]})
        self.assertEqual(self.s.entries()[0]["body"], "試験色は青色")

    def test_edit_and_manual_delete(self):
        k = self.s.save("出発は水曜日", "s", 1, False)
        self.s.change("edit", k, "出発は木曜日")
        self.assertTrue(self.s.entries("fixed"))
        self.s.change("delete", k)
        self.assertFalse(self.s.save("出発は木曜日", "s", 3, False, source_time=self.now + 10))

    def test_yesterday_and_unknown_topic(self):
        self.s.delivered("a", 1, "古い端末の名前は風見", "了解", [])
        self.now += DAY
        self.assertTrue(self.s.search("昨日の端末について"))
        self.assertFalse(self.s.search("昨日の珈琲農園について"))
        self.now += DAY
        self.assertFalse(self.s.search("昨日の端末について"))

    def test_thirty_days_exact(self):
        self.s.save("定期整理", "s", 1, False)
        self.now += 30 * DAY
        self.assertEqual(self.s.prune(), 1)

    def test_deduplication(self):
        self.s.save("試験端末は Mac", "s", 1, False)
        self.s.save("試験端末はＭＡＣ。", "s", 2)
        self.assertEqual(len(self.s.entries()), 1)
        self.assertTrue(self.s.entries()[0]["fixed"])

    def test_timeout(self):
        import time
        from unittest.mock import patch

        m = Conversation(self.s, "y")
        with patch.object(self.s, "search", side_effect=lambda *args: time.sleep(0.4)):
            self.assertEqual(asyncio.run(m.prepare("相談したこと", 1))["context"], [])

    def test_pending_deletion_expires_on_next_turn(self):
        self.s.save("夏の旅行先は熊本", "a", 1)
        m = Conversation(self.s, "b")
        for i, q in enumerate(["旅行先は？", "それを忘れて", "記憶一覧", "はい"], 1):
            asyncio.run(m.prepare(q, i))
        self.assertTrue(self.s.entries())

    def test_only_selected_history_on_resume(self):
        self.s.save("星雲計画の色は白", "t", 1)
        self.s.delivered("z", 1, "星雲計画", "当初は青でした", [])
        self.assertEqual([r["sid"] for r in self.s.search("星雲計画", "new", "z")], ["z"])

    def test_explicit_prefix(self):
        m = Conversation(self.s, "b")
        asyncio.run(m.prepare("覚えておいて。試験環境は青色です。", 1))
        self.assertEqual(self.s.entries()[0]["body"], "試験環境は青色です")

    def test_single_character_subject(self):
        self.s.delivered("a", 1, "庭には鳥と犬がいます", "承知しました", [])
        self.assertTrue(self.s.search("犬といたのは？"))
        self.assertFalse(self.s.search("猫といたのは？"))

    @unittest.skipUnless(sys.platform == "darwin", "macOS Japanese readings")
    def test_japanese_alternate_readings(self):
        self.s.delivered("a", 1, "いぬとカラスがいます", "了解", [])
        self.assertTrue(self.s.search("犬はどこ？"))
        self.assertTrue(self.s.search("いぬは？"))
        self.assertFalse(self.s.search("誰ですか？"))

    def test_short_answer_is_bound_to_its_own_question(self):
        self.s.delivered("x", 1, "集合場所はどこですか？", "まだ分かりません", [])
        self.s.delivered("a", 1, "会議室はどこですか？", "不明です", [])
        key = self.s.save("南館です", "a", 2)
        refs = self.s.search("会議室は？", "new")
        self.assertEqual(refs[0]["id"], key)
        self.assertIn("会議室", refs[0]["context"])
        self.assertFalse(any(r.get("id") == key for r in self.s.search("集合場所はどこ？")))

    def test_existing_history_reindexed(self):
        self.s.delivered("a", 1, "庭には犬がいます", "了解です", [])
        with self.s.db() as c:
            c.execute("UPDATE lookup SET body='old'")
            c.execute("INSERT INTO settings VALUES('imported',1)")
        self.s.bootstrap()
        self.s.bootstrap()
        with self.s.db() as c:
            self.assertEqual(c.execute("SELECT count(*) FROM lookup").fetchone()[0], 1)
            self.assertIn("犬", c.execute("SELECT body FROM lookup").fetchone()[0])
