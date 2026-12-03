"""Self-test for secret_scan.py: a real gitleaks run must not print private context.

Needs gitleaks: set GITLEAKS_BIN (CI does) or have gitleaks on PATH; otherwise the test is skipped.
Private-looking values and the fake key are assembled at run time, so this file passes both scans.
"""

import os
import random
import shutil
import string
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
GITLEAKS = os.environ.get("GITLEAKS_BIN") or shutil.which("gitleaks")

PRIVATE_IP = ".".join(["10", "20", "30", "40"])
PRIVATE_HOST = ".".join(["vault-box", "lan"])


@unittest.skipUnless(GITLEAKS, "gitleaks not available (set GITLEAKS_BIN)")
class SecretScanOutput(unittest.TestCase):
    def test_findings_are_reported_without_context(self):
        rng = random.Random(7)
        key = "".join(
            rng.choice(string.ascii_letters + string.digits) for _ in range(40)
        )
        with tempfile.TemporaryDirectory() as repo:

            def git(*a):
                subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)

            git("init", "-q", "-b", "main")
            git("config", "user.email", "test@example.com")
            git("config", "user.name", "test")
            name = "notes-" + PRIVATE_HOST + ".env"
            Path(repo, name).write_text(
                "dashboard_api_key = " + '"' + key + '"' + "  # on " + PRIVATE_IP + "\n"
            )
            git("add", ".")
            git("commit", "-q", "-m", "plant")
            env = dict(os.environ, GITHUB_ACTIONS="true")
            r = subprocess.run(
                [
                    sys.executable,
                    str(HERE / "secret_scan.py"),
                    "--gitleaks",
                    GITLEAKS,
                    "--repo",
                    repo,
                ],
                env=env,
                capture_output=True,
                text=True,
            )
            out = r.stdout + r.stderr
            self.assertEqual(r.returncode, 1, out)
            self.assertIn("::error title=secret-scan::", out)
            for raw in (key, PRIVATE_HOST, PRIVATE_IP):
                self.assertNotIn(raw, out)

    def test_clean_repo_passes(self):
        with tempfile.TemporaryDirectory() as repo:
            subprocess.run(["git", "init", "-q", "-b", "main"], cwd=repo, check=True)
            Path(repo, "README.md").write_text("clean\n")
            subprocess.run(["git", "add", "."], cwd=repo, check=True)
            subprocess.run(
                [
                    "git",
                    "-c",
                    "user.email=test@example.com",
                    "-c",
                    "user.name=test",
                    "commit",
                    "-q",
                    "-m",
                    "c",
                ],
                cwd=repo,
                check=True,
            )
            r = subprocess.run(
                [
                    sys.executable,
                    str(HERE / "secret_scan.py"),
                    "--gitleaks",
                    GITLEAKS,
                    "--repo",
                    repo,
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


if __name__ == "__main__":
    unittest.main()
