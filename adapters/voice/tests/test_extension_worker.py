"""Offline wire checks for the trusted host's disposable worker."""
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

WORKER = Path(__file__).resolve().parents[1] / "brownie_voice/extension_worker.py"
SDK = os.environ.get("BROWNIE_MCP_PYTHON")


class Worker(unittest.TestCase):
    def test_invalid_input(self):
        result = subprocess.run(
            [sys.executable, "-IB", str(WORKER)], input=b"{",
            capture_output=True, timeout=10, check=False,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(result.stdout)
        self.assertEqual(result.stderr.strip(), b"JSONDecodeError")

    @unittest.skipUnless(SDK, "set BROWNIE_MCP_PYTHON to the isolated SDK interpreter")
    def test_local_mcp(self):
        def request(op, **payload):
            req = dict(kind="mcp", op=op, argv=[SDK, "-IB", str(WORKER), "demo"], **payload)
            return json.loads(subprocess.run(
                [SDK, "-IB", str(WORKER)], input=json.dumps(req).encode(),
                capture_output=True, timeout=30, check=True,
            ).stdout)

        tool, = request("probe")
        self.assertEqual(tool["name"], "local_calendar")
        self.assertEqual(set(tool["inputSchema"]["required"]), {"year", "month"})
        result = request("call", tool=tool["name"], args={"year": 2026, "month": 12})
        self.assertIn("December 2026", result)


if __name__ == "__main__":
    unittest.main()
