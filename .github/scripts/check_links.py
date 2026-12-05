#!/usr/bin/env python3
"""Check the relative links in the repository's Markdown: every linked file exists, and every #anchor names a
heading in it (GitHub's anchor rules). Links to other sites are not fetched.

Usage: check_links.py [FILE_OR_DIR ...]   (default: README.md, CONTRIBUTING.md, CHANGELOG.md and docs/)

Prints each broken link as file:line and exits 1 if there are any. Standard library only.

Not covered, since the docs don't use them: reference-style links ([text][ref] with a [ref]: line), setext
headings (underlined with === or ---), _emphasis_ inside a heading (GitHub drops the underscores from the anchor;
this keeps them), and a ``` line inside a ~~~ fence.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

LINK = re.compile(r"!?\[(?:[^\]\\]|\\.)*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)")
HEADING = re.compile(r"^(#{1,6})\s+(.*?)\s*#*\s*$")
FENCE = re.compile(r"^\s*(```|~~~)")
INLINE_CODE = re.compile(r"`[^`]*`")


def slug(heading: str) -> str:
    """GitHub's anchor for a heading: lower case, markup and punctuation dropped, spaces to hyphens."""
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading)  # a link's text
    text = text.replace("`", "").lower()
    text = re.sub(r"[^\w\- ]", "", text)
    return text.replace(" ", "-")


def lines_outside_code(path: Path) -> list[tuple[int, str]]:
    out, fenced = [], False
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if FENCE.match(line):
            fenced = not fenced
            continue
        if not fenced:
            out.append((n, line))
    return out


def anchors(path: Path, cache: dict[Path, set[str]]) -> set[str]:
    if path not in cache:
        seen: dict[str, int] = {}
        found = set()
        for _, line in lines_outside_code(path):
            m = HEADING.match(line)
            if not m:
                continue
            base = slug(m.group(2))
            n = seen.get(base, 0)
            seen[base] = n + 1
            found.add(base if n == 0 else f"{base}-{n}")
        cache[path] = found
    return cache[path]


def check(files: list[Path], root: Path) -> list[str]:
    problems, cache = [], {}
    for f in files:
        for n, line in lines_outside_code(f):
            for target in LINK.findall(INLINE_CODE.sub("", line)):
                if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I):
                    continue  # another site, or mailto:
                path_part, _, anchor = target.partition("#")
                dest = (f.parent / path_part).resolve() if path_part else f
                where = f"{f.relative_to(root)}:{n}"
                if not dest.exists():
                    problems.append(f"{where}: {target}: no such file")
                elif (
                    anchor
                    and dest.suffix == ".md"
                    and anchor.lower() not in anchors(dest, cache)
                ):
                    problems.append(f"{where}: {target}: no heading for #{anchor}")
    return problems


def main(argv: list[str]) -> int:
    root = Path(__file__).resolve().parents[2]
    given = [Path(a) for a in argv] or [
        root / p for p in ("README.md", "CONTRIBUTING.md", "CHANGELOG.md", "docs")
    ]
    files = sorted(
        {p.resolve() for g in given for p in ([g] if g.is_file() else g.rglob("*.md"))}
    )
    problems = check(files, root)
    for p in problems:
        print(p)
    print(f"check_links: {len(files)} files, {len(problems)} broken link(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
