# Sample fixtures

Two invented installations ship with Den Dash: a household and a lab. They are what the setup page loads when you
choose "use the sample data", what the tests run against, and the only source for screenshots, recordings and
demos. Nothing in them describes a real household, lab, person or network.

| File | What it is |
|---|---|
| `sample-household.toml` | Four people, a grandparent who visits, and a house-helper agent. A touch panel in the kitchen and an e-paper glance in the hallway. |
| `sample-lab.toml` | Two people, a visitor, a build agent and a robot arm. A screen on the server shelf and a tablet on the workbench, plus a small machine inventory. |

## Format (v0)

Each file is TOML and starts with `format = "den-dash/fixture@0"` and `kind = "household"` or `"lab"`. The
format is a draft that the first milestone's core reads directly, and it will change as the core grows.

| Table | Fields |
|---|---|
| `[[places]]` | `id`, `name` |
| `[[people]]` | `id`, `name`, `role` (`adult`, `child`, `guest`, `service`); service actors also give `kind` (`agent` or `robot`) |
| `[[displays]]` | `id`, `name`, `place`, `purpose`, `home_scene`, `safe_mode`; `profile` (`width`, `height`, `orientation`, `input`: `touch`, `remote`, `none` or `e-paper`); `audience` (`see` and `act`, lists of roles); `scenes` (each `id`, `name`, `grid`, `cards`, and `dim = true` for a dark, dim night scene) |
| `[[displays.scenes]]` | `id`, `name`, `grid` (`columns`, `rows`), `cards` |
| `[[displays.rules]]` | optional scene rules (D34): `when` (a CEL expression over `idle_seconds`, `scene`, `hour`, `minute`, `weekday`), `show` (one of the display's scenes), `back` (`touch`, the default, or `clear`); at most 16 |
| card | `id`, `kind` (one of the first-party cards: `clock`, `date`, `list`, `status`, `agenda`, `weather`, `tasks`, `groceries`, `dinner`, `timers`, `now-playing`, `photo`, the ledger pack's `ledger/balances`, and the lab pack's `lab/kubernetes`, `lab/proxmox`, `lab/gpus`, `lab/jobs`, `lab/alerts`, `lab/sensors`, `lab/cameras`, `lab/runbook` and `lab/experiment-log`), `x`, `y`, `w`, `h` in grid cells, `settings` |
| `[[lists]]` | `id`, `name`, `items` (`text`, and optionally the `person` or `machine` it concerns) |
| `[[machines]]` | lab only: `id`, `hostname`, `address`, `role` |
| `[[chores]]` | optional, chores Den Dash keeps ([capabilities](../docs/capabilities.md#chores-den-dash-keeps)): `id`, `name`, `repeats` (`once`, `daily`, `weekdays`, `weekly` or `monthly`), `days` (for weekly, such as `["tue", "fri"]`), `day_of_month` (for monthly, and only for it: a whole number from 1 to 31, or `"last"` for each month's last day; a day past a month's end falls on that month's last day, so 31 is the 30th in April and the 28th, or 29th in a leap year, in February), `by` (a time of day, `HH:MM`), `assignee` (one of the people) or `turns` (2 or more of the people, each once, in order, such as `["juniper", "pip"]`; not both), `coins` (a whole number from 1 to 1,000,000 it earns the day's person when done, for an adult to approve) and `unit` (`pack-id/unit-id`; `ledger/coins` when not given, and only with `coins`), `paused`. Read on a new install only; each starts that day |

Rules the tests enforce (`.github/scripts/test_fixtures.py`):

- Every reference resolves: a display's place and home scene, a card's list, an item's person or machine.
- Ids are unique within their table; card ids are unique within their scene.
- Cards sit inside their scene's grid and do not overlap.
- Each fixture has at least two displays, and each display has at least two scenes.
- Hostnames end in `.example`, and addresses fall in 192.0.2.0/24, 198.51.100.0/24 or 203.0.113.0/24.

## Changing them

Keep them invented. A new person, place or machine gets a made-up name; a new address comes from a documentation
range. Never copy anything from a real installation, even with the names changed.

A real household file in this format (to replace an install's household, see `docs/household.md`) belongs in a
private place, never in this repository.
