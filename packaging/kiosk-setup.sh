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
stays paired across restarts. Where ~/.config/labwc/rc.xml has labwc emulate a mouse for the
touchscreen (mouseEmulation="yes", which can keep taps from reaching the page), it turns that
off, keeping a copy of the file as it was.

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
# With labwc's <touch ... mouseEmulation="yes"/>, which Raspberry Pi OS can write for a touchscreen,
# taps on a kiosk panel reached libinput but not the page. Native touch (mouseEmulation="no", labwc's
# own default) works. Only the <touch> elements are changed: a <tablet>'s mouseEmulation and every
# other setting stay as they are.
RC="$HOME/.config/labwc/rc.xml"
TOUCH_TAG='<touch[[:space:]/>]'
EMULATED="mouseEmulation[[:space:]]*=[[:space:]]*[\"']yes[\"']"
emulated() { grep "$TOUCH_TAG" "$1" 2>/dev/null | grep -q "$EMULATED"; }
if [ -f "$RC" ]; then
  if grep -q '<touch[[:space:]]*$' "$RC"; then
    say "$RC has a <touch> element over several lines; check its mouseEmulation by hand (docs/kiosk.md)"
  fi
  if emulated "$RC"; then
    changed=1
    if [ "$DRY" = 1 ]; then
      say "would set mouseEmulation=\"no\" on the touchscreen in $RC (now \"yes\"), keeping a copy"
    else
      backup="$RC.before-den-dash"
      [ -e "$backup" ] || cp -p "$RC" "$backup"
      tmp="$RC.tmp.$$"
      sed "/$TOUCH_TAG/s/mouseEmulation\([[:space:]]*=[[:space:]]*\)\([\"']\)yes\([\"']\)/mouseEmulation\1\2no\3/g" "$RC" > "$tmp"
      mv "$tmp" "$RC"
      say "set mouseEmulation=\"no\" on the touchscreen in $RC (it was \"yes\"; a copy is in $backup)"
      say "labwc reads it when the desktop starts; to apply it now: labwc --reconfigure"
    fi
  else
    say "touch is native already in $RC (no touchscreen mouse emulation)"
  fi
elif emulated /etc/xdg/labwc/rc.xml; then
  say "the system's labwc config (/etc/xdg/labwc/rc.xml) emulates a mouse for touch, and this user has no rc.xml of"
  say "  their own; to change it for this user: mkdir -p ~/.config/labwc && cp /etc/xdg/labwc/rc.xml ~/.config/labwc/, then run this again"
else
  say "touch is native already (no labwc touchscreen mouse emulation set)"
fi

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
