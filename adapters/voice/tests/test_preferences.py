"""Synthetic configuration and lifecycle tests, with no real credentials."""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from brownie_voice import model_manager as models
from brownie_voice import preferences as p


class Settings(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = self.root = Path(tmp.name).resolve()
        m = patch.multiple(p, HOME=root, PATH=root / "active.json")
        m.start()
        self.addCleanup(m.stop)

    def test_defaults(self):
        self.assertEqual(p.validate(p.get()), p.DEFAULT)

    def test_invalid(self):
        for key, value in [
            ("uses", True),
            ("deadline", -1),
            ("tokens", 8192),
            ("temp", float("nan")),
            ("model", "../tmp"),
            ("readings", "a=<s>"),
            ("persona", "\n"),
            ("remote_write_file", "許可"),
            ("local_skill_manage", "許可"),
            ("token", "secret"),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                p.validate(dict(p.DEFAULT, **{key: value}))

    def test_version(self):
        p.commit(dict(p.get(), idle=90), 0)
        self.assertEqual(p.get()["idle"], 90)
        self.assertEqual(
            json.loads((p.HOME / "versions/000000000.json").read_text())["values"]["idle"], 30
        )
        self.assertFalse(p.PATH.stat().st_mode & 0o077)
        with self.assertRaises(ValueError):
            p.commit(p.get(), 0)

    def test_profiles(self):
        p.commit(dict(p.get(), model="other", ctx=16384), 0)
        self.assertEqual(p.current()["profiles"]["gemma"]["ctx"], 8192)
        self.assertEqual(p.current()["profiles"]["other"]["ctx"], 16384)

    def test_link(self):
        p.PATH.symlink_to(self.root / "other")
        with self.assertRaises(ValueError):
            p.atomic(p.PATH, {})

    def test_shards(self):
        self.assertEqual(len(models.split("x-00001-of-00003.gguf")), 3)
        self.assertEqual(models.split("x-00002-of-00003.gguf"), [])
        self.assertFalse(models.split("x-00001-of-99999.gguf"))

    def test_inventory(self):
        folder = self.root / "models"
        folder.mkdir()
        (folder / "x-00001-of-00002.gguf").write_bytes(b"GGUF")
        (folder / "x.gguf").symlink_to("/etc/hosts")
        with patch.multiple(models, ROOT=self.root, DEST=self.root / "extra"):
            self.assertFalse(any(r["valid"] for r in models.inventory()))
            (folder / "x-00002-of-00002.gguf").write_bytes(b"GGUF")
            self.assertEqual(sum(r["valid"] for r in models.inventory()), 1)

    def test_hf_only(self):
        self.assertEqual(
            models.repo_id("https://huggingface.co/owner/repo/blob/main/foo.gguf"), "owner/repo"
        )
        for u in [
            "http://huggingface.co/a/b",
            "https://other.invalid/a/b",
            "owner/..",
            "foo/a?b",
            "/tmp/evil",
            "https://huggingface.co@other.invalid/a/b",
        ]:
            with self.assertRaises(ValueError):
                models.repo_id(u)

    def test_local_import(self):
        down = self.root / "Downloads"
        down.mkdir()
        (down / "a.gguf").write_bytes(b"GGUF" + bytes(10))
        with (
            patch.object(Path, "home", return_value=self.root),
            patch.object(models, "DEST", self.root / "managed"),
        ):
            with self.assertRaises(ValueError):
                models.import_local("../a.gguf")
            models.import_local("a.gguf")
            self.assertEqual(
                next(models.DEST.glob("*/a.gguf")).read_bytes(), (down / "a.gguf").read_bytes()
            )
            with self.assertRaises(ValueError):
                models.import_local("a.gguf")
