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
DynamicUser=yes
StateDirectory=den-dash
Restart=on-failure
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
as_root systemctl daemon-reload
as_root systemctl enable --now den-dash.service >/dev/null
say "service den-dash is running, listening on $LISTEN"
say "on first start it prints a one-time setup code; read it with:"
say "  sudo journalctl -u den-dash --no-pager | grep 'setup code'"
case "$LISTEN" in
  0.0.0.0:*|"[::]":*) say "then open http://<this machine's address>:${LISTEN##*:}/setup from any screen on your network" ;;
  *) say "then open http://$LISTEN/setup" ;;
esac
