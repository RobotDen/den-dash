# Contributing to Den Dash

Thanks for helping. Den Dash is a public project that people run in their homes, so the rules below are about
keeping private detail out of a public repository as much as about code.

## How changes land

- Every change reaches `main` through a pull request. Direct pushes and force-pushes to `main` are blocked.
- A pull request needs a passing review and green checks before it is merged.
- Keep a pull request to one purpose. Say what changes and why in its description.

## Privacy rules (they apply to code, docs, tests, commit messages, issues, pull requests and CI logs)

1. **Invented examples only.** Use `example.com`, `example.net`, `example.org` or names ending in
   `.example` for hostnames, and the documentation address ranges `192.0.2.0/24`, `198.51.100.0/24` and
   `203.0.113.0/24` for IP addresses (`2001:db8::/32` for IPv6).
2. **Never commit** real people's names, birthdays, photos or addresses; real hostnames, internal domains, IP
   addresses or subnets; device serials or MAC addresses; tokens, keys, passwords or PINs; or paths and text copied
   from private notes.
3. **Screenshots and recordings** come from the sample household only, never from a real installation. The images
   in the docs (`docs/images/day-board-1920x860.png` and `docs/integrations/img/`) are drawn by CI, as a paired
   screen draws them: to refresh them, download the `doc-shots` artifact from the **day board at 1920x860** job of a
   run on your branch and copy its files over the old ones (`day-board-1920x860.png` to `docs/images/`, the rest to
   `docs/integrations/img/`).
4. **A leak counts as published.** If a secret reaches the repository, rotate it first. Rewriting history comes
   second, and nobody relies on deletion.

## Checks every pull request runs

| Check | What it blocks |
|---|---|
| `secret-scan` | API keys, tokens, private keys and other credentials, across the full history of the change ([gitleaks](https://github.com/gitleaks/gitleaks)) |
| `privacy-scan` | private-range IP literals (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, IPv6 `fc00::/7`) and hostnames outside the example domains, in the files, in every added line and commit message of the pull request, and in its title and description |
| `fmt, clippy, test` | unformatted code, any compiler or Clippy warning, failing tests |
| `MSRV (1.89)` | code or dependencies that need a newer Rust than the stated minimum |
| `cargo deny`, `cargo audit` | dependencies with a RustSec advisory, a licence outside `deny.toml`'s list, or a source other than crates.io |
| `ui: check, test, build` | type errors and failing tests in the display renderer (`ui/`), and a committed `ui/dist` that doesn't match its sources |

The two privacy checks report the file and line but never echo the matched value (a file name that itself contains one is redacted
too), so a finding does not leak into the CI log. The hostname check is a heuristic: it knows common public
suffixes and internal-only ones such as `.lan`, `.local` and `.internal`, so it catches the usual mistakes, not
every possible name. Review still matters.

Run the privacy scan locally before you push:

```sh
python3 .github/scripts/privacy_scan.py --files                     # every tracked file
python3 .github/scripts/privacy_scan.py --range origin/main..HEAD   # your commits
```

A real public hostname that the project genuinely needs (a dependency's home page, say) goes in
`.github/privacy-scan-allow.txt` in the same pull request, where a reviewer sees it. A test that must contain a
private-range IP literal (for example, to prove that Den Dash refuses to fetch from one) marks that line with the
comment `privacy-scan: allow-private-ip`. The marker exempts IP literals on that line only, never hostnames.

## Working on the repository

The checks are plain Python 3 (3.9 or newer, standard library only); nothing needs installing to run them. Two
tools are optional locally and pinned in CI: [gitleaks](https://github.com/gitleaks/gitleaks) 8.30.1 for the secret
scan, and ruff and actionlint for linting.

Turn on the repository's git hooks once per clone. They run quick versions of both CI gates before each commit and
push:

```sh
git config core.hooksPath .githooks
```

Run the tests and gates by hand:

```sh
python3 -m unittest discover -s .github/scripts -p 'test_*.py' -v      # scanner self-tests
GITLEAKS_BIN=$(command -v gitleaks) python3 -m unittest discover -s .github/scripts -p 'test_secret_scan.py' -v
python3 .github/scripts/secret_scan.py --gitleaks "$(command -v gitleaks)"   # secret scan, as CI runs it
.githooks/pre-push </dev/null                                         # everything the push hook checks
python3 .github/scripts/check_links.py                                # relative links and #anchors in the docs
python3 .github/scripts/check_changelog.py                            # released CHANGELOG sections match their tags
```

The secret-scan self-tests run a real gitleaks and are skipped when `GITLEAKS_BIN` is unset and gitleaks is not on
`PATH`.

The core is Rust (1.89 or newer). CI runs these on every pull request; run them before you push:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo deny check advisories bans licenses sources   # if cargo-deny is installed; CI always runs it
```

The display renderer is a Preact and TypeScript app in `ui/`, built with Vite (Node 22). The binary embeds its
build from `ui/dist`, which is committed so that building the Rust core never needs Node. After changing anything
in `ui/`, rebuild and commit `ui/dist` with your change; CI fails when the two disagree:

```sh
cd ui
npm ci            # exact versions from package-lock.json
npm run check     # type-check
npm test          # unit tests
npm run build     # type-check, then write ui/dist
```

The renderer's rules, which review checks: every string from a card is rendered as text, never as markup; class
names come from the renderer, not from data; nothing is loaded from another server (the display page's
Content-Security-Policy allows only this one); touch targets are at least 48px and nothing depends on hover; and a
wall display never scrolls, at any screen size: cards clip, type scales with its card, and a list that doesn't fit
shows "+N more".

## Reporting a security problem

Please do not open a public issue. Use **Security → Report a vulnerability** on the repository page, which reaches
the maintainers privately.

## Licence

By contributing you agree that your contribution is licensed under the Apache License, Version 2.0, the licence
of this project.
