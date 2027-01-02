#!/bin/sh
# Den Dash kiosk setup for Raspberry Pi OS with the desktop (labwc): Chromium starts full screen on one
# display's page when the desktop starts (and again if it ends), touch reaches the page as touch
# (labwc's mouse emulation off), and Wi-Fi power save can be turned off for a connection.
# POSIX sh; run it with `sh kiosk-setup.sh`, as the desktop user (not root). It prints every change,
# changes nothing with --dry-run, and running it again changes nothing that is already right.
#
#   sh kiosk-setup.sh --display <display> [--url URL] [--profile DIR] [--no-systemd] [--ssid <ssid>] [--new-key] [--dry-run]
#
# See docs/kiosk.md.
set -eu

URL="http://127.0.0.1:8080"
DISPLAY_ID=""
SSID=""
PROFILE=""
DEFAULT_PROFILE=0
NO_SYSTEMD=0
NEW_KEY=0
NO_AUTO_UPDATE=0
DRY=0

usage() {
  cat <<'EOF'
Usage: sh kiosk-setup.sh --display <display> [options]

Starts Chromium full screen on Den Dash's page for one display whenever the desktop starts, and
again whenever it ends (a crash): an XDG autostart entry in ~/.config/autostart runs a small
launcher, ~/.local/share/den-dash-kiosk/kiosk, which keeps the browser running under a systemd
user unit (~/.config/systemd/user/den-dash-kiosk.service, Restart=always) or, with no systemd
user manager, in a loop of its own. The browser has its own profile, so the screen stays paired
across restarts. Before the browser, the launcher runs ~/.config/den-dash-kiosk-pre-start if you
have made one (an executable file: pinning the sound output, say).
It also makes touch native for labwc: ~/.config/labwc/rc.xml says mouseEmulation="no" for the
touchscreens (labwc's mouse emulation can keep taps from reaching the page). Without a rc.xml of
your own it starts from a copy of the system's; a file it changes is kept as it was in
rc.xml.before-den-dash. And it turns Chromium's password manager off (a managed policy, written
with sudo), so the screen never offers to save a PIN.
When Den Dash runs on this machine (the one-line install), it also gets a kiosk key for the display
(with sudo), kept in ~/.local/share/den-dash-kiosk/key: before each browser start the launcher
trades it for a one-time ticket, so a screen that lost its pairing attaches again by itself. And it
turns on Den Dash's automatic updates (with sudo), so a kiosk nobody logs in to stays up to date
(docs/adr/0009-automatic-updates.md); --no-auto-update leaves them as they are.

  --display ID    the display's id, as in Settings -> Displays (for /d/<display>)
  --url URL       where Den Dash answers; default http://127.0.0.1:8080 (on this machine)
  --profile DIR   keep the browser profile a screen already uses (its full path), so it needn't
                  pair again; a later run without it keeps the one the launcher names
  --default-profile
                  go back to the kiosk's own profile, ~/.config/den-dash-kiosk
  --no-systemd    restart the browser with the launcher's loop even where systemd could
  --ssid NAME     also turn Wi-Fi power save off for this NetworkManager connection
  --new-key       make a new kiosk key even if the kept one works (the old one stops working)
  --no-auto-update
                  leave Den Dash's automatic updates as they are (they're turned on otherwise)
  --dry-run       print what would change, change nothing
  -h, --help      this text

Run it as the desktop user. Everything it changes is printed; see docs/kiosk.md.
EOF
}

say() { printf 'kiosk-setup: %s\n' "$*"; }
die() { printf 'kiosk-setup: %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
  case "$1" in
    --display) [ $# -ge 2 ] || die "--display needs a value"; DISPLAY_ID=$2; shift 2 ;;
    --url) [ $# -ge 2 ] || die "--url needs a value"; URL=$2; shift 2 ;;
    --ssid) [ $# -ge 2 ] || die "--ssid needs a value"; SSID=$2; shift 2 ;;
    --profile) [ $# -ge 2 ] || die "--profile needs a value"; PROFILE=$2; shift 2 ;;
    --default-profile) DEFAULT_PROFILE=1; shift ;;
    --no-systemd) NO_SYSTEMD=1; shift ;;
    --new-key) NEW_KEY=1; shift ;;
    --no-auto-update) NO_AUTO_UPDATE=1; shift ;;
    --dry-run) DRY=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown option: $1" ;;
  esac
done

[ -n "$DISPLAY_ID" ] || { usage >&2; die "--display is required"; }
case "$DISPLAY_ID" in
  *[!A-Za-z0-9_-]*) die "--display: use the display's id (letters, digits, - and _)" ;;
esac
case "$URL" in
  http://*|https://*) ;;
  *) die "--url: give an http:// or https:// address" ;;
esac
case "$URL" in
  # Only characters a desktop entry's Exec line takes as they are: no %, which it reads as a field
  # code, and none of the characters it requires quoted (~, spaces, quotes, $, ...).
  *[!A-Za-z0-9:/._\[\]-]*) die "--url: use letters, digits and : / . _ - [ ] only (no %, ~ or spaces), like http://192.0.2.10:8080" ;;
esac
URL=${URL%/}
[ "$(id -u)" != 0 ] || die "run it as the desktop user, not root (it sets up that user's desktop)"
[ -n "${HOME:-}" ] || die "HOME is not set"
# The autostart entry's Exec line names paths under HOME unquoted.
case "$HOME" in
  *[!A-Za-z0-9/._-]*) die "HOME ($HOME) has characters the autostart entry can't hold; see docs/kiosk.md to set it up by hand" ;;
esac
[ -z "$PROFILE" ] || [ "$DEFAULT_PROFILE" = 0 ] || die "--profile and --default-profile: choose one"
# The profile holds the screen's pairing, so a run without --profile keeps the one the launcher already
# names (from an earlier --profile); --default-profile goes back to the kiosk's own.
LAUNCHER="$HOME/.local/share/den-dash-kiosk/kiosk"
KEPT=""
if [ -z "$PROFILE" ] && [ "$DEFAULT_PROFILE" = 0 ] && [ -f "$LAUNCHER" ]; then
  KEPT=$(sed -n "s/.*--user-data-dir='\([^']*\)'.*/\1/p" "$LAUNCHER" | head -n 1)
fi
if [ -z "$PROFILE" ] && [ -n "$KEPT" ]; then
  PROFILE=$KEPT
  case "$PROFILE" in
    /*) ;;
    *) die "the launcher names a browser profile kiosk-setup.sh can't read ($PROFILE); give --profile or --default-profile" ;;
  esac
  case "$PROFILE" in
    *[!A-Za-z0-9/._-]*) die "the launcher names a browser profile kiosk-setup.sh can't read ($PROFILE); give --profile or --default-profile" ;;
  esac
elif [ -z "$PROFILE" ]; then
  PROFILE="$HOME/.config/den-dash-kiosk"
else
  PROFILE=${PROFILE%/}
  case "$PROFILE" in
    /*) ;;
    *) die "--profile: give the profile's full path, like /home/pi/.config/chromium" ;;
  esac
  case "$PROFILE" in
    *[!A-Za-z0-9/._-]*) die "--profile: use letters, digits and / . _ - only" ;;
  esac
  # It keeps a profile a screen already uses (its pairing is in it): a typo would quietly start a new one.
  [ -d "$PROFILE" ] || die "--profile: there is no browser profile at $PROFILE"
fi

if [ "$DRY" = 1 ]; then say "dry run: nothing will be changed"; fi
changed=0
if [ -n "$KEPT" ] && [ "$PROFILE" = "$KEPT" ]; then
  say "browser profile: $PROFILE (kept from the launcher; --default-profile goes back to the kiosk's own)"
else
  say "browser profile: $PROFILE"
fi

# --- the browser --------------------------------------------------------------------------------------
BROWSER=""
for b in chromium chromium-browser; do
  if command -v "$b" >/dev/null 2>&1; then BROWSER=$(command -v "$b"); break; fi
done
if [ -z "$BROWSER" ]; then
  [ "$DRY" = 1 ] || die "Chromium isn't installed: sudo apt install chromium (Raspberry Pi OS has it by default)"
  say "Chromium isn't installed here; the kiosk below assumes /usr/bin/chromium"
  BROWSER=/usr/bin/chromium
fi
case "$BROWSER" in
  *[!A-Za-z0-9/._-]*) die "Chromium's path ($BROWSER) has characters the kiosk can't hold; see docs/kiosk.md to set it up by hand" ;;
esac

# A profile of its own: the pairing cookie lives in it, so it must persist (never --incognito), and
# the screen's browser stays apart from any browser someone signs in to the settings with. --profile
# keeps one a screen already uses, so it needn't pair again.
PAGE="$URL/d/$DISPLAY_ID"

# The pairing cookie must not depend on a keyring. A kiosk with autologin has no unlocked keyring, and
# Chromium on Linux also asks the desktop portal for the key that encrypts its cookies: when it can't get
# one at a start (a keyring daemon still starting), it drops the cookies it can't read, the pairing with
# them. So the screen keeps its secrets in the profile itself (--password-store=basic) and doesn't ask the
# portal (two features off). Chromium takes only the last --disable-features, and its own flags files
# (/etc/chromium.d on Debian and Raspberry Pi OS, /etc/chromium-browser/customizations on Ubuntu, read
# by the chromium wrapper before ours) may disable features too, so the kiosk's one list carries theirs.
DISABLE_FEATURES=DbusSecretPortal,SecretPortalKeyProviderUseForEncryption
# CI points this at a test directory.
FLAGS_DIRS=${DEN_DASH_KIOSK_CHROMIUM_FLAGS_DIRS:-/etc/chromium.d /etc/chromium-browser/customizations}
for d in $FLAGS_DIRS; do
  [ -d "$d" ] || continue
  # What the wrapper's shell would treat as a comment sets nothing, so it adds nothing: a line
  # starting with # (after any spaces), and the rest of a line from a # after a space.
  for feature in $(cat "$d"/* 2>/dev/null | sed -e 's/^[[:space:]]*#.*$//' -e 's/[[:space:]]#.*$//' |
                   grep -o -e '--disable-features=[A-Za-z0-9_,]*' |
                   sed 's/^--disable-features=//' | tr ',' ' '); do
    case ",$DISABLE_FEATURES," in
      *",$feature,"*) ;;
      *) DISABLE_FEATURES="$DISABLE_FEATURES,$feature" ;;
    esac
  done
done
say "Chromium keeps the pairing without a keyring: --password-store=basic --disable-features=$DISABLE_FEATURES"
UNIT_NAME=den-dash-kiosk.service
UNIT="$HOME/.config/systemd/user/$UNIT_NAME"
PRE_START="$HOME/.config/den-dash-kiosk-pre-start"
AUTOSTART_DIR="$HOME/.config/autostart"
ENTRY="$AUTOSTART_DIR/den-dash-kiosk.desktop"

# Restart on a crash: a systemd user unit (Restart=always) where the desktop user has a systemd user
# manager, else a loop in the launcher. The autostart entry starts the launcher once per desktop start.
RESTART=loop
if [ "$NO_SYSTEMD" = 0 ] && command -v systemctl >/dev/null 2>&1 &&
   systemctl --user show-environment >/dev/null 2>&1; then
  RESTART=systemd
fi

# --- the kiosk key (ADR 0003) ----------------------------------------------------------------------------
# With Den Dash on this machine, the screen re-attaches by itself: a kiosk key for this display, made by
# den-dash-admin (with sudo) for this user, is kept in a file only this user reads. Before each browser
# start the launcher trades it for a one-time ticket over the kiosk socket, and Chromium opens the
# ticket's address, which gives a browser that lost its pairing the display's cookie again. The key
# itself never reaches the browser. A run keeps a key that works; --new-key makes a new one.
KEY_FILE=""
SOCK=/run/den-dash-kiosk/kiosk.sock
host=${URL#http://}
case "$host" in
  */*|"$URL") host="" ;;
esac
case "$host" in
  127.0.0.1|127.0.0.1:*|localhost|localhost:*|\[::1\]|\[::1\]:*) ;;
  *) host="" ;;
esac
ADMIN=""
for a in den-dash-admin /usr/local/sbin/den-dash-admin; do
  if command -v "$a" >/dev/null 2>&1; then ADMIN=$(command -v "$a"); break; fi
done
if [ -z "$host" ]; then
  say "kiosk key: none, as Den Dash isn't on this machine (--url); a screen that loses its pairing pairs again by hand"
else
  case "$DISPLAY_ID" in
    *[!a-z0-9-]*) say "kiosk key: none, as the display's id has characters a kiosk key can't name (a-z, 0-9 and - only)" ;;
    *) KEY_FILE="$HOME/.local/share/den-dash-kiosk/key" ;;
  esac
fi
if [ -n "$KEY_FILE" ]; then
  why=""
  if [ -z "$ADMIN" ]; then
    say "kiosk key: none made, as den-dash-admin isn't here (it comes with the one-line install, docs/install.md)"
  elif ! command -v curl >/dev/null 2>&1; then
    say "kiosk key: none made, as curl isn't installed (sudo apt install curl), and the launcher needs it"
  elif [ "$NEW_KEY" = 1 ]; then
    why="a new one, as asked (--new-key)"
  elif [ ! -s "$KEY_FILE" ]; then
    why="there is none yet"
  elif [ "$DRY" = 1 ]; then
    say "kiosk key: would check that the one in $KEY_FILE still works"
  else
    # Does the kept key still work? Den Dash refuses one that was revoked, or is for another display or
    # user. Not answering (stopped, say) isn't a refusal: the key is kept.
    code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 --unix-socket "$SOCK" -X POST \
      -H @"$KEY_FILE" "http://kiosk/d/$DISPLAY_ID/kiosk-ticket" 2>/dev/null) || true
    case "$code" in
      403) why="Den Dash refused the one kept (revoked, or for another display or user)" ;;
      201) say "kiosk key: kept, it works ($KEY_FILE; --new-key makes a new one)" ;;
      *) say "kiosk key: kept ($KEY_FILE); Den Dash didn't answer to check it" ;;
    esac
  fi
  if [ -n "$why" ]; then
    changed=1
    if [ "$DRY" = 1 ]; then
      say "would make a kiosk key for display $DISPLAY_ID ($why) with: sudo $ADMIN kiosk-key $DISPLAY_ID $(id -u)"
    else
      say "making a kiosk key for display $DISPLAY_ID ($why), with sudo"
      # A key it printed is kept even if den-dash-admin failed after it (setting up the socket, say):
      # making it revoked the one before, so it is the only one that can work.
      admin_ok=1
      key=$(sudo "$ADMIN" kiosk-key "$DISPLAY_ID" "$(id -u)") || admin_ok=0
      if printf '%s\n' "$key" | grep -Eqx 'ddk_[0-9a-f]{64}'; then
        [ "$admin_ok" = 1 ] || say "den-dash-admin made the key but then failed (above); keeping the key"
        mkdir -p "${KEY_FILE%/*}"
        chmod 0700 "${KEY_FILE%/*}"
        # Only this user may read it: made new (noclobber is O_EXCL, never through a link left there),
        # then renamed over the old one. It holds the request's header line, for curl -H @file, so the
        # key is never on a command line.
        # A temporary file a crash left behind would make the O_EXCL write fail after the old key was
        # revoked: it goes first. The directory is this user's own (0700), and rm takes a link
        # itself, never what it points to.
        tmp="$KEY_FILE.tmp"
        rm -f "$tmp"
        ( umask 077; set -C; printf 'Authorization: Bearer %s\n' "$key" > "$tmp" ) ||
          die "couldn't write $tmp"
        mv -f "$tmp" "$KEY_FILE"
        say "wrote the kiosk key to $KEY_FILE (only you can read it); the key made before for this display no longer works"
      else
        say "couldn't make a kiosk key; a screen that loses its pairing pairs again by hand (docs/kiosk.md)"
      fi
      key=""
    fi
  fi
fi

# --- automatic updates (ADR 0009) ------------------------------------------------------------------------
# A kiosk is the install nobody logs in to, so with Den Dash on this machine its updater is turned on,
# unless --no-auto-update: it checks for releases hourly and installs them at a quiet moment. An older
# den-dash-admin, from before the updater, is left alone.
if [ -n "$host" ] && [ -n "$ADMIN" ]; then
  if [ "$NO_AUTO_UPDATE" = 1 ]; then
    say "automatic updates: left as they are (--no-auto-update)"
  elif systemctl is-enabled --quiet den-dash-update.timer 2>/dev/null; then
    say "automatic updates: on already"
  elif ! grep -q 'updates on|off|status' "$ADMIN" 2>/dev/null; then
    say "automatic updates: not set up, as this den-dash-admin is from before them (install Den Dash again, docs/install.md)"
  else
    changed=1
    if [ "$DRY" = 1 ]; then
      say "would turn automatic updates on with: sudo $ADMIN updates on"
    else
      say "turning Den Dash's automatic updates on, with sudo (--no-auto-update leaves them as they are)"
      sudo "$ADMIN" updates on || say "couldn't turn automatic updates on (above); the kiosk works without them"
    fi
  fi
fi

# put FILE MODE WHAT CONTENT: writes FILE (mode MODE) unless it already holds CONTENT; says what it did.
put() {
  if [ -f "$1" ] && [ "$(cat "$1")" = "$4" ]; then
    say "$3 is already set: $1"
    return 1
  fi
  if [ -f "$1" ]; then verb="replace" did="replaced"; else verb="write" did="wrote"; fi
  changed=1
  if [ "$DRY" = 1 ]; then
    say "would $verb $1: $3"
  else
    mkdir -p "$(dirname "$1")"
    tmp="$1.tmp.$$"
    printf '%s\n' "$4" > "$tmp"
    chmod "$2" "$tmp"
    mv "$tmp" "$1"
    say "$did $1: $3"
  fi
  return 0
}

put "$LAUNCHER" 0755 "the kiosk launcher (Chromium full screen on $PAGE, restarted if it ends)" "$(cat <<EOF
#!/bin/sh
# Den Dash kiosk for display $DISPLAY_ID, written by kiosk-setup.sh (docs/kiosk.md): running that again
# rewrites this file, so change it there. The desktop's autostart entry runs this once per desktop start:
# it runs the pre-start step, if you have one, then keeps the browser running, under the systemd user
# unit $UNIT_NAME (Restart=always) or, without one, in the loop below. "kiosk browser" runs the
# browser itself, for both.
set -u
RESTART='$RESTART'
if [ "\${1:-}" = browser ]; then
  start='$PAGE'
  # The kiosk key (ADR 0003), if kiosk-setup.sh made one: traded for a one-time ticket over the kiosk
  # socket, for an address that attaches this browser to its display if it lost its pairing. Den Dash may
  # still be starting at boot, so it asks for up to a minute; without a ticket, the plain page.
  key='$KEY_FILE'
  if [ -n "\$key" ] && [ -r "\$key" ] && command -v curl >/dev/null 2>&1; then
    end=\$((\$(date +%s) + \${DEN_DASH_KIOSK_TICKET_WAIT:-60}))
    while :; do
      out=\$(curl -s --max-time 3 --unix-socket '$SOCK' -X POST -H @"\$key" -w '\n%{http_code}' \
        'http://kiosk/d/$DISPLAY_ID/kiosk-ticket' 2>/dev/null) || out=""
      code=\$(printf '%s\n' "\$out" | tail -n 1)
      url=\$(printf '%s\n' "\$out" | sed -n 's|.*"url":"\(/d/$DISPLAY_ID/attach?ticket=[0-9a-f]*\)".*|\1|p')
      if [ "\$code" = 201 ] && [ -n "\$url" ]; then start='$URL'"\$url"; break; fi
      # Refused (a revoked key, say): asking again won't help. kiosk-setup.sh makes a new one.
      case "\$code" in 4??) echo "den-dash-kiosk: the kiosk key was refused; run kiosk-setup.sh again" >&2; break ;; esac
      [ "\$(date +%s)" -lt "\$end" ] || break
      sleep 3
    done
  fi
  exec '$BROWSER' --kiosk --noerrdialogs --disable-infobars --no-first-run --password-store=basic \\
    --autoplay-policy=no-user-gesture-required --force-device-scale-factor=1 \\
    --overscroll-history-navigation=0 --disable-pinch --disable-session-crashed-bubble \\
    --check-for-update-interval=31536000 --disable-features='$DISABLE_FEATURES' \\
    --user-data-dir='$PROFILE' "\$start"
fi
# The pre-start step: an executable file of yours (pinning the sound output, say), run before the
# browser each time the desktop starts, whatever keeps the browser running. At most 30 seconds; the
# browser starts either way.
pre='$PRE_START'
if [ -x "\$pre" ]; then
  if command -v timeout >/dev/null 2>&1; then timeout 30 "\$pre"; else "\$pre"; fi ||
    echo "den-dash-kiosk: the pre-start step \$pre ended with an error; starting the browser anyway" >&2
fi
if [ "\$RESTART" = systemd ] && systemctl --user show-environment >/dev/null 2>&1; then
  # The unit draws on this desktop's display.
  systemctl --user import-environment WAYLAND_DISPLAY DISPLAY XDG_SESSION_TYPE XDG_CURRENT_DESKTOP 2>/dev/null || true
  exec systemctl --user restart '$UNIT_NAME'
fi
# No systemd user manager: when the browser ends (a crash, or Alt+F4), it starts again 3 seconds later.
while :; do
  sh "\$0" browser
  sleep 3
done
EOF
)" || true

if [ "$RESTART" = systemd ]; then
  if put "$UNIT" 0644 "the systemd user unit that restarts the browser when it ends" "$(cat <<EOF
# Den Dash kiosk browser, written by kiosk-setup.sh (docs/kiosk.md). Started by the launcher from the
# desktop's autostart entry, not enabled: it runs while the desktop it draws on does.
[Unit]
Description=Den Dash kiosk browser
Documentation=https://github.com/RobotDen/den-dash/blob/main/docs/kiosk.md

[Service]
ExecStart=/bin/sh %h/.local/share/den-dash-kiosk/kiosk browser
Restart=always
RestartSec=3
EOF
)"; then
    if [ "$DRY" = 0 ]; then
      systemctl --user daemon-reload || say "couldn't reload systemd's user units; they're read again at the next login"
    fi
  fi
else
  say "no systemd user manager here (or --no-systemd): the launcher restarts the browser itself"
fi

put "$ENTRY" 0644 "the autostart entry (the launcher, when the desktop starts)" "$(cat <<EOF
[Desktop Entry]
Type=Application
Name=Den Dash kiosk
Comment=Den Dash display $DISPLAY_ID, full screen (written by kiosk-setup.sh)
Exec=/bin/sh $LAUNCHER
X-GNOME-Autostart-enabled=true
EOF
)" || true
if [ -x "$PRE_START" ]; then
  say "the pre-start step runs before the browser: $PRE_START"
fi

# --- touch ---------------------------------------------------------------------------------------------
# With labwc's <touch ... mouseEmulation="yes"/>, taps on a kiosk panel reached libinput but not the page;
# native touch (mouseEmulation="no") works. The yes can be in the user's ~/.config/labwc/rc.xml or in the
# system's /etc/xdg/labwc/rc.xml. labwc reads the user's file instead of the system's when there is one,
# or both, the user's last, with --merge-config. So the user's file is made to say "no" either way:
#   - with no user rc.xml, it starts as a copy of the system's (so nothing else of it is lost), else empty;
#   - every <touch> element in it says mouseEmulation="no" (only those: a <tablet> and the rest stay);
#   - each touchscreen the system's file names gets a "no" of its own, for --merge-config;
#   - and one <touch deviceName="" mouseEmulation="no"/> covers every other touchscreen.
RC="$HOME/.config/labwc/rc.xml"
# The system file's place; CI points it at a test file.
RC_SYS=${DEN_DASH_KIOSK_SYSTEM_RC:-/etc/xdg/labwc/rc.xml}
TOUCH_TAG='<touch[[:space:]/>]'
no_emulation() {
  sed "/$TOUCH_TAG/s/mouseEmulation\([[:space:]]*=[[:space:]]*\)\([\"']\)yes\([\"']\)/mouseEmulation\1\2no\3/g"
}
# The deviceName of one <touch> line ("" when it names none).
device_of() { printf '%s\n' "$1" | sed -n "s/.*deviceName[[:space:]]*=[[:space:]]*[\"']\([^\"']*\)[\"'].*/\1/p"; }
# Whether file $2 has a <touch> element for device $1.
has_touch() {
  grep "$TOUCH_TAG" "$2" 2>/dev/null | while IFS= read -r line; do
    [ "$(device_of "$line")" = "$1" ] && echo y
  done | grep -q y
}
if grep -q '<touch[[:space:]]*$' "$RC" "$RC_SYS" 2>/dev/null; then
  say "a labwc rc.xml has a <touch> element over several lines; check its mouseEmulation by hand (docs/kiosk.md)"
fi
want=$(mktemp) || die "can't make a temporary file"
add=$(mktemp) || die "can't make a temporary file"
trap 'rm -f "$want" "$want.2" "$add"' EXIT
if [ -f "$RC" ]; then
  from="$RC"
elif [ -f "$RC_SYS" ]; then
  from="$RC_SYS"
else
  from=""
fi
if [ -n "$from" ]; then
  no_emulation < "$from" > "$want"
else
  printf '%s\n' '<?xml version="1.0"?>' '<labwc_config>' '</labwc_config>' > "$want"
fi
if [ -f "$RC_SYS" ]; then
  grep "$TOUCH_TAG" "$RC_SYS" | while IFS= read -r line; do
    dev=$(device_of "$line")
    if ! has_touch "$dev" "$want" && ! has_touch "$dev" "$add"; then
      printf '%s\n' "$line" | sed 's/^[[:space:]]*//' | no_emulation >> "$add"
    fi
  done
fi
if ! has_touch "" "$want" && ! has_touch "" "$add"; then
  printf '%s\n' '<touch deviceName="" mouseEmulation="no"/>' >> "$add"
fi
if [ -s "$add" ]; then
  grep -Eq '</(labwc|openbox)_config>' "$want" ||
    die "$from has no </labwc_config> or </openbox_config>; add <touch deviceName=\"\" mouseEmulation=\"no\"/> to it by hand"
  ADD=$(cat "$add") awk '
    !done && match($0, /<\/(labwc|openbox)_config>/) {
      if (RSTART > 1) print substr($0, 1, RSTART - 1)
      print ENVIRON["ADD"]; print substr($0, RSTART); done = 1; next
    }
    { print }' "$want" > "$want.2"
  mv "$want.2" "$want"
fi
if [ -f "$RC" ] && cmp -s "$want" "$RC"; then
  say "touch is native already in $RC (mouseEmulation=\"no\")"
else
  changed=1
  if [ -f "$RC" ]; then
    what="change $RC"
  elif [ -n "$from" ]; then
    what="write $RC (a copy of $from)"
  else
    what="write $RC"
  fi
  if [ "$DRY" = 1 ]; then
    say "would $what so that touch is native (mouseEmulation=\"no\")"
  else
    mkdir -p "$HOME/.config/labwc"
    if [ -f "$RC" ]; then
      backup="$RC.before-den-dash"
      [ -e "$backup" ] || cp -p "$RC" "$backup"
      what="$what (a copy of it as it was is in $backup)"
    fi
    tmp="$RC.tmp.$$"
    cp "$want" "$tmp"
    mv "$tmp" "$RC"
    say "did $what: touch is native (mouseEmulation=\"no\")"
    say "labwc reads it when the desktop starts; to apply it now: labwc --reconfigure"
  fi
fi
rm -f "$want" "$want.2" "$add"
trap - EXIT

# --- Chromium's password manager ---------------------------------------------------------------------
# A household screen never offers to save a PIN: after an unlock on the panel, Chromium's "Save
# password?" bubble covered the board. Den Dash's pages have no password field any more, and a managed
# policy turns the password manager off as well. It applies to Chromium on this machine, from its next
# start; the file needs root, so it is written with sudo (asked for once).
# Chromium reads /etc/chromium/policies/managed; a "chromium-browser" build may read
# /etc/chromium-browser/policies/managed instead, so for that one both get the file.
case "$BROWSER" in
  *chromium-browser) POLICY_DIRS="/etc/chromium/policies/managed /etc/chromium-browser/policies/managed" ;;
  *) POLICY_DIRS=/etc/chromium/policies/managed ;;
esac
# CI points this at a test directory.
if [ -n "${DEN_DASH_KIOSK_POLICY_DIR:-}" ]; then POLICY_DIRS=$DEN_DASH_KIOSK_POLICY_DIR; fi
POLICY_WANT='{ "PasswordManagerEnabled": false }'
for POLICY_DIR in $POLICY_DIRS; do
POLICY="$POLICY_DIR/den-dash-kiosk.json"
if [ -f "$POLICY" ] && [ "$(cat "$POLICY")" = "$POLICY_WANT" ]; then
  say "Chromium's password manager is already off: $POLICY"
else
  changed=1
  if [ "$DRY" = 1 ]; then
    say "would write $POLICY, turning Chromium's password manager off (with sudo if it needs root)"
  elif { mkdir -p "$POLICY_DIR" 2>/dev/null && printf '%s\n' "$POLICY_WANT" > "$POLICY.tmp.$$" 2>/dev/null &&
         mv "$POLICY.tmp.$$" "$POLICY"; }; then
    say "wrote $POLICY: Chromium's password manager is off from its next start"
  elif command -v sudo >/dev/null 2>&1 && sudo mkdir -p "$POLICY_DIR" &&
       printf '%s\n' "$POLICY_WANT" | sudo tee "$POLICY" >/dev/null && sudo chmod 0644 "$POLICY"; then
    say "wrote $POLICY (with sudo): Chromium's password manager is off from its next start"
  else
    rm -f "$POLICY.tmp.$$" 2>/dev/null || true
    say "couldn't write $POLICY; to turn Chromium's password manager off, run:"
    say "  sudo mkdir -p $POLICY_DIR && echo '$POLICY_WANT' | sudo tee $POLICY"
  fi
fi
done

# --- Wi-Fi power save ---------------------------------------------------------------------------------
if [ -n "$SSID" ]; then
  if ! command -v nmcli >/dev/null 2>&1; then
    say "nmcli isn't here, so Wi-Fi power save is left as it is (see docs/kiosk.md)"
  else
    current=$(nmcli -g 802-11-wireless.powersave connection show "$SSID" 2>/dev/null) ||
      die "no NetworkManager connection named '$SSID' (list them with: nmcli connection show)"
    case "$current" in
      2|2\ *|disable*) say "Wi-Fi power save is already off for '$SSID'" ;;
      *)
        changed=1
        if [ "$DRY" = 1 ]; then
          say "would turn Wi-Fi power save off for '$SSID' (now: ${current:-default})"
        elif nmcli connection modify "$SSID" 802-11-wireless.powersave 2; then
          say "turned Wi-Fi power save off for '$SSID'; it applies from its next connect (reboot, or: nmcli connection up '$SSID')"
        else
          die "couldn't change '$SSID'; run: sudo nmcli connection modify '$SSID' 802-11-wireless.powersave 2"
        fi ;;
    esac
  fi
fi

if [ "$changed" = 0 ]; then
  say "nothing to change"
elif [ "$DRY" = 1 ]; then
  say "run it again without --dry-run to make these changes"
else
  say "done. Restart the desktop (or reboot) to start the kiosk; a new profile shows a pairing code the first time"
fi
say "by hand, once (docs/kiosk.md): the screen's resolution and scale, screen blanking off, and the sound output"
