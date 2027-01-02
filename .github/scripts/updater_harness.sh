#!/bin/sh
# The updater's CI harness (ADR 0009, "Testing it in CI"): a fake GitHub and Sigstore on the runner,
# a test build of Den Dash (feature updater-test-hooks) sent to it, and each case checked through
# what the updater writes. No GitHub and no real Sigstore in the loop.
#
#   updater_harness.sh
#
#   TARGET  the target triple (default x86_64-unknown-linux-musl)
#   BUILD   the build command, without --target or --features (default: cargo build --release --locked)
#   WORK    where everything goes (default: a new temporary directory)
#   FETCH_DIRECT=1        run `den-dash update fetch` itself, not its unit (no systemd needed)
#   RELEASE_PLACEHOLDER=1 a stand-in binary in the fake release, not a second build (the fetch only
#                         downloads and checks the tarball; it never runs it)
#
# Always: the harness itself. The test Sigstore's and TUF repository's self-checks are cargo tests
# (tests/update_harness.rs); here the server is started on what `update-harness gen` made and every
# route and scenario is checked with curl.
#
# The fetch cases need `den-dash update fetch` and its unit (den-dash-update-fetch@.service): until
# this tree has both, they are skipped with a notice, never passed. The `update run` cases are named
# and skipped, with a notice, until their harness cases are written (part 2).
set -eu

TARGET=${TARGET:-x86_64-unknown-linux-musl}
BUILD=${BUILD:-cargo build --release --locked}
WORK=${WORK:-$(mktemp -d)}
here=$(cd "$(dirname "$0")/../.." && pwd)
scripts="$here/.github/scripts"
cd "$here"

current=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
# The fake release: newer than this build (semver: beta.33.1 is after beta.33).
case "$current" in
  *-*) next="$current.1" ;;
  *) next=$(echo "$current" | awk -F. '{ printf "%d.%d.%d", $1, $2, $3 + 1 }') ;;
esac
notice() { echo "::notice title=updater harness::$*"; }
fail() { echo "::error title=updater harness::$*" >&2; exit 1; }

# What this tree can do yet, decided from the source, never from whether the binary happens to work:
# once the fetch step is in the tree, a binary that can't run it, or a missing hooks feature or fetch
# unit, fails the job rather than skipping the cases.
fetch=0
[ -e src/update/fetch.rs ] && fetch=1
if [ "$fetch" = 1 ]; then
  grep -Eq '^updater-test-hooks *=' Cargo.toml ||
    fail "src/update/fetch.rs is here but Cargo.toml has no updater-test-hooks feature"
  $BUILD --target "$TARGET" --features updater-test-hooks
  bin="${CARGO_TARGET_DIR:-target}/$TARGET/release/den-dash"
  "$bin" update fetch --help >/dev/null ||
    fail "this tree has the fetch step, but \`den-dash update fetch --help\` doesn't answer"
fi

# The fake release: built for real when the fetch cases will run, a stand-in otherwise.
rel="$WORK/release"
if [ "$fetch" = 1 ] && [ "${RELEASE_PLACEHOLDER:-0}" != 1 ]; then
  TARGET=$TARGET BUILD=$BUILD sh "$scripts/updater_release.sh" "$next" "$rel"
else
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rel" --placeholder
fi
h="$WORK/harness"
cargo run --quiet --locked --example update-harness -- gen --release "$rel" --version "$next" --out "$h"
cargo run --quiet --locked --example update-harness -- check --release "$rel" --version "$next" --out "$h"

# The server.
scenario="$WORK/scenario"
log="$WORK/requests.jsonl"
: > "$scenario"
: > "$log"
python3 "$scripts/fake_release_server.py" --dir "$h" --release "$rel" --version "$next" \
  --port-file "$WORK/port" --scenario-file "$scenario" --log "$log" &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT
for _ in $(seq 1 50); do [ -s "$WORK/port" ] && break; sleep 0.1; done
[ -s "$WORK/port" ] || fail "the fake release server didn't start"
port=$(cat "$WORK/port")
origin="https://127.0.0.1:$port/"

# Each route, as the updater's client will ask: the real host in X-Den-Dash-Host.
ask() { # HOST PATH [curl options]
  host=$1 path=$2
  shift 2
  curl -sS --cacert "$h/tls/ca.pem" -H "X-Den-Dash-Host: $host" "$@" "${origin%/}$path"
}
tarball="den-dash-${TARGET%%-*}-unknown-linux-musl.tar.gz"
digest=$(sed -n "s/^\([0-9a-f]\{64\}\)  $tarball\$/\1/p" "$rel/SHA256SUMS")
[ -n "$digest" ] || fail "no $tarball in SHA256SUMS"
scen() { echo "$*" > "$scenario"; }
# want WHAT EXPECTED GOT: a check that says what it saw when it fails (set -e alone would exit
# without a word).
want() { [ "$3" = "$2" ] || fail "$1: expected $2, got '$3'"; }

list=$(ask api.github.com "/repos/RobotDen/den-dash/releases?per_page=20")
echo "$list" | python3 -c '
import json, sys, time, calendar
r = json.load(sys.stdin)[0]
assert r["tag_name"] == "v" + sys.argv[1], r["tag_name"]
assert not r["draft"] and not r["prerelease"]
age = time.time() - calendar.timegm(time.strptime(r["published_at"], "%Y-%m-%dT%H:%M:%SZ"))
assert age >= 1800, age
names = {a["name"] for a in r["assets"]}
assert {"SHA256SUMS", "release.json", sys.argv[2]} <= names, names
' "$next" "$tarball"
etag=$(ask api.github.com "/repos/RobotDen/den-dash/releases?per_page=20" -D - -o /dev/null | sed -n 's/^[Ee][Tt]ag: *\(.*\)\r$/\1/p')
want "the releases list with its ETag ($etag)" 304 "$(ask api.github.com "/repos/RobotDen/den-dash/releases?per_page=20" -H "If-None-Match: $etag" -o /dev/null -w '%{http_code}')"
loc=$(ask github.com "/RobotDen/den-dash/releases/download/v$next/$tarball" -o /dev/null -w '%{redirect_url}')
case "$loc" in https://objects.githubusercontent.com/*) ;; *) fail "the asset link redirects to $loc" ;; esac
ask objects.githubusercontent.com "/github-production-release-asset/$tarball" -o "$WORK/got.tar.gz"
cmp "$WORK/got.tar.gz" "$rel/$tarball"
ask api.github.com "/repos/RobotDen/den-dash/attestations/sha256:$digest" | python3 -c '
import json, sys; a = json.load(sys.stdin)["attestations"]; assert len(a) == 1 and a[0]["bundle"]["mediaType"].startswith("application/vnd.dev.sigstore.bundle")'
want "an attestation for an unknown digest" 404 "$(ask api.github.com "/repos/RobotDen/den-dash/attestations/sha256:$(printf '0%.0s' $(seq 1 64))" -o /dev/null -w '%{http_code}')"
ask tuf-repo-cdn.sigstore.dev /timestamp.json | python3 -c 'import json, sys; assert json.load(sys.stdin)["signed"]["_type"] == "timestamp"'
want "a TUF root past the last" 404 "$(ask tuf-repo-cdn.sigstore.dev /3.root.json -o /dev/null -w '%{http_code}')"
# The scenarios.
scen wrong-identity
ask api.github.com "/repos/RobotDen/den-dash/attestations/sha256:$digest" -o "$WORK/wrong.json"
cmp -s "$WORK/wrong.json" "$h/attestations/good/$digest.json" && fail "wrong-identity served the good bundle"
scen wrong-checksum
ask objects.githubusercontent.com "/github-production-release-asset/$tarball" -o "$WORK/bad.tar.gz"
[ "$(sha256sum < "$WORK/bad.tar.gz" | cut -d' ' -f1)" != "$digest" ] || fail "wrong-checksum served the right tarball"
scen cut
if ask objects.githubusercontent.com "/github-production-release-asset/$tarball" -o "$WORK/cut.tar.gz" 2>/dev/null; then
  fail "a cut download completed"
fi
scen redirect-http
loc=$(ask github.com "/RobotDen/den-dash/releases/download/v$next/SHA256SUMS" -o /dev/null -w '%{redirect_url}')
case "$loc" in http://objects.githubusercontent.com/*) ;; *) fail "redirect-http sent $loc" ;; esac
scen redirect-host
loc=$(ask github.com "/RobotDen/den-dash/releases/download/v$next/SHA256SUMS" -o /dev/null -w '%{redirect_url}')
case "$loc" in https://not-allowed.example/*) ;; *) fail "redirect-host sent $loc" ;; esac
scen attest-unreachable
loc=$(ask api.github.com "/repos/RobotDen/den-dash/attestations/sha256:$digest" -o /dev/null -w '%{redirect_url}')
case "$loc" in https://not-allowed.example/*) ;; *) fail "attest-unreachable sent $loc" ;; esac
scen tuf-down
want "tuf-down's timestamp.json" 503 "$(ask tuf-repo-cdn.sigstore.dev /timestamp.json -o /dev/null -w '%{http_code}')"
scen draft
ask api.github.com "/repos/RobotDen/den-dash/releases" | python3 -c 'import json, sys; assert json.load(sys.stdin)[0]["draft"] is True'
scen prerelease young
ask api.github.com "/repos/RobotDen/den-dash/releases" | python3 -c '
import json, sys, time, calendar
r = json.load(sys.stdin)[0]
assert r["prerelease"] is True
assert time.time() - calendar.timegm(time.strptime(r["published_at"], "%Y-%m-%dT%H:%M:%SZ")) < 1800'
scen good
want "a host the server doesn't serve" 421 "$(ask nowhere.example / -o /dev/null -w '%{http_code}')"
# Not the test CA: refused, so only a client told to trust it gets through.
if curl -sS -o /dev/null -H "X-Den-Dash-Host: api.github.com" "${origin%/}/repos/RobotDen/den-dash/releases" 2>/dev/null; then
  fail "the server's certificate was trusted without the test CA"
fi
echo "updater harness: the fake release server answers every route and scenario"

# The fetch cases: `den-dash update fetch` under its own unit, with the test hooks set by a drop-in.
fetch_cases="off good wrong-identity wrong-checksum cut redirect-http redirect-host attest-unreachable small-disk tuf-down-pinned trust-expired draft stable-prerelease young"
unit_template=/etc/systemd/system/den-dash-update-fetch@.service
if [ "$fetch" = 0 ]; then
  notice "skipped, not passed: the fetch cases ($fetch_cases). This tree has no src/update/fetch.rs yet."
elif [ "${FETCH_DIRECT:-0}" != 1 ] && [ ! -e "$unit_template" ] && ! grep -q 'den-dash-update-fetch@' packaging/install.sh; then
  fail "this tree has the fetch step but no den-dash-update-fetch@.service in packaging/install.sh"
else
  sh "$scripts/updater_fetch_cases.sh" "$bin" "$h" "$rel" "$scenario" "$origin" "$next" "$log"
fi

# The `update run` cases (install, rollback and the rest): named, and skipped, with a notice, until
# their harness cases are written (part 2).
for c in install-vN+1 last-three-exports release-that-doesnt-start failed-self-test busy-timer \
  busy-stale steps-held steps-install-now power-loss-each-phase tell-me-only off-no-requests \
  trust-root-down-pinned trust-root-expired migrate-then-no-answer one-line-out; do
  notice "skipped, not passed: update run case $c (its harness case isn't written yet: part 2 of the CI updater step)"
done
