# ADR 0009: Automatic updates

- Status: accepted, 2027-01-02, with the operator's three changes folded in: the new version's self-test
  before it is kept, every host named (Sigstore's TUF host among them), and the one line forwarded to a phone
- Date: 2027-01-02
- Builds on: D24 (health probes), the one-line installer and `den-dash-admin`, export and restore, ADR 0003 (a kiosk
  that re-attaches by itself) and ADR 0007 (the clean-up sprint)
- Decision: D66

## Context

Den Dash ships often, as pre-releases. Each one is installed by hand: an export, then the installer again with
`--version`. A kiosk on a wall is exactly the install nobody logs in to, so it falls behind and misses fixes.

The ruling (2027-01-02) fixes these points:
- **An updater the installer sets up**, root-owned (`den-dash-update`, a systemd service and timer), so the web app
  never gets root. Settings only writes a small file the updater reads, and shows the updater's state.
- **Settings → Updates:** the channel, Automatic / Tell me only / Off, the last check, the last result, **Check now**
  and **Install now**.
- **Checks at least hourly.** Verify `SHA256SUMS`, and the build provenance attestation where a verifier is
  available.
- **An export before each install,** keeping the last three. Checks after it; on failure, the previous version back.
- **No restart** during a running sprint, a running timer or a voice turn; otherwise any time, with no night window.
- **A release with steps for the operator is never installed automatically.**
- **One line to the operator** after each automatic install or rollback.
- **Room later** for a second device updating from the first.

This decision settles how each of these works, the failure modes, the state the updater keeps, and how CI tests it.

## Decision

### The pieces, and who may do what

| Piece | Runs as | Does |
|---|---|---|
| `den-dash.service` | the service's dynamic user, as today | the web app. It writes the updater's **settings file** and **request file**, and the **busy file**. It reads the updater's **state file**. |
| `den-dash-update.service` | root, `Type=oneshot` | the updater: `den-dash update run`, the installed binary's own subcommand (below). |
| `den-dash-update.timer` | | starts it hourly (`OnCalendar=hourly`, `RandomizedDelaySec=15min`, `Persistent=true`) and 2 minutes after boot (`OnBootSec=2min`). |
| `den-dash-update.path` | | starts it when the request file appears (`PathExists=`). This is how **Check now** and **Install now** reach root. |

**The updater is a subcommand of the installed binary,** run as root in its own oneshot unit. Nothing listens on a
port, and no code runs inside the web app's process as root. It is the same binary, so it is the same version as the
web app it updates, and it is verified the same way. The web app's unit is unchanged: still `DynamicUser`,
`NoNewPrivileges`, `ProtectSystem=strict`.

**No network input is parsed as root** (the operator's change on the verifier's review). The updater runs in two
parts:
- **Fetch and verify, unprivileged:** a child process run without root:
  - it runs as a `DynamicUser` unit, or a child that drops root before it reads anything;
  - it is its own unit, `den-dash-update-fetch@<channel>.service` (`den-dash update fetch --channel %i`): a
    `DynamicUser` that may reach the network (only the hosts below) and write only to its own `StateDirectory`,
    the staging directory `/var/lib/den-dash-update-fetch/` (under `/var/lib/private/`). Root starts it with
    `systemctl start --wait`. It reads only root's `state.json` (the mode, and what is skipped), never the web
    app's files;
  - it does everything that touches what came from the network: the releases list, `release.json`, `SHA256SUMS`,
    the tarball, the attestation bundle and the TUF refresh;
  - it removes the last run's `result.json` first, and ends by writing a new one in the staging directory, last
    and by rename. It holds when it ran, the channel it was asked for, the outcome (`off`, `none`, `available`
    or `failed`) and, for a release found: its version, the tarball's file name under
    `dl/<version>/` and its SHA-256, `release.json`'s `steps`, `schema` and `min_updater`, whether its
    provenance checked out (and if not, why not), and any version found tampered with. Root reads it, and the download it names, only
    beneath that directory a part at a time, each with `O_NOFOLLOW` (no symbolic link on the way, regular files only,
    with size caps), builds
    the download's path itself from the version, and never writes there; the fetch unit deletes the downloads of
    versions installed or skipped. Root reads the result strictly:
    unknown fields, another format, or more than 64 KiB, and it isn't used. It uses one only when `systemctl start
    --wait` exited 0, the result names the channel root asked for, and its `at` is no earlier than when root started
    the unit (a unit that was skipped leaves the last run's file, and systemd's `Result` of an unloaded instance
    says nothing).
- **Install, as root, checking again:** the fetch unit holds the whole network stack, so its result is only a
  claim. Before it acts on one, root:
  1. copies the tarball, `SHA256SUMS`, `release.json` and the attestation bundles the fetch unit kept out of its
     directory into root's own `stage/<version>/check/`. Each is opened once beneath that directory, at a path root
     builds from the version, and hashed as it is copied. Nothing is read from the fetch unit's directory after that;
  2. requires its own digests of the tarball and `release.json` to be the ones `SHA256SUMS` lists (a strict line
     parser), and the tarball's to be the one the result names;
  3. runs this binary's `den-dash update verify-bundle` on its copies of the tarball and `release.json`, as a
     throwaway unprivileged unit with no network, nothing of the household's and nothing of the fetch unit's, with
     only the trust root compiled into this binary (never one from the fetch unit's directory, where a compromised
     fetcher could plant one; each release pins the current one). If it can't check them (the keys were rotated
     past this binary's root, say), the release is "can't check": tell only. Only a definite rejection (exit 1 with
     its `rejected:` line) skips the release. Anything else (the sandbox not starting, a timeout, a code and line
     that disagree) is "can't check" too: told, never skipped, and tried again at the next check;
  4. requires `release.json`'s copy to say what the result says (its steps, schema and `min_updater`).

  Only then does it run export, stage (unpacking its own copy), swap, confirm and roll back, as below. Root parses
  no JSON from the network but the result, held to a fixed shape as strictly as the web app's files, and the
  `release.json` the check above has vouched for.

  **What this leaves:** a compromised fetch unit can deny updates (no result, or "tampered"), but it can't get
  anything installed that this binary's own verifier, run without the network, doesn't vouch for. An exploit in
  that verifier's own parsers could still forge its answer. The fuzzing and the differential against `gh` (below)
  are the guard for that. And after a swap, the updater that resumes a cut-off install is the new binary: one whose
  `update run` can't run at all would stay. Its `--version` and self-test, checked before it is kept, make that
  unlikely.

**The verifier's entry points need no privilege:** `den-dash update verify-bundle` reads only the files it is
given, and the verifier and TUF client do no I/O of their own (the fetching is passed in). The split itself comes with
`den-dash update run`.

**What the web app can ask for,** and all it can ask for:
- **The settings file**, `/var/lib/den-dash/update-settings.json`: `{"channel": "prerelease" | "stable", "mode":
  "automatic" | "notify" | "off"}`.
- **The request file**, `/var/lib/den-dash/update-request`: one word, `check` or `install`.

Neither file names a URL, a version or a path, so a web app that was taken over can at most:
- turn updates off;
- ask for a check;
- install the newest release that passes every check below.

**The updater reads these files as untrusted input:**
- opened with `O_NOFOLLOW` under the data directory;
- at most 1 KiB;
- only the exact fields and values above are accepted, and anything else means "off" (the settings file) or
  nothing (the request file);
- it deletes the request file (`unlinkat`, no following) before it acts on it;
- it acts on a request at most once every 5 minutes, and drops the others (Check now pressed in a loop, or a web
  app taken over, doesn't become a stream of checks);
- it never writes anything else in the web app's directory.

**What the updater keeps, and where:** `/var/lib/den-dash-update/` (root, 0755).
- **`state.json`** (0644, no secrets), for Settings to show. It holds:
  - the channel and mode it last read;
  - `last_check` (time and result);
  - `available` (a version, its notes' first line, and whether it has steps);
  - `installed` (the version and when);
  - `skipped` (versions with the reason);
  - `phase` (for resuming; below);
  - `last_result` (one line);
  - `lines`: the last 20 lines for the operator, numbered (see "Telling the operator").

  The web app reads it (`ProtectSystem=strict` leaves `/var/lib` readable).
- **The downloads** are the fetch unit's, in its staging directory (`/var/lib/den-dash-update-fetch/dl/<version>/`,
  with the ETag cache and the TUF trust root beside them): deleted once a version is installed or skipped.
- **`exports/`** (0700): the exports made before each install, the last three kept. An export holds the household's
  names, so root only.
- **`<prefix>/bin/den-dash.prev`:** the binary that was running before the last install, kept until the next one.
- **`stage/<version>/`:** the binary being installed, unpacked by root; deleted once it is installed.

### Turning it on

- **The installer:** `--auto-update` sets up the three units and writes `{"channel": "prerelease", "mode":
  "automatic"}` if no settings file exists; `--no-auto-update` removes the units. Running the installer again with
  either turns it on or off later.
- **Without either flag,** the installer leaves an existing setup as it is, and sets none up on a first install.
- **A kiosk install is on by default:** when `kiosk-setup.sh` finds Den Dash installed on the same machine, it runs
  `sudo den-dash-admin updates on`. That does what `--auto-update` does, without downloading a release, and it
  honours `--no-auto-update` given to `kiosk-setup.sh`.
- **Settings → Updates** shows "The updater isn't set up on this machine" and the command, when there is no
  `state.json` (a container, a Helm install, `--no-service`). Those keep updating as they do today: a new image, a new
  chart. The updater is for the one-line install only.

### Settings → Updates

For the signed-in admin:
- **The channel:** **Pre-releases**, the default while Den Dash is in beta, or **Full releases only**. Full releases
  only takes effect once there is one.
- **The mode:**
  - **Automatic**: install what passes the checks, at a quiet moment.
  - **Tell me only**: check, and show what is available.
  - **Off**: no checks.
- **The updater's state,** from `state.json`: the installed version, the last check (its time and result), what is
  available (with its steps, if it has any), the last install or rollback, and the skipped versions.
- **Check now** writes `check`; **Install now** writes `install`. The page then says "asked; the updater runs within a
  few seconds" and reloads the state. A Den Dash restart ends the page's connection, and the screens and the page
  reconnect by themselves.
- **Install now** installs what `available` names, steps or not: an adult pressing it has read them, and the page
  shows them beside the button. It still waits for a quiet moment (below).
- **A change is logged** (`update.settings_changed`, `update.requested`), as other settings are.

### Checking and downloading

- **Where:** `https://api.github.com/repos/RobotDen/den-dash/releases?per_page=20`, with `If-None-Match`, so
  GitHub's unauthenticated limit (60 an hour) is never near. On the **pre-release** channel every release counts;
  on **full** only those not marked pre-release.
- **Which release:** the newest one that is:
  - newer than the running version (semver, with pre-release numbers compared as numbers: beta.10 is after beta.9);
  - not in `skipped`;
  - published at least 30 minutes ago, so a release pulled at once is never taken.

  Downgrades never happen.
- **Downloads:** `release.json` (below), `SHA256SUMS` and the one tarball for this machine's architecture.
  - **Over HTTPS only, to these hosts and no others:**
    - `api.github.com`: the releases list and the attestation bundles;
    - `github.com`: the release assets' download links;
    - `objects.githubusercontent.com` and `release-assets.githubusercontent.com`: where GitHub redirects those links;
    - `tuf-repo-cdn.sigstore.dev`: Sigstore's TUF repository, for refreshing the trust root (see "Verifying").

    A redirect is followed only to another host in this list, and only over HTTPS. Anything else, a redirect to plain
    HTTP included, is refused, as the installer refuses one. The list is compiled into the binary; no setting changes it.
    The updater follows redirects itself, checking each one against the list before it goes.

    **The CI harness's hooks:** a build with the `updater-test-hooks` feature (never a release: the release build
    names no features, and checks its binaries for the hooks' names) can send every allowed request to a fake server
    on a loopback address, trusting only that server's test CA, and start from test trust roots in place of the
    pinned ones. Everything else, the allow-list and its redirect checks included, is the same code as a release.
  - **Size caps:** 16 KiB for `release.json`, 64 KiB for the sums, 64 MiB for a tarball.
  - **Written as `.part`,** renamed only once complete.
- **Free space first:** at least three times the tarball's size, plus the size of the last export, plus 64 MiB, on
  both `/var/lib` and the prefix. Otherwise the last result says "not enough disk space: need N MB". The fetch unit,
  which can't see root's exports, the data or the prefix, checks its own directory for three times the tarball plus
  64 MiB before it downloads. Root checks the whole before it copies or exports anything: three times the tarball,
  plus the size of the newest export (or of the live data directory, before there is one), plus 64 MiB, on the
  updater's directory and on the prefix.

### Verifying

1. **The checksum:** the tarball's SHA-256 must match its line in `SHA256SUMS`, as the installer checks today. That
   guards against a broken download, not against a release that isn't ours: the sums come from the same place.
2. **The provenance:** the release workflow already attests every asset (`actions/attest-build-provenance` over
   `SHA256SUMS`). The updater checks that attestation itself, with no `gh`, and the same code works on a Pi:
   - **The bundle:** it fetches the Sigstore bundle for the tarball's digest from GitHub's public attestations API
     (`/repos/RobotDen/den-dash/attestations/sha256:<digest>`, no token needed).
   - **The verifier:** the updater's own code, static in the binary, on crates Den Dash already has or small ones
     (`ring`, `rustls-webpki`, `x509-cert`). It isn't the `sigstore` crate: its bundle verification (0.16) leaves
     out the transparency log's inclusion proof and Signed Entry Timestamp (sigstore-rs#285), so the log time the
     certificate is checked at isn't authenticated either. Each check is its own function
     (`src/update/verify.rs`):
     - **the log's Signed Entry Timestamp**, by a log key of the trust root. It authenticates the entry's time,
       which every other check is made at. **A Rekor v2 entry** (`hashedrekord` or `dsse` 0.0.2) has none: its time
       is an **RFC 3161 timestamp** over the bundle's signature (`src/update/tsa.rs`). It is checked as CMS signed
       data over a TSTInfo whose message imprint is the signature's hash, with one signer whose signed attributes
       carry the TSTInfo's digest and bind its certificate (ESS `signingCertificateV2`). That certificate must
       chain to a timestamp authority of the trust root whose window covers the time, be valid then for time
       stamping, and its key must have signed the attributes. The log's key must then also be valid at that time;
     - **the transparency-log inclusion proof** (RFC 6962), and **the checkpoint** it ends at, signed by the same
       log (a Rekor v2 log by its Ed25519 key, named by its C2SP key id; its witnesses' cosignatures are left aside);
     - **the log entry** is this bundle's: its payload hash, signature and certificate;
     - **the certificate chain** to a Fulcio CA of the **Sigstore public-good root**, valid for code signing at the
       log time, and **its embedded SCT**, signed by a CT log of that root;
     - **the certificate's identity.** It must be issuer `https://token.actions.githubusercontent.com`,
       repository `RobotDen/den-dash`, workflow `.github/workflows/release.yml`, and ref `refs/tags/v<version>`
       (the version being installed);
     - **the signature over the in-toto statement,** and that its subject digest is the tarball's.

     **Each key and CA counts only within its own validity window** in the trust root, at the time it is checked
     at.

     **The trust root:** Sigstore's `trusted_root.json` is pinned in the binary, with the TUF `root.json` it came
     from. It is refreshed from Sigstore's TUF repository (`tuf-repo-cdn.sigstore.dev`) by the updater's own TUF
     client (`src/update/tuf.rs`): signed metadata with each role's threshold, versions that only go up, and
     expiry. The refreshed root is kept in the fetch unit's `trust/`.

     **Which expiry ends "keep the root it has":** the updater keeps verifying with its cached trust root while its
     `root.json` hasn't expired and the windows above cover the bundle's signing time. `timestamp.json` or
     `snapshot.json` expiring alone (a TUF outage of days) doesn't stop updates. Once `root.json` has expired and
     can't be refreshed, or the keys no longer cover the time, it can't check provenance, so it falls back to "tell
     only" (below). It never installs unverified.

     **A bundle this version can't read** (a newer bundle format, or a log entry of a kind it doesn't read), **or one that depends on something its trust root doesn't know** (a log, a CA or a CT log it has no key
     for, or none valid at that time: what a rotation past the trust root looks like), is one it can't check, not
     one that failed: tell only, with no **Install now** (see the policy below). So that this is found at release time rather than
     on a panel, the release workflow runs the new release's own `den-dash update verify-bundle` on its fresh
     bundles before it publishes, and a bundle it can't check, or rejects, stops the release.
3. **The policy:**
   - **Automatic** needs both the checksum and the provenance.
   - **Where provenance can't be checked,** for any reason, the updater only tells: an older running version with
     no verifier, GitHub's attestations API out of reach, a trust root it can't use, or a bundle it can't read. The
     last result says "can't check where vX came from: not installed automatically", and **Install now is not
     offered** for it. The page says to update by hand with the installer (which checks `SHA256SUMS`), or to wait
     until this device's version can check it. A bundle's unreadable parts aren't authenticated, so "can't check"
     is something anyone who can hand the updater a bundle can bring about: it must never unlock an install.
     `available.verified` in `state.json` says which it is.
   - **A provenance check that fails,** rather than one that can't run, is treated as tampering: that version is
     skipped, with "its provenance didn't check out", and is never offered.
4. **`release.json`** must be covered by `SHA256SUMS` (it is a release asset like the others) and say the version
   being installed.

### The release's own flag: steps for the operator

Every release's notes have a **Steps for whoever runs Den Dash** line, and almost every one says "none required". A
person can read that; a machine shouldn't parse prose. So the release workflow writes **`release.json`** next to
the other assets, before `SHA256SUMS`, so it is summed and attested:

```json
{ "version": "0.1.0-beta.33", "schema": 34, "steps": null }
```

- **`steps`** is `null` when the notes say "none" or "none required". Otherwise it holds that paragraph, as text:
  "On a kiosk Pi with Den Dash on it: run `kiosk-setup.sh` again…".
- **`schema`** is the database version this release leaves, for the rollback (below).
- **The release workflow's validate job fails** a tag whose notes have no such line, so a release can't leave the
  operator's steps out by accident.
- **A release with `steps`** is never installed automatically. It becomes `available` with its steps, and the
  updater says so once, in one line (below): "v0.1.0-beta.33 is held: it has steps for you. See Settings → Updates."

### A quiet moment: the busy file

Den Dash writes **`/run/den-dash/busy`** (`RuntimeDirectory=den-dash`, the service's own user) every 30 seconds
and at once when one of these changes:

```json
{ "written": 1767312000, "busy": ["sprint", "timer", "voice"] }
```

- **`sprint`:** a clean-up sprint is running (`running_sprint`).
- **`timer`:** a timer Den Dash keeps is running, not paused. A Home Assistant timer isn't Den Dash's to interrupt,
  and a restart doesn't stop it.
- **`voice`:** a voice turn is open on any display: from `voice_started` to its answer having been said.

How the updater reads it, before it restarts anything:
- **An empty list, written in the last 90 seconds:** quiet. It goes ahead.
- **Anything listed:** busy. It waits, checking every 60 seconds, for up to 6 hours. It doesn't just stop and try
  again at the next hourly check, so a long timer doesn't keep an install off for days.
- **Busy for 6 hours:** it gives up for that release until the next check, and says "v… waits: the house has been
  busy (a timer) for 6 hours".
- **Stale** (older than 90 seconds while the service is active): counted as busy, since Den Dash may be stuck.
  If the service isn't active, nothing can be interrupted, so it goes ahead.

**The moment between reading "quiet" and the restart** is at most a second. A timer started just then survives the
restart anyway, since Den Dash keeps timers in its database. A voice turn started just then gets the reconnect every
screen already handles. No lock between the two processes is worth the complexity that window would need.

No time of day is special: restarts take a second or two, and screens reload by themselves (docs/operations.md,
"Stopping and restarting").

### Installing, checking, and putting it back

Each step is written to `state.json`'s `phase` before it starts, so a power cut is resumed from where it was (see
"Failure modes").

1. **export:** `den-dash-admin export` into `exports/<time>-<old version>.dd`. Keep the newest three, and delete
   older ones only after this one is written and closed. If the export fails, stop: nothing has changed.
   `den-dash-admin`'s export and restore run as transient units of their own (`systemd-run`), outside the
   updater's sandbox, where `/var/lib/private` is read-only and a restore couldn't move the data directory aside.
2. **stage:** root's own copy of the tarball, checked as above (before the quiet moment, so a release that fails
   its check costs no export), is unpacked into `stage/<version>/`, and the binary must run and say its version:
   `den-dash --version`, as a throwaway user with `systemd-run`, with no network and nothing opened.
3. **swap:**
   - copy the running binary to `den-dash.prev`;
   - put the new one beside it as `den-dash.new`, fsync it, and `rename()` it onto `den-dash` (atomic: the binary
     is always whole, the old one or the new one);
   - `systemctl restart den-dash`.
4. **confirm, within 60 seconds:**
   - `systemctl is-active den-dash`;
   - `GET /readyz` on the unit's own `DEN_DASH_LISTEN` answers 200, with `x-den-dash-version` the new version (the
     address is read from the unit's `Environment=`; one set only in an `EnvironmentFile` isn't seen, and every
     install would then roll back as "didn't answer");
   - `den-dash --version` says the new version;
   - `den-dash update self-test`, run from the new binary as root, passes. The new version is the updater from then
     on, so it must be able to update again. The self-test:
     - reads `state.json` and the settings file as the updater will;
     - verifies a known-good attestation bundle, embedded in the binary at build time, against the pinned root,
       offline;
     - checks that it would parse a releases list and a `release.json` (embedded samples).

     A release whose updater can't verify or can't read its own state would otherwise leave the device stuck on it,
     with nobody logged in.

   All four hold: `installed`, then the one line "Den Dash updated to v… (from v…)". Then the staged download is deleted.
   **Any of them fails:** a rollback, exactly as below, and that version is skipped. A failed self-test's reason is
   "its updater failed its self-test".
5. **roll back,** when confirm fails:
   - stop the service, and `rename()` `den-dash.prev` back;
   - **the schema:** if the database's `user_version` is now newer than the old version's (`release.json`'s
     `schema` of the running release, or the old binary's refusal to open it), restore this install's export with
     `den-dash-admin restore`, which already moves the current data aside first;
   - start the service, and run confirm again for the old version;
   - add the new version to `skipped` with the reason: "didn't answer within 60 s", "its schema migration failed",
     and so on;
   - one line: "Den Dash v… didn't start; back on v… (restored the export from <time>)".

   **The old version doesn't come back either:** the updater stops and leaves the service as `systemctl` has it,
   with `last_result` saying so and naming the export. It doesn't try again. A person is needed; Settings says so
   if the page is up, and the journal says so if it isn't.

**Skipped** is kept until a newer version is installed (amended 2027-01-02: what the updater does, and the same in
effect, since downgrades never happen, so a skipped version is never offered again once a newer one is in).
A version that failed here is not offered again (amended 2027-01-02, replacing "Install now on a skipped version asks
first"): a newer release, or the installer by hand, is the way past it.

### Telling the operator, in one line

Each install, rollback, hold or failure makes one line, in fixed wording: "Den Dash updated to v0.1.0-beta.34 (from
v0.1.0-beta.33)", "v0.1.0-beta.34 is held: it has steps for you. See Settings → Updates.", and so on.
- **The updater** writes the line to the journal at `notice`, and appends it to `state.json`'s `lines`: at most 20,
  each with a number that only goes up, its time, a kind (`installed`, `rolled_back`, `held` or `failed`) and the
  versions. The updater stays offline from everything but the hosts above, and it never talks to Home Assistant.
- **The web app** forwards each line once:
  - it reads `state.json` at start and every 30 seconds (a change of its modification time), and takes the lines
    numbered above the last one it handled, which it keeps in its own database;
  - it writes each as an event (`update.installed`, `update.rolled_back`, `update.held`, `update.failed`, with the
    versions and a fixed reason code, never free text);
  - it shows it as a banner at the top of **Settings**, until an admin dismisses it;
  - it sends it to the **notify target** picked on **Settings → Updates**, with the same wording.
- **The notify target:** none by default, or one of the Home Assistant notify services (`notify.mobile_app_…`, say).
  They are listed from the Home Assistant binding Den Dash already has, through that connection, as the admin's
  choice. Sending goes through one new core intent, `update.notify`, which is Den Dash's own: never granted to an
  agent or a display, and logged. The Home Assistant integration carries it out as a call to that notify service,
  with the line as the message and "Den Dash" as the title. A send that fails is logged and tried once more at the
  next read; the banner and the event log have the line anyway.
- **If the web app is down** (a rollback that failed, say), nothing is forwarded. The journal has the line, and the
  banner and the notify target get it on the next start, since the web app catches up from `lines`.

### Failure modes

| What happens | What the updater does |
|---|---|
| The network is down, or GitHub is | The check fails: "couldn't reach GitHub", tried again at the next hour. Nothing else changes. |
| Sigstore's TUF host can't be reached, or its metadata doesn't check out | The updater keeps the root it has until that root expires, then tells only ("can't check where vX came from"), and keeps trying the refresh each hour. It never installs unverified. |
| The new version's self-test fails | Rolled back like any failed confirm, and skipped: "its updater failed its self-test". |
| A download stops halfway | A `.part` file that isn't renamed. The next run deletes it and starts that file again; nothing is unpacked from a `.part`. |
| A checksum doesn't match | The download is deleted, and tried again at the next check. On a second mismatch the version is skipped ("its download didn't match its checksum twice"). |
| The provenance can't be checked | Tell only (see "Verifying"). |
| The provenance is wrong | Skipped, never offered; one line. |
| The disk is full | The space check stops it before the download. A write that fails later (the export, the unpack) stops that step and deletes what it wrote; the running version is untouched. |
| The power fails mid-install | At boot (`OnBootSec`), the updater reads `phase` and goes on from it. **export** or **stage**: start that step again. **swap**: the binary is whole, so it runs confirm, and rolls back if that fails. **confirm**: it runs confirm again. A migration in progress is one transaction, so the database is the old one or the new one. |
| Den Dash is busy for hours | Waits 6 hours at most per check (see "A quiet moment"). |
| Two runs at once (the timer and Check now) | systemd doesn't start a oneshot that is already running, and a second request waits for the first run to end. The updater also takes an `flock` on `state.json`'s directory. |
| The web app writes a bad settings file | Read as "off", and Settings shows the updater's "off (couldn't read the settings)". |
| An old updater meets a `release.json` with fields it doesn't know | It ignores them, and if `min_updater` is set and higher than its own version, it tells instead of installing. |

### Testing it in CI

The installer job grows an **updater** step on the runner's systemd, with no GitHub in the loop:
- **A fake release server:** a local HTTPS server (with a test CA) that serves a releases list, `release.json`,
  `SHA256SUMS` and tarballs built in the job as "vN+1". It is reached through a test-only override of the GitHub
  hosts, compiled only into test builds, never a setting.
- **Provenance:** test builds also take a test trust root, so the job signs its fake release's bundle itself. A
  second fake release is signed by the wrong identity and must be skipped.

Each case is a run of `den-dash update run`, checked through `state.json`, the journal and `/readyz`:
- **Automatic:** vN becomes vN+1. The export is there, the last three are kept over four installs, and
  `den-dash.prev` is vN.
- **A release that doesn't start** (a tarball whose binary exits at once): a rollback to vN, marked skipped.
- **A release whose self-test fails** (built with a broken embedded bundle): a rollback to vN, marked skipped with
  "its updater failed its self-test".
- **The trust root:** the fake TUF host down (the pinned root is used), then the pinned root past its expiry (tell
  only, nothing installed).
- **The one line out:** each kind of line reaches the event log, the banner and a fake Home Assistant notify service
  once; a web app started after a rollback catches up; a failing notify is tried again once.
- **A release that migrates and then doesn't answer:** a rollback, with the export restored, and the household's data
  (the upgrade drill's checks) the same as before.
- **`steps` in `release.json`:** held, with its one line, and **Install now** (the request file) installs it.
- **The busy file says `timer`:** no restart. Cleared, it goes ahead. Stale while the service is active: waits.
- **Tell me only,** and **Off** (no requests made to the fake server).
- **A download cut short, a wrong checksum, a redirect to plain HTTP, a host not allowed:** each refused as above.
- **A disk too small** (the updater's directory on a small tmpfs): stops before the download.
- **Power loss:** the updater killed in each phase, then run again, ends installed or rolled back, never between.
- **The settings and request files as a symlink, too large, or with unknown values:** read as off or nothing; the
  symlink's target is never opened.

The verifier and the version comparison also get unit tests: real bundles from a published release, and pre-release
ordering. Each verifier check has a test that changes one thing and fails only that check. A CI job (`provenance check
against gh`) runs `gh attestation verify` and `den-dash update verify-bundle` on the last three releases' bundles
as published and with one thing changed in each, and fails if they disagree. The parsers are fuzzed (`fuzz/`,
cargo-fuzz): the bundle, the DSSE payload, the checkpoint note, the TUF metadata and canonical JSON, and the Fulcio
certificate. Each target runs briefly on every change and for 15 minutes nightly; nothing may panic, and nothing but
the real release's bundle may be accepted.

## Out of scope, and room left for it

- **A second device updating from the first** (a panel, or a Den Dash node on a second machine). The updater's source
  is one trait: today, GitHub's releases. A later source can be the first Den Dash, serving the same assets and the
  same attestation bundles it downloaded. Verification stays the same, because provenance is checked against the
  release workflow's identity, not the host the bytes came from.
- **Containers and Helm,** which update by image and chart.
- **`kiosk-setup.sh` and the desktop side of a kiosk,** which a release with `steps` covers.
- **Downgrades,** by design.
- **A delay per channel** (say, install pre-releases a day late): one setting later, if wanted.

## Alternatives considered

- **Updating from inside the web app** (it downloads, and a setuid helper swaps the binary): refused. The web app
  would need a way to root, which is what the ruling keeps it from.
- **A shell updater beside the installer:** the checks a POSIX script can do are checksums only. Verifying a Sigstore
  bundle in shell needs `cosign` or `gh`, neither of which is on a Pi. The binary already has TLS and JSON, and
  gains a verifier.
- **The `sigstore` crate's verifier:** refused, for the reason under "Verifying": it doesn't check the log's
  inclusion proof or Signed Entry Timestamp (sigstore-rs#285). With its TUF client it also brings in about 86 crates,
  `aws-lc-sys` among them, for a C build on the musl targets.
- **`cosign` as a static download for verification:** one more binary to fetch, pin and update, on every device.
  Refused, for the verifier in the binary.
- **Parsing "Steps for whoever runs Den Dash" from the notes on the device:** refused. `release.json` is written once,
  by the release workflow, and is summed and attested with the rest.
- **A night window for restarts:** refused by the ruling. The busy file keeps restarts away from what matters, at any
  hour.
- **A local HTTP endpoint for "busy"** on Den Dash's listener: the listener may be on another address, behind a proxy,
  or held to `--display-networks`. A file in `/run` needs none of that, and root reads it without a network.

## Plan

1. **This ADR:** accepted by the operator, with the three changes above.

The build comes in five pull requests, in this order. Each one is reviewed as a security change.

2. **The release workflow:** `release.json` (with `steps` and `schema`), written before `SHA256SUMS`, so it is summed
   and attested; and the validate job's check that the notes say their steps.
3. **The updater core:**
   - `den-dash update run`: check, download, verify, install, confirm, roll back, resume;
   - the host allow-list;
   - the provenance verifier, with the pinned root and the TUF refresh;
   - `den-dash update self-test`, with its embedded bundle and samples;
   - `state.json`, including `lines`.

   Unit tests: the verifier, version ordering, the state file, and the self-test.
4. **The web app's side:**
   - the busy file;
   - **Settings → Updates**: the settings file, the request file, the state shown, and the notify target;
   - the banner;
   - forwarding `lines`: the `update.*` events and `update.notify` through the Home Assistant integration.
5. **The installer and the kiosk:** `--auto-update` and `--no-auto-update`, the three units, `den-dash-admin updates
   on`, and `kiosk-setup.sh` calling it.
6. **CI:** the updater step in "Testing it in CI", on the runner's systemd; then docs/operations.md (Upgrading in
   place) and docs/install.md.
