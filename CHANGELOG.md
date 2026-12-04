# Changelog

All notable changes to Den Dash. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
versions follow [Semantic Versioning](https://semver.org/). A release tag `vX.Y.Z` must have a non-empty
`## [X.Y.Z]` section here, and Cargo.toml and the Helm chart must carry the same version; the release workflow
checks all three.

## [Unreleased]

### Added

- The display renderer: a Preact and TypeScript app built with Vite and embedded in the binary. It draws each
  card's view tree from the API, switches scenes with large touch targets, refreshes every 30 seconds and marks a
  board it could not refresh, and never scrolls at any screen size: type scales with its card and a list that
  doesn't fit ends in "+N more". Display pages are served under a strict Content-Security-Policy, with the
  server-drawn page as the first paint and the fallback without scripts.

- Release tooling: static Linux binaries for amd64 and arm64, a multi-arch container image, a one-line installer
  with a systemd service, and a Helm chart, all built and tested on every pull request.
- The core skeleton: one binary with an embedded SQLite database, a first-run setup page, displays with scenes, and
  a read-only API.
- Invented sample household and sample lab fixtures.
- Privacy and secret-scanning gates for the public repository.
