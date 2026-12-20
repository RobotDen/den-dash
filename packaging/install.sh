#!/bin/sh
# Den Dash installer: downloads the release binary for this machine, checks it against the release's
# SHA256SUMS, installs it, and (where systemd is present) registers and starts a service.
#
#   curl -fsSL https://github.com/RobotDen/den-dash/releases/latest/download/install.sh | sh
#
# It is plain POSIX sh (checked with shellcheck -s sh, and run under dash and bash in CI), and it is always
# run by the `sh` named on the command line, so the login shell (bash, zsh, fish, ...) doesn't matter.
#
# Options (or the matching environment variables):
#   --version vX.Y.Z   install this release instead of the latest            (DEN_DASH_VERSION)
#   --listen ADDR      address the service listens on; default 127.0.0.1:8080 (DEN_DASH_LISTEN)
#                      use 0.0.0.0:8080 to reach it from other screens
#   --prefix DIR       where the binary goes; default /usr/local             (DEN_DASH_PREFIX)
#   --no-service       install the binary only; don't touch systemd          (DEN_DASH_NO_SERVICE=1)
#   --base-url URL     download from this directory instead of the release   (DEN_DASH_BASE_URL)
#                      (a mirror, or a local directory served for testing)
#
# What it changes: <prefix>/bin/den-dash, and with the service /etc/systemd/system/den-dash.service plus
# /var/lib/den-dash (created by systemd). It prints no host names or addresses of this machine.
set -eu

REPO_URL="https://github.com/RobotDen/den-dash"
VERSION="${DEN_DASH_VERSION:-latest}"
LISTEN="${DEN_DASH_LISTEN:-127.0.0.1:8080}"
PREFIX="${DEN_DASH_PREFIX:-/usr/local}"
NO_SERVICE="${DEN_DASH_NO_SERVICE:-0}"
BASE_URL="${DEN_DASH_BASE_URL:-}"

say() { printf 'den-dash: %s\n' "$*"; }
# The options, printed by --help: from here, not by reading this file, which isn't there when piped.
usage() {
  cat <<'EOF'
Den Dash installer. Usage: sh install.sh [options], or curl -fsSL <url>/install.sh | sh -s -- [options]
  --version vX.Y.Z   install this release instead of the latest            (DEN_DASH_VERSION)
  --listen ADDR      address the service listens on; default 127.0.0.1:8080 (DEN_DASH_LISTEN)
                     use 0.0.0.0:8080 to reach it from other screens
  --prefix DIR       where the binary goes; default /usr/local             (DEN_DASH_PREFIX)
  --no-service       install the binary only; don't touch systemd          (DEN_DASH_NO_SERVICE=1)
  --base-url URL     download from this directory instead of the release   (DEN_DASH_BASE_URL)
EOF
}
die() { printf 'den-dash: error: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || die "--version needs a value"; VERSION="$2"; shift 2 ;;
    --listen) [ $# -ge 2 ] || die "--listen needs a value"; LISTEN="$2"; shift 2 ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a value"; PREFIX="$2"; shift 2 ;;
    --base-url) [ $# -ge 2 ] || die "--base-url needs a value"; BASE_URL="$2"; shift 2 ;;
    --no-service) NO_SERVICE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option: $1 (see --help)" ;;
  esac
done
# Checked before anything is downloaded or written: with the service, the prefix goes into den-dash-admin.
if [ "$NO_SERVICE" != "1" ]; then
  case "$PREFIX" in
    *[!A-Za-z0-9/_.-]*) die "--prefix may hold only letters, digits and / _ . - (it is written into den-dash-admin; --no-service allows any)" ;;
  esac
fi

# --- which build -----------------------------------------------------------------------------------
[ "$(uname -s)" = "Linux" ] || die "prebuilt binaries are for Linux; on other systems build from source (see the README)"
case "$(uname -m)" in
  x86_64|amd64) TARGET="x86_64-unknown-linux-musl" ;;
  aarch64|arm64) TARGET="aarch64-unknown-linux-musl" ;;
  armv7l|armv6l) die "this is a 32-bit ARM system; Den Dash needs a 64-bit OS (on a Raspberry Pi, install the 64-bit image)" ;;
  *) die "no prebuilt binary for this CPU ($(uname -m)); build from source (see the README)" ;;
esac
ASSET="den-dash-${TARGET}.tar.gz"

if [ -z "$BASE_URL" ]; then
  case "$VERSION" in
    latest) BASE_URL="${REPO_URL}/releases/latest/download" ;;
    v*) BASE_URL="${REPO_URL}/releases/download/${VERSION}" ;;
    *) BASE_URL="${REPO_URL}/releases/download/v${VERSION}" ;;
  esac
fi

# The protocol comes from the URL and holds for every redirect too: an https download can never be
# redirected to plain http. Plain http or file:// only when --base-url names one explicitly.
case "$BASE_URL" in
  https://*) PROTO='=https' ;;
  http://*) PROTO='=http'; say "warning: downloading over plain http from --base-url" ;;
  file://*) PROTO='=file' ;;
  *) die "--base-url must start with https://, http:// or file://" ;;
esac

# --- tools ------------------------------------------------------------------------------------------
# curl only: it can hold redirects to the same protocol policy (wget cannot).
command -v curl >/dev/null 2>&1 || die "needs curl"
fetch() { curl -fsSL --proto "$PROTO" --proto-redir "$PROTO" -o "$2" "$1"; }
if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "needs sha256sum or shasum to check the download"
fi
command -v tar >/dev/null 2>&1 || die "needs tar"

# as_root CMD...: run as root, through sudo when needed.
as_root() {
  if [ "$(id -u)" -eq 0 ]; then "$@"
  elif command -v sudo >/dev/null 2>&1; then sudo "$@"
  else die "needs root for: $* (run as root, install sudo, or use --prefix with --no-service)"
  fi
}
# writable DIR: true when DIR, or the nearest parent that exists, is writable by this user.
writable() {
  d=$1
  while [ ! -e "$d" ]; do d=$(dirname "$d"); done
  [ -w "$d" ]
}
if writable "$PREFIX"; then in_prefix() { "$@"; }; else in_prefix() { as_root "$@"; }; fi

# --- download and verify ----------------------------------------------------------------------------
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT INT TERM

say "downloading $ASSET ($VERSION)"
fetch "${BASE_URL}/${ASSET}" "$TMP/$ASSET" || die "download failed: ${BASE_URL}/${ASSET}"
fetch "${BASE_URL}/SHA256SUMS" "$TMP/SHA256SUMS" || die "download failed: ${BASE_URL}/SHA256SUMS"

expected=$(awk -v f="$ASSET" '$2 == f || $2 == "*" f { print $1 }' "$TMP/SHA256SUMS")
[ -n "$expected" ] || die "SHA256SUMS has no entry for $ASSET"
actual=$(sha256 "$TMP/$ASSET")
[ "$expected" = "$actual" ] || die "checksum mismatch for $ASSET: refusing to install"
say "checksum ok"

tar -xzf "$TMP/$ASSET" -C "$TMP"
[ -f "$TMP/den-dash" ] || die "the archive does not contain den-dash"

# --- install ----------------------------------------------------------------------------------------
in_prefix mkdir -p "$PREFIX/bin"
in_prefix install -m 0755 "$TMP/den-dash" "$PREFIX/bin/den-dash"
say "installed $PREFIX/bin/den-dash ($("$PREFIX/bin/den-dash" --version 2>/dev/null || echo 'version unknown'))"

if [ "$NO_SERVICE" = "1" ] || ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then
  say "no service installed. Start it with:"
  say "  DEN_DASH_LISTEN=$LISTEN DEN_DASH_DATA_DIR=\$HOME/.local/share/den-dash $PREFIX/bin/den-dash"
  exit 0
fi

UNIT=/etc/systemd/system/den-dash.service
as_root tee "$UNIT" >/dev/null <<EOF
[Unit]
Description=Den Dash
Documentation=${REPO_URL}
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=$PREFIX/bin/den-dash
Environment=DEN_DASH_LISTEN=$LISTEN
Environment=DEN_DASH_DATA_DIR=/var/lib/den-dash
Environment=DEN_DASH_SETUP_CODE_FILE=/var/lib/den-dash/setup-code
DynamicUser=yes
StateDirectory=den-dash
# Den Dash keeps its data directory 0700; systemd would put its default 0755 back on each start.
StateDirectoryMode=0700
Restart=on-failure
# Den Dash stops within a few seconds of SIGTERM (it waits at most 5 s for open requests); this
# bounds a stop that somehow doesn't, instead of systemd's default 90 s.
TimeoutStopSec=20
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=yes
LockPersonality=yes
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
EOF
# The admin commands, as the service's own (dynamic) user: run as root, any file they write keeps the
# service's owner, and nothing they print goes to the journal.
ADMIN="$PREFIX/sbin/den-dash-admin"
in_prefix mkdir -p "$PREFIX/sbin"
as_root tee "$ADMIN" >/dev/null <<EOF
#!/bin/sh
# den-dash-admin: Den Dash's admin commands on the one-line install, run as the service's own
# (dynamic) user so the database keeps its owner. Root only. Written by the installer.
#
#   den-dash-admin code            a one-time code for the settings pages (/admin)
#   den-dash-admin setup-code      the first-run setup code, until the install is set up
#   den-dash-admin export FILE     write an export to FILE (it must not exist)
#   den-dash-admin export --readable DIR
#                                  a readable export into DIR (new): Markdown and CSV to read, not to restore
#   den-dash-admin restore FILE    restore FILE, with the service stopped
#   den-dash-admin household-replace FILE [--dry-run]
#                                  replace the household with a household file's (docs/household.md)
#   den-dash-admin theme use ID    use the theme from pack ID (casita, say; den-dash-admin pack list)
#   den-dash-admin pack list       the packs, built in and installed, and which have a theme
#   den-dash-admin kiosk-key DISPLAY UID
#                                  a display's kiosk key for desktop user UID, printed once; sets up
#                                  the kiosk socket for that user (docs/adr/0003-kiosk-reattaches-by-itself.md)
set -eu
BIN="$PREFIX/bin/den-dash"
STATE=/var/lib/private/den-dash
die() { printf 'den-dash-admin: %s\n' "\$*" >&2; exit 1; }
[ "\$(id -u)" = 0 ] || die "run it as root: sudo den-dash-admin \$*"
run() {
  systemd-run --quiet --pipe --wait --collect --service-type=exec \\
    -p DynamicUser=yes -p User=den-dash -p StateDirectory=den-dash -p StateDirectoryMode=0700 \\
    -p Environment=DEN_DASH_LOG=warn \\
    "\$BIN" --data-dir /var/lib/den-dash "\$@"
}
case "\${1:-}" in
  code) run admin code ;;
  setup-code)
    [ -s "\$STATE/setup-code" ] || die "no setup code is waiting: the install is set up (use: den-dash-admin code)"
    cat "\$STATE/setup-code" ;;
  export)
    if [ "\${2:-}" = --readable ]; then
      [ \$# -eq 3 ] || die "usage: den-dash-admin export --readable DIR"
      umask 077
      if [ -e "\$3" ] || [ -L "\$3" ]; then die "\$3 already exists"; fi
      # The export goes to a private temporary file, then becomes the readable files as root, so
      # DIR is made where root can write it and the service user needs no access to it.
      tmp=\$(mktemp) || die "can't make a temporary file"
      trap 'rm -f "\$tmp"' EXIT
      run export --to - > "\$tmp" || die "export failed"
      "\$BIN" export --readable "\$3" --from "\$tmp" || die "the readable export failed"
      # Theirs, when run through sudo: the files are for the person who asked for them.
      if [ -n "\${SUDO_UID:-}" ] && [ -n "\${SUDO_GID:-}" ]; then chown -R "\$SUDO_UID:\$SUDO_GID" "\$3"; fi
      exit 0
    fi
    [ \$# -eq 2 ] || die "usage: den-dash-admin export FILE | export --readable DIR"
    umask 077
    # Created new, never through a link someone left there: noclobber opens it with O_EXCL, and the
    # export is written to that same open file, so nothing can be swapped in between.
    if [ -e "\$2" ] || [ -L "\$2" ]; then die "\$2 already exists"; fi
    status=0
    ( set -C; { command exec > "\$2"; } 2>/dev/null || exit 97; run export --to - ) || status=\$?
    case "\$status" in
      0) ;;
      97) die "\$2 already exists" ;;
      *) rm -f "\$2"; die "export failed" ;;
    esac
    printf 'den-dash-admin: exported to %s\n' "\$2" ;;
  restore)
    [ \$# -eq 2 ] || die "usage: den-dash-admin restore FILE"
    [ -r "\$2" ] || die "can't read \$2"
    # Its kiosk socket first, if it has one (it stops with the service; this covers one started
    # alone), so no connection can start the service between the check below and the restore.
    sock_was=\$(systemctl is-active den-dash-kiosk.socket 2>/dev/null || true)
    systemctl stop den-dash-kiosk.socket 2>/dev/null || true
    # Not while it runs, starts, or restarts after a crash: only when stopped.
    case "\$(systemctl is-active den-dash || true)" in
      inactive|failed|unknown) ;;
      *)
        # Running: leave the socket as it was.
        [ "\$sock_was" != active ] || systemctl start den-dash-kiosk.socket 2>/dev/null || true
        die "stop the service first: systemctl stop den-dash" ;;
    esac
    aside=""
    if [ -d "\$STATE" ] && [ -n "\$(ls -A "\$STATE")" ]; then
      aside="\$STATE.before-restore-\$(date +%Y%m%d-%H%M%S)"
      mv "\$STATE" "\$aside"
      printf 'den-dash-admin: moved the current data aside to %s\n' "\$aside"
    fi
    if ! run restore - < "\$2"; then
      # Whatever the failed restore wrote is moved aside too, so the data directory is as it was.
      failed=""
      if [ -e "\$STATE" ] && { [ -n "\$aside" ] || [ -n "\$(ls -A "\$STATE")" ]; }; then
        failed="\$STATE.failed-restore-\$(date +%Y%m%d-%H%M%S)"
        mv "\$STATE" "\$failed"
      fi
      if [ -n "\$aside" ]; then
        mv "\$aside" "\$STATE"
        die "restore failed; the data that was there is back in place"
      fi
      [ -z "\$failed" ] || die "restore failed; there was no data before, and what it wrote is in \$failed"
      die "restore failed; nothing was there before, and nothing was changed"
    fi
    printf 'den-dash-admin: start it again with: systemctl start den-dash\n' ;;
  household-replace)
    # Read by root and passed on standard input: the household file stays private to whoever wrote it.
    case "\$#:\${3:-}" in
      2:|3:--dry-run) ;;
      *) die "usage: den-dash-admin household-replace FILE [--dry-run]" ;;
    esac
    if [ ! -f "\$2" ] || [ ! -r "\$2" ]; then die "can't read \$2"; fi
    if [ "\${3:-}" = --dry-run ]; then
      run admin household replace - --dry-run < "\$2"
    else
      run admin household replace - < "\$2"
    fi ;;
  theme)
    case "\$#:\${2:-}" in
      3:use) ;;
      *) die "usage: den-dash-admin theme use ID" ;;
    esac
    run theme use "\$3" ;;
  pack)
    case "\$#:\${2:-}" in
      2:list) ;;
      *) die "usage: den-dash-admin pack list" ;;
    esac
    run pack list ;;
  kiosk-key)
    [ \$# -eq 3 ] || die "usage: den-dash-admin kiosk-key DISPLAY UID"
    case "\$3" in ''|*[!0-9]*) die "UID is the desktop user's number (id -u)" ;; esac
    case "\$2" in ''|*[!a-z0-9-]*) die "DISPLAY is a display's id (Settings > Displays)" ;; esac
    gid=\$(getent passwd "\$3" | cut -d: -f4)
    [ -n "\$gid" ] || die "no user with uid \$3 on this machine"
    # One kiosk user per machine (ADR 0003): the socket opens to one group. Another user's key
    # would take it from the kiosk already set up, which would stop re-attaching without a word.
    unit=/etc/systemd/system/den-dash-kiosk.socket
    was=\$(sed -n 's/^SocketGroup=//p' "\$unit" 2>/dev/null || true)
    [ -z "\$was" ] || [ "\$was" = "\$gid" ] ||
      die "the kiosk socket is for another desktop user's group (gid \$was): one kiosk user per machine; to move it to this user, remove \$unit first"
    # Only the key on standard output; the rest goes to standard error. Made while the service runs,
    # as the other admin commands are: Den Dash reads kiosk keys from its database at each request.
    run admin kiosk-key create --display "\$2" --uid "\$3" || die "couldn't make the kiosk key"
    # The socket the kiosk trades its key on: only root and that user's group may open it, and Den
    # Dash checks the caller's uid as well. systemd hands it to the service (Sockets=).
    want_unit=\$(cat <<UNIT
# Den Dash's kiosk socket (ADR 0003), written by den-dash-admin kiosk-key.
[Unit]
Description=Den Dash kiosk socket
# Stopped and restarted with the service: a socket left listening while the service is stopped would
# start it again at the first connection, in the middle of a restore or an upgrade.
PartOf=den-dash.service

[Socket]
ListenStream=/run/den-dash-kiosk/kiosk.sock
SocketUser=root
SocketGroup=\$gid
SocketMode=0660
DirectoryMode=0755
FileDescriptorName=kiosk
Service=den-dash.service

[Install]
WantedBy=sockets.target
UNIT
)
    dropin=/etc/systemd/system/den-dash.service.d/kiosk.conf
    want_dropin=\$(printf '%s\n' '# Den Dash takes the kiosk socket (den-dash-admin kiosk-key).' '[Unit]' \
      'Wants=den-dash-kiosk.socket' 'After=den-dash-kiosk.socket' '[Service]' 'Sockets=den-dash-kiosk.socket')
    # Set up once: the service receives the socket only when it starts, so writing (or changing) the
    # socket's unit restarts it, once. Later keys change nothing here and restart nothing.
    if [ "\$(cat "\$unit" 2>/dev/null)" != "\$want_unit" ] || [ "\$(cat "\$dropin" 2>/dev/null)" != "\$want_dropin" ] ||
       ! systemctl is-active --quiet den-dash-kiosk.socket; then
      umask 022
      printf '%s\n' "\$want_unit" > "\$unit"
      mkdir -p "\${dropin%/*}"
      printf '%s\n' "\$want_dropin" > "\$dropin"
      systemctl daemon-reload
      systemctl enable den-dash-kiosk.socket >/dev/null 2>&1 || die "couldn't enable den-dash-kiosk.socket"
      printf 'den-dash-admin: set up the kiosk socket; den-dash restarts once to take it\n' >&2
      # The socket restarts with it (PartOf=), or starts first (Wants=, After=) the first time.
      # Only if it runs: a stopped service takes the socket at its next start.
      systemctl try-restart den-dash || die "couldn't restart den-dash: systemctl status den-dash den-dash-kiosk.socket"
    fi ;;
  *) die "usage: den-dash-admin code | setup-code | export FILE | export --readable DIR | restore FILE | household-replace FILE [--dry-run] | theme use ID | pack list | kiosk-key DISPLAY UID" ;;
esac
EOF
as_root chmod 0755 "$ADMIN"

as_root systemctl daemon-reload
as_root systemctl enable den-dash.service >/dev/null
# An upgrade or a new --listen over a running service: restart it, so it runs the new binary and
# unit (enable --now leaves a running service as it is).
if as_root systemctl is-active --quiet den-dash.service; then
  say "restarting den-dash: waiting for the running one to stop (a few seconds) and the new one to start"
  as_root systemctl restart den-dash.service
  say "service den-dash restarted on the new version, listening on $LISTEN"
else
  as_root systemctl start den-dash.service
  say "service den-dash is running, listening on $LISTEN"
fi
say "first-run setup code:  sudo $ADMIN setup-code   (open /setup and enter it)"
say "admin code later:      sudo $ADMIN code         (open /admin and enter it)"
case "$LISTEN" in
  127.0.0.1:*|localhost:*|\[::1\]:*)
    say "it answers on this machine only. From another computer, use an SSH tunnel:"
    say "  ssh -L 8080:$LISTEN <user>@<device>   then open http://127.0.0.1:8080"
    say "to serve other screens on your network, install again with --listen 0.0.0.0:8080;"
    say "anyone who can reach it then sees the display pages, so do that only on a network you trust" ;;
esac
case "$LISTEN" in
  0.0.0.0:*|"[::]":*) say "then open http://<this machine's address>:${LISTEN##*:}/setup from any screen on your network" ;;
  *) say "then open http://$LISTEN/setup" ;;
esac
