#!/bin/sh
# The `update run` cases of the updater's CI harness (ADR 0009, "Testing it in CI"), run by
# updater_harness.sh after the fetch cases, on the install they leave: this test build (feature
# updater-test-hooks) installed by packaging/install.sh --auto-update, as vN. Each case is a run of
# den-dash-update.service itself (root, with its unprivileged fetch unit), checked through state.json,
# the journal, /readyz, the installed binary's --version and den-dash.prev.
#
#   updater_run_cases.sh BIN HARNESS PLANTED RELEASES SCENARIO ORIGIN ORIGIN2 CURRENT NEXT LOG LOG2
#
#   BIN       the vN build (what is installed, and put back between cases)
#   HARNESS   update-harness gen's directory (the test Sigstore and TUF, and TLS)
#   PLANTED   a second gen directory, with other keys: a fetch that trusts it is lying
#   RELEASES  the releases, one directory each, all of version NEXT: good, steps, min-updater,
#             wont-start, migrate-hang, broken-self-test
#   SCENARIO  the fake server's scenario file (release=NAME picks the release served)
#   ORIGIN, ORIGIN2  the fake servers: HARNESS's, and PLANTED's
#   LOG, LOG2        their request logs
#
# No case reaches the real GitHub: den-dash-update.service runs only while /run/den-dash-ci-update
# exists (the ci-no-network drop-in the fetch cases wrote), which is made for the run under test only.
set -eu
[ $# -eq 11 ] || { echo "usage: updater_run_cases.sh BIN HARNESS PLANTED RELEASES SCENARIO ORIGIN ORIGIN2 CURRENT NEXT LOG LOG2" >&2; exit 2; }
bin=$1 h=$2 planted=$3 rels=$4 scenario=$5 origin=$6 origin2=$7 current=$8 next=$9
shift 9
log=$1 log2=$2
fail() { echo "::error title=updater run case::${case_name:-setup}: $*" >&2; dump; exit 1; }
notice() { echo "::notice title=updater run case::$*"; }

prefix=/usr/local
installed="$prefix/bin/den-dash"
prev="$prefix/bin/den-dash.prev"
udir=/var/lib/den-dash-update
state="$udir/state.json"
web=/var/lib/private/den-dash
staging=/var/lib/private/den-dash-update-fetch
gate=/run/den-dash-ci-update
conf=/etc/den-dash-update-harness
busy=/run/den-dash/busy
listen=127.0.0.1:8080
work=$(mktemp -d)

dump() {
  echo "--- state.json"; sudo cat "$state" 2>/dev/null || true; echo
  echo "--- den-dash-update.service"; sudo journalctl -u den-dash-update.service --no-pager -n 40 2>/dev/null || true
}

for r in good steps min-updater wont-start migrate-hang broken-self-test; do
  [ -s "$rels/$r/SHA256SUMS" ] || fail "no release $r in $rels"
done

# --- the units: the hooks in drop-ins, the gate shut --------------------------------------------------
sudo systemctl stop den-dash-update.timer den-dash-update.path den-dash-update.service 2>/dev/null || true
sudo test -e /etc/systemd/system/den-dash-update.service.d/ci-no-network.conf ||
  fail "the ci-no-network gate drop-in isn't there: a root run could reach the real GitHub"
sudo test ! -e "$gate" || fail "the gate is open before any case"
sudo mkdir -p "$conf" "$conf/planted"
sudo cp -r "$h/trust" "$h/tls" "$conf/"
sudo cp -r "$planted/trust" "$planted/tls" "$conf/planted/"
sudo chmod -R a+rX "$conf"
# Root's check again (verify-bundle, in its sandbox) trusts the test trust root, as the fetch unit does.
printf '[Service]\nEnvironment=DEN_DASH_UPDATE_TEST_TRUST=%s\n' "$conf/trust" |
  sudo tee /etc/systemd/system/den-dash-update.service.d/test-hooks.conf >/dev/null
# fetch_hooks ORIGIN CA_DIR TRUST_DIR [lying]: the fetch unit's hooks; "lying" wraps it in a script
# that changes the digest in its result.json after it ran, as a fetch unit taken over could.
fetch_hooks() {
  d=/etc/systemd/system/den-dash-update-fetch@.service.d
  sudo mkdir -p "$d"
  printf '[Service]\nEnvironment=DEN_DASH_UPDATE_TEST_ORIGIN=%s\nEnvironment=DEN_DASH_UPDATE_TEST_CA=%s\nEnvironment=DEN_DASH_UPDATE_TEST_TRUST=%s\n' \
    "$1" "$2/ca.pem" "$3" | sudo tee "$d/test-hooks.conf" >/dev/null
  if [ "${4:-}" = lying ]; then
    printf '[Service]\nExecStart=\nExecStart=%s %%i\n' "$conf/lying-fetch.sh" | sudo tee "$d/lying.conf" >/dev/null
  else
    sudo rm -f "$d/lying.conf"
  fi
  sudo systemctl daemon-reload
}
sudo tee "$conf/lying-fetch.sh" >/dev/null <<EOF
#!/bin/sh
# The fetch unit taken over: it runs the real fetch, then says another digest was checked.
$installed update fetch --channel "\$1" || exit \$?
# Rewritten in place with a plain write: sed -i would chown its new file, which this unit's system
# call filter refuses.
r=/var/lib/den-dash-update-fetch/result.json
new=\$(sed 's/"sha256": *"[0-9a-f]\{64\}"/"sha256":"$(printf '0%.0s' $(seq 1 64))"/' "\$r") || exit 1
printf '%s\n' "\$new" > "\$r"
EOF
sudo chmod 0755 "$conf/lying-fetch.sh"

# --- reading what happened -----------------------------------------------------------------------------
# st PATH: a value of state.json, as JSON (a dotted path; a number indexes a list, -1 the last).
st() {
  sudo cat "$state" 2>/dev/null | python3 -c '
import json, sys
try:
    v = json.load(sys.stdin)
except ValueError:
    print("(no state.json)"); sys.exit()
for k in sys.argv[1].split("."):
    if isinstance(v, list):
        try:
            v = v[int(k)]
        except (ValueError, IndexError):
            v = None
    elif isinstance(v, dict):
        v = v.get(k)
    else:
        v = None
print(json.dumps(v, ensure_ascii=False))
' "$1"
}
# want WHAT EXPECTED GOT
want() { [ "$3" = "$2" ] || fail "$1: expected $2, got $3"; }
# want_st PATH EXPECTED_JSON
want_st() { want "state.json $1" "$2" "$(st "$1")"; }
says() { sudo "$1" --version 2>/dev/null | awk '{print $NF}'; }
ready() { curl -s -o /dev/null -D - "http://$listen/readyz" | tr -d '\r' | sed -n 's/^[Xx]-[Dd]en-[Dd]ash-[Vv]ersion: *//p'; }
wait_ready() { # VERSION
  for _ in $(seq 1 60); do [ "$(ready)" = "$1" ] && return 0; sleep 1; done
  fail "/readyz didn't answer with v$1 within 60 s (it says '$(ready)')"
}
# on VERSION: that version is what is installed, running and recorded, and nothing is under way.
on() {
  want "the installed binary's --version" "$1" "$(says "$installed")"
  want "/readyz's x-den-dash-version" "$1" "$(ready)"
  want_st installed.version "\"$1\""
  want_st phase null
}
journal_has() { # TEXT
  sudo journalctl -u den-dash-update.service --no-pager --since "@$started" | grep -qF -- "$1" ||
    fail "the journal doesn't have: $1"
}
newest_export() { sudo ls "$udir/exports" 2>/dev/null | grep '\.dd$' | sort | tail -n 1; }

# --- one case ------------------------------------------------------------------------------------------
# begin CASE MODE [RELEASE] [SCENARIO WORDS...]: vN installed and running, a fresh state.json and fetch
# staging, the web app's settings at MODE, the fake server serving RELEASE.
begin() {
  case_name=$1 mode=$2 release=${3:-good}
  shift 2; [ $# -gt 0 ] && shift
  echo "== run case: $case_name"
  sudo systemctl stop den-dash-update.service 2>/dev/null || true
  sudo rm -f "$gate"
  # vN back, and running: restarted only when it isn't already (systemd refuses a sixth start within
  # ten seconds, so a restart per case would soon fail), with its start count cleared first.
  sudo systemctl reset-failed den-dash.service 2>/dev/null || true
  if [ "$(says "$installed")" != "$current" ]; then
    sudo install -m 0755 "$bin" "$installed"
    sudo systemctl restart den-dash.service || fail "den-dash.service didn't restart on v$current"
  elif [ "$(ready)" != "$current" ]; then
    sudo systemctl restart den-dash.service || fail "den-dash.service didn't restart on v$current"
  fi
  wait_ready "$current"
  # A fresh state: moved aside, not deleted.
  if sudo test -e "$state"; then sudo mv "$state" "$state.before-$case_name.$$"; fi
  if sudo test -e "$staging"; then sudo mv "$staging" "$staging.run-$case_name.$$"; fi
  sudo install -d -m 0700 "$staging"
  sudo rm -f "$web/update-request"
  sudo rm -f "$web/update-settings.json"
  printf '{"channel":"prerelease","mode":"%s"}' "$mode" | sudo tee "$web/update-settings.json" >/dev/null
  echo "release=$release $*" > "$scenario"
  fetch_hooks "$origin" "$conf/tls" "$conf/trust"
  : > "$log"
  started=$(date +%s)
}
# run_updater: one run of den-dash-update.service, through the gate, to its end.
run_updater() {
  # The units' start counts cleared: the quick cases start the updater and its fetch many times within
  # seconds, and systemd refuses a sixth start within ten.
  sudo systemctl reset-failed den-dash.service den-dash-update.service den-dash-update-fetch@prerelease.service \
    den-dash-update-fetch@stable.service 2>/dev/null || true
  sudo touch "$gate"
  sudo systemctl start den-dash-update.service || true
  sudo rm -f "$gate"
  r=$(systemctl show -p Result --value den-dash-update.service)
  [ "$r" = success ] || fail "den-dash-update.service ended with $r"
  echo "   last_result: $(st last_result)"
}
request() { printf '%s' "$1" | sudo tee "$web/update-request" >/dev/null; }
# updater_running: the run hasn't ended. A oneshot unit is "activating" while it runs, which
# `systemctl is-active` counts as not active.
updater_running() {
  case "$(systemctl show -p ActiveState --value den-dash-update.service)" in
    activating | active | deactivating) return 0 ;;
    *) return 1 ;;
  esac
}

# The household, so a restore has something to bring back: this install isn't set up yet, so it is set
# up from the sample household fixture (invented people), by a drop-in for one start, then removed.
sudo mkdir -p /etc/systemd/system/den-dash.service.d
printf '[Service]\nEnvironment=DEN_DASH_FIXTURE=sample-household\n' |
  sudo tee /etc/systemd/system/den-dash.service.d/harness-fixture.conf >/dev/null
sudo systemctl daemon-reload
sudo systemctl restart den-dash.service || fail "den-dash.service didn't start with the fixture"
wait_ready "$current"
sudo rm -f /etc/systemd/system/den-dash.service.d/harness-fixture.conf
sudo systemctl daemon-reload
# household: what a restore must bring back, as JSON (the tables of people, places and lists, and the
# schema version).
household() {
  sudo python3 - "$web/den-dash.db" <<'EOF'
import json, sqlite3, sys
db = sqlite3.connect(sys.argv[1])
out = {"user_version": db.execute("PRAGMA user_version").fetchone()[0]}
for t in ("people", "places", "lists"):
    out[t] = [list(r) for r in db.execute(f"SELECT * FROM {t} ORDER BY 1")]
print(json.dumps(out, sort_keys=True))
EOF
}
[ "$(household | python3 -c 'import json,sys; print(len(json.load(sys.stdin)["people"]))')" -gt 0 ] ||
  fail "the sample household has no people"


# --- Off, Tell me only, the request limit ----------------------------------------------------------------
begin off off
run_updater
want_st last_result '"off"'
[ ! -s "$log" ] || fail "Off made requests: $(cat "$log")"
on "$current"

begin tell-me-only notify
run_updater
want_st last_result "\"v$next is available\""
want_st available.version "\"$next\""
want_st available.verified true
on "$current"

begin request-limit notify
request check
run_updater
want_st last_result "\"v$next is available\""
request check
run_updater
want_st last_result '"asked again too soon: dropped"'
sudo test ! -e "$web/update-request" || fail "the dropped request was left behind"
on "$current"

# --- The web app's files as untrusted input --------------------------------------------------------------
# settings: a link (its target says automatic, so following it would install), too large, unknown values.
target="$work/settings-target.json"
printf '{"channel":"prerelease","mode":"automatic"}' > "$target"
chmod 0644 "$target"
for how in link large unknown; do
  begin "settings-$how" automatic
  sudo rm -f "$web/update-settings.json"
  case $how in
    link) sudo ln -s "$target" "$web/update-settings.json" ;;
    large) python3 -c 'print("{\"channel\":\"prerelease\",\"mode\":\"automatic\"}" + " " * 2048)' | sudo tee "$web/update-settings.json" >/dev/null ;;
    unknown) printf '{"channel":"prerelease","mode":"yes"}' | sudo tee "$web/update-settings.json" >/dev/null ;;
  esac
  run_updater
  want_st mode '"off"'
  want_st settings_ok false
  want_st last_result '"off"'
  [ ! -s "$log" ] || fail "settings read as off still made requests: $(cat "$log")"
  on "$current"
done
want "the link's target, untouched" '{"channel":"prerelease","mode":"automatic"}' "$(cat "$target")"
# the request: a link to a file that says install, too large, an unknown word. Tell me only, so only a
# request that was read would install.
target="$work/request-target"
printf 'install' > "$target"
for how in link large unknown; do
  begin "request-$how" notify
  case $how in
    link) sudo ln -s "$target" "$web/update-request" ;;
    large) python3 -c 'print("install" + " " * 2048)' | sudo tee "$web/update-request" >/dev/null ;;
    unknown) printf 'upgrade' | sudo tee "$web/update-request" >/dev/null ;;
  esac
  run_updater
  want_st last_install_request null
  want_st last_result "\"v$next is available\""
  if sudo test -e "$web/update-request" || sudo test -L "$web/update-request"; then
    fail "the request ($how) was left behind"
  fi
  on "$current"
done
want "the request link's target, untouched" install "$(cat "$target")"

# --- Held: steps, and an updater too old ---------------------------------------------------------------
begin steps automatic steps
run_updater
want_st available.held '"steps"'
want_st lines.-1.kind '"held"'
want_st lines.-1.reason '"steps"'
want_st lines.-1.text "\"v$next is held: it has steps for you. See Settings → Updates.\""
journal_has "v$next is held: it has steps for you."
on "$current"
request install
run_updater
want_st last_result "\"Den Dash updated to v$next (from v$current)\""
on "$next"

begin min-updater automatic min-updater
prev_sum=$(sudo sha256sum "$prev" 2>/dev/null | cut -d' ' -f1 || true)
run_updater
want_st available.held '"updater_too_old"'
want_st lines.-1.reason '"updater_too_old"'
want_st lines.-1.text "\"v$next needs a newer updater: update by hand with the installer\""
on "$current"
request install
run_updater
want_st last_result "\"v$next needs a newer updater: update by hand with the installer\""
on "$current"
want "den-dash.prev, unchanged" "$prev_sum" "$(sudo sha256sum "$prev" 2>/dev/null | cut -d' ' -f1 || true)"

# --- Refused: a planted trust root, a result naming another digest -------------------------------------
# The fetch unit trusts PLANTED's keys (its own root, served by the second server, which signs the release
# with them): it says verified. Root's check again, with the real test trust root, can't check it.
begin planted-trust-root automatic
fetch_hooks "$origin2" "$conf/planted/tls" "$conf/planted/trust"
: > "$log2"
run_updater
[ -s "$log2" ] || fail "the fetch didn't ask the planted server"
want_st last_result "\"can't check where v$next came from: not installed automatically\""
want_st available.verified false
want_st lines.-1.reason '"unverified"'
on "$current"

begin lying-digest automatic
fetch_hooks "$origin" "$conf/tls" "$conf/trust" lying
run_updater
want_st last_result "\"v$next isn't installed: the download isn't the one that was checked\""
on "$current"
fetch_hooks "$origin" "$conf/tls" "$conf/trust"

# --- Installs and rollbacks, and the last three exports kept over four installs -----------------------
# The exports so far are moved aside; each of the four runs below makes one, and the newest three stay.
if sudo test -d "$udir/exports"; then sudo mv "$udir/exports" "$udir/exports.before-rollbacks.$$"; fi
made=""

begin wont-start automatic wont-start
run_updater
want_st last_result "\"Den Dash v$next didn't start; still on v$current\""
want_st skipped.-1.version "\"$next\""
want_st skipped.-1.reason '"wont_start"'
want_st lines.-1.kind '"rolled_back"'
journal_has "Den Dash v$next didn't start; still on v$current"
on "$current"
made="$made $(newest_export)"

begin broken-self-test automatic broken-self-test
run_updater
want_st last_result "\"Den Dash v$next didn't start; back on v$current\""
want_st skipped.-1.reason '"self_test_failed"'
want_st skipped.-1.text '"its updater failed its self-test"'
want_st lines.-1.kind '"rolled_back"'
journal_has "Den Dash v$next didn't start; back on v$current"
on "$current"
made="$made $(newest_export)"

begin migrate-hang automatic migrate-hang
before=$(household)
run_updater
want_st skipped.-1.reason '"no_answer"'
want_st skipped.-1.text '"didn'"'"'t answer within 60 s"'
st last_result | grep -q "didn't start; back on v$current (restored the export from " ||
  fail "the last result doesn't say the export was restored: $(st last_result)"
on "$current"
want "the household after the rollback (restored from the export)" "$before" "$(household)"
made="$made $(newest_export)"

begin automatic automatic good
run_updater
want_st last_result "\"Den Dash updated to v$next (from v$current)\""
want_st lines.-1.kind '"installed"'
journal_has "Den Dash updated to v$next (from v$current)"
on "$next"
want "den-dash.prev's --version" "$current" "$(says "$prev")"
sudo test -s "$udir/exports/$(newest_export)" || fail "no export before the install"
made="$made $(newest_export)"

# Four installs, four exports made (each at its own second), the newest three kept.
# shellcheck disable=SC2086 # $made is the names, split on purpose
want "the exports made" 4 "$(printf '%s\n' $made | sort -u | wc -l | tr -d ' ')"
# shellcheck disable=SC2086
want "the exports kept (the newest three)" "$(printf '%s\n' $made | sort | tail -n 3 | tr '\n' ' ')" \
  "$(sudo ls "$udir/exports" | grep '\.dd$' | sort | tr '\n' ' ')"

# --- A quiet moment: the busy file -----------------------------------------------------------------------
# The busy file is held by a bind mount over /run/den-dash/busy, so the running web app can't write its own
# over it (it replaces the file by a rename, which a mount point refuses).
bfile="$work/busy"
busy_write() { printf '{"written": %s, "busy": %s}' "$1" "$2" > "$bfile"; }
busy_hold() {
  busy_write "$(date +%s)" '[]'
  chmod 0644 "$bfile"
  sudo test -f "$busy" || fail "the web app hasn't written $busy"
  sudo mount --bind "$bfile" "$busy" || fail "couldn't hold $busy with a bind mount"
}
busy_release() { sudo umount "$busy" 2>/dev/null || true; }
# waiting SECONDS: the run is still going, and nothing was restarted or swapped.
waiting() {
  sleep "$1"
  updater_running || fail "the run didn't wait: $(st last_result)"
  want_st phase null
  want "the installed binary's --version while it waits" "$current" "$(says "$installed")"
  want "/readyz while it waits" "$current" "$(ready)"
  want "den-dash.service's start time while it waits" "$svc_started" \
    "$(systemctl show -p ActiveEnterTimestampMonotonic --value den-dash.service)"
}
# fetched SECONDS: this run's fetch is over and found the good release, so what follows is the wait
# for a quiet moment, not a fetch still going (staging is fresh for each case).
fetched() {
  for _ in $(seq 1 "$1"); do
    if sudo test -s "$staging/result.json" &&
      [ "$(systemctl show -p ActiveState --value 'den-dash-update-fetch@prerelease.service')" = inactive ] &&
      sudo python3 -c 'import json, sys; sys.exit(json.load(open(sys.argv[1]))["outcome"] != "available")' \
        "$staging/result.json"; then
      return 0
    fi
    sleep 1
  done
  fail "this run's fetch didn't finish with the release available within $1 s"
}
finished() { # within SECONDS
  for _ in $(seq 1 "$1"); do updater_running || return 0; sleep 1; done
  fail "the run didn't go ahead within $1 s of the house going quiet"
}

for how in timer stale; do
  begin "busy-$how" automatic good
  busy_hold
  case $how in
    # A timer running, said every 20 s as the web app would.
    timer) (while :; do busy_write "$(date +%s)" '["timer"]'; sleep 20; done) & keeper=$! ;;
    # Said once, 10 minutes ago, with the service running: Den Dash may be stuck.
    stale) busy_write "$(( $(date +%s) - 600 ))" '[]'; keeper= ;;
  esac
  svc_started=$(systemctl show -p ActiveEnterTimestampMonotonic --value den-dash.service)
  sudo touch "$gate"
  sudo systemctl reset-failed den-dash-update.service 2>/dev/null || true
  sudo systemctl start --no-block den-dash-update.service
  fetched 60
  # It looks again every 60 s: after 75 s more it has looked twice and still waits.
  waiting 75
  [ -z "$keeper" ] || kill "$keeper"
  busy_write "$(date +%s)" '[]'
  finished 150
  sudo rm -f "$gate"
  busy_release
  want_st last_result "\"Den Dash updated to v$next (from v$current)\""
  on "$next"
done

# --- Power loss: the updater killed in each phase, then run again -------------------------------------
# The run is killed while state.json says it is in that phase, and that is checked after the kill (a
# kill that lands after the step moved on tests another resume, so it counts as a missed attempt).
# Run again, the good release ends installed from each of the four phases: export and stage start
# again, swap and confirm confirm. A rollback would be a resume that undid a good release: a failure.
for step in export stage swap confirm; do
  caught=0
  for attempt in 1 2 3; do
    begin "power-loss-$step" automatic good
    sudo touch "$gate"
    sudo systemctl reset-failed den-dash-update.service 2>/dev/null || true
  sudo systemctl start --no-block den-dash-update.service
    # Watched as root, every 10 ms; the run is killed (SIGKILL, the whole unit) the moment its phase is
    # this step.
    if sudo python3 - "$state" "$step" <<'EOF'
import json, subprocess, sys, time
path, step = sys.argv[1], sys.argv[2]
end = time.time() + 180
while time.time() < end:
    try:
        p = (json.load(open(path)).get("phase") or {}).get("step")
    except (OSError, ValueError):
        p = None
    if p == step:
        subprocess.run(["systemctl", "kill", "--signal=KILL", "den-dash-update.service"], check=True)
        sys.exit(0)
    # A oneshot unit is "activating" while it runs.
    state = subprocess.run(["systemctl", "show", "-p", "ActiveState", "--value", "den-dash-update.service"],
                           capture_output=True, text=True).stdout.strip()
    if state not in ("activating", "active", "deactivating"):
        sys.exit(3)
    time.sleep(0.01)
sys.exit(4)
EOF
    then
      for _ in $(seq 1 30); do updater_running || break; sleep 1; done
      # Where it really stopped: the phase state.json kept.
      killed=$(st phase.step)
      if [ "$killed" = "\"$step\"" ]; then caught=1; break; fi
      notice "power-loss-$step: attempt $attempt was killed in $killed, not $step; trying again"
    else
      notice "power-loss-$step: attempt $attempt ended before it reached $step; trying again"
    fi
  done
  [ "$caught" = 1 ] || fail "power-loss-$step: no attempt of three was killed in $step"
  echo "   killed in: $step"
  run_updater
  want_st phase null
  # The good release, installed: never rolled back, never between.
  on "$next"
done

# Put vN back, as a clean end.
begin end off
echo "updater harness: every update run case passed"
