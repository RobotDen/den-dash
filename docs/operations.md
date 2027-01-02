# Operations

Keeping an install's data, moving it, upgrading it, and how much memory it needs.

## Export and restore

```sh
den-dash export                      # writes den-dash-export-<date>-<time>.db here
den-dash export --to /backups/den.db
den-dash restore /backups/den.db     # into an empty data directory, with Den Dash stopped
```

Give the same `--data-dir` (or `DEN_DASH_DATA_DIR`) Den Dash runs with, and run it as the same user, so the
database keeps its owner. For a restore, stop Den Dash first.

**On the one-line install** (a systemd service with a dynamic user), use `den-dash-admin`, which runs them as the
service's own user:

```sh
sudo den-dash-admin export /root/den-dash-export.db      # while it runs; the file is root's, 0600
sudo systemctl stop den-dash
sudo den-dash-admin restore /root/den-dash-export.db     # moves the current data aside first, and says where
sudo systemctl start den-dash
```

A restore moves the data that was there to `/var/lib/private/den-dash.before-restore-<date>-<time>` rather than
deleting it; remove that once the restored install is right. If the restore fails, that data is moved back. Export and
restore through `-` use a private scratch file in the temporary directory; one left by an interrupted run is only
readable by its owner, and can be deleted. CI runs exactly these commands against a real systemd
install on every pull request.

**In the container image**, the data is in `/data/den-dash` (user 65532):
`docker exec den-dash /usr/local/bin/den-dash export --to - > den-dash-export.db`; restore with the container
stopped and the volume mounted into a one-off container running `restore -`.

**An export is one file:** a copy of the database (displays, scenes, people, places, lists, chores and their days,
bindings, grants, the event log) with the installed packs' files inside it. It can be taken while Den Dash runs, and it
doesn't change the install:
it is written at the database's own schema version, even by a newer Den Dash (a restore brings it up to date). It is written only for its owner
(`0600`); keep it like any file with the household's names in it.

**What an export leaves out** (D21: left out, not encrypted, so there is no export password to lose):

| Left out | After a restore |
|---|---|
| Secret settings: API keys, tokens, push secrets | Enter them again on `/settings`; the binding keeps all its other settings. |
| Display PINs | A display in safe mode stays locked until you set its PIN again. |
| People's own PINs (D49) | Set them again on **Settings → Household**; a short PIN's hash could be guessed offline from the file. |
| Paired screens and waiting pairing codes | Each screen shows a pairing code again; pair it on `/settings`. |
| Admin codes and sessions | Get a code with `den-dash admin code` and sign in again. |
| Agent tokens ([MCP](mcp.md)) | Issue them again on **Settings → Agents and robots** and give them to the agents. |
| Kiosk keys ([ADR 0003](adr/0003-kiosk-reattaches-by-itself.md)) | Run `kiosk-setup.sh` again on the kiosk. A key names a user of the machine it was made on. |

`export` and `restore` both print that list for the install at hand, by binding and display. What was removed is
also gone from the file's free space (the copy is written with `secure_delete` and compacted), so the file can't
give it back.

**Restoring** reads the export into an empty data directory: it refuses a directory holding anything but what a first
start leaves (an empty database file and an empty `packs/`), so it never overwrites an install, nor picks up what an
old one left behind, such as its write-ahead log (export it first, or point `--data-dir` elsewhere). The restored
database is private to its owner whatever the export file's permissions. It refuses an export from a newer Den
Dash than the one restoring it ("data newer than this build understands"); restore with that version or a newer one.
An export from an older Den Dash is restored and brought up to date by the same migrations as an upgrade.

**Restore drill.** CI exports, wipes and restores on every pull request, and checks that everything comes back but
what is left out on purpose (`tests/operations.rs`, and the `operations` job in `.github/workflows/rust.yml`).

### A readable export

```sh
den-dash export --readable den-dash-readable          # a new directory, from this install's data
den-dash export --readable out --from /backups/den.db # or from an export file
sudo den-dash-admin export --readable /root/den-dash-readable   # on the one-line install
```

The household's data as files to read anywhere, not to restore from (restore from the export file). The directory is
new, private to whoever runs it (0700, each file 0600), and holds:

| File | What |
|---|---|
| `README.md` | what each file is, how many rows it has, and which Den Dash and data version wrote it |
| `people.md`, `places.md` | the household's people and places, one table each |
| `lists.md` | each of the household's own lists, its items ticked when done |
| `chores.md` | the chores Den Dash keeps, each day of them (open, done or missed, and by whom), and swapped turns |
| `ledger.md` | the ledger's postings |
| `proposals.md` | the proposals, waiting and decided |
| `practice.md` | the practice decks with their words, where everyone is in them, and their reviews |
| `notes.md` | the open notes, private ones too: who each is for and from, and its words |
| `sketch-N-DISPLAY-CARD.svg` | each sketch, as a picture |
| `events.csv` | the event log, as CSV: `seq`, `at`, `actor`, `action`, `subject`, `detail` (JSON) |

It is made from an export, so it leaves out what an export leaves out: secrets, PINs and their hashes, paired
screens, agents' tokens and kiosk keys. Bindings and displays aren't in it at all. Times kept in seconds show as UTC
times. Through `sudo den-dash-admin`, the directory belongs to the user who ran sudo. In `events.csv`, text that a
spreadsheet would take for a formula (it starts with `=`, `+`, `-`, `@` or a tab, as a made-up intent's name an
agent asked for can) has a `'` before it, so it opens as text; numbers stay numbers. Names and text show HTML as text
in the Markdown files. A test checks every file against the export it came from, row for row and id for id, and CI makes one through
`den-dash-admin` on the systemd install.

## Upgrading in place

Replace the binary (or the image) and start it on the same data directory. On start, Den Dash applies the numbered
schema migrations newer than the database (`user_version`), in order, all in one transaction: an upgrade either
completes or leaves the database as it was. A database from a newer Den Dash is refused rather than guessed at.

**Stopping and restarting.** On SIGTERM (`systemctl stop` or `restart`, or a container stopping) or Ctrl-C, Den Dash
logs `shutting down`, stops taking new connections and ends every long-lived response at once: a display's event
stream and an assistant's answer still streaming. Other requests get up to 5 seconds to finish and are then dropped;
the integrations' connections are closed, and it logs `stopped` and exits with code 0, so a stop or restart takes a few
seconds at most. Screens reconnect to the new process by themselves: a second after the stream ends, and, if the
reverse proxy answers with an error meanwhile, again after a wait that grows to 30 seconds. The one-line install's unit
also bounds a stop at 20 seconds (`TimeoutStopSec`).

### Automatic updates

A one-line install can update itself (D66, [ADR 0009](adr/0009-automatic-updates.md)). Turn it on with the installer's
`--auto-update` or `sudo den-dash-admin updates on` ([install](install.md#automatic-updates)); a kiosk has it on by
default. A container or a Helm install has no updater: it updates by a new image or chart, as above.

**The first release with the updater in it is installed by hand**, with the installer as above: the version running
before it has no updater to install it. Until then the updater's unit is there and skipped each hour (its
`ExecCondition`), and nothing is installed automatically.

**When it runs.** Hourly (up to 15 minutes after the hour, at random), two minutes after boot,
and within a few seconds of **Check now** or **Install now**. It takes the newest release on its channel that is newer
than the one running, isn't skipped, and was published at least 30 minutes ago (so a release pulled at once is never
taken). It never downgrades.

**What it checks.** It downloads over HTTPS only, from GitHub and Sigstore's TUF host and nowhere else, with size
caps, and first needs room for three times the download, plus the size of the last export, plus 64 MiB ("not enough
disk space: need N MB" otherwise). The download and its checks run unprivileged, in their own unit (`den-dash-update-fetch@`); root
then checks its own copies again before it installs anything.
- **The checksum:** the tarball against the release's `SHA256SUMS`, as the installer checks it.
- **Where it came from:** the release's build provenance, checked by Den Dash's own verifier against Sigstore's public
  root (`den-dash update verify-bundle` is that check, and is in the binary now). It must have been built by this
  repository's release workflow, for that tag.
- **Can't check** (an older version without the verifier, GitHub's attestations out of reach, a trust root it can't
  use, a bundle it can't read): it only tells, and **Install now** isn't offered. Update by hand with the installer,
  or wait for a version that can check it.
- **Checked and wrong:** treated as tampering. The version is skipped and never offered.

**Releases with steps for you.** Every release now has a `release.json` saying whether it has **Steps for whoever
runs Den Dash**. One that has them is never installed automatically: it is held, you get one line saying so ("vX is
held: it has steps for you. See Settings → Updates."), and **Install now** shows the steps beside the button. A release
that needs a newer updater than this one (its `min_updater`) is held too, and **Install now** can't install it: "vX
needs a newer updater: update by hand with the installer".

**Waiting for a quiet moment.** Before it restarts Den Dash, the updater reads the busy file (below). Busy (a
clean-up sprint, a running timer, a voice turn), or a file more than 90 seconds old while Den Dash runs: it waits,
checking every minute, for up to 6 hours, then gives up until the next check ("vX waits: the house has been busy (…)
for 6 hours"). No time of day is
special: a restart takes a second or two, and screens reconnect by themselves.

**Installing, and the way back.**
1. **An export** into `/var/lib/den-dash-update/exports/` (root only: it holds the household's names), the newest
   three kept. If it fails, nothing else happens.
2. **The new binary** is unpacked and asked its version (one that can't say it isn't swapped in: "Den Dash vX didn't
   start; still on vY", and it is skipped), then swapped in whole (the old one kept as `den-dash.prev`), and Den Dash is
   restarted.
3. **Confirm, within 60 seconds:** the service is active, `/readyz` answers with the new version, and the new
   binary's own `den-dash update self-test` passes, so it can update again.
4. **If confirm fails:** the old binary back, the export restored if the new release changes the database version
   (its `release.json` says which it leaves), Den Dash started and confirmed again, and the new version skipped with
   its reason: "Den Dash vX didn't start; back on vY", with "(restored the export from …)" when it was. If the old
   version doesn't come back either, the updater stops there and says so; a person is needed.

A power cut at any step is picked up at the next boot from where it was, and ends installed or rolled back.

**Skipped versions.** A skipped version is never installed automatically again; a newer version installed clears
it. A version that failed here is not offered again: a newer release, or the installer by hand, is the way past it.
One whose provenance or checksum didn't check out is never offered either.

**One line each time.** After each install, rollback, hold or failure the updater writes one line, in fixed words
("Den Dash updated to v0.1.0-beta.34 (from v0.1.0-beta.33)"), to the journal and to `state.json`. Den Dash then
passes it on once: to the event log, to the top of **Settings**, and to the phone picked on **Settings → Updates**
(below). If Den Dash is down (a rollback that failed), the journal has it, and the rest follow at its next start.

**When something goes wrong:**
- `sudo den-dash-admin updates status` says whether the updater is on and prints `state.json`: the channel and mode it
  read, the last check and its result, what is available, an install under way (`phase`), the skipped versions and
  the last lines.
- `journalctl -u den-dash-update` has each run, and `systemctl status den-dash-update.timer` shows the next one.
  The updater's lines for you are in the journal at `notice`.
- **"off (couldn't read the settings)":** the settings file was unreadable; save **Settings → Updates** again.
- **Stuck on an old version:** the last result says why: "couldn't reach GitHub: …", "can't check where vX came
  from: not installed automatically", a skipped version, "not enough disk space: need N MB", the house busy, "vX needs
  a newer updater: update by hand with the installer", or "Den Dash vX didn't start; still on vY" (the new binary
  didn't say its version, so nothing was swapped). "Can't check" clears with a version that can check it, or by
  installing by hand.
- **"asked again too soon: dropped":** **Check now** or **Install now** pressed again within five minutes of the same
  one; the next hourly run checks anyway.
- **After a failed rollback:** the last result names the export ("… a person is needed (the export: …)"). Install the version you want by hand, then
  `sudo den-dash-admin restore` that export if the data needs to go back.
- **To stop it:** **Off** on **Settings → Updates**, or `sudo den-dash-admin updates off` to remove the updater's units
  (its state stays in `/var/lib/den-dash-update`).

### Settings → Updates

The updater runs as root in its own unit, and the web app never gets root. **Settings → Updates** is the web app's
side of it:

- **What it does:** **Pre-releases** or **Full releases only**, and **Automatic**, **Tell me only** or **Off**. Saving
  writes the updater's settings file, `/var/lib/den-dash/update-settings.json`, with exactly those two values.
- **Check now** and **Install now** write `check` or `install` to `/var/lib/den-dash/update-request`; the updater
  runs within a few seconds. **Install now** on a version that failed on this machine asks first.
- **Now:** what the updater's state file (`/var/lib/den-dash-update/state.json`) says: the version installed, the last
  check, what is available (with its steps for you, if it has any), an install under way, and the skipped versions.
  Without that file: "The updater isn't set up on this machine", and the command that sets it up. A container or a
  Helm install updates by a new image or chart instead.
- **Tell a phone:** nobody, or one of Home Assistant's notify services (`notify.mobile_app_…`), listed from the Home
  Assistant binding for Voice satellites. The names (often a person's phone) are kept for this page and the send only:
  agents, cards and displays never read them.

**A quiet moment.** Den Dash writes `/run/den-dash/busy` every 30 seconds, and within a second when it changes:
`{"written": <unix time>, "busy": [...]}`, listing `sprint` (a clean-up sprint running), `timer` (a timer Den Dash keeps,
running) and `voice` (a voice turn open on a display). The updater restarts Den Dash only when the list is empty.

**Each line once.** The updater keeps its last 20 lines for you in `state.json`, numbered. Den Dash reads the file at
start and every 30 seconds, and each line numbered above the last one it handled becomes:
- an event (`update.installed`, `update.rolled_back`, `update.held`, `update.failed`, with the versions and a fixed
  reason code, never the text);
- a line at the top of **Settings**, until an admin dismisses it;
- a notification to the phone picked, with the same words. A send that fails is tried once more at the next read.

The number of the last line handled is kept in `/var/lib/den-dash/update-forwarded`, outside the database, so restoring
an export never sends old lines again. Without it (a first start), or when the updater's lines are numbered below it
(its state started again), the lines already there count as handled.

`update.notify` is Den Dash's own intent: no agent, display or grant can name it. It sends only to the stored notify
service, only if Home Assistant lists it at that moment, and only in the notify domain (the Home Assistant pack's manifest
pins that too); each send is logged.

**Install now** is offered only for a release whose origin was checked (its build provenance). One that can't be
checked on this device is never installed from this page: update by hand with the installer, or wait until this
device's version can check it. A skipped version is never offered again, whether it failed here or its provenance
or checksum didn't check out: a newer release, or the installer by hand, is the way past it.

Before upgrading, take an export; it is the way back. Downgrading is not supported: restore the export into the older
version's data directory instead.

**Upgrade drill.** On every pull request, CI runs `.github/scripts/ops_drill.py` from each published build:
`v0.1.0-alpha.1` (which runs every migration), `v0.1.0-beta.1` and `v0.1.0-beta.2`, each checked against its
published SHA-256. The old build sets up the sample household. A build that pairs screens is then used through its own
pages: the admin signs in with a code, pairs a screen, sets a display's PIN and binds a service with a secret. The new
build upgrades that directory, and the drill checks that nothing it held is missing (the paired screen, PIN and secret
included) and that the schema version is never lower. Then it exports, wipes and restores the result, which must come
back the same, without the paired screens, PINs and secrets an export leaves out.

## Memory on a Raspberry Pi (D25)

The target (D25): a Raspberry Pi 4 or 5 with 2 GB runs Den Dash and a kiosk browser showing a display. The number is
measured on the device, not estimated.

### Method

1. **Device.** Raspberry Pi 4 Model B, 2 GB, or Pi 5, 2 GB. Raspberry Pi OS Lite (64-bit), current, with the
   1920x860 or 1024x600 touch panel (note which), on wired power. Nothing else installed beyond the kiosk.
2. **Den Dash.** The release build from the one-line installer, with the sample household
   (`DEN_DASH_FIXTURE=sample-household`), so the numbers are comparable between runs and installs.
3. **Kiosk.** Chromium in kiosk mode (`chromium --kiosk --noerrdialogs --disable-session-crashed-bubble
   http://127.0.0.1:8080/d/kitchen-panel`) under a minimal X or Wayland session (cage, or labwc), paired as the day
   board. No other tabs.
4. **Settle.** Leave it untouched for 10 minutes after the day board first shows data, so the page's start-up and
   the first polls are over and the picture show has cycled at least once.
5. **Read.** Then take three readings one minute apart and keep the worst of each: the highest Den Dash and browser
   memory, the lowest available memory. Memory is PSS (proportional set size), not RSS: a page shared by several
   processes is split between them, so the browser's processes can be added up without counting the pages they share
   once per process, as summing their RSS would.
   - Den Dash: `Pss` in `/proc/$(pidof den-dash)/smaps_rollup`;
   - the browser: `Pss` of every `chromium` process and every process they started, added up;
   - the system: `MemAvailable` in `/proc/meminfo` (`free -m` shows it as `available`).
6. **Pass.** Den Dash's PSS under 64 MiB, and available memory above 512 MiB with the browser running: the 2 GB board
   keeps a quarter free. Record the Den Dash version, the OS image date and the browser version with the numbers.

`packaging/measure-memory.py` does steps 4 to 6. It is Python 3 (3.9 or newer, the standard library only, as Raspberry
Pi OS ships it), run with an explicit `python3`. Copy it to the Pi and start it once the day board shows data:

```sh
curl -fsSLO https://raw.githubusercontent.com/RobotDen/den-dash/main/packaging/measure-memory.py
sudo python3 measure-memory.py    # 10 minutes' settle, then three readings a minute apart: 12 minutes
```

It needs root to read the memory of the service (the one-line install runs it as its own user). It prints one line,
Den Dash's and the browser's PSS, the system's used and available memory and PASS or FAIL, and writes the same
numbers, each reading, the Den Dash, browser and OS versions and the board's model to
`den-dash-memory-<date>-<time>.json` (`--json FILE` to choose). Nothing in either names the device: no hostname,
serial number or address. It stops with exit code 2, before the settle, if Den Dash or the browser is not running or
their memory can't be read.

| Flag | Default | |
|---|---|---|
| `--settle SECONDS` | 600 | wait before the first reading |
| `--interval SECONDS` | 60 | between readings |
| `--readings N` | 3 | readings to take |
| `--server-pid PID` | the process named `den-dash` | when more than one runs |
| `--browser NAME` | `chromium`, `chromium-browser`, `chrome` | the browser's process name; repeatable |

CI runs it on every pull request against the release build with a stand-in browser and a short settle (the
`memory-arm64` job), and its self-test with stand-ins for both (`.github/scripts/test_measure_memory.py`).

### Results

| Date | Device | Den Dash | Browser (all processes) | System used / available | Pass |
|---|---|---|---|---|---|
| not yet measured | Raspberry Pi 4, 2 GB | | | | |
| not yet measured | Raspberry Pi 5, 2 GB | | | | |

**Measured in a home, not by the method above.** These readings come from `/proc/<pid>/status` on a running install
(RSS, its peak `VmHWM`, and `RssAnon`), not `measure-memory.py`'s PSS. They are not on the 2 GB board D25 is about,
so they fill none of the rows above; they show what the server holds with real integrations bound.

| Date | Device | Den Dash | Integrations bound | After start | RSS | Peak RSS (`VmHWM`) | Anonymous |
|---|---|---|---|---|---|---|---|
| 2026-12-11 | Raspberry Pi 5, 16 GB, Debian 13 | 0.1.0-beta.18 | 9 | 85 min | 47 MB | 52 MB | 31 MB |

**Filling a row** from `measure-memory.py`'s output. It prints one line, like this (invented numbers):

```
Den Dash 21.3 MiB PSS (limit 64); browser 402.7 MiB PSS over 9 processes; system 788.0 MiB used, 1121.4 MiB available (minimum 512): PASS. Written to den-dash-memory-20261205-081500.json.
```

| Column | From |
|---|---|
| Date | `measured_at` in the JSON file, the date only |
| Device | `versions.device_model` (for example "Raspberry Pi 5 Model B Rev 1.0") and the board's memory |
| Den Dash | "Den Dash 21.3 MiB PSS", and `versions.den_dash` |
| Browser (all processes) | "browser 402.7 MiB PSS over 9 processes", and `versions.browser` |
| System used / available | "788.0 MiB used, 1121.4 MiB available" |
| Pass | PASS or FAIL, as printed |

Add `versions.os` and `versions.kernel` after the device if the row has room. Leave the JSON file out of the
repository: it holds nothing that names the device, but the table is the record.

**Proposed for D25:** Den Dash idle PSS under 64 MiB on a Pi, and at least 512 MiB available on a 2 GB Pi with the
kiosk browser showing the day board, by the method above. The rows above are filled when it has been measured on the
devices; until then this is a proposal.

**A proxy, until then.** CI's `memory-arm64` job runs the release build on an Arm runner with the sample household,
opens the day board once and samples the server's RSS for two minutes (`.github/scripts/idle_memory.py`). It has no
browser and is not a Pi; it shows what the server holds and whether a change moved it. Each run puts its number in the
job's summary and in an artifact, `idle-memory-arm64` (both files, kept 90 days), on the
[`rust` workflow's runs](https://github.com/RobotDen/den-dash/actions/workflows/rust.yml?query=branch%3Amain). Its
values are recorded here when they move:

| Date | Commit | Server idle RSS, 120 s (`idle_memory.py`) | Server PSS, short settle (`measure-memory.py`) |
|---|---|---|---|
| 2026-12-05 | `372ea01` (after the assistant, #62) | 16.6 MiB | 14.9 MiB |

### Home Assistant in a busy home

A Home Assistant binding holds a WebSocket and calls the component once per batch of state changes. In a home with
power and energy sensors reporting every few seconds, that is the steady load to check.

1. On the Pi above, bind Home Assistant from a busy home (at least 300 entities, power sensors updating every 1 to 5
   seconds). Note the number of state changes per minute (Developer tools, Events, listening to `state_changed` for
   one minute).
2. After the 10-minute settle, read Den Dash's CPU time twice, 10 minutes apart:
   `awk '{print $14+$15}' /proc/$(pidof den-dash)/stat` (clock ticks; `getconf CLK_TCK` per second). The
   difference over 600 seconds is its average share of one core. Read its PSS as in step 5.
3. Do the same with the Home Assistant binding removed.
4. **Pass:** with Home Assistant, Den Dash averages under 5% of one core and its PSS stays under the limit above.
   If not, narrow the subscription to the entities the cards keep, or recompute only the capability an event
   touched, and measure again.

| Date | Device | State changes / min | CPU with HA | CPU without | PSS with HA | Pass |
|---|---|---|---|---|---|---|
| not yet measured | | | | | | |
