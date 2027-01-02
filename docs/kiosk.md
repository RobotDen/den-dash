# A Raspberry Pi as a kiosk

This recipe turns a Raspberry Pi running Raspberry Pi OS with the desktop into a screen that shows one Den Dash display
full screen from the moment it starts. Den Dash itself can run on the same Pi (the one-line install,
[install.md](install.md)) or on another machine.

It is written for Raspberry Pi OS (Bookworm or later) with its default Wayland desktop (labwc) and Chromium. These
settings have been checked on a Pi 5 driving a 1920×860 panel:

- Pairing works.
- The day board fills the screen at scale 1, with no bars at the sides.
- Wi-Fi power save had to be turned off (below).

The setup script is tested in CI on Linux, not on a Pi. If a step reads differently on yours, the manual commands are
given with each step. Restarting Chromium after a crash is checked there with a stand-in for it, not on a Pi.

Placeholders in angle brackets are yours to fill in: `<display>` is the display's id (Settings → Displays), `<ssid>`
is the Wi-Fi connection's name, and `<user>@<device>` is how you reach the Pi with SSH.

## 1. Start the browser full screen on the display

The setup script does this. It's POSIX `sh`: run it with `sh`, as the desktop user (not root), and try `--dry-run`
first. It prints each change, and running it again changes nothing that is already right.

```sh
curl -fsSLO https://github.com/RobotDen/den-dash/releases/download/vX.Y.Z/kiosk-setup.sh
sh kiosk-setup.sh --display <display> --ssid <ssid> --dry-run
sh kiosk-setup.sh --display <display> --ssid <ssid>
```

Releases from the next one on carry `kiosk-setup.sh`, with its checksum in `SHA256SUMS`. Name the version, as for
the installer ([install.md](install.md)): pre-releases never count as "latest". Until then, use
`packaging/kiosk-setup.sh` from this repository. Read the script first, as with anything you download and run.

It writes three files (four with [a kiosk key](#pairing-again-by-itself)), and starts nothing until the desktop next starts:
- **`~/.config/autostart/den-dash-kiosk.desktop`**, an XDG autostart entry: when the desktop starts, it runs the
  launcher once.
- **`~/.local/share/den-dash-kiosk/kiosk`**, the launcher. It runs [the pre-start step](#before-the-browser-starts) if
  you have one, then keeps Chromium running: when Chromium ends (a crash, or Alt+F4), it starts again 3 seconds later.
- **`~/.config/systemd/user/den-dash-kiosk.service`**, a systemd user unit with `Restart=always`, which does the
  restarting where the desktop user has a systemd user manager (Raspberry Pi OS does). The launcher hands it the
  desktop's display (`WAYLAND_DISPLAY`) and starts it. Without one, or with `--no-systemd`, the launcher restarts
  Chromium itself, in a loop. The unit isn't enabled: it runs while the desktop it draws on does.

Chromium (`chromium`, or `chromium-browser` on older releases) starts as:

```sh
chromium --kiosk --noerrdialogs --disable-infobars --no-first-run --password-store=basic \
  --autoplay-policy=no-user-gesture-required --force-device-scale-factor=1 \
  --overscroll-history-navigation=0 --disable-pinch --disable-session-crashed-bubble \
  --check-for-update-interval=31536000 \
  --disable-features=DbusSecretPortal,SecretPortalKeyProviderUseForEncryption \
  --user-data-dir=$HOME/.config/den-dash-kiosk http://127.0.0.1:8080/d/<display>
```

- **`--user-data-dir`:** the screen gets a browser profile of its own, and it must persist.
  - The pairing cookie lives in it. Never use `--incognito`, or the screen asks to pair again after every restart.
  - Keep signing in to Settings out of this profile: a browser signed in as the admin can't pair itself.
  - **`--profile DIR`** keeps a profile the screen already uses (its full path, such as `/home/<user>/.config/chromium`
    for a Chromium you set up by hand), so a paired screen needn't pair again. The directory must be there: a typo
    would quietly start a new, unpaired profile, so the script refuses it.
  - **Running the script again** keeps the profile the launcher already names, so a later run without `--profile`
    doesn't move the screen to a new one. It prints the profile it uses. **`--default-profile`** goes back to the
    kiosk's own, `~/.config/den-dash-kiosk`.
- **`--autoplay-policy=no-user-gesture-required`** lets the timer chime and media sound play without a tap first.
- **`--force-device-scale-factor=1`** draws the page at scale 1, whatever the desktop's scale. The display's layout
  is made for the screen's real pixels.
- **`--password-store=basic`** and **`--disable-features=DbusSecretPortal,SecretPortalKeyProviderUseForEncryption`**:
  the pairing cookie doesn't depend on a keyring. A kiosk that logs in by itself has no unlocked keyring, and
  Chromium on Linux also asks the desktop portal for the key it encrypts cookies with. When it can't get that key at
  a start (a keyring daemon still starting), it drops the cookies it can't read, and the screen asks to pair again.
  With these, it keeps its secrets in the profile itself and doesn't ask the portal; no keyring prompt covers the page
  either. Chromium takes only the last `--disable-features` on its command line, and its own flags files
  (`/etc/chromium.d` on Debian and Raspberry Pi OS, `/etc/chromium-browser/customizations` on Ubuntu) can add one
  before the kiosk's, so the script puts any features they disable into its list too (not ones a comment only
  mentions): one list, with theirs. The
  script prints the list.
- **`--overscroll-history-navigation=0`:** a swipe sideways doesn't go back a page.
- **`--disable-pinch`:** two fingers don't zoom the board.
- **`--disable-session-crashed-bubble`:** after a crash, Chromium starts again without a "Restore pages?" bubble over
  the board.
- **`--check-for-update-interval=31536000`:** Chromium doesn't put an update notice over the page (once a year). The
  system's package manager updates it.
- **`--url`:** when Den Dash runs on another machine, pass where it answers, for example
  `--url http://192.0.2.10:8080`.

**Touch.** The script also makes the touchscreen's taps reach the page as touch. labwc can emulate a mouse for a
touchscreen (`mouseEmulation="yes"` on a `<touch>` element), and then a kiosk panel's taps reached the system but not
the page; with `mouseEmulation="no"` they work at once. The setting can be in your own `~/.config/labwc/rc.xml` or in
the system's `/etc/xdg/labwc/rc.xml`. labwc reads yours instead of the system's when you have one (or both, yours last,
with `--merge-config`), so the script makes yours say "no" either way:
- **No `rc.xml` of your own:** it writes one, starting from a copy of the system's, so the system's other settings
  stay.
- **In your `rc.xml`:** every `<touch>` element says `mouseEmulation="no"`. Only those change; a `<tablet>` and
  everything else stay as they are.
- **Each touchscreen the system's file names** gets a `"no"` element of its own, with its `mapToOutput`.
- **One catch-all:** `<touch deviceName="" mouseEmulation="no"/>` covers every other touchscreen.
- **The copy:** a file it changes is kept as it was in `~/.config/labwc/rc.xml.before-den-dash`, the first time.
- **When it applies:** labwc reads the file when the desktop starts. To apply it at once, run `labwc --reconfigure`.

**Typing.** A wall panel has no keyboard, so a display whose screen takes touch (`input = "touch"` in its profile, as
the day board's does) draws its own. Tap the assistant's box, and keys dock at the top or the bottom of the screen,
away from it: letters, with **123** for digits and punctuation, **Send**, and **hide**. Tap **safe mode: read-only**,
and a digit pad opens below the bar to enter the PIN, with **Unlock** and **Cancel**: there is no PIN field to type
into. The fields ask the system for no keyboard of its
own, so an on-screen keyboard such as squeekboard doesn't pop up too. A full-screen kiosk browser covers that one
anyway, and whether it shows at all depends on the browser's and the compositor's settings. A real keyboard, when one is
plugged in, types as usual.

**No "Save password?".** A household screen never offers to save a PIN. The unlock pad has no password field, so the
browser has nothing to save, and `kiosk-setup.sh` also turns Chromium's password manager off with a managed policy:
`/etc/chromium/policies/managed/den-dash-kiosk.json` (and the same under `/etc/chromium-browser/policies/managed`
for a `chromium-browser` build, which may read either) holding `{ "PasswordManagerEnabled": false }`. The file
needs root, so the script writes it with `sudo`, which may ask for your password once, and says what to run if it
can't. It applies to Chromium on that machine from its next start.

An autostart entry adds to the desktop rather than replacing it. A `~/.config/labwc/autostart` file would replace
the system's own, which also starts the panel and the screen configuration, so the script doesn't use one.

Restart the desktop (or reboot). With a new profile the screen shows a pairing code: on another computer, open
**Settings → Displays** (see step 5 for reaching it) and enter the code. The screen shows the display within a few
seconds and stays paired across restarts.

### Pairing again by itself

When Den Dash runs on the same Pi (the one-line install, and `--url` left at its default), a screen that loses its
pairing attaches again by itself, with no one at **Settings**. This uses a **kiosk key**
([ADR 0003](adr/0003-kiosk-reattaches-by-itself.md)):

- **Made once, by the script.** It runs `sudo den-dash-admin kiosk-key <display> <your uid>` (sudo may ask for your
  password). That makes the display's key for you, and sets up the kiosk socket (`/run/den-dash-kiosk/kiosk.sock`),
  which only root and your group can open. The first time, Den Dash restarts once to take the socket; a later key
  restarts nothing.
- **Kept outside the browser.** The key is in `~/.local/share/den-dash-kiosk/key`, readable by you only (the file is
  0600, its directory 0700), as the one line `curl` sends: `Authorization: Bearer ddk_…`. A browser profile reset
  doesn't touch it. It is never printed, and never on a command line.
- **Before each browser start** (including restarts after a crash), the launcher trades the key over the kiosk
  socket for a ticket that lasts 30 seconds and works once. Chromium starts on the ticket's address
  (`http://127.0.0.1:8080/d/<display>/attach?ticket=…`). A browser that lost its cookie gets a new one there, and
  one that still has it gets nothing new. Either way it goes on to the display's page. The key itself never reaches
  the browser.
- **If Den Dash isn't up yet** (at boot), the launcher asks again for up to a minute. Without a ticket, Chromium starts
  on the plain page, as before.

**Running the script again** keeps the key while it works, and says so. It makes a new one when:
- the kept one is refused: revoked, or for another display (a new `--display`) or user;
- there is none;
- you ask with **`--new-key`**.

A new key stops the old one, and unpairs the screens it attached.

**Seeing and revoking it.** **Settings → Displays** lists the display's kiosk key with when it was made and its last
use. **Revoke** stops it and unpairs the screens it attached: the screen shows a pairing code at its next read. Run
`kiosk-setup.sh` again on the Pi to make a new key, or pair the screen by hand.

**Not covered:**
- **Den Dash on another machine** (`--url` naming it): there's no key, and a screen that loses its pairing pairs
  again by hand.
- **The container image:** the same, since the kiosk socket is inside the container.
- **One desktop user per machine:** the kiosk socket opens to one user's group. `den-dash-admin kiosk-key` refuses
  another user's key, rather than quietly cutting off the kiosk already set up.

### Automatic updates

When Den Dash runs on the same Pi, the script also turns on Den Dash's automatic updates
([ADR 0009](adr/0009-automatic-updates.md), [install](install.md#automatic-updates)), with `sudo den-dash-admin updates
on`. A kiosk is the install nobody logs in to, so it keeps itself up to date. **`--no-auto-update`** leaves them as
they are, on or off. A run finds them on and changes nothing, and a `den-dash-admin` from before the updater is left
alone (install Den Dash again to get it). **Settings → Updates** says what they do, and
`sudo den-dash-admin updates off` turns them off.

**To get out of it for now**, from a terminal (over SSH, say): `systemctl --user stop den-dash-kiosk`, or without
systemd, `pkill -f den-dash-kiosk/kiosk` and then Alt+F4. Alt+F4 alone closes Chromium only until it starts again, 3
seconds later. The next desktop start brings the kiosk back.

**To stop the kiosk for good**, remove `~/.config/autostart/den-dash-kiosk.desktop`, stop it as above, and restart the
desktop. `~/.local/share/den-dash-kiosk` (with the kiosk key) and `~/.config/systemd/user/den-dash-kiosk.service` can go
too; **Revoke** the kiosk key on **Settings → Displays**.

### Before the browser starts

Something to do each time the desktop starts, before the screen shows the board (pinning the sound output, say), goes
in **`~/.config/den-dash-kiosk-pre-start`**: an executable file of yours. The launcher runs it before it starts
Chromium, and it doesn't depend on how Chromium is kept running: it runs once per desktop start, not on each restart
after a crash. It may take up to 30 seconds; if it fails or takes longer, Chromium starts anyway. The setup script
never writes or changes it, and says when it is there. For example, to keep the timer chime on the HDMI speaker:

```sh
cat > ~/.config/den-dash-kiosk-pre-start <<'EOF'
#!/bin/sh
# Pin the sound output by its name (wpctl's ids can change between starts; this lists the names: pactl list short sinks)
pactl set-default-sink <sink name>
EOF
chmod +x ~/.config/den-dash-kiosk-pre-start
```

**After a restart or an upgrade** the screen needs no one. The display page asks the server every 15 seconds. While
the server is away (the installer restarts it, say), the board keeps what it had with a calm **reconnecting…** and asks
again sooner. When the server is back it reads everything again, and when the server's version changed it reloads
itself (once per version), so a new screen script runs too. `/readyz` says which version answered
(`x-den-dash-version`) and since when that process runs (`x-den-dash-start`, a random value per start); no other
route does.

## 2. Resolution, scale and screen blanking

- **Resolution and scale.** In the desktop's screen settings (Screen Configuration, or Control Centre → Screens in
  newer releases), choose the panel's native resolution and scale 1. Check from a terminal on the Pi with
  `wlr-randr`: the panel's output should show its native mode as current, and a scale of 1.
- **Screen blanking off**, or the screen goes dark after a few minutes. Use `sudo raspi-config` → Display Options →
  Screen Blanking → No, then reboot.

## 3. Sound

The timer chime and the media cards play through the system's default output. With PipeWire (Raspberry Pi OS's
default), list the outputs and choose one:

```sh
wpctl status              # Audio → Sinks: HDMI and the headphone jack, with their ids
wpctl set-default <id>    # the one the speaker is on
```

The panel's volume icon does the same (right-click it), but in kiosk mode the panel is covered, so choose the output
before starting the kiosk or over SSH.

If the output doesn't stay chosen across restarts, set it in [the pre-start step](#before-the-browser-starts).

## 4. Wi-Fi power save off

On a Pi 5, Wi-Fi power save made the Pi unreachable from wired machines on the same network. Broadcast ARP went
unanswered, so the screen worked but SSH and Settings from other computers didn't. With NetworkManager (Raspberry Pi
OS's default), turn it off for the connection:

```sh
sudo nmcli connection modify <ssid> 802-11-wireless.powersave 2
sudo nmcli connection up <ssid>      # or reboot; over Wi-Fi SSH, this reconnects
iw dev wlan0 get power_save          # Power save: off
```

`--ssid <ssid>` in the setup script makes the same change to the connection, and prints the change. It doesn't
reconnect, so an SSH session over that Wi-Fi isn't cut. The change applies from the next connect.

## 5. Reaching Settings

The one-line install answers on the Pi only (`127.0.0.1:8080`). From another computer, use an SSH tunnel:

```sh
ssh -L 8080:127.0.0.1:8080 <user>@<device>
```

Then open `http://127.0.0.1:8080/admin` on that computer and enter an admin code. To get one on the Pi, see
[Getting an admin code](install.md#getting-an-admin-code) (`sudo den-dash-admin code` on the one-line install). Use
that computer's browser, not the kiosk's: pair the screen from there (step 1).

## 6. Troubleshooting

**Touches reach the system but not the page.** You tap the board and nothing happens, though the panel registers the
touch. Check whether labwc is emulating a mouse for the touchscreen:

1. **See the touches arrive.** Install `libinput-tools` (`sudo apt install libinput-tools`), run
   `sudo libinput debug-events` over SSH, and tap the panel. `TOUCH_DOWN` and `TOUCH_UP` lines mean the touchscreen
   works.
2. **Check whether the page gets them.** If those lines appear but a tap on a button on the board does nothing, look
   at the touch line: `grep -n '<touch' ~/.config/labwc/rc.xml`.
3. **Fix it.** If it says `mouseEmulation="yes"`, run `kiosk-setup.sh` again: it sets that to `"no"` and keeps a
   copy. Or edit the line by hand. Then run `labwc --reconfigure`, or restart the desktop.
4. **Check the fix.** Tap a button on the board, such as a scene's tab or a timer: it should answer at once.

To undo it, put the copy back:
`mv ~/.config/labwc/rc.xml.before-den-dash ~/.config/labwc/rc.xml`, then run `labwc --reconfigure`.

**Asked to pair again after a reboot.** With a [kiosk key](#pairing-again-by-itself), the screen attaches again by
itself at the next browser start. If it doesn't, the launcher says why on its error output
(with the systemd user unit: `journalctl --user -u den-dash-kiosk`). "The kiosk key was refused" means the key was revoked, or replaced on
another run: run `kiosk-setup.sh` again. Without a kiosk key: if the screen shows a pairing code after a restart, though it was paired,
Chromium dropped its cookies because it couldn't get its encryption key from a keyring at that start. In the
profile's `Local State` file, `os_crypt` then says the portal key provider didn't start (`"prev_init_success":
false`). Run `kiosk-setup.sh` from 0.1.0-beta.22 or later again (`--profile` keeps the profile you have), restart
the desktop, and pair once more: from then on the cookie doesn't depend on a keyring. For a kiosk set up by hand
(your own unit or autostart line), add `--password-store=basic` to Chromium's command line, and put
`DbusSecretPortal,SecretPortalKeyProviderUseForEncryption` into its one `--disable-features` list (add one if it has
none; keep a single flag, as Chromium reads only the last), then restart it and pair once more.

**Nothing to type with.** Tap the assistant's box on the board: keys should appear at the top or the bottom of the
screen within a moment, and typing on them fills the box. If none appear, check that the display's profile says
`input = "touch"` (the day board's template does). If a system keyboard appears instead, or under the board, the page
is from before the on-screen keyboard: upgrade, and the screen reloads by itself.

**"Save password?" over the board.** The page is from before the unlock pad, or Chromium's password manager is
still on: upgrade (the screen reloads by itself), run `kiosk-setup.sh` again, and restart the desktop so Chromium reads
the policy. `chrome://policy` in a normal Chromium window on the Pi lists `PasswordManagerEnabled` as `false`.

**After upgrading, on the panel, check:**
1. **The PIN.** Tap **safe mode: read-only**. A digit pad opens below the bar; enter the PIN and tap **Unlock**. The
   board unlocks, and no "Save password?" bubble appears.
2. **The assistant.** Tap the assistant's box. Letters appear away from the box. Type a short question, tap **Send**,
   and the reply streams in. Then tap **hide**: the keys go.
3. **No second keyboard.** No system keyboard shows over or under the board at any point.

Record what you saw in [displays](displays.md#record-your-result-on-a-real-panel).
