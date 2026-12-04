"""Checks for packaging/measure-memory.py, the Raspberry Pi memory measurement (docs/operations.md). Run with the
other self-tests:

    python3 -m unittest discover -s .github/scripts -p 'test_*.py'

Starts a stand-in Den Dash and a stand-in browser (a shell named chromium with two children) and measures them
with a short settle. Linux only (reads /proc); skipped elsewhere. CI's memory-arm64 job also runs the script
against the real server.
"""

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "packaging" / "measure-memory.py"
SLEEP = shutil.which("sleep")
SH = shutil.which("sh")


@unittest.skipUnless(
    Path("/proc/self/smaps_rollup").exists() and SLEEP and SH,
    "needs Linux /proc/PID/smaps_rollup, sleep and sh",
)
class MeasureMemoryTest(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.procs = []
        # Names unlikely to clash with anything else on the machine, so the test can't measure a real browser.
        self.server = self.tmp / "den-dash"
        shutil.copy(SLEEP, self.server)
        self.browser = self.tmp / "dd-test-browser"
        shutil.copy(SH, self.browser)

    def tearDown(self):
        for p in self.procs:
            # The whole group: the stand-in browser's children too, or they would outlive the test.
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.wait()

    def start(self, *argv):
        p = subprocess.Popen(argv, start_new_session=True)
        self.procs.append(p)
        return p

    def start_browser(self):
        p = self.start(str(self.browser), "-c", "sleep 60 & sleep 60 & wait")
        deadline = time.time() + 10
        while time.time() < deadline:
            kids = Path(f"/proc/{p.pid}/task/{p.pid}/children").read_text().split()
            if len(kids) == 2:
                return p
            time.sleep(0.05)
        self.fail("the stand-in browser did not start its children")

    def run_script(self, *extra):
        out = self.tmp / "out.json"
        r = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--settle",
                "0",
                "--interval",
                "0.2",
                "--readings",
                "2",
                "--json",
                str(out),
            ]
            + list(extra),
            capture_output=True,
            text=True,
            timeout=60,
        )
        return r, out

    def test_measures_server_and_whole_browser_tree(self):
        server = self.start(str(self.server), "60")
        self.start_browser()
        r, out = self.run_script(
            "--server-pid", str(server.pid), "--browser", "dd-test-browser"
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        result = json.loads(out.read_text())
        self.assertEqual(result["format"], "den-dash/memory@1")
        self.assertEqual(
            result["browser_processes"], 3
        )  # the shell and its two children
        self.assertEqual(len(result["readings"]), 2)
        self.assertGreater(result["server_pss_mib"], 0)
        self.assertGreater(result["browser_pss_mib"], 0)
        self.assertGreater(result["mem_available_mib"], 0)
        self.assertIn(result["pass"], (True, False))
        self.assertEqual(r.stdout.count("\n"), 1, r.stdout)  # one result line
        self.assertIn("PASS" if result["pass"] else "FAIL", r.stdout)

    def test_prints_nothing_identifying(self):
        server = self.start(str(self.server), "60")
        self.start_browser()
        r, out = self.run_script(
            "--server-pid", str(server.pid), "--browser", "dd-test-browser"
        )
        self.assertEqual(r.returncode, 0, r.stderr)
        host = os.uname().nodename
        if len(host) >= 4:  # a short name could appear by chance inside a number
            self.assertNotIn(host, r.stdout + r.stderr + out.read_text())

    def test_refuses_without_a_browser(self):
        server = self.start(str(self.server), "60")
        r, out = self.run_script(
            "--server-pid", str(server.pid), "--browser", "dd-test-none"
        )
        self.assertEqual(r.returncode, 2)
        self.assertIn("browser is not running", r.stderr)
        self.assertFalse(out.exists())

    def test_refuses_without_a_server(self):
        r, out = self.run_script("--server-pid", "999999999")
        self.assertEqual(r.returncode, 2)
        self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
