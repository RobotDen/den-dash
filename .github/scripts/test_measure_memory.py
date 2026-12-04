"""tools/measure_memory.py against stand-in processes: a "den-dash" and a small "browser" tree.

The stand-ins are copies of `sleep` under those names, so /proc/<pid>/comm says what the script
looks for. Linux only, like the script.
"""

from __future__ import annotations

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location(
    "measure_memory", ROOT / "tools" / "measure_memory.py"
)
mm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mm)

# A name nothing else on a machine uses, so a real browser isn't counted.
BROWSER = "dd-test-browse"


@unittest.skipUnless(sys.platform.startswith("linux"), "reads /proc")
class MeasureMemory(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        t = Path(self.tmp.name)
        sleep = shutil.which("sleep")
        shutil.copy(sleep, t / "den-dash")
        shutil.copy(sleep, t / BROWSER)
        self.procs = [subprocess.Popen([str(t / "den-dash"), "300"])]
        # A browser is several processes: a parent and its children, all with its name.
        script = t / "tree.sh"
        script.write_text(
            f'"{t / BROWSER}" 300 & "{t / BROWSER}" 300 & exec "{t / BROWSER}" 300\n'
        )
        self.procs.append(subprocess.Popen(["sh", str(script)]))
        deadline = time.time() + 5
        while len(mm.pids_named([BROWSER])) < 3 and time.time() < deadline:
            time.sleep(0.05)

    def tearDown(self):
        for p in mm.pids_named([BROWSER]) + [self.procs[0].pid]:
            try:
                subprocess.run(["kill", str(p)], check=False)
            except OSError:
                pass
        for p in self.procs:
            p.wait(timeout=5)
        self.tmp.cleanup()

    def test_measures_den_dash_and_the_whole_browser_by_pss(self):
        out = Path(self.tmp.name) / "result.json"
        code = mm.main(
            [
                "--settle",
                "0",
                "--interval",
                "0.05",
                "--readings",
                "3",
                "--den-dash-pid",
                str(self.procs[0].pid),
                "--browser",
                BROWSER,
                "--json",
                str(out),
            ]
        )
        r = json.loads(out.read_text())
        self.assertEqual(code, 0 if r["pass"] else 1)
        self.assertEqual(len(r["readings"]), 3)
        for reading in r["readings"]:
            self.assertEqual(reading["browser_processes"], 3)
            self.assertGreater(reading["den_dash_pss_kib"], 0)
            self.assertGreater(reading["browser_pss_kib"], reading["den_dash_pss_kib"])
        self.assertEqual(
            r["highest"]["den_dash_pss_kib"],
            max(x["den_dash_pss_kib"] for x in r["readings"]),
        )
        self.assertEqual(
            r["highest"]["mem_available_kib"],
            min(x["mem_available_kib"] for x in r["readings"]),
        )
        # Nothing identifying: only numbers, the method and the architecture.
        self.assertEqual(
            set(r),
            {
                "method",
                "arch",
                "settle_seconds",
                "interval_seconds",
                "readings",
                "highest",
                "limits",
                "pass",
            },
        )

    def test_finds_den_dash_by_name_and_refuses_to_guess_between_two(self):
        self.assertIn(self.procs[0].pid, mm.pids_named(["den-dash"]))
        if len(mm.pids_named(["den-dash"])) == 1:
            second = subprocess.Popen([str(Path(self.tmp.name) / "den-dash"), "300"])
            try:
                with self.assertRaises(SystemExit) as e:
                    mm.main(
                        [
                            "--settle",
                            "0",
                            "--readings",
                            "1",
                            "--browser",
                            BROWSER,
                            "--json",
                            str(Path(self.tmp.name) / "x.json"),
                        ]
                    )
                self.assertIn("--den-dash-pid", str(e.exception))
            finally:
                second.kill()
                second.wait()

    def test_a_den_dash_that_is_not_running_is_said_so(self):
        with self.assertRaises(SystemExit):
            mm.main(
                ["--den-dash-pid", "999999999", "--settle", "0", "--json", "/dev/null"]
            )


if __name__ == "__main__":
    unittest.main()
