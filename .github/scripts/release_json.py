#!/usr/bin/env python3
"""The release's own facts for the updater (ADR 0009): release.json, written next to the other assets.

    release_json.py VERSION [--out FILE]   write {"version", "schema", "steps"} for VERSION (stdout if no --out)
    release_json.py --check-newest         the newest CHANGELOG section, if it has no tag yet (a release being
                                           prepared), must say its Steps line

- version: VERSION, which must have a `## [VERSION]` section in CHANGELOG.md.
- schema: the database version this release leaves: the length of `MIGRATIONS` in src/store.rs.
- steps: null when the section's "**Steps for whoever runs Den Dash:**" line says "none" (or "none required", and
  whatever follows); otherwise that paragraph, or the list right under an empty line, as Markdown.

A section without the Steps line is an error, so a release can't leave the operator's steps out by accident.
Standard library only.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

LABEL = "**Steps for whoever runs Den Dash:**"
SECTION = re.compile(r"^## \[([^\]]+)\]", re.M)
MIGRATIONS = re.compile(r"^const MIGRATIONS: \[&str; (\d+)\] = \[", re.M)
# The only ways to say "no steps", as the whole Steps paragraph (its lines joined, spaces collapsed, the first
# letter in either case). Anything else is steps, so the release is held: an updater that can't tell must not
# install with nobody there (ADR 0009).
NONE = frozenset(
    {
        "none",
        "none.",
        "none required",
        "none required.",
        "none required. Nothing to do on a kiosk, and nothing in Home Assistant.",
    }
)


class ReleaseError(Exception):
    pass


def section(changelog: str, version: str) -> str:
    """The text of `## [version]`, up to the next section."""
    found = list(SECTION.finditer(changelog))
    for i, m in enumerate(found):
        if m.group(1) == version:
            end = found[i + 1].start() if i + 1 < len(found) else len(changelog)
            return changelog[m.end() : end]
    raise ReleaseError(f"CHANGELOG.md has no section for {version}")


def steps(text: str) -> str | None:
    """None when the Steps paragraph is exactly one of NONE; else that paragraph (or the list under an empty
    label), as Markdown."""
    lines = text.splitlines()
    for i, line in enumerate(lines):
        if line.startswith(LABEL):
            break
    else:
        raise ReleaseError(f'the notes have no "{LABEL}" line')
    rest = lines[i][len(LABEL) :].strip()
    block = [rest] if rest else []
    j = i + 1
    if not rest:
        # An empty label: the list right under it (after a blank line). Anything else there is
        # the next paragraph of the notes, not steps.
        while j < len(lines) and not lines[j].strip():
            j += 1
        if j >= len(lines) or not lines[j].lstrip().startswith(("- ", "* ")):
            raise ReleaseError(
                'the Steps line says nothing: write "none required." or the steps'
            )
    while j < len(lines) and lines[j].strip():
        block.append(lines[j].rstrip())
        j += 1
    out = "\n".join(block).strip()
    if not out:
        raise ReleaseError(
            'the Steps line says nothing: write "none required." or the steps'
        )
    said = " ".join(out.split())
    if said[:1].lower() + said[1:] in NONE:
        return None
    return out


def schema(store_rs: str) -> int:
    m = MIGRATIONS.search(store_rs)
    if not m:
        raise ReleaseError("src/store.rs has no const MIGRATIONS: [&str; N]")
    return int(m.group(1))


def release(repo: Path, version: str) -> dict:
    changelog = (repo / "CHANGELOG.md").read_text()
    return {
        "version": version,
        "schema": schema((repo / "src/store.rs").read_text()),
        "steps": steps(section(changelog, version)),
    }


def newest_untagged(repo: Path) -> str | None:
    """The newest version section, if its tag doesn't exist yet."""
    changelog = (repo / "CHANGELOG.md").read_text()
    versions = [v for v in SECTION.findall(changelog) if v != "Unreleased"]
    if not versions:
        return None
    tag = subprocess.run(
        [
            "git",
            "-C",
            str(repo),
            "rev-parse",
            "-q",
            "--verify",
            f"refs/tags/v{versions[0]}",
        ],
        capture_output=True,
        check=False,
    )
    return None if tag.returncode == 0 else versions[0]


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("version", nargs="?")
    p.add_argument("--out")
    p.add_argument("--check-newest", action="store_true")
    p.add_argument("--repo", default=".")
    a = p.parse_args(argv)
    repo = Path(a.repo)
    try:
        if a.check_newest:
            v = newest_untagged(repo)
            if v is None:
                print("release_json: no release being prepared")
                return 0
            r = release(repo, v)
            print(
                f"release_json: {v} says its steps ({'none' if r['steps'] is None else 'some'})"
            )
            return 0
        if not a.version:
            p.error("give a VERSION or --check-newest")
        text = (
            json.dumps(release(repo, a.version.removeprefix("v")), ensure_ascii=False)
            + "\n"
        )
    except ReleaseError as e:
        print(f"release_json: {e}", file=sys.stderr)
        return 1
    if a.out:
        Path(a.out).write_text(text)
    else:
        sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
