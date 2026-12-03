"""Self-test for .githooks/pre-push: it must scan every pushed ref, not only the checked-out one.

Needs gitleaks (GITLEAKS_BIN or on PATH); skipped otherwise.
"""

import os
import random
import shutil
import string
import subprocess
import tempfile
import unittest
from pathlib import Path

# Git hooks export GIT_DIR, GIT_INDEX_FILE and friends. Left in place, the throwaway repositories these
# tests create would act on the repository running the hook instead (its index, branch and config).
for _var in [k for k in os.environ if k.startswith("GIT_")]:
    del os.environ[_var]

ROOT = Path(__file__).resolve().parents[2]
GITLEAKS = os.environ.get("GITLEAKS_BIN") or shutil.which("gitleaks")
ZERO = "0" * 40


@unittest.skipUnless(GITLEAKS, "gitleaks not available (set GITLEAKS_BIN)")
class PrePush(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = self.tmp.name
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.com")
        self.git("config", "user.name", "test")
        shutil.copytree(ROOT / ".githooks", Path(self.repo, ".githooks"))
        shutil.copytree(
            ROOT / ".github",
            Path(self.repo, ".github"),
            ignore=shutil.ignore_patterns("__pycache__"),
        )
        Path(self.repo, "README.md").write_text("clean\n")
        self.git("add", ".")
        self.git("commit", "-q", "-m", "clean base")
        self.clean = self.git("rev-parse", "HEAD")
        rng = random.Random(11)
        key = "".join(
            rng.choice(string.ascii_letters + string.digits) for _ in range(40)
        )
        self.git("switch", "-q", "-c", "candidate")
        Path(self.repo, "settings.env").write_text(
            "dashboard_api_key = " + '"' + key + '"' + "\n"
        )
        self.git("add", ".")
        self.git("commit", "-q", "-m", "planted key")
        self.bad = self.git("rev-parse", "HEAD")
        self.git("switch", "-q", "main")  # the bad commit is not checked out

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args):
        return subprocess.run(
            ["git", *args], cwd=self.repo, check=True, capture_output=True, text=True
        ).stdout.strip()

    def push(self, *refs):
        stdin = "".join(
            f"refs/heads/{name} {sha} refs/heads/{name} {ZERO}\n" for name, sha in refs
        )
        env = dict(
            os.environ,
            DEN_DASH_HOOK_SELFTESTS="0",
            PATH=str(Path(GITLEAKS).parent) + os.pathsep + os.environ["PATH"],
        )
        return subprocess.run(
            [
                "bash",
                ".githooks/pre-push",
                "origin",
                "https://example.com/den-dash.git",
            ],
            cwd=self.repo,
            input=stdin,
            env=env,
            capture_output=True,
            text=True,
        )

    def test_clean_ref_passes(self):
        r = self.push(("main", self.clean))
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_ref_that_is_not_checked_out_is_scanned(self):
        r = self.push(("candidate", self.bad))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("secret scan", r.stderr)

    def test_any_bad_ref_among_several_fails(self):
        r = self.push(("main", self.clean), ("candidate", self.bad))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)


if __name__ == "__main__":
    unittest.main()
