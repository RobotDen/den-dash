# AGENTS.md

Guidance for coding agents (and people) changing this repository. What Den Dash is: [README.md](README.md). How
changes land and the privacy rules: [CONTRIBUTING.md](CONTRIBUTING.md), which this file doesn't repeat. Read it first.

## Where things are

| Path | What |
|---|---|
| `src/` | the core: one Rust binary (web server, store, intents, packs, the agent surface) |
| `src/store.rs`, `src/store/` | the SQLite store and its numbered migrations (`SCHEMA_V1`… and `MIGRATIONS`) |
| `ui/` | the display renderer (Preact, TypeScript, Vite); its build in `ui/dist` is committed and embedded |
| `components/` | first-party WebAssembly components (integrations), built with the Rust in `components/TOOLCHAIN` |
| `packs/` | first-party packs: data only (cards, themes, display templates, ledger units and rules), plus prebuilt components |
| `fixtures/` | the invented sample household and lab |
| `tests/` | integration tests through the router, as a screen, an admin or an agent would use it |
| `docs/` | user and operator docs; `docs/adr/` the design records |
| `packaging/` | the one-line installer and the kiosk script |
| `charts/` | the Helm chart |

## Before you push

```sh
git config core.hooksPath .githooks                     # once per clone: quick checks on commit and push
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
python3 .github/scripts/check_links.py                  # relative links and #anchors in the docs
python3 .github/scripts/check_changelog.py              # released CHANGELOG sections unchanged
python3 .github/scripts/privacy_scan.py --range origin/main..HEAD
```

For a change under `ui/`: `npm ci`, `npm run check`, `npm test` and `npm run build` in `ui/`, and commit the rebuilt
`ui/dist` (CI fails when it doesn't match the sources). For a component: `components/build.sh <name>` with the pinned
toolchain, which rewrites its `.wasm` in `packs/`; put the printed SHA-256 in the pack's `component_sha256`, and
`components/build.sh <name> --check` must pass. Build it on x86_64 Linux, as CI does: the same compiler on another
system (a Mac, say) gives different bytes, and `--check` passes there but fails in CI.

## Rules that aren't obvious from the code

- **Invented examples only,** everywhere: `example.com` and `.example` names, documentation IP ranges, the sample
  household's people. See CONTRIBUTING.md. The privacy scan runs on every commit and pull request.
- **The schema only grows.** A change to the database is a new `SCHEMA_V<n>` appended to `MIGRATIONS`; never edit a
  released one. Two pull requests taking the same number is a merge conflict to resolve by renumbering the later one.
  Say the new version in the CHANGELOG's `[Unreleased]` ("The database schema goes from version … to …").
- **The CHANGELOG:** entries go under `[Unreleased]` (`### Added`, `### Changed`, `### Fixed`). Released sections
  stay byte-identical (`check_changelog`).
- **Packs are data.** Nothing in a pack runs except a component, which is sandboxed, prebuilt and pinned by its
  hash. Don't add a way for a pack to run code or call a service directly.
- **One door for actions.** Screens, agents and the assistant act through intents (`src/intent.rs`), with grants,
  sensitivity (a sensitive intent becomes a proposal an adult confirms) and the event log. A new action is a new
  intent, not a new route that changes things.
- **The event log keeps ids, numbers and fixed words,** never free text, keys, tokens or PINs. Tests check this for
  the sensitive paths.
- **A design first** for anything that changes who may do what, a new kind of secret, or a new surface: an ADR in
  `docs/adr/` (the next free number), reviewed and approved before the build.
- **Tests go through the router** (`tests/*.rs`) where they can, as a screen, an admin or an agent, rather than
  calling internals.
- **MSRV is Rust 1.89** for the core (CI checks it). Components use `components/TOOLCHAIN`.

## Making Den Dash do something new without code

Most of what a household wants (a theme, a scene, a card, a rule, a pack) is data. Recipes:
[docs/make-it-yours.md](docs/make-it-yours.md).
