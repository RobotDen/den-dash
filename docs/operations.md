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

**An export is one file:** a copy of the database (displays, scenes, people, places, lists, bindings, grants, the event
log) with the installed packs' files inside it. It can be taken while Den Dash runs, and it doesn't change the install:
it is written at the database's own schema version, even by a newer Den Dash (a restore brings it up to date). It is written only for its owner
(`0600`); keep it like any file with the household's names in it.

**What an export leaves out** (D21: left out, not encrypted, so there is no export password to lose):

| Left out | After a restore |
|---|---|
| Secret settings: API keys, tokens, push secrets | Enter them again on `/settings`; the binding keeps all its other settings. |
| Display PINs | A display in safe mode stays locked until you set its PIN again. |
| Paired screens and waiting pairing codes | Each screen shows a pairing code again; pair it on `/settings`. |
| Admin codes and sessions | Get a code with `den-dash admin code` and sign in again. |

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

## Upgrading in place

Replace the binary (or the image) and start it on the same data directory. On start, Den Dash applies the numbered
schema migrations newer than the database (`user_version`), in order, all in one transaction: an upgrade either
completes or leaves the database as it was. A database from a newer Den Dash is refused rather than guessed at.

Before upgrading, take an export; it is the way back. Downgrading is not supported: restore the export into the older
version's data directory instead.

**Upgrade drill.** On every pull request, CI downloads the published `v0.1.0-alpha.1` build (checked against its
published SHA-256), sets up the sample household with it, upgrades that directory with the new build, and checks that
nothing it wrote is missing and the schema version is the new one; then exports, wipes and restores the result
(`.github/scripts/ops_drill.py`).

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
5. **Read.** Run [`tools/measure_memory.py`](../tools/measure_memory.py) on the device. It does steps 4 and 5 for
   you: it waits the 10 minutes, then takes three readings one minute apart and keeps the highest.
   - It needs `python3` (3.8 or newer, standard library only; Raspberry Pi OS has it) and root, to read the
     memory of processes that run as other users.
   - It reads **PSS** (proportional set size, from `/proc/<pid>/smaps_rollup`): memory shared between processes is
     split among them. Summed RSS would count the browser's shared libraries once per process.
   - It measures Den Dash, the browser (all of its processes, summed) and the system's available memory
     (`/proc/meminfo`).

   ```sh
   curl -fsSLO https://raw.githubusercontent.com/RobotDen/den-dash/main/tools/measure_memory.py
   sudo python3 measure_memory.py
   ```

   It prints one line, such as `Den Dash 11.9 MiB PSS; browser 291.4 MiB PSS (7 processes); available 1210 of 1906
   MiB; pass …`, and writes the numbers to `idle-memory.json`. It prints nothing about the machine but the numbers
   and its architecture. `--settle`, `--interval` and `--readings` change the timing, and `--browser NAME` names
   another browser. `--help` lists every option.
6. **Pass.** Den Dash's PSS under 64 MiB, and available memory above 512 MiB with the browser running: the 2 GB board
   keeps a quarter free. Record the Den Dash version, the OS image date and the browser version with the numbers.

### Results

| Date | Device | Den Dash | Browser (all processes) | System used / available | Pass |
|---|---|---|---|---|---|
| not yet measured | Raspberry Pi 4, 2 GB | | | | |
| not yet measured | Raspberry Pi 5, 2 GB | | | | |

**Proposed for D25:** Den Dash idle PSS under 64 MiB on a Pi, and at least 512 MiB available on a 2 GB Pi with the
kiosk browser showing the day board, by the method above. The rows above are filled when it has been measured on the
devices; until then this is a proposal.

**A proxy, until then.** CI's `memory-arm64` job runs the release build on an Arm runner with the sample household,
opens the day board once and samples the server's RSS for two minutes (`.github/scripts/idle_memory.py`). It has no
browser and is not a Pi; it shows what the server holds and whether a change moved it. Its number is in the job's
summary. The same job runs `tools/measure_memory.py` quickly (5 s settle) against the release build and a stand-in
browser, so the device script is known to work before it is taken to a Pi.

### Home Assistant in a busy home

A Home Assistant binding holds a WebSocket and calls the component once per batch of state changes. In a home with
power and energy sensors reporting every few seconds, that is the steady load to check.

1. On the Pi above, bind Home Assistant from a busy home (at least 300 entities, power sensors updating every 1 to 5
   seconds). Note the number of state changes per minute (Developer tools, Events, listening to `state_changed` for
   one minute).
2. After the 10-minute settle, read Den Dash's CPU time twice, 10 minutes apart:
   `awk '{print $14+$15}' /proc/$(pidof den-dash)/stat` (clock ticks; `getconf CLK_TCK` per second). The
   difference over 600 seconds is its average share of one core. Read Den Dash's PSS as in step 5 (`sudo python3 measure_memory.py --settle 0 --readings 1`).
3. Do the same with the Home Assistant binding removed.
4. **Pass:** with Home Assistant, Den Dash averages under 5% of one core and its PSS stays under the limit above.
   If not, narrow the subscription to the entities the cards keep, or recompute only the capability an event
   touched, and measure again.

| Date | Device | State changes / min | CPU with HA | CPU without | PSS with HA | Pass |
|---|---|---|---|---|---|---|
| not yet measured | | | | | | |
