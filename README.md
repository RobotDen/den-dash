# Den Dash

Den Dash is a self-hosted dashboard for the screens around a home or a home lab: a wall panel in the kitchen, a
board in the dining room, a console next to the rack, an e-paper glance by the door. One small binary serves every
display, each with its own people, scenes and cards, and runs on a Raspberry Pi or in a Kubernetes cluster without
a database or language runtime to install. Almost everything beyond a small core is a plugin: themes and layouts
are data-only packs, cards and integrations with real logic run as sandboxed WebAssembly components, and agents
and larger systems connect from outside through the same permissioned API. It is in pre-release (0.1.0 betas). It is
licensed under Apache-2.0, and contributions are welcome under the rules in [CONTRIBUTING.md](CONTRIBUTING.md).

**New here? Start with [Getting started](docs/getting-started.md):** from the install command to your own household on a
wall panel, step by step.

## Installing

Three ways in, one binary behind all of them: a one-line installer for a Pi or any Linux machine with systemd, a
multi-arch container image, and a Helm chart. See [docs/install.md](docs/install.md); each release on GitHub has the
binaries, the installer and the chart. Export, restore, upgrading and memory on a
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
| Show displays only to screens on these networks, such as `192.0.2.0/24` (off by default) | `--display-networks` | `DEN_DASH_DISPLAY_NETWORKS` |
| Directory for the database and installed packs | `--data-dir` | `DEN_DASH_DATA_DIR` |
| Set up a fresh install without the setup page, from a fixture file or `sample-household` / `sample-lab` | `--fixture` | `DEN_DASH_FIXTURE` |

`/healthz` and `/readyz` are the liveness and readiness probes. The settings pages need an admin code
(`den-dash admin code`), a display shows only to the screens paired with it, agents use tokens, and the JSON API under
`/api/v0/` answers only the admin, a paired screen or an agent ([who may read it](docs/api.md)). A display's page still shows its pairing screen to
anyone who opens it, so keep the default address, or put Den Dash on a network you trust.

## Packs

Themes and cards come from packs: directories of data with a `den-pack.toml` manifest, which nothing runs. These
ship inside the binary: `basic-cards` (clock, date, weather, agenda, countdown, tasks, groceries, dinner, timers, now playing, photo, list and status cards) and two themes, `sample-theme` (the default) and `casita` (`den-dash theme use casita`). Install more from a public Git
repository, pinned to a full commit id, and choose a theme:

```sh
den-dash pack install https://example.com/den-packs/night --commit <40-character commit id>
den-dash pack list
den-dash theme use night
```

Installing needs nothing else on the machine: Git is built in. The format, the template language and what an
install checks are in [docs/packs.md](docs/packs.md). Recipes for changing Den Dash with data alone (a theme, a scene,
a rule, a card, a pack): [docs/make-it-yours.md](docs/make-it-yours.md). Working on the code itself, as a person or a
coding agent: [AGENTS.md](AGENTS.md).

## Capabilities and settings

Cards ask for capabilities (a calendar, the weather, the lights) and an admin binds each one to a provider on the
settings page. Run `den-dash admin code` on the machine running Den Dash for a one-time code, then open `/admin`.
See [docs/capabilities.md](docs/capabilities.md).
