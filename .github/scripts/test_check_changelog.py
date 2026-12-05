"""Self-test for check_changelog.py, in a throwaway git repository."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import check_changelog  # noqa: E402

RELEASED = """# Changelog

## [Unreleased]

## [1.1.0] - 2026-01-02

### Added

- A feature.

## [1.0.0] - 2026-01-01

- The first release.
"""


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        [
            "git",
            "-C",
            str(repo),
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            *args,
        ],
        check=True,
        capture_output=True,
    )


class Released(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self.tmp.name)
        git(self.repo, "init", "-q")
        (self.repo / "CHANGELOG.md").write_text(RELEASED)
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "-m", "release")
        git(self.repo, "tag", "v1.0.0")
        git(self.repo, "tag", "v1.1.0")

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, text: str) -> None:
        (self.repo / "CHANGELOG.md").write_text(text)

    def test_unchanged_and_new_unreleased_entries_pass(self):
        self.write(
            RELEASED.replace(
                "## [Unreleased]\n", "## [Unreleased]\n\n- Something new.\n"
            )
        )
        self.assertEqual(check_changelog.check(self.repo), [])

    def test_an_entry_merged_into_a_released_section_is_named(self):
        # What happened to 0.1.0-beta.4: a new entry inside a released section.
        self.write(
            RELEASED.replace("- A feature.\n", "- A feature.\n- Merged in later.\n")
        )
        problems = check_changelog.check(self.repo)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("[1.1.0] differs", problems[0])
        self.assertIn("+- Merged in later.", problems[0])
        self.assertIn("move them to [Unreleased]", problems[0])

    def test_a_recorded_correction_passes_and_a_later_change_fails(self):
        corrected = RELEASED.replace(
            "- The first release.", "- The first release, corrected."
        )
        self.write(corrected)
        section = check_changelog.sections(corrected)["1.0.0"]
        (self.repo / ".github").mkdir()
        (self.repo / ".github/changelog-corrections").write_text(
            f"# comment\n1.0.0 {check_changelog.digest(section)}   # why\n"
        )
        self.assertEqual(check_changelog.check(self.repo), [])
        self.write(corrected.replace("corrected.", "corrected again."))
        self.assertEqual(len(check_changelog.check(self.repo)), 1)

    def test_a_section_without_a_tag_is_not_checked_and_a_removed_one_is(self):
        self.write(
            RELEASED.replace(
                "## [Unreleased]\n",
                "## [Unreleased]\n\n## [1.2.0] - 2026-01-03\n\n- Next.\n",
            )
        )
        self.assertEqual(check_changelog.check(self.repo), [])
        start = RELEASED.index("## [1.0.0]")
        self.write(RELEASED[:start])
        problems = check_changelog.check(self.repo)
        self.assertTrue(any("section is gone" in p for p in problems), problems)

    def test_trailing_blank_lines_dont_count(self):
        self.write(RELEASED + "\n\n")
        self.assertEqual(check_changelog.check(self.repo), [])


if __name__ == "__main__":
    unittest.main()
