#!/usr/bin/env python3
"""A released CHANGELOG section must stay as it was released.

For every `## [X.Y.Z]` section whose tag vX.Y.Z exists, the section's text here must equal its text in
CHANGELOG.md at that tag. A merge can put a new entry inside a released section with no conflict to flag it
(it happened to 0.1.0-beta.4): this catches that, and names the lines that moved.

A deliberate correction to released notes is recorded in .github/changelog-corrections, one line per version:

    0.1.0-beta.2 <sha256 of the corrected section>   # why, in a few words

The section must then match that hash, so a later accidental change still fails. The check prints the hash to
use. Sections without a tag yet (the next release, being prepared) are not checked.

Usage: check_changelog.py [REPO_DIR]   (default: this repository). Needs the tags (`git fetch --tags`).
Standard library only.
"""

from __future__ import annotations

import difflib
import hashlib
import re
import subprocess
import sys
from pathlib import Path

SECTION = re.compile(r"^## \[([^\]]+)\]", re.M)
CORRECTIONS = ".github/changelog-corrections"


def git(repo: Path, *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        ["git", "-C", str(repo), *args], capture_output=True, text=True, check=False
    )


def sections(text: str) -> dict[str, str]:
    """Each `## [version]` section's text, up to the next one, without trailing blank lines."""
    found = list(SECTION.finditer(text))
    out = {}
    for i, m in enumerate(found):
        end = found[i + 1].start() if i + 1 < len(found) else len(text)
        out[m.group(1)] = text[m.start() : end].rstrip() + "\n"
    return out


def digest(section: str) -> str:
    return hashlib.sha256(section.encode()).hexdigest()


def corrections(repo: Path) -> dict[str, str]:
    path = repo / CORRECTIONS
    if not path.exists():
        return {}
    out = {}
    for line in path.read_text().splitlines():
        words = line.split("#", 1)[0].split()
        if len(words) >= 2:
            out[words[0]] = words[1]
    return out


def check(repo: Path) -> list[str]:
    return review(repo)[0]


def review(repo: Path) -> tuple[list[str], list[str], list[str]]:
    """The problems, the tags whose sections were compared, and the tags skipped (with why)."""
    here = sections((repo / "CHANGELOG.md").read_text(encoding="utf-8"))
    accepted = corrections(repo)
    tags = git(repo, "tag", "-l", "v*").stdout.split()
    problems, checked, skipped = [], [], []
    for tag in sorted(tags):
        version = tag[1:]
        at_tag = git(repo, "show", f"{tag}:CHANGELOG.md")
        if at_tag.returncode != 0:
            skipped.append(f"{tag} (no CHANGELOG.md at the tag)")
            continue
        released = sections(at_tag.stdout).get(version)
        if released is None:
            skipped.append(f"{tag} (its changelog has no [{version}] section)")
            continue
        checked.append(tag)
        now = here.get(version)
        if now is None:
            problems.append(
                f"[{version}] is released ({tag}) but its section is gone from CHANGELOG.md."
            )
            continue
        if now == released:
            continue
        if accepted.get(version) == digest(now):
            continue
        diff = [
            line
            for line in difflib.unified_diff(
                released.splitlines(), now.splitlines(), lineterm="", n=0
            )
            if line[:1] in "+-" and not line.startswith(("+++", "---"))
        ]
        problems.append(
            f"[{version}] differs from its release ({tag}):\n"
            + "\n".join(f"    {line}" for line in diff)
            + "\n  If these are new entries, move them to [Unreleased]: a merge can put them in a released"
            + " section without a conflict.\n"
            + "  If this is a deliberate correction to the released notes, "
            + ("replace its line in" if version in accepted else "add this line to")
            + f" {CORRECTIONS}:\n    {version} {digest(now)}   # why"
        )
    return problems, checked, skipped


def main(argv: list[str]) -> int:
    repo = Path(argv[0]) if argv else Path(__file__).resolve().parents[2]
    if not git(repo, "tag", "-l", "v*").stdout.split():
        print("check_changelog: no release tags here (fetch them: git fetch --tags)")
        return 1
    problems, checked, skipped = review(repo)
    for p in problems:
        print(p)
    for s in skipped:
        print(f"check_changelog: skipped {s}")
    print(
        f"check_changelog: {len(checked)} released section(s) checked, {len(problems)} changed"
    )
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
