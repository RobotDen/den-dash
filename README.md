# Den Dash

Den Dash is a self-hosted dashboard for the screens around a home or a home lab: a wall panel in the kitchen, a
board in the dining room, a console next to the rack, an e-paper glance by the door. One small binary serves every
display, each with its own people, scenes and cards, and runs on a Raspberry Pi or in a Kubernetes cluster without
a database or language runtime to install. Almost everything beyond a small core is a plugin: themes and layouts
are data-only packs, cards and integrations with real logic run as sandboxed WebAssembly components, and agents
and larger systems connect from outside through the same permissioned API. The project is at its very start: what
exists is the core skeleton below. It is licensed under Apache-2.0, and contributions are welcome under the rules
in [CONTRIBUTING.md](CONTRIBUTING.md).

## Installing

Three ways in, one binary behind all of them: a one-line installer for a Pi or any Linux machine with systemd, a
multi-arch container image, and a Helm chart. See [docs/install.md](docs/install.md). Release artifacts appear
with the first tagged version; until then, build from source as below. Export, restore, upgrading and memory on a
Pi: [docs/operations.md](docs/operations.md). Replacing the sample household with your own, on the settings page or
from a private household file: [docs/household.md](docs/household.md).
A Raspberry Pi as a full-screen display: [docs/kiosk.md](docs/kiosk.md).

## Trying the skeleton

The core is one Rust binary with an embedded SQLite database. With Rust 1.89 or newer:

```sh
cargo run --release
```

It listens on `127.0.0.1:8080` and prints a one-time setup code. Open `http://127.0.0.1:8080/setup`, enter the
code, and start from the invented sample household, the sample lab, or an empty install. Each display then has its
own page at `/d/<display>`, with its scenes one click apart.

| Setting | Flag | Environment |
|---|---|---|
| Address to listen on; use `0.0.0.0:8080` to reach it from other screens | `--listen` | `DEN_DASH_LISTEN` |
| Directory for the database and installed packs | `--data-dir` | `DEN_DASH_DATA_DIR` |
| Set up a fresh install without the setup page, from a fixture file or `sample-household` / `sample-lab` | `--fixture` | `DEN_DASH_FIXTURE` |

`/healthz` and `/readyz` are the liveness and readiness probes. Nothing can be changed after setup yet, and the
pages and the read-only API at `/api/v0/` have no sign-in: changes arrive together with pairing codes, PINs and
tokens. Until then, keep the default address or put it on a network you trust.

## Packs

Themes and cards come from packs: directories of data with a `den-pack.toml` manifest, which nothing runs. Two
ship inside the binary: `basic-cards` (clock, date, weather, agenda, tasks, groceries, dinner, timers, now playing, photo, list and status cards) and `sample-theme`. Install more from a public Git
repository, pinned to a full commit id, and choose a theme:

```sh
den-dash pack install https://example.com/den-packs/night --commit <40-character commit id>
den-dash pack list
den-dash theme use night
```

Installing needs nothing else on the machine: Git is built in. The format, the template language and what an
install checks are in [docs/packs.md](docs/packs.md).

## Capabilities and settings

Cards ask for capabilities (a calendar, the weather, the lights) and an admin binds each one to a provider on the
settings page. Run `den-dash admin code` on the machine running Den Dash for a one-time code, then open `/admin`.
See [docs/capabilities.md](docs/capabilities.md).
