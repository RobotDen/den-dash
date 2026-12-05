#!/usr/bin/env bash
# A component integration on the one-line install, under the systemd unit exactly as the installer
# writes it: install, set up the sample household, bind the JSON feed component (a WebAssembly
# component, compiled once and loaded from the host's cache, D28) to a fake feed on this machine,
# start a lab command center, and wait until the feed's data is on its Kubernetes card, read
# through the display's own data route. It fails if no data arrives, and shows the journal's
# integration lines.
#
# Also a probe, printed and never failing: which of the unit's directives (if any) stops a file in
# the service's StateDirectory from being mapped executable, as wasmtime does when it loads a
# compiled component from its file.
#
# With NOEXEC_STATE=1, /var/lib/private (where systemd keeps a DynamicUser service's state) is made
# a noexec mount first, as a machine's own mounts can make it: the condition that left every
# component unloadable on such an install. The probe then also tries the operator's workaround, an
# ExecPaths= drop-in on the state directory.
#
# usage: systemd-components.sh RELEASE_DIR   (run as a user with sudo, on a machine with systemd)
set -euo pipefail
REL=$1
NOEXEC_STATE=${NOEXEC_STATE:-0}
# With VERSION=vX.Y.Z, that published release is installed instead of RELEASE_DIR's build; with
# WORKAROUND=1, the operator's workaround for a noexec state directory is applied after installing:
# a drop-in that lets the state directory be mapped executable (docs/install.md).
VERSION=${VERSION:-}
WORKAROUND=${WORKAROUND:-0}
BASE=http://127.0.0.1:8080
ORIGIN=(-H "Origin: $BASE")

if [ "$NOEXEC_STATE" = 1 ]; then
  echo "::group::make /var/lib/private a noexec mount"
  sudo mkdir -p /var/lib/private
  sudo chmod 700 /var/lib/private
  sudo mount --bind /var/lib/private /var/lib/private
  sudo mount -o remount,bind,noexec,nosuid,nodev /var/lib/private
  findmnt -no TARGET,OPTIONS /var/lib/private
  echo "::endgroup::"
fi

echo "::group::install"
if [ -n "$VERSION" ]; then
  sudo sh packaging/install.sh --version "$VERSION"
else
  (cd "$REL" && sha256sum den-dash-*.tar.gz > SHA256SUMS)
  sudo sh packaging/install.sh --base-url "file://$PWD/$REL"
fi
if [ "$WORKAROUND" = 1 ]; then
  sudo mkdir -p /etc/systemd/system/den-dash.service.d
  printf '[Service]\nExecPaths=/var/lib/private/den-dash\n' | sudo tee /etc/systemd/system/den-dash.service.d/exec.conf
  sudo systemctl daemon-reload
  sudo systemctl restart den-dash
fi
for _ in $(seq 1 50); do curl -fsS "$BASE/readyz" >/dev/null 2>&1 && break; sleep 0.2; done
systemctl --version | head -1
uname -r
getconf PAGESIZE
echo "::endgroup::"

echo "::group::probe: may a file in the StateDirectory be mapped executable?"
# The unit's own [Service] lines, from the installed unit file.
mapfile -t DIRECTIVES < <(sed -n '/^\[Service\]/,/^\[/p' /etc/systemd/system/den-dash.service |
  grep -E '^(DynamicUser|StateDirectory|NoNewPrivileges|Protect|Private|Restrict|Lock|SystemCall|MemoryDeny|NoExec|ExecPaths)')
printf '  %s\n' "${DIRECTIVES[@]}"
probe() {
  local props=()
  for d in "$@"; do props+=(-p "$d"); done
  sudo systemd-run --quiet --pipe --wait --collect --service-type=exec \
    -p StateDirectory=den-dash-probe "${props[@]}" \
    /usr/bin/python3 -c '
import mmap, os
p = "/var/lib/den-dash-probe/probe.bin"
with open(p, "wb") as f:
    f.write(b"\0" * 65536)
with open(p, "rb") as f:
    try:
        mmap.mmap(f.fileno(), 0, prot=mmap.PROT_READ | mmap.PROT_EXEC)
        print("exec mapping: allowed")
    except OSError as e:
        print("exec mapping: refused,", e)
os.system("findmnt -no TARGET,OPTIONS -T /var/lib/den-dash-probe")
' 2>&1 || echo "probe failed to run"
}
NOSTATE=()
for d in "${DIRECTIVES[@]}"; do case $d in StateDirectory=*) ;; *) NOSTATE+=("$d") ;; esac; done
echo "with every directive:"; probe "${NOSTATE[@]}"
for drop in "${NOSTATE[@]}"; do
  rest=()
  for d in "${NOSTATE[@]}"; do [ "$d" = "$drop" ] || rest+=("$d"); done
  echo "without $drop:"; probe "${rest[@]}"
done
echo "with none:"; probe
if [ "$NOEXEC_STATE" = 1 ]; then
  echo "with every directive, and the workaround ExecPaths=/var/lib/private/den-dash-probe:"
  probe "${NOSTATE[@]}" ExecPaths=/var/lib/private/den-dash-probe
fi
pid=$(systemctl show -p MainPID --value den-dash)
echo "the service's own view of its data directory:"
sudo nsenter -t "$pid" -m findmnt -no TARGET,OPTIONS -T /var/lib/den-dash || true
echo "::endgroup::"

echo "::group::set up, sign in, bind a component integration"
code=$(sudo den-dash-admin setup-code)
curl -fsS -o /dev/null "${ORIGIN[@]}" --data-urlencode "code=$code" -d start=sample-household "$BASE/setup"
acode=$(sudo den-dash-admin code | sed -n 's/^Admin code[^:]*: //p')
cookie=$(curl -s -D - -o /dev/null "${ORIGIN[@]}" -d "code=$acode" "$BASE/admin" |
  sed -n 's/^[Ss]et-[Cc]ookie: dd_admin=\([^;]*\).*/\1/p' | tr -d '\r')
[ -n "$cookie" ] || { echo "no admin session" >&2; exit 1; }
admin=(-H "Cookie: dd_admin=$cookie" "${ORIGIN[@]}")

# The fake feed: status lists in the capability's shape, from this machine.
feed=$(mktemp -d)
cat > "$feed/status.json" <<'JSON'
{"groups":[{"id":"kubernetes","name":"Kubernetes"}],
 "items":[{"id":"n1","name":"invented-node","group":"kubernetes","state":"ok","detail":"from the fake feed"}]}
JSON
(cd "$feed" && python3 -m http.server 8099 --bind 127.0.0.1 >/dev/null 2>&1 &)
for _ in $(seq 1 50); do curl -fsS http://127.0.0.1:8099/status.json >/dev/null 2>&1 && break; sleep 0.2; done

curl -fsS -o /dev/null "${admin[@]}" -d capability=status -d provider=json-feed/local -d editing= -d default=1 \
  -d id=lab-feed -d label="Lab feed" --data-urlencode "s_address=http://127.0.0.1:8099/status.json" \
  "$BASE/settings/bind"
curl -fsS -o /dev/null "${admin[@]}" --data-urlencode "name=Rack wall" -d place=kitchen \
  --data-urlencode template=lab/command-center "$BASE/settings/displays/new"
echo "::endgroup::"

echo "::group::wait for the feed's data on the command center's card"
deadline=$((SECONDS + 180))
while [ $SECONDS -lt $deadline ]; do
  if curl -fsS "${admin[@]}" "$BASE/api/v0/displays/rack-wall/scenes/overview" | grep -q invented-node; then
    echo "the Kubernetes card shows the feed's data"
    echo "::endgroup::"
    exit 0
  fi
  sleep 2
done
echo "::endgroup::"
echo "no data from the component integration within 180 s; the journal says:" >&2
sudo journalctl -u den-dash --no-pager | grep -E 'integration|component|executable' | tail -20 >&2
exit 1
