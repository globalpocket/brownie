"""Temporary synthetic fixtures only."""
import json
import subprocess
import sys
import unittest
import wave
import zipfile
from pathlib import Path
from tempfile import TemporaryDirectory

from brownie_voice.documents import document


class Documents(unittest.TestCase):
    def test_text_and_office(self):
        with TemporaryDirectory() as root:
            path = Path(root) / "input"
            path.write_bytes("試験".encode("cp932"))
            self.assertEqual(document(path, "txt"), "試験")
            with zipfile.ZipFile(path, "w") as z:
                z.writestr("word/document.xml", '<p xmlns="doc"><t>本文</t></p>')
                z.writestr("ppt/slides/slide1.xml", '<p xmlns="ppt"><t>発表</t></p>')
                z.writestr("xl/worksheets/sheet1.xml",
                           '<s xmlns="sheet"><row><c r="B2"><v>42</v></c></row></s>')
            for ext, expected in (("docx", "本文"), ("xlsx", "B2=42"), ("pptx", "発表")):
                self.assertIn(expected, document(path, ext))
            with zipfile.ZipFile(path, "w") as z:
                z.writestr("word/document.xml", '<!DOCTYPE p><p/>')
            with self.assertRaises(ValueError):
                document(path, "docx")


@unittest.skipUnless(sys.platform == "darwin", "AVFoundation requires macOS")
class Native(unittest.TestCase):
    def test_audio(self):
        with TemporaryDirectory() as root:
            helper = Path(root) / "media"
            src = Path(__file__).resolve().parents[1] / "media.swift"
            subprocess.run(["swiftc", src, "-o", helper], check=True)
            path = Path(root) / "input.wav"
            with wave.open(str(path), "wb") as wav:
                wav.setparams((1, 2, 16000, 0, "NONE", ""))
                wav.writeframes(bytes(32000))
            info = json.loads(subprocess.check_output([helper, "info", path]))
            self.assertEqual(info, {"audio": True, "video": False, "duration": 1})
            pcm = subprocess.check_output([helper, "pcm", path, "0", "0.5"])
            self.assertEqual(len(pcm), 16000)
            path.write_bytes(b"invalid")
            self.assertNotEqual(subprocess.run([helper, "info", path]).returncode, 0)
