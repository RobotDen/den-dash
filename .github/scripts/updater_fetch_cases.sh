#!/bin/sh
# The fetch cases of the updater's CI harness (ADR 0009, "Testing it in CI"), run by updater_harness.sh
# once this tree has `den-dash update fetch`. Each case is one run of the unprivileged half against the
# fake release server, with the test hooks (feature updater-test-hooks), checked through its
# result.json (src/update/fetch.rs, `Outcome`).
#
#   updater_fetch_cases.sh BIN HARNESS RELEASE SCENARIO_FILE ORIGIN VERSION REQUEST_LOG
#
# By default each run is den-dash-update-fetch@<channel>.service, the unit exactly as the installer
# writes it, with the hooks set by a drop-in (this needs root and systemd: a CI runner). FETCH_DIRECT=1
# runs `BIN update fetch` itself instead, with --staging and --state in a temporary directory, for a
# run where there is no systemd.
set -eu
[ $# -eq 7 ] || { echo "usage: updater_fetch_cases.sh BIN HARNESS RELEASE SCENARIO ORIGIN VERSION REQUEST_LOG" >&2; exit 2; }
bin=$1 h=$2 rel=$3 scenario=$4 origin=$5 next=$6 log=$7
here=$(cd "$(dirname "$0")/../.." && pwd)
direct=${FETCH_DIRECT:-0}
fail() { echo "::error title=updater fetch case::$*" >&2; exit 1; }
tarball="den-dash-$(uname -m)-unknown-linux-musl.tar.gz"
digest=$(sed -n "s/^\([0-9a-f]\{64\}\)  $tarball\$/\1/p" "$rel/SHA256SUMS")
[ -n "$digest" ] || fail "no $tarball in the fake release's SHA256SUMS"

if [ "$direct" = 1 ]; then
  root=$(mktemp -d)
  staging="$root/staging"
  state="$root/state.json"
  conf=$h
  as_root() { "$@"; }
else
  # This test build, installed as the one-line install installs a release, with the updater on.
  inst=$(mktemp -d)
  mkdir "$inst/pkg"
  cp "$bin" "$inst/pkg/den-dash"
  cp "$here/LICENSE" "$here/NOTICE" "$here/README.md" "$inst/pkg/"
  tar -C "$inst/pkg" -czf "$inst/$tarball" den-dash LICENSE NOTICE README.md
  (cd "$inst" && sha256sum "$tarball" > SHA256SUMS)
  # No root updater run here may reach the real GitHub: the root unit has no test hooks. The same
  # gate as the installer job's (a drop-in the installer leaves alone): den-dash-update.service runs
  # only while /run/den-dash-ci-update exists, which nothing here creates. Before the install, since
  # --auto-update's enable --now starts a run at once.
  sudo mkdir -p /etc/systemd/system/den-dash-update.service.d
  printf '%s\n' '[Service]' "ExecCondition=/bin/sh -c 'test -e /run/den-dash-ci-update'" |
    sudo tee /etc/systemd/system/den-dash-update.service.d/ci-no-network.conf >/dev/null
  sudo test ! -e /run/den-dash-ci-update || fail "the root updater's gate is open: /run/den-dash-ci-update exists"
  sudo systemctl daemon-reload
  sudo sh "$here/packaging/install.sh" --base-url "file://$inst" --auto-update
  # Only the fetch unit runs here: the root updater's timer and path stay out of the way.
  sudo systemctl stop den-dash-update.timer den-dash-update.path den-dash-update.service 2>/dev/null || true
  [ -e /etc/systemd/system/den-dash-update-fetch@.service ] || fail "the installer wrote no fetch unit"
  staging=/var/lib/private/den-dash-update-fetch
  state=/var/lib/den-dash-update/state.json
  # The hooks' files where the fetch unit's dynamic user can read them.
  conf=/etc/den-dash-update-harness
  sudo mkdir -p "$conf"
  sudo cp -r "$h/trust" "$h/trust-expired" "$h/tls" "$conf/"
  sudo chmod -R a+rX "$conf"
  as_root() { sudo "$@"; }
fi

# Root's state.json, as the fetch reads it: the mode (and the channel root asked for).
set_mode() {
  printf '{"format":1,"channel":"prerelease","mode":"%s","settings_ok":true}\n' "$1" > "$h/state.tmp"
  as_root install -m 0644 "$h/state.tmp" "$state"
}

# CASE WORDS CHANNEL TRUST [small]: one fetch from an empty staging directory; result.json in $result.
run() {
  case_name=$1 words=$2 channel=$3 trust=$4 small=${5:-}
  echo "== fetch case: $case_name"
  echo "$words" > "$scenario"
  : > "$log"
  if [ "$direct" = 1 ]; then
    mkdir -p "$root/old"
    [ ! -e "$staging" ] || mv "$staging" "$root/old/$case_name.$$"
    mkdir -p "$staging"
    DEN_DASH_UPDATE_TEST_ORIGIN=$origin DEN_DASH_UPDATE_TEST_CA="$conf/tls/ca.pem" \
      DEN_DASH_UPDATE_TEST_TRUST="$conf/$trust" \
      "$bin" update fetch --channel "$channel" --staging "$staging" --state "$state" || true
  else
    sudo mkdir -p /etc/systemd/system/den-dash-update-fetch@.service.d
    printf '[Service]\nEnvironment=DEN_DASH_UPDATE_TEST_ORIGIN=%s\nEnvironment=DEN_DASH_UPDATE_TEST_CA=%s\nEnvironment=DEN_DASH_UPDATE_TEST_TRUST=%s\n' \
      "$origin" "$conf/tls/ca.pem" "$conf/$trust" |
      sudo tee /etc/systemd/system/den-dash-update-fetch@.service.d/test-hooks.conf >/dev/null
    sudo systemctl daemon-reload
    sudo systemctl stop "den-dash-update-fetch@$channel.service" 2>/dev/null || true
    # /var/lib/private is root's (0700): every test of what's in it runs as root, or it sees nothing
    # and the last case's staging (its cached list and download) would be reused.
    if sudo mountpoint -q "$staging"; then sudo umount "$staging"; fi
    # A fresh staging directory for each case: the old one is moved aside, not deleted.
    if sudo test -e "$staging"; then sudo mv "$staging" "$staging.case-$case_name.$$"; fi
    sudo test ! -e "$staging" || fail "$case_name: the last case's staging directory is still there"
    sudo install -d -m 0700 "$staging"
    if [ -n "$small" ]; then sudo mount -t tmpfs -o size=1m,mode=0700 tmpfs "$staging"; fi
    # A unit that fails to start is judged by what it wrote: every case below checks result.json,
    # and a missing one fails the case.
    sudo systemctl start "den-dash-update-fetch@$channel.service" || true
  fi
  result=$(as_root cat "$staging/result.json" 2>/dev/null || true)
  if [ "$direct" != 1 ] && [ -n "$small" ]; then sudo umount "$staging"; fi
  # Each case starts from nothing: the list was asked for without an ETag (200, never 304).
  if grep -q '"status": 304' "$log"; then fail "$case_name: the releases list was answered 304, so staging wasn't fresh"; fi
  if [ -z "$result" ]; then
    [ "$direct" = 1 ] || sudo journalctl -u "den-dash-update-fetch@$channel.service" --no-pager -n 40 || true
    fail "$case_name: no result.json"
  fi
  echo "$result"
}

# expect CHECK...: each one of key=VALUE or key!=VALUE (a dotted path into result.json, compared as
# JSON: outcome=failed, available.verified=true, reason=null), has=TEXT, lacks=TEXT, re=REGEX.
expect() {
  echo "$result" | python3 -c '
import json, re, sys
r = json.load(sys.stdin)
text = json.dumps(r, ensure_ascii=False)
def at(path):
    v = r
    for k in path.split("."):
        v = v.get(k) if isinstance(v, dict) else None
    return v
def val(s):
    try:
        return json.loads(s)
    except ValueError:
        return s
for c in sys.argv[2:]:
    k, _, v = c.partition("=")
    if k == "has":
        ok = v in text
    elif k == "lacks":
        ok = v not in text
    elif k == "re":
        ok = re.search(v, text) is not None
    elif k.endswith("!"):
        ok = at(k[:-1]) != val(v)
    else:
        ok = at(k) == val(v)
    if not ok:
        sys.exit(f"{sys.argv[1]}: expected {c}, got {text}")
' "$case_name" "$@" || fail "$case_name: see above"
}

# asked HOST PATH STATUS: the fake server's log has that request, answered with that status.
asked() {
  python3 -c '
import json, sys
host, path, status, log = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
lines = [json.loads(l) for l in open(log) if l.strip()]
hit = any(l["host"] == host and l["path"].split("?")[0] == path and l["status"] == status for l in lines)
sys.exit(0 if hit else f"expected {host} {path} -> {status}; the server saw {lines}")
' "$1" "$2" "$3" "$log" || fail "$case_name: see above"
}

# The TUF root the fetch step keeps after a refresh, and its version.
kept_root() {
  as_root cat "$staging/trust/root.json" 2>/dev/null | python3 -c 'import json, sys; print(json.load(sys.stdin)["signed"]["version"])' 2>/dev/null || echo none
}

files='(SHA256SUMS|release\.json|den-dash-[a-z0-9_]+-unknown-linux-musl\.tar\.gz)'
refused=" isn't a host the updater may reach"

set_mode off
run off good prerelease trust
expect outcome=off
[ ! -s "$log" ] || fail "off: the fetch made requests: $(cat "$log")"

set_mode automatic
run good good prerelease trust
expect outcome=available "available.version=$next" "available.sha256=$digest" available.verified=true \
  available.unchecked=null reason=null
# Verified through a TUF refresh, not the pinned fallback: the TUF host was asked, the rotation to
# root 2 was followed, and root 2 is what the fetch step kept.
asked tuf-repo-cdn.sigstore.dev /2.root.json 200
asked tuf-repo-cdn.sigstore.dev /timestamp.json 200
[ "$(kept_root)" = 2 ] || fail "good: the kept TUF root is version $(kept_root), not 2"

run wrong-identity wrong-identity prerelease trust
expect outcome=failed reason=provenance_failed "tampered.version=$next" tampered.reason=provenance_failed \
  "re=its provenance didn't check out \\(the signing identity: "

run wrong-checksum wrong-checksum prerelease trust
expect outcome=failed reason=checksum_once available=null

run cut cut prerelease trust
expect outcome=failed reason=unreachable "re=couldn't download $tarball: "

run redirect-http redirect-http prerelease trust
expect outcome=failed reason=unreachable \
  "re=couldn't download $files: http://objects\\.githubusercontent\\.com/github-production-release-asset/$files$refused"

run redirect-host redirect-host prerelease trust
expect outcome=failed reason=unreachable \
  "re=couldn't download $files: https://not-allowed\\.example/github-production-release-asset/$files$refused"

# The attestation out of reach: available, but unchecked, so never installed (ADR 0009, "The policy").
run attest-unreachable attest-unreachable prerelease trust
expect outcome=available "available.version=$next" available.verified=false available.unchecked=unreachable

# The TUF host down with nothing cached: the (test) pinned trust root is used, and it verifies.
run tuf-down-pinned tuf-down prerelease trust
expect outcome=available available.verified=true
# It did try TUF, and got the 503: the pass came from the pinned root, with nothing refreshed kept.
asked tuf-repo-cdn.sigstore.dev /2.root.json 503
[ "$(kept_root)" = none ] || fail "tuf-down-pinned: a TUF root (version $(kept_root)) was kept though the host was down"

# The pinned root past its expiry, and no refresh: can't check, tell only.
run trust-expired tuf-down prerelease trust-expired
expect outcome=available available.verified=false available.unchecked=trust_expired

# Nothing to take: a draft, a pre-release on the full-releases channel, a release out for minutes.
run draft draft prerelease trust
expect outcome=none available=null
run stable-prerelease prerelease stable trust
expect outcome=none available=null
run young young prerelease trust
expect outcome=none available=null

if [ "$direct" = 1 ]; then
  echo "::notice title=updater fetch case::small-disk needs a small filesystem (root and tmpfs): run under the unit"
else
  run small-disk good prerelease trust small
  expect outcome=failed reason=no_space "re=not enough disk space: need [0-9]+ MB"
fi

echo "updater harness: every fetch case passed"
