#!/usr/bin/env python3
"""Run gitleaks over the history of the checked-out commit and print findings without leaking context.

gitleaks --redact masks the secret itself, but its verbose output still prints the file path and the
surrounding line, which can hold a private hostname or address. So gitleaks runs quietly with a JSON
report, its console output goes to a file that is never printed, and this script prints one line per
finding: the rule, the commit, the line number and the path with any private-looking part redacted
(the same redaction as privacy_scan.py). Exit status is gitleaks' own (1 = leaks found).

Usage: secret_scan.py --gitleaks PATH [--repo DIR] [--log-opts "REV-RANGE"]   (default: HEAD)
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from privacy_scan import annotation, safe_path  # noqa: E402


def run(gitleaks: str, repo: str, log_opts: str = "HEAD") -> int:
    in_ci = os.environ.get("GITHUB_ACTIONS") == "true"
    with tempfile.TemporaryDirectory() as tmp:
        report = Path(tmp, "report.json")
        console = Path(tmp, "console.log")
        with console.open("w") as out:
            status = subprocess.run(
                [
                    gitleaks,
                    "git",
                    "--redact",
                    "--no-banner",
                    "--no-color",
                    "--log-opts=" + log_opts,
                    "--report-format",
                    "json",
                    "--report-path",
                    str(report),
                    ".",
                ],
                cwd=repo,
                stdout=out,
                stderr=subprocess.STDOUT,
            ).returncode
        if status not in (0, 1) or not report.exists():
            # gitleaks itself failed (bad config, broken repo). Its message can quote the repository's
            # own config or paths, so it is not printed here: rerun the scan locally to see it.
            print(
                f"secret-scan: gitleaks exited {status} without a report; its output is withheld "
                "from this log. To see it, run gitleaks directly in your own checkout: gitleaks git --redact .",
                file=sys.stderr,
            )
            return status or 2
        findings = json.loads(report.read_text() or "[]")
    for f in findings:
        # Every field shown can come from the repository (a custom rule id in .gitleaks.toml, a path),
        # so each one is redacted the same way as a path.
        rule = safe_path(str(f.get("RuleID", "secret")))
        commit = "".join(
            ch for ch in str(f.get("Commit", ""))[:12] if ch in "0123456789abcdef"
        )
        line_no = f.get("StartLine", "?")
        line = (
            f"{safe_path(str(f.get('File', '?')))}:{line_no if isinstance(line_no, int) else '?'}: "
            f"{rule} in commit {commit} (value withheld)"
        )
        print(f"::error title=secret-scan::{annotation(line)}" if in_ci else line)
    if findings:
        print(
            f"secret-scan: {len(findings)} finding(s). Rotate a real secret first; see CONTRIBUTING.md.",
            file=sys.stderr,
        )
    else:
        print("secret-scan: clean", file=sys.stderr)
    return status


def main() -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("--gitleaks", required=True, help="path to the gitleaks binary")
    ap.add_argument(
        "--repo", default=".", help="repository to scan (default: current directory)"
    )
    ap.add_argument(
        "--log-opts",
        default="HEAD",
        help='git log options naming the commits to scan, e.g. "A..B" (default: HEAD, its whole history)',
    )
    args = ap.parse_args()
    return run(args.gitleaks, args.repo, args.log_opts)


if __name__ == "__main__":
    sys.exit(main())
