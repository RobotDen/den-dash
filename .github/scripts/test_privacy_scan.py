"""Self-test for privacy_scan.py. Run: python3 -m unittest discover -s .github/scripts -p 'test_*.py'

Private-looking values are assembled at run time, so this file passes the scan it tests.
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


# Git hooks export GIT_DIR, GIT_INDEX_FILE and friends. Left in place, the throwaway repositories these
# tests create would act on the repository running the hook instead (its index, branch and config).
for _var in [k for k in os.environ if k.startswith("GIT_")]:
    del os.environ[_var]

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import privacy_scan as ps  # noqa: E402

PRIVATE_IP = ".".join(["192", "168", "7", "23"])
PRIVATE_HOST = ".".join(["backup-nas01", "lan"])
PUBLIC_HOST = ".".join(["acme-widgets", "io"])


class ScanLine(unittest.TestCase):
    def count(self, text):
        return len(ps.scan_line(text))

    def test_documentation_values_pass(self):
        self.assertEqual(
            self.count(
                "see 192.0.2.10, 198.51.100.7/24 and dash.example.com, nas.example, a.test"
            ),
            0,
        )

    def test_canonical_block_names_pass(self):
        self.assertEqual(
            self.count(
                "blocks 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 100.64.0.0/10, fc00::/7"
            ),
            0,
        )

    def test_private_literals_fail(self):
        for octets in (
            ["10", "1", "2", "3"],
            ["172", "20", "1", "1"],
            ["100", "101", "1", "2"],
        ):
            self.assertEqual(self.count("x " + ".".join(octets)), 1, octets)
        self.assertEqual(self.count("x " + PRIVATE_IP), 1)
        self.assertEqual(self.count("ula " + "fd12:3456" + "::1"), 1)

    def test_hostnames(self):
        self.assertEqual(self.count(PUBLIC_HOST), 1)
        self.assertEqual(self.count(PRIVATE_HOST), 1)
        self.assertEqual(
            self.count(PRIVATE_HOST + ".txt"), 1
        )  # internal suffix mid-name
        self.assertEqual(
            self.count("notes-" + PRIVATE_HOST + ".md"), 1
        )  # glued after a separator
        self.assertEqual(self.count("x_" + PUBLIC_HOST), 1)
        self.assertEqual(
            self.count(
                "README.md src/main.rs privacy_scan.py run.sh subprocess.run(x)"
            ),
            0,
        )
        self.assertEqual(
            self.count("https://github.com/x http://www.apache.org/licenses/"), 0
        )

    def test_marker_exempts_ips_only(self):
        self.assertEqual(
            self.count(PRIVATE_IP + " # privacy-scan: allow-private-ip"), 0
        )
        self.assertEqual(
            self.count(PRIVATE_HOST + " # privacy-scan: allow-private-ip"), 1
        )

    def test_findings_never_contain_the_value(self):
        for v in (PRIVATE_IP, PRIVATE_HOST, PUBLIC_HOST):
            for problem in ps.scan_line("value " + v):
                self.assertNotIn(v, problem)

    def test_safe_path_and_annotation(self):
        p = "notes/" + PRIVATE_IP + "-" + PRIVATE_HOST + ".md"
        self.assertNotIn(PRIVATE_IP, ps.safe_path(p))
        self.assertNotIn(PRIVATE_HOST, ps.safe_path(p))
        self.assertEqual(ps.annotation("a%b\r\nc"), "a%25b%0D%0Ac")


class EndToEnd(unittest.TestCase):
    """A repository whose file names and contents hold private values: nothing raw may reach the output."""

    def run_scan(self, repo, *args):
        env = dict(os.environ, GITHUB_ACTIONS="true")
        return subprocess.run(
            [sys.executable, str(HERE / "privacy_scan.py"), *args],
            cwd=repo,
            env=env,
            capture_output=True,
            text=True,
        )

    def test_files_and_range_output_is_redacted(self):
        with tempfile.TemporaryDirectory() as repo:

            def git(*a):
                subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)

            git("init", "-q", "-b", "main")
            git("config", "user.email", "test@example.com")
            git("config", "user.name", "test")
            Path(repo, "start.txt").write_text("clean\n")
            git("add", ".")
            git("commit", "-q", "-m", "start")
            name = "notes-" + PRIVATE_IP + ".md"
            Path(repo, name).write_text("host " + PRIVATE_HOST + "\n")
            Path(repo, PRIVATE_HOST + ".txt").write_text("clean\n")
            git("add", ".")
            git("commit", "-q", "-m", "add " + PUBLIC_HOST)
            event = Path(repo, "event.json")
            event.write_text(
                json.dumps(
                    {
                        "pull_request": {
                            "title": "t " + PUBLIC_HOST,
                            "body": "b\n" + PRIVATE_IP,
                        }
                    }
                )
            )
            os.environ["GITHUB_EVENT_PATH"] = str(event)
            for args in (["--files"], ["--range", "HEAD~1..HEAD"], ["--pr-event"]):
                r = self.run_scan(repo, *args)
                out = r.stdout + r.stderr
                self.assertEqual(r.returncode, 1, args)
                self.assertIn("::error", out)
                for v in (PRIVATE_IP, PRIVATE_HOST, PUBLIC_HOST):
                    self.assertNotIn(v, out, (args, v))


if __name__ == "__main__":
    unittest.main()
