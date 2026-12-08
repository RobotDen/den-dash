#!/bin/sh
# Den Dash kiosk setup for Raspberry Pi OS with the desktop (labwc): Chromium starts full screen on one
# display's page when the desktop starts, touch reaches the page as touch (labwc's mouse emulation
# off), and Wi-Fi power save can be turned off for a connection.
# POSIX sh; run it with `sh kiosk-setup.sh`, as the desktop user (not root). It prints every change,
# changes nothing with --dry-run, and running it again changes nothing that is already right.
#
#   sh kiosk-setup.sh --display <display> [--url http://127.0.0.1:8080] [--ssid <ssid>] [--dry-run]
#
# See docs/kiosk.md.
set -eu

URL="http://127.0.0.1:8080"
DISPLAY_ID=""
SSID=""
DRY=0

usage() {
  cat <<'EOF'
Usage: sh kiosk-setup.sh --display <display> [options]

Starts Chromium full screen on Den Dash's page for one display whenever the desktop starts
(an XDG autostart entry in ~/.config/autostart), with its own browser profile so the screen
stays paired across restarts. It also makes touch native for labwc: ~/.config/labwc/rc.xml
says mouseEmulation="no" for the touchscreens (labwc's mouse emulation can keep taps from
reaching the page). Without a rc.xml of your own it starts from a copy of the system's;
a file it changes is kept as it was in rc.xml.before-den-dash. And it turns Chromium's password
manager off (a managed policy, written with sudo), so the screen never offers to save a PIN.

  --display ID   the display's id, as in Settings -> Displays (for /d/<display>)
  --url URL      where Den Dash answers; default http://127.0.0.1:8080 (on this machine)
  --ssid NAME    also turn Wi-Fi power save off for this NetworkManager connection
  --dry-run      print what would change, change nothing
  -h, --help     this text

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

if [ "$DRY" = 1 ]; then say "dry run: nothing will be changed"; fi
changed=0

# --- the browser --------------------------------------------------------------------------------------
BROWSER=""
for b in chromium chromium-browser; do
  if command -v "$b" >/dev/null 2>&1; then BROWSER=$(command -v "$b"); break; fi
done
if [ -z "$BROWSER" ]; then
  [ "$DRY" = 1 ] || die "Chromium isn't installed: sudo apt install chromium (Raspberry Pi OS has it by default)"
  say "Chromium isn't installed here; the entry below assumes /usr/bin/chromium"
  BROWSER=/usr/bin/chromium
fi

# A profile of its own: the pairing cookie lives in it, so it must persist (never --incognito), and
# the screen's browser stays apart from any browser someone signs in to the settings with.
PROFILE="$HOME/.config/den-dash-kiosk"
PAGE="$URL/d/$DISPLAY_ID"
AUTOSTART_DIR="$HOME/.config/autostart"
ENTRY="$AUTOSTART_DIR/den-dash-kiosk.desktop"
WANT=$(cat <<EOF
[Desktop Entry]
Type=Application
Name=Den Dash kiosk
Comment=Den Dash display $DISPLAY_ID, full screen (written by kiosk-setup.sh)
Exec=$BROWSER --kiosk --noerrdialogs --disable-infobars --no-first-run --password-store=basic --autoplay-policy=no-user-gesture-required --force-device-scale-factor=1 --user-data-dir=$PROFILE $PAGE
X-GNOME-Autostart-enabled=true
EOF
)

if [ -f "$ENTRY" ] && [ "$(cat "$ENTRY")" = "$WANT" ]; then
  say "autostart entry is already set: $ENTRY"
else
  if [ -f "$ENTRY" ]; then what="replace" did="replaced"; else what="write" did="wrote"; fi
  changed=1
  if [ "$DRY" = 1 ]; then
    say "would $what $ENTRY, starting Chromium full screen on $PAGE"
  else
    mkdir -p "$AUTOSTART_DIR"
    tmp="$ENTRY.tmp.$$"
    printf '%s\n' "$WANT" > "$tmp"
    mv "$tmp" "$ENTRY"
    say "$did $ENTRY: Chromium starts full screen on $PAGE when the desktop starts"
  fi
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
  say "done. Restart the desktop (or reboot) to start the kiosk; the screen shows a pairing code the first time"
fi
say "by hand, once (docs/kiosk.md): the screen's resolution and scale, screen blanking off, and the sound output"
