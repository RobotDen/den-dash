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


# Git hooks export GIT_DIR, GIT_INDEX_FILE and friends. Left in place, the throwaway repositories these
# tests create would act on the repository running the hook instead (its index, branch and config).
for _var in [k for k in os.environ if k.startswith("GIT_")]:
    del os.environ[_var]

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

    def _repo_with(self, repo, files):
        def git(*a):
            subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)

        git("init", "-q", "-b", "main")
        git("config", "user.email", "test@example.com")
        git("config", "user.name", "test")
        for name, text in files.items():
            Path(repo, name).write_text(text)
        git("add", ".")
        git("commit", "-q", "-m", "fixture")

    def _scan(self, repo):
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
        return r.returncode, r.stdout + r.stderr

    def test_gitleaks_error_output_is_withheld(self):
        # An invalid repository config makes gitleaks fail and quote it; that must not be printed.
        cfg = '[[rules]]\nid = "x"\nregex = \'(' + PRIVATE_HOST + "'\n"
        with tempfile.TemporaryDirectory() as repo:
            self._repo_with(repo, {".gitleaks.toml": cfg, "README.md": "clean\n"})
            code, out = self._scan(repo)
            self.assertNotIn(code, (0, 1), out)
            self.assertIn("withheld", out)
            self.assertNotIn(PRIVATE_HOST, out)

    def test_custom_rule_id_is_redacted(self):
        # A repository can name its own rules; a private name in a rule id must not reach the log.
        rule_id = "rule-" + PRIVATE_HOST
        cfg = (
            "[extend]\nuseDefault = true\n\n[[rules]]\n"
            + 'id = "'
            + rule_id
            + '"\n'
            + "regex = '''zz-planted-[0-9]{6}'''\n"
        )
        with tempfile.TemporaryDirectory() as repo:
            self._repo_with(
                repo,
                {".gitleaks.toml": cfg, "notes.txt": "token zz-planted-" + "123456\n"},
            )
            code, out = self._scan(repo)
            self.assertEqual(code, 1, out)
            self.assertIn("::error title=secret-scan::", out)
            self.assertNotIn(PRIVATE_HOST, out)

    def test_log_opts_scans_a_ref_that_is_not_checked_out(self):
        rng = random.Random(5)
        key = "".join(
            rng.choice(string.ascii_letters + string.digits) for _ in range(40)
        )
        with tempfile.TemporaryDirectory() as repo:
            self._repo_with(repo, {"README.md": "clean\n"})

            def git(*a):
                subprocess.run(["git", *a], cwd=repo, check=True, capture_output=True)

            git("switch", "-q", "-c", "candidate")
            Path(repo, "settings.env").write_text(
                "dashboard_api_key = " + '"' + key + '"' + "\n"
            )
            git("add", ".")
            git("commit", "-q", "-m", "planted")
            git("switch", "-q", "main")
            base = [
                sys.executable,
                str(HERE / "secret_scan.py"),
                "--gitleaks",
                GITLEAKS,
                "--repo",
                repo,
            ]
            head = subprocess.run(base, capture_output=True, text=True)
            self.assertEqual(head.returncode, 0, head.stdout + head.stderr)
            cand = subprocess.run(
                base + ["--log-opts", "candidate"], capture_output=True, text=True
            )
            self.assertEqual(cand.returncode, 1, cand.stdout + cand.stderr)
            self.assertNotIn(key, cand.stdout + cand.stderr)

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
