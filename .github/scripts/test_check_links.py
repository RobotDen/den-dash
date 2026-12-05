"""Self-test for check_links.py: GitHub's anchor rules, and planted broken links are found."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import check_links  # noqa: E402


class Slug(unittest.TestCase):
    def test_github_anchor_rules(self):
        cases = {
            "3. Sound": "3-sound",
            "Memory on a Raspberry Pi (D25)": "memory-on-a-raspberry-pi-d25",
            "Editing it on Settings → Household": "editing-it-on-settings--household",
            "The `chime` card": "the-chime-card",
            "Getting an admin code": "getting-an-admin-code",
        }
        for heading, want in cases.items():
            self.assertEqual(check_links.slug(heading), want, heading)


class Check(unittest.TestCase):
    def test_finds_a_missing_file_and_a_missing_heading_and_ignores_code(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "b.md").write_text("# Title\n\n## A part\n\n## A part\n")
            (root / "a.md").write_text(
                "[ok](b.md#a-part) [ok too](b.md#a-part-1) [site](https://example.com/x)\n"
                "[gone](missing.md) [no anchor](b.md#nowhere) [self](#here)\n"
                "`[in code](missing.md)`\n```\n[fenced](missing.md)\n```\n"
            )
            problems = check_links.check([root / "a.md"], root)
        self.assertEqual(len(problems), 3, problems)
        self.assertTrue(any("missing.md: no such file" in p for p in problems))
        self.assertTrue(any("#nowhere" in p for p in problems))
        self.assertTrue(any("#here" in p for p in problems))


if __name__ == "__main__":
    unittest.main()
