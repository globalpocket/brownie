"""Owner timeline and continuity tests. Uses temporary synthetic databases."""

import asyncio
import json
import sqlite3
import sys
import tempfile
import unittest
from contextlib import closing, contextmanager
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from brownie_voice import timeline as tl


class TemporaryStore:
    def __init__(self, root):
        self.root = root

    def timeline_safe(self, text):
        return bool(text)

    @contextmanager
    def db(self):
        with closing(sqlite3.connect(self.root / "cache.db")) as db, db:
            yield db


class Timeline(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        for scope in tl.SCOPES:
            (self.root / scope).mkdir()
            with self.db(scope) as c:
                c.executescript("""CREATE TABLE sessions(id TEXT PRIMARY KEY,source TEXT,hidden INTEGER,ended_at REAL);
                   CREATE TABLE messages(id INTEGER PRIMARY KEY,session_id TEXT,timestamp REAL,role TEXT,content TEXT);
                   INSERT INTO sessions VALUES('one','brownie',0,42),('active','brownie',0,NULL),('other','dev',0,30),('hidden','brownie',1,32);""")
        self.store = TemporaryStore(self.root)
        self.p = dict(tl.DEFAULTS, ctx=8192, tokens=2048)
        self.store.policy = lambda: self.p

    def db(self, scope="local"):
        return sqlite3.connect(self.root / scope / "state.db")

    def fill(self, count):
        for scope in tl.SCOPES:
            with self.db(scope) as c:
                c.executemany(
                    "INSERT INTO messages VALUES(?,?,?,?,?)",
                    [
                        (i, "one", i // 2, "user" if i % 2 else "assistant", scope + str(i))
                        for i in range(1, count + 1)
                    ],
                )

    def test_ten_thousand(self):
        self.fill(5000)
        seen = []
        cursor = None
        while True:
            r = tl.page(self.root, cursor)
            seen.extend(tuple(x["key"]) for x in reversed(r["rows"]))
            cursor = r["before"]
            if not cursor:
                break
        self.assertEqual(len(seen), 10000)
        self.assertEqual(seen, sorted(set(seen), reverse=True))

    def test_live_insert(self):
        self.fill(20)
        r = tl.page(self.root)
        with self.db() as c:
            c.execute("INSERT INTO messages VALUES(99,'active',100,'user','新規')")
        self.assertEqual(len(tl.page(self.root, r["before"])["rows"]), 10)

    def test_filters(self):
        with self.db() as c:
            c.executescript(
                """INSERT INTO messages VALUES(1,'other',1,'user','dev'),(2,'hidden',2,'assistant','hidden'),(3,'one',3,'tool','private');"""
            )
        self.assertEqual(tl.page(self.root), dict(rows=[], before=None))
        for cursor in [[], [0, "unknown", 1], [1, "remote", False], [float("nan"), "local", 1]]:
            with self.assertRaises(ValueError):
                tl.page(self.root, cursor)

    def test_previous(self):
        self.fill(15)
        with self.db() as c:
            c.execute("INSERT INTO messages VALUES(20,'active',50,'assistant','unfinished')")
        sid, pairs = tl.previous(self.root)
        self.assertEqual(sid, "remote:one")
        self.assertEqual(len(pairs), 7)
        self.assertEqual(pairs[-1], ("remote13", "remote14"))
        data = json.loads(tl.context(self.store, self.p, "new"))
        self.assertEqual(len(data["直近の質問と回答"]), 5)
        self.assertEqual(data["直近の質問と回答"][0], ["remote5", "remote6"])

    def test_summary(self):
        self.fill(16)

        class Response:
            def post(self, *args, **kw):
                return self

            async def __aenter__(self):
                return self

            async def __aexit__(self, *args):
                pass

            def raise_for_status(self):
                pass

            async def json(self):
                return {"choices": [{"message": {"content": "旅先は京都"}}]}

        asyncio.run(tl.summarize(self.store, Response(), self.p))
        self.assertIn("京都", tl.context(self.store, self.p, "new"))
        self.p["summarize"] = False
        self.assertNotIn("京都", tl.context(self.store, self.p, "new"))
