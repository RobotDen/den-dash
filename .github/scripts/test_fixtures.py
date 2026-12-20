"""Checks for the sample fixtures in fixtures/ (format v0). Run with the other self-tests:

    python3 -m unittest discover -s .github/scripts -p 'test_*.py'

Needs Python 3.11+ for tomllib; skipped on older versions (CI uses a newer one).
"""

import copy
import ipaddress
import unittest
from pathlib import Path

try:
    import tomllib
except ImportError:  # Python < 3.11
    tomllib = None

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = sorted((ROOT / "fixtures").glob("*.toml"))

FORMAT = "den-dash/fixture@0"
ROLES = {"adult", "child", "guest", "service"}
SERVICE_KINDS = {"agent", "robot"}
INPUTS = {"touch", "remote", "none", "e-paper"}
ORIENTATIONS = {"landscape", "portrait"}
CARD_KINDS = {
    "clock",
    "list",
    "status",
    "date",
    "agenda",
    "weather",
    "tasks",
    "groceries",
    "dinner",
    "countdown",
    "timers",
    "now-playing",
    "photo",
    "chat",
    "ledger/balances",
    # The lab pack's cards (D20).
    "lab/kubernetes",
    "lab/proxmox",
    "lab/gpus",
    "lab/jobs",
    "lab/alerts",
    "lab/sensors",
    "lab/cameras",
    "lab/runbook",
    "lab/experiment-log",
}
REPEATS = {"once", "daily", "weekdays", "weekly", "monthly"}
DAYS = {"mon", "tue", "wed", "thu", "fri", "sat", "sun"}
DOC_NETS = [
    ipaddress.ip_network(n)
    for n in ("192.0.2.0/24", "198.51.100.0/24", "203.0.113.0/24")
]


def ids(rows, where):
    seen = set()
    for row in rows:
        rid = row["id"]
        if rid in seen:
            raise AssertionError(f"{where}: duplicate id {rid!r}")
        seen.add(rid)
    return seen


@unittest.skipIf(tomllib is None, "tomllib needs Python 3.11+")
def month_day_ok(v):
    """A chore's day_of_month: an integer from 1 to 31 (not a bool or float), or "last"."""
    if v == "last" and isinstance(v, str):
        return True
    return type(v) is int and 1 <= v <= 31


class Fixtures(unittest.TestCase):
    def test_both_fixtures_exist(self):
        names = {p.name for p in FIXTURES}
        self.assertTrue({"sample-household.toml", "sample-lab.toml"} <= names, names)

    def test_each_fixture(self):
        for path in FIXTURES:
            with self.subTest(fixture=path.name):
                self.check(path, tomllib.loads(path.read_text(encoding="utf-8")))

    def test_checks_catch_mistakes(self):
        path = next(p for p in FIXTURES if p.name == "sample-lab.toml")
        base = tomllib.loads(path.read_text(encoding="utf-8"))

        def broken(change):
            fx = copy.deepcopy(base)
            change(fx)
            return fx

        def overlap(fx):
            cards = fx["displays"][0]["scenes"][0]["cards"]
            cards[1]["x"], cards[1]["y"] = cards[0]["x"], cards[0]["y"]

        def private_address(fx):
            fx["machines"][0]["address"] = ".".join(["10", "0", "0", "7"])

        def real_looking_host(fx):
            fx["machines"][0]["hostname"] = ".".join(["atlas", "sample-lab", "io"])

        def dangling_list(fx):
            # The bench tablet's scene has list cards; the shelf screen's are the lab pack's.
            cards = fx["displays"][1]["scenes"][0]["cards"]
            next(c for c in cards if c["kind"] == "list")["settings"]["list"] = (
                "missing"
            )

        def one_scene(fx):
            del fx["displays"][1]["scenes"][1]

        for change in (
            overlap,
            private_address,
            real_looking_host,
            dangling_list,
            one_scene,
        ):
            with self.subTest(change=change.__name__):
                with self.assertRaises(AssertionError):
                    self.check(path, broken(change))

    def test_monthly_chores_are_checked(self):
        path = next(p for p in FIXTURES if p.name == "sample-household.toml")
        base = tomllib.loads(path.read_text(encoding="utf-8"))

        def with_chore(**fields):
            fx = copy.deepcopy(base)
            chore = {"id": "rent", "name": "Rent", "repeats": "monthly"}
            chore.update(fields)
            for k, v in list(chore.items()):
                if v is None:
                    del chore[k]
            fx.setdefault("chores", []).append(chore)
            return fx

        for good in (1, 15, 31, "last"):
            with self.subTest(good=good):
                self.check(path, with_chore(day_of_month=good))
        for bad in (
            {"day_of_month": 0},
            {"day_of_month": 32},
            {"day_of_month": 15.0},
            {"day_of_month": True},
            {"day_of_month": "first"},
            {"day_of_month": "15"},
            {"day_of_month": None},
            {"repeats": "daily", "day_of_month": 3},
        ):
            with self.subTest(bad=bad):
                with self.assertRaises(AssertionError):
                    self.check(path, with_chore(**bad))

    def check(self, path, fx):
        name = path.name
        self.assertEqual(fx.get("format"), FORMAT, name)
        self.assertIn(fx.get("kind"), {"household", "lab"}, name)
        self.assertEqual(
            fx.get("id"), path.stem, f"{name}: id must match the file name"
        )

        places = ids(fx.get("places", []), f"{name} places")
        people = ids(fx.get("people", []), f"{name} people")
        lists = ids(fx.get("lists", []), f"{name} lists")
        machines = ids(fx.get("machines", []), f"{name} machines")

        for p in fx["people"]:
            self.assertIn(p["role"], ROLES, f"{name} person {p['id']}")
            if p["role"] == "service":
                self.assertIn(
                    p.get("kind"),
                    SERVICE_KINDS,
                    f"{name} service actor {p['id']} needs kind",
                )

        displays = fx.get("displays", [])
        ids(displays, f"{name} displays")
        self.assertGreaterEqual(len(displays), 2, f"{name}: at least two displays")
        for d in displays:
            where = f"{name} display {d['id']}"
            self.assertIn(d["place"], places, where)
            self.assertTrue(d.get("purpose"), f"{where}: purpose")
            self.assertIsInstance(d.get("safe_mode"), bool, f"{where}: safe_mode")
            prof = d["profile"]
            self.assertIn(prof["input"], INPUTS, where)
            self.assertIn(prof["orientation"], ORIENTATIONS, where)
            self.assertGreater(prof["width"], 0, where)
            self.assertGreater(prof["height"], 0, where)
            self.assertEqual(
                prof["orientation"] == "landscape",
                prof["width"] >= prof["height"],
                f"{where}: orientation",
            )
            for key in ("see", "act"):
                self.assertTrue(
                    set(d["audience"][key]) <= ROLES, f"{where}: audience {key}"
                )
            self.assertTrue(
                set(d["audience"]["act"]) <= set(d["audience"]["see"]),
                f"{where}: act within see",
            )

            scenes = d.get("scenes", [])
            scene_ids = ids(scenes, f"{where} scenes")
            self.assertGreaterEqual(len(scenes), 2, f"{where}: at least two scenes")
            self.assertIn(d["home_scene"], scene_ids, f"{where}: home_scene")
            for s in scenes:
                self.check_scene(f"{where} scene {s['id']}", s, lists)

        for lst in fx.get("lists", []):
            for item in lst["items"]:
                self.assertTrue(item.get("text"), f"{name} list {lst['id']}: item text")
                if "person" in item:
                    self.assertIn(item["person"], people, f"{name} list {lst['id']}")
                if "machine" in item:
                    self.assertIn(item["machine"], machines, f"{name} list {lst['id']}")

        ids(fx.get("chores", []), f"{name} chores")
        for c in fx.get("chores", []):
            where = f"{name} chore {c['id']}"
            self.assertTrue(c.get("name"), f"{where}: name")
            self.assertIn(c.get("repeats"), REPEATS, where)
            self.assertEqual(
                bool(c.get("days")), c["repeats"] == "weekly", f"{where}: days"
            )
            self.assertTrue(set(c.get("days", [])) <= DAYS, f"{where}: days")
            # A monthly chore's day: a whole number from 1 to 31, or "last"; only monthly has one.
            self.assertEqual(
                "day_of_month" in c, c["repeats"] == "monthly", f"{where}: day_of_month"
            )
            if "day_of_month" in c:
                self.assertTrue(
                    month_day_ok(c["day_of_month"]), f"{where}: day_of_month"
                )
            self.assertFalse("assignee" in c and "turns" in c, f"{where}: not both")
            if "assignee" in c:
                self.assertIn(c["assignee"], people, where)
            for p in c.get("turns", []):
                self.assertIn(p, people, f"{where} turns")

        for m in fx.get("machines", []):
            where = f"{name} machine {m['id']}"
            self.assertTrue(
                m["hostname"].endswith(".example"),
                f"{where}: hostname must end in .example",
            )
            addr = ipaddress.ip_address(m["address"])
            self.assertTrue(
                any(addr in net for net in DOC_NETS),
                f"{where}: address must be a documentation address",
            )

    def check_scene(self, where, scene, lists):
        cols, rows = scene["grid"]["columns"], scene["grid"]["rows"]
        self.assertGreater(cols, 0, where)
        self.assertGreater(rows, 0, where)
        cards = scene.get("cards", [])
        self.assertTrue(cards, f"{where}: no cards")
        ids(cards, f"{where} cards")
        taken = {}
        for c in cards:
            cw = f"{where} card {c['id']}"
            self.assertIn(c["kind"], CARD_KINDS, cw)
            x, y, w, h = c["x"], c["y"], c["w"], c["h"]
            self.assertTrue(
                x >= 0 and y >= 0 and w > 0 and h > 0, f"{cw}: position and size"
            )
            self.assertTrue(
                x + w <= cols and y + h <= rows, f"{cw}: outside the {cols}x{rows} grid"
            )
            for cx in range(x, x + w):
                for cy in range(y, y + h):
                    other = taken.setdefault((cx, cy), c["id"])
                    self.assertEqual(
                        other, c["id"], f"{cw}: overlaps card {other} at {cx},{cy}"
                    )
            if c["kind"] == "list":
                self.assertIn(c["settings"]["list"], lists, cw)


if __name__ == "__main__":
    unittest.main()
