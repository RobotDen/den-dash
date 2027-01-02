# Getting started

From the install command to your own household on a wall panel, in order. Each step ends with what you should now
see. The examples use the invented sample household and documentation addresses like `192.0.2.10`; yours will
differ.

You need a Raspberry Pi 4 or 5 (or any Linux machine with systemd) for Den Dash, and another computer or phone with
a browser for the settings pages. The wall panel can be the same Pi with a screen, or another one.

## 1. Install

On the machine that will run Den Dash, with the newest version from the
[releases page](https://github.com/RobotDen/den-dash/releases) in place of `vX.Y.Z` (for example `v0.1.0-beta.34`):

```sh
curl -fsSL https://github.com/RobotDen/den-dash/releases/download/vX.Y.Z/install.sh | sh -s -- --version vX.Y.Z
```

Every release so far is a pre-release, which GitHub's `releases/latest` links don't find; once there is a full
release, [the install guide](install.md)'s shorter `releases/latest` command works too. The installer downloads the binary for this machine, checks it against the release's checksums, installs it as
`/usr/local/bin/den-dash`, and starts a `den-dash` systemd service that answers on this machine only
(`127.0.0.1:8080`). It also installs `den-dash-admin`, which gives you the setup and admin codes as root, so they never
appear in the system log. The container image and the Helm chart are in [the install guide](install.md) too.

**You should now see** the installer's last lines: the service is running, how to get the setup code, and how to
reach it from another computer.

## 2. Set it up

Get the one-time setup code:

```sh
sudo den-dash-admin setup-code
```

From another computer, open an SSH tunnel to the machine (`ssh -L 8080:127.0.0.1:8080 <user>@<device>`), then open
`http://127.0.0.1:8080/setup` on that computer and enter the code. Start from **the sample household**: it gives you
displays and cards with invented data, which you replace in the next steps.

The sample's chores are [kept by Den Dash](capabilities.md#chores-den-dash-keeps), so they work as yours will: some
come back every day, one on weekdays and some weekly by a time, "Set the table" takes turns between the two children,
and some earn coins for an adult to approve. Ticking one off on the kitchen panel is saved, so it is still done after
a restart.

**You should now see** the landing page with **Next steps**: get an admin code, sign in and pair a screen, connect
your services.

## 3. Sign in

```sh
sudo den-dash-admin code
```

Open `/admin` and enter the code ([getting an admin code](install.md#getting-an-admin-code)). A code works once, for
15 minutes; the sign-in lasts 12 hours.

**You should now see** **Settings**: links to Displays, Household and Intents, the time zone, and the capabilities,
each bound to the sample data for now.

## 4. Your household

Replace the sample people, places and lists with your own:

- one change at a time on **Settings → Household**, or
- all at once from a household file of your own: `sudo den-dash-admin household-replace my-household.toml --dry-run`,
  then without `--dry-run`.

Both are in [the household guide](household.md). **Keep the file private**: it names the people in your home. Keep it
out of Git, shared folders and bug reports.

Then set **Time zone** on **Settings** (an IANA name like `Europe/Berlin`). Until you do, the machine's zone is
used, and clocks, dates and the night scene follow it.

Replacing the household keeps the sample's chores (a removed person's chores become anyone's). Change or remove them,
and add your own, on **Settings → Chores**.

**You should now see** your people, places and lists on **Settings → Household**, your chores on **Settings →
Chores**, and **Settings** naming your time zone.

## 5. Connect your services

Each walkthrough binds one service on **Settings**, from a new install to cards that show your data:
[Home Assistant](integrations/home-assistant.md), [a calendar (iCal)](integrations/ical.md),
[Immich photos](integrations/immich.md) and [Music Assistant](integrations/music-assistant.md). Keys and tokens are
kept like passwords: never shown again, and left out of exports.

**You should now see**, under each binding on **Settings**, *Working*.

## 6. Start a day board

On **Settings → Displays**, under **New display**, give it a name and a place and choose **Day board**: a layout for
a 1920x860 wall panel with the time, the weather, the calendar, chores, coins, timers, what's playing and a picture
([displays](displays.md#starting-a-display)). Note its id, shown in its address `/d/<display>`.

**You should now see** the new display on **Settings → Displays**. Open its address in your browser: as the admin
you get a preview with your data.

## 7. Set up the wall panel

On a Raspberry Pi with Raspberry Pi OS (desktop) and its screen, [the kiosk guide](kiosk.md) starts Chromium full
screen on the display from the moment the Pi starts, with sound allowed (for the timer chime) and Wi-Fi power save
off. Its setup script does it in one step. Run it as the desktop user, not root, and try `--dry-run` first:

```sh
curl -fsSLO https://github.com/RobotDen/den-dash/releases/download/vX.Y.Z/kiosk-setup.sh
sh kiosk-setup.sh --display <display> --ssid <ssid> --dry-run
sh kiosk-setup.sh --display <display> --ssid <ssid>
```

Add `--url http://192.0.2.10:8080` if Den Dash runs on another machine, installed with `--listen 0.0.0.0:8080` so
other screens can reach it. Anyone who can reach that address then also reaches the display pages' pairing screen
(the API under `/api/v0/` answers only the admin, agents and paired screens: [who may read it](api.md)), so do that
only on a network you trust. For HTTPS, see [behind a reverse proxy](reverse-proxy.md).

**You should now see**, after a restart, the panel full screen with **Pair this screen** and a code like
`JN3ST-F454P`.

## 8. Pair the panel

On your computer (signed in, not the panel's own browser), open **Settings → Displays**, find the display and enter
the code. A code works once, for 5 minutes ([pairing](displays.md#pairing-a-screen)).

**You should now see** the page say the code was accepted and the screen paired, and within a few seconds the day
board with your data on the panel. It stays paired.

## 9. Safe mode and what waits for an adult

A display in [safe mode](displays.md#safe-mode) is read-only until someone unlocks it with its PIN, which you set on
**Settings → Displays**; an unlock lasts 5 minutes. Sensitive changes are never confirmed on a display: they wait for
an adult on **Settings → Intents**. A display whose audience is adults alone says under its bar what an agent or robot
has proposed, never the details, with "Confirm or decline in Settings". An agent acts only with a token you issue on
**Settings → Intents → Agents and robots** ([agents](mcp.md)), and the assistant shows only on a display you add a chat card to
([the assistant](assistant.md)).

## 10. Upgrading

Take an export first: `sudo den-dash-admin export /root/den-dash-export.db`. Then run the installer again with the
new version and the same `--listen` you used, if any: it restarts the service on the new version and keeps the data.
Each release's notes in the [changelog](../CHANGELOG.md) say what else to do. Export, restore and upgrading are in
[operations](operations.md).

**Automatic updates.** A one-line install can keep itself up to date: install with `--auto-update`, or run
`sudo den-dash-admin updates on` (a kiosk has it on already). **Settings → Updates** then picks pre-releases or full
releases, **Automatic**, **Tell me only** or **Off**, and a phone to tell through Home Assistant, and shows what the
updater last did ([install](install.md#automatic-updates), [operations](operations.md#automatic-updates)).

## Getting help

- Every guide is in [docs/](.), from the [install guide](install.md) to [operations](operations.md).
- Something wrong or unclear: open an issue on the repository. Leave out anything private: names, addresses, tokens,
  screenshots of your own household ([the rules](../CONTRIBUTING.md#privacy-rules-they-apply-to-code-docs-tests-commit-messages-issues-pull-requests-and-ci-logs)).
- A security problem: don't open a public issue; use **Security → Report a vulnerability** on the repository page
  ([reporting a security problem](../CONTRIBUTING.md#reporting-a-security-problem)).
