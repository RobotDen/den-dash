"""Tests for release_json.py (ADR 0009's release.json)."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import release_json as rj  # noqa: E402

REPO = Path(__file__).resolve().parents[2]


def notes(body: str) -> str:
    return f"# Changelog\n\n## [Unreleased]\n\n## [1.2.3] - 2027-01-02\n\nOne line.\n\n{body}\n\n## [1.2.2] - 2027-01-01\n\nOld.\n"


class Steps(unittest.TestCase):
    def steps(self, body):
        return rj.steps(rj.section(notes(body), "1.2.3"))

    def test_none_and_none_required_are_null(self):
        for line in [
            "**Steps for whoever runs Den Dash:** none.",
            "**Steps for whoever runs Den Dash:** none required.",
            "**Steps for whoever runs Den Dash:** None required. Nothing to do on a kiosk, and nothing in Home Assistant.",
            "**Steps for whoever runs Den Dash:** None required.",
            "**Steps for whoever runs Den Dash:** none",
            # The same words over two lines.
            "**Steps for whoever runs Den Dash:** none required. Nothing to do on a kiosk,\nand nothing in Home Assistant.",
        ]:
            self.assertIsNone(self.steps(line), line)

    def test_anything_but_the_exact_none_is_steps(self):
        # Fails closed: each of these carries a step, or might, so the release is held.
        for line in [
            "**Steps for whoever runs Den Dash:** none required, but on a kiosk Pi run kiosk-setup.sh again.",
            "**Steps for whoever runs Den Dash:** None. On a kiosk, run kiosk-setup.sh again first.",
            "**Steps for whoever runs Den Dash:** none required.\nOn a kiosk Pi, run kiosk-setup.sh again, then restart.",
            "**Steps for whoever runs Den Dash:** None: except on a kiosk, where kiosk-setup.sh must run again.",
            "**Steps for whoever runs Den Dash:** none; re-pair every screen after the upgrade.",
            "**Steps for whoever runs Den Dash:** None required for Docker. On the one-line install, run den-dash-admin migrate first.",
            "**Steps for whoever runs Den Dash:** none required, on a kiosk or in Home Assistant.",
            "**Steps for whoever runs Den Dash:** NONE REQUIRED.",
        ]:
            got = self.steps(line)
            self.assertIsNotNone(got, line)
            self.assertEqual(
                " ".join(got.split()), " ".join(line.split("**", 2)[2].split()).strip()
            )

    def test_a_paragraph_is_kept(self):
        got = self.steps(
            "**Steps for whoever runs Den Dash:** run `kiosk-setup.sh` again on a kiosk Pi,\n"
            "then restart the desktop.\n\n**Upgrading:** later text."
        )
        self.assertEqual(
            got, "run `kiosk-setup.sh` again on a kiosk Pi,\nthen restart the desktop."
        )

    def test_a_list_under_an_empty_label_is_kept(self):
        got = self.steps(
            "**Steps for whoever runs Den Dash:**\n\n- **On a kiosk:** run it again.\n  Then restart.\n"
            "- **Nothing to do in Home Assistant.**\n\n**Upgrading:** later."
        )
        self.assertEqual(
            got,
            "- **On a kiosk:** run it again.\n  Then restart.\n- **Nothing to do in Home Assistant.**",
        )

    def test_a_word_that_starts_with_none_is_not_none(self):
        self.assertEqual(
            self.steps("**Steps for whoever runs Den Dash:** nonetheless, run it."),
            "nonetheless, run it.",
        )

    def test_a_missing_or_empty_line_is_an_error(self):
        with self.assertRaises(rj.ReleaseError):
            self.steps("No steps line here.")
        with self.assertRaises(rj.ReleaseError):
            self.steps("**Steps for whoever runs Den Dash:**\n\n**Upgrading:** text.")
        with self.assertRaises(rj.ReleaseError):
            rj.section(notes(""), "9.9.9")


class Release(unittest.TestCase):
    def test_schema_is_the_number_of_migrations(self):
        self.assertEqual(
            rj.schema("const MIGRATIONS: [&str; 33] = [\n    SCHEMA_V1,"), 33
        )
        with self.assertRaises(rj.ReleaseError):
            rj.schema("no migrations")

    def test_this_repository(self):
        store = (REPO / "src/store.rs").read_text()
        self.assertEqual(rj.schema(store), rj.schema(store))
        changelog = (REPO / "CHANGELOG.md").read_text()
        # A release with steps (a kiosk step) and one without.
        self.assertIn(
            "kiosk-setup.sh", rj.steps(rj.section(changelog, "0.1.0-beta.24"))
        )
        self.assertIsNone(rj.steps(rj.section(changelog, "0.1.0-beta.33")))
        # Every release since the Steps line began says its steps.
        for n in range(24, 34):
            rj.steps(rj.section(changelog, f"0.1.0-beta.{n}"))

    def test_the_command_writes_json(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "src").mkdir()
            (Path(d) / "src/store.rs").write_text("const MIGRATIONS: [&str; 7] = [\n")
            (Path(d) / "CHANGELOG.md").write_text(
                notes("**Steps for whoever runs Den Dash:** none required.")
            )
            out = Path(d) / "release.json"
            self.assertEqual(rj.main(["v1.2.3", "--repo", d, "--out", str(out)]), 0)
            self.assertEqual(
                json.loads(out.read_text()),
                {"version": "1.2.3", "schema": 7, "steps": None},
            )
            self.assertEqual(rj.main(["1.2.4", "--repo", d]), 1)

    def test_check_newest_only_checks_a_release_being_prepared(self):
        with tempfile.TemporaryDirectory() as d:
            subprocess.run(["git", "init", "-q", d], check=True)
            (Path(d) / "src").mkdir()
            (Path(d) / "src/store.rs").write_text("const MIGRATIONS: [&str; 7] = [\n")
            (Path(d) / "CHANGELOG.md").write_text(notes("No steps line."))
            self.assertEqual(rj.main(["--check-newest", "--repo", d]), 1)
            subprocess.run(
                [
                    "git",
                    "-C",
                    d,
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.com",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    "t",
                ],
                check=True,
            )
            subprocess.run(["git", "-C", d, "tag", "v1.2.3"], check=True)
            self.assertEqual(rj.main(["--check-newest", "--repo", d]), 0)


if __name__ == "__main__":
    unittest.main()
