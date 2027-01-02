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
# this tree has both, they are skipped with a notice, never passed. The `update run` cases
# (updater_run_cases.sh) need `den-dash update run` and systemd: with src/update/run.rs in the tree they
# run, and with FETCH_DIRECT=1 (no systemd) they are skipped with a notice, never passed.
set -eu

TARGET=${TARGET:-x86_64-unknown-linux-musl}
BUILD=${BUILD:-cargo build --release --locked}
WORK=${WORK:-$(mktemp -d)}
mkdir -p "$WORK"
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
  # Copied out at once: the releases below are built into the same target directory, which would
  # put their den-dash at this path.
  bin="$WORK/vN-den-dash"
  cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/den-dash" "$bin"
  "$bin" --version | grep -qF "$current" || fail "the vN build doesn't say $current"
  "$bin" update fetch --help >/dev/null ||
    fail "this tree has the fetch step, but \`den-dash update fetch --help\` doesn't answer"
fi

run=0
[ -e src/update/run.rs ] && run=1
[ "$run" = 0 ] || [ "$fetch" = 1 ] || fail "src/update/run.rs is here but src/update/fetch.rs isn't"
runs_here=0
[ "$run" = 1 ] && [ "${FETCH_DIRECT:-0}" != 1 ] && runs_here=1

# The fake releases, all of version $next, one directory each (the server serves one at a time):
# - good: built for real when the fetch cases will run (a stand-in otherwise), with the test hooks, so
#   once installed it is an updater the harness can drive too;
# and for the `update run` cases:
# - steps, min-updater: good's binary, with steps in its notes, or a min_updater newer than vN;
# - broken-self-test: built with DEN_DASH_UPDATE_TEST_BROKEN_SELF_TEST (compile time, hooks builds only);
# - wont-start: a den-dash that exits at once, --version included;
# - migrate-hang: a stand-in that says its version and, as the service, changes the database (deletes
#   the people, and sets the schema version one above this tree's, as a migration would) and then never
#   answers. Its release.json says that schema, so a rollback restores the export.
rels="$WORK/releases"
rel="$rels/good"
# The releases' builds share the dependencies with the build above.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$here/target}"
if [ "$fetch" = 1 ] && [ "${RELEASE_PLACEHOLDER:-0}" != 1 ]; then
  TARGET=$TARGET BUILD=$BUILD sh "$scripts/updater_release.sh" "$next" "$rel" --features updater-test-hooks
else
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rel" --placeholder
fi
arch=${TARGET%%-*}
gen_args="--release $rel --version $next"
if [ "$runs_here" = 1 ]; then
  good_bin="$WORK/good-den-dash"
  tar -xzf "$rel/den-dash-$arch-unknown-linux-musl.tar.gz" -O den-dash > "$good_bin"
  schema=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["schema"])' "$rel/release.json")
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rels/steps" --binary "$good_bin" \
    --steps "On a kiosk Pi with Den Dash on it: run kiosk-setup.sh again."
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rels/min-updater" --binary "$good_bin" --min-updater "$next"
  TARGET=$TARGET BUILD=$BUILD sh "$scripts/updater_release.sh" "$next" "$rels/broken-self-test" \
    --features updater-test-hooks --env DEN_DASH_UPDATE_TEST_BROKEN_SELF_TEST=1
  printf '#!/bin/sh\n# A release that does not start: it exits at once, even for --version.\nexit 1\n' > "$WORK/wont-start"
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rels/wont-start" --binary "$WORK/wont-start"
  sed -e "s/@VERSION@/$next/" -e "s/@SCHEMA@/$((schema + 1))/" "$scripts/updater_migrate_hang.sh.in" > "$WORK/migrate-hang"
  TARGET=$TARGET sh "$scripts/updater_release.sh" "$next" "$rels/migrate-hang" --binary "$WORK/migrate-hang" \
    --schema $((schema + 1))
  for r in steps min-updater broken-self-test wont-start migrate-hang; do
    gen_args="$gen_args --release $rels/$r --version $next"
  done
fi
h="$WORK/harness"
# shellcheck disable=SC2086 # $gen_args is the --release and --version pairs, split on purpose
cargo run --quiet --locked --example update-harness -- gen $gen_args --out "$h"
# shellcheck disable=SC2086
cargo run --quiet --locked --example update-harness -- check $gen_args --out "$h"
# Another set of test keys, for a fetch that trusts a planted root (an `update run` case).
planted="$WORK/harness-planted"
if [ "$runs_here" = 1 ]; then
  cargo run --quiet --locked --example update-harness -- gen --release "$rel" --version "$next" --out "$planted"
fi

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

# The `update run` cases: den-dash-update.service itself, on the install the fetch cases left.
run_cases="off tell-me-only request-limit settings-link settings-large settings-unknown request-link request-large request-unknown steps min-updater planted-trust-root lying-digest wont-start broken-self-test migrate-hang automatic last-three-exports busy-timer busy-stale power-loss-export power-loss-stage power-loss-swap power-loss-confirm"
if [ "$run" = 0 ]; then
  notice "skipped, not passed: the update run cases ($run_cases). This tree has no src/update/run.rs yet."
elif [ "$runs_here" = 0 ]; then
  notice "skipped, not passed: the update run cases ($run_cases). They need systemd and root (FETCH_DIRECT=1 has neither)."
else
  # The planted server: the same release, signed and served with the other keys.
  log2="$WORK/requests-planted.jsonl"
  : > "$log2"
  python3 "$scripts/fake_release_server.py" --dir "$planted" --release "$rel" --version "$next" \
    --port-file "$WORK/port2" --scenario-file "$WORK/scenario2" --log "$log2" &
  server2=$!
  trap 'kill "$server" "$server2" 2>/dev/null || true' EXIT
  for _ in $(seq 1 50); do [ -s "$WORK/port2" ] && break; sleep 0.1; done
  [ -s "$WORK/port2" ] || fail "the planted release server didn't start"
  origin2="https://127.0.0.1:$(cat "$WORK/port2")/"
  sh "$scripts/updater_run_cases.sh" "$bin" "$h" "$planted" "$rels" "$scenario" "$origin" "$origin2" \
    "$current" "$next" "$log" "$log2"
fi
