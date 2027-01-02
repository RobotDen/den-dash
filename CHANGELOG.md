# Changelog

All notable changes to Den Dash. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
versions follow [Semantic Versioning](https://semver.org/). A release tag `vX.Y.Z` must have a non-empty
`## [X.Y.Z]` section here, and Cargo.toml and the Helm chart must carry the same version; the release workflow
checks all three.

## [Unreleased]

## [0.1.0-beta.34] - 2027-01-02

Automatic updates: a one-line install can now keep itself current. It checks each release's build provenance before
it installs anything, and rolls back a release that doesn't come up.

**Steps for whoever runs Den Dash:**

- **Upgrade by hand one last time:** make an export (`sudo den-dash-admin export` on a kiosk, `den-dash export`
  elsewhere), then run the installer again with `--version v0.1.0-beta.34` and the same `--listen`. The version
  running now has no updater to install this one.
- **Then turn automatic updates on:** run the installer again with `--auto-update`, or
  `sudo den-dash-admin updates on`.
- **On a kiosk Pi with Den Dash on it: run `kiosk-setup.sh` again.** It turns them on.

**Upgrading:** as in the steps, or move to the `0.1.0-beta.34` image or chart (a container or a Helm install has no
updater: it updates by a new image or chart). The database schema stays at version 33.

**Check after upgrading:** `sudo den-dash-admin updates status` says `automatic updates: on`, and **Settings → Updates**
shows a last check. After that, later releases install themselves
([operations](docs/operations.md#automatic-updates)).

### Added

- **Automatic updates** (D66, [ADR 0009](docs/adr/0009-automatic-updates.md)): built and tested end to end. The
  updater runs as root in its own unit, hourly, two minutes after boot, and on **Check now** or **Install now**. It
  fetches and checks releases in an unprivileged unit of their own, and installs only a release whose provenance
  checked out, at a quiet moment, with an export first and a way back
  ([install](docs/install.md#automatic-updates), [operations](docs/operations.md#automatic-updates),
  [kiosk](docs/kiosk.md#automatic-updates)).
  - **The updater itself: `den-dash update run`**, run as root by `den-dash-update.service`. It reads the settings
    and any **Check now** or **Install now** (at most one of each every 5 minutes), starts the unprivileged fetch unit,
    and acts only on its result. It installs by export, stage, swap and confirm. It rolls back (restoring the export
    when the release changes the database version) and skips a version that doesn't answer, doesn't start or fails its
    self-test. A release with steps for the operator, one it can't check, or one that needs a newer updater is held,
    with one line. An install cut off (a power cut) goes on from its step. Before it copies or exports anything, it
    checks for free space on the updater's directory and the prefix: three times the tarball, plus the size of the
    newest export (or of the data directory, before there is one), plus 64 MiB ("not enough disk space: need N MB"
    otherwise). Root checks the release again itself from its own copies, in a sandbox with no network and only the
    trust root built in, and only a definite rejection skips a version. The first run after updates are turned on,
    or after **Settings → Updates** goes from Off to Automatic or Tell me only, checks with the new setting at once.
  - **The download, unprivileged: `den-dash update fetch`** in `den-dash-update-fetch@.service`, a user of its own
    with no capabilities. It picks the newest release on the chosen channel that is newer than the running one, has
    settled for 30 minutes and wasn't skipped. It downloads that release's `release.json` and tarball, checked
    against `SHA256SUMS`, and checks their provenance. It reaches only GitHub and Sigstore's TUF mirror over HTTPS,
    with no proxy and only public addresses. It writes only its staging directory, `/var/lib/den-dash-update-fetch`,
    sees only the root updater's `state.json`, and writes one result file. A release it can't check is never
    offered for install.
  - **The provenance check: `den-dash update verify-bundle`** checks a release asset's Sigstore bundle offline, with
    Den Dash's own verifier: the transparency log's signed entry timestamp, inclusion proof and checkpoint, the
    certificate chain to Sigstore's public-good root at the log's time and its SCT, the release workflow's identity
    at the version's tag, and the signature over the asset's digest. A small TUF client keeps the trust root
    current. **Rekor v2:** a release attested in Sigstore's Rekor v2 log is checked instead of being "can't check".
    Its time comes from an RFC 3161 timestamp by a timestamp authority of the trust root, over the bundle's
    signature; its checkpoint is signed by the log's Ed25519 key, and its entry is `hashedrekord` or `dsse` 0.0.2.
    The Rekor v1 path is unchanged. It's tested against sigstore-conformance's Rekor v2 vectors, and the check's
    parsers, the new timestamp parser among them, are fuzzed. Each release's own build checks its fresh bundles
    before it is published.
  - **`den-dash update self-test`:** what the updater runs on a new version before keeping it. It verifies a
    known-good attestation bundle built into the binary against the pinned trust root, reads a built-in releases list
    and `release.json` with the same code a check uses, and reads the updater's state and settings as `update run`
    does: offline, writing nothing. An updater directory that exists but can't be opened fails it. A version that
    fails it is rolled back. Each release's own build runs it on the built binary before the release is published.
  - **The units, from the installer.** `--auto-update` sets up `den-dash-update`: a root oneshot service, an hourly
    timer (two minutes after boot too), a path unit for Settings' **Check now** and **Install now**, and the fetch
    unit. If there is no settings file yet, it writes one with pre-releases and **Automatic**. `--no-auto-update`
    removes them, and `sudo den-dash-admin updates on|off|status` does the same at any time. `kiosk-setup.sh` turns
    them on where Den Dash runs on the same machine (`--no-auto-update` leaves them as they are). Installing again
    also starts a service systemd had stopped trying to start (a crash loop, or too many quick restarts).
  - **Settings → Updates:** the channel and the mode, **Check now** and **Install now**, what the updater says, and a
    phone to tell through a Home Assistant notify service. Without the updater it says so, and how to set it up. Den
    Dash shows each of the updater's lines once: as an event, at the top of Settings, and on that phone
    ([operations](docs/operations.md#settings--updates), [Home Assistant](docs/home-assistant.md#what-it-does)).
    Home Assistant's notify services are read for this only: agents, cards and displays never see them. **Install
    now** is offered only for what the updater will install: a release whose origin was checked, and not one that
    needs a newer updater ("vX needs a newer updater: update by hand with the installer"). A release held for its
    steps is offered with its steps. A skipped version is not offered again, whatever it was skipped for: a newer
    release, or the installer by hand, is the way past it.
  - **A quiet moment:** Den Dash writes `/run/den-dash/busy` (a clean-up sprint, a running timer, a voice turn), in
    the one-line install's service's own runtime directory, `/run/den-dash` (installing again adds it), so the
    updater restarts it only at a quiet moment. The container and the Helm chart don't run the updater and need
    nothing.
  - **`release.json` with every release:** the version, the database version it leaves, and the steps for whoever
    runs Den Dash (`null` only when the notes' Steps line is exactly "none required." or one of a few such fixed
    phrasings; anything else counts as steps, so the updater holds that release). It is written before
    `SHA256SUMS`, so it is summed and attested with the other assets. A tag whose notes have no Steps line fails the
    release, and so does a pull request preparing one.
  - **The files the updater and the web app share,** `state.json`, the settings file and the request file, as one
    set of types with strict readers.
  - **The docs:** how to turn the updater on and off and read its state
    ([install](docs/install.md#automatic-updates)), what it does, checks and keeps, the last results to look for
    ("asked again too soon: dropped" among them), and what to do when something goes wrong
    ([operations](docs/operations.md#automatic-updates)), checked against the code, and where **Settings → Updates**
    fits ([getting started](docs/getting-started.md#10-upgrading)).

## [0.1.0-beta.33] - 2027-01-02

Music Assistant's library kept current, and the clean-up sprint's Search working with it.

**Steps for whoever runs Den Dash:** none required. Nothing to do on a kiosk, and nothing in Home Assistant.

**Upgrading:** make an export first (`sudo den-dash-admin export` on a kiosk, `den-dash export` elsewhere). Run the installer
again with `--version v0.1.0-beta.33` and the same `--listen` (it restarts the service), or move to the `0.1.0-beta.33`
image or chart. The database schema stays at version 33.

**Check after upgrading:** the list under **Play** (a music card's, or **Settings → Clean-up sprint**) shows your newest
playlists.

### Fixed

- **A clip played again doesn't start over as the show moves on.** When a show with nothing else to move to played its
  clip again and then moved on, the clip fading out began again from its still and asked for one more stream; it now
  fades out as it was ([displays](docs/displays.md#starting-a-display)).
- **Search on Settings → Clean-up sprint works with Music Assistant.** It always said "its answer couldn't be read":
  it looked for what the search found at the top of the answer, where Music Assistant's is one level down. The same
  fix lets an agent play something by a name the library doesn't have, which searched and failed the same way
  ([music assistant](docs/music-assistant.md#what-it-reads-and-sends)).
- **The music library stays current, and a new playlist is among those listed.** Music Assistant's library was asked
  for once per connection, in its own order (by name), up to 200 of each kind: a playlist added while Den Dash was
  connected stayed missing until it reconnected, and in a library of more than 200 playlists a new one could be cut
  even then. Each kind is asked for newest first now (in the server's own order if it refuses that), asked again when
  Music Assistant says something in it was added, changed or removed, and the whole library again every hour
  ([music assistant](docs/music-assistant.md#what-it-reads-and-sends)).

## [0.1.0-beta.32] - 2027-01-01

Moving clips in the picture show, the clean-up sprint's music from a search, and Spotify in Music Assistant searches.

**Steps for whoever runs Den Dash:** none required. Nothing to do on a kiosk, and nothing in Home Assistant.

**Upgrading:** make an export first (`sudo den-dash-admin export` on a kiosk, `den-dash export` elsewhere). Run the installer
again with `--version v0.1.0-beta.32` and the same `--listen` (it restarts the service), or move to the `0.1.0-beta.32`
image or chart. The database schema stays at version 33.

What to know:

- **Clips on a day board made before:** **Update** on its Picture show scene (**Settings → Displays**) offers them, and
  **Show clips here** under the display turns them on or off for it. A new day board has them on. A screen set to
  reduce motion shows the still ([displays](docs/displays.md#starting-a-display), [Immich](docs/immich.md#clips)).
- **Checking playback on a Pi:** when a clip stops, the screen reports its dropped frames, and Den Dash writes a line
  to its log ("display living-room: clip photos/… : 3 of 360 frames dropped in 12 s", as [displays](docs/displays.md#starting-a-display) shows it). Many dropped frames on a small board mean the
  clips are too much for it; turn **Show clips here** off there.
- **Music Assistant with Spotify:** a search now finds Spotify items, and they play by id, with a provider instance in
  either case. If a panel's speaker is squeezelite, run it with a fixed MAC (`-m`), so the player keeps one id across
  reboots and a display's chosen speaker stays available
  ([Music Assistant](docs/music-assistant.md#which-speaker-a-panel-plays-on)).

### Added

- **Clips in the picture show** (D52). Immich's short videos (at most three minutes, at most 1080p; no screen
  recordings while screenshots are left out) play muted in the picture show and the this-day show, over their still
  until they start; the show moves on when a clip ends, or after 30 seconds (a show with nothing else to move to
  plays the clip again). **Show clips here** on
  **Settings → Displays** turns them on or off per display (off, its screens can't stream one); the day board's
  picture show has them on, and **Update** on its Picture show scene offers them to a board made before. A screen
  that asks for less motion shows the still. Clips stream from Immich's playback copy through Den Dash
  (`/media/<binding>/<id>/clip`), never from Immich itself, at most 3 at once for a display and 8 for the install,
  and a screen reports each clip's dropped frames to Den Dash's log, to check playback on a small board. The sample
  household's Winter album has an invented clip that plays
  ([displays](docs/displays.md#starting-a-display), [Immich](docs/immich.md#clips)).
- **The clean-up sprint's music can be something a search found** (D65). **Settings → Clean-up sprint** has a **Search**
  beside the library: what Music Assistant finds (an artist, an album, a track, a playlist or a station) joins the list
  of what to play, with what each one is, and **Save** keeps its URI and name. Before, only a library item could be
  picked ([displays](docs/displays.md#what-the-house-does)).

### Fixed

- **A clean-up sprint's music found by a search keeps its id and shows a plain name.** An item whose id has a `|` in it
  is saved as found, where picking it was refused, and a found name is shown and kept without control characters or the
  invisible ones that turn text around ([displays](docs/displays.md#what-the-house-does)).
- **Spotify in a search, and playing a Spotify item by id.** Music Assistant writes a Spotify provider's instance in
  mixed case (`spotify--ZPx9Qk2A://playlist/…`, an invented one), and Den Dash took only lowercase there, so a search
  came back with the library's items alone and a Spotify item couldn't be played. An instance may now have letters in
  either case; the provider's name stays lowercase, and a web or file address is still never an item
  ([music assistant](docs/music-assistant.md#what-it-reads-and-sends)).
- **A location scheme is never a provider's name, with an instance or without.** An item id such as
  `http--x://track/a` or `file--abc://track/a` is refused now, as `http://…` and `file://…` already were
  ([music assistant](docs/music-assistant.md#what-it-reads-and-sends)).
- **A squeezelite speaker keeps its place.** [Music Assistant](docs/music-assistant.md#which-speaker-a-panel-plays-on)
  now says to run squeezelite with a fixed MAC address (`-m`), so the player keeps one id across reboots.

## [0.1.0-beta.31] - 2026-12-26

A calmer board that moves.

**Steps for whoever runs Den Dash:** none required.

**Upgrading:** make an export first (`sudo den-dash-admin export` on a kiosk, `den-dash export` elsewhere). Run the installer
again with `--version v0.1.0-beta.31` and the same `--listen` (it restarts the service), or move to the `0.1.0-beta.31`
image or chart. The database schema stays at version 33.

### Added

- **Screens slide.** Tap a screen's button and a marker slides to it while the board slides the way the button lies. Going to
  or from a dim screen, the page fades.
- **Swipe between screens.** Drag the board left or right to go to the next or the previous one; it follows the finger, and
  springs back from a short drag. Sliders, drawings and an open conversation keep their own drags.
- **Things move where they go.** Tick a chore and the rows under it glide up; a new row slides in. Sheets, the PIN pad, the
  keyboard and Undo rise into place and leave the way they came. A picture comes forward when enlarged, and the next one comes
  in from its own side. Buttons give a little when pressed. Nothing moves on a screen set to reduce motion.

### Changed

- **Less shouting.** Screen buttons are plain words on the bar, with one marked. Buttons on cards are a soft tint of the card's
  colour; only what a card is for (Add, a lamp that is on) is filled. In Casita a card has a slim tile edge and a coloured
  title instead of a solid band, with more space between cards.
- **A light's brightness is one thick bar** that fills as it brightens, much easier to hit.
- **Undo sits over the foot of the board** instead of pushing it down.
- Type grows to fill a card by up to 40%, not 70%, so cards beside each other look alike. On a tall chores card each chore has
  a line of its own, its tick at the end. Today and Tomorrow on the week are only as wide as their words.
- A tapped screen comes a little sooner: the board asks for all it needs at once.

## [0.1.0-beta.30] - 2026-12-25

A board that looks like a home: colour, drawings, and words that fill their cards.

**Steps for whoever runs Den Dash:** none required. The new look comes with the Casita theme (**Settings → Theme**); the larger
type, the icons and the tidier rows come with every theme.

**Upgrading:** make an export first (`sudo den-dash-admin export` on a kiosk, `den-dash export` elsewhere). Run the installer
again with `--version v0.1.0-beta.30` and the same `--listen` (it restarts the service), or move to the `0.1.0-beta.30`
image or chart. The database schema stays at version 33.

### Added

- **Casita is painted.** A tiled roof runs across the top, every card has a coloured title band with a tile border, one
  colour for each kind of card, and cards with room to spare have a drawing in the corner: hills and palms, a flowering
  branch, a pot of herbs, a guitar, a little house. A garland hangs over the clock, a yellow butterfly crosses the picture
  show, and photos are framed. At night the board is as dark and quiet as before.
- **Any theme can do the same**, with six optional colours and six more places for art
  ([packs](docs/packs.md#themes)). Colours that would make words hard to read are refused, and a drawing only goes where the
  screen has measured free space, never behind words.
- **Pictures for the weather**, and one on each screen's button, so a screen is found without reading. Cards can use the
  weather's with the new `icon` widget.

### Changed

- **Type grows to fill its card.** A card with little to say says it larger, by up to 70%, as long as nothing is cut, left
  out or pushed to another line.
- **Rows are tidier.** A row's buttons (Got it, Done, Pause) line up at its end and are outlined rather than filled. A timer
  with buttons no longer repeats how long it was set for. The days on a countdown are larger.
- The clean-up sprint keeps its title while it runs, and Now playing no longer shows a stray "♪" without album art.

## [0.1.0-beta.29] - 2026-12-24

The house joins in a clean-up sprint: said out loud, with music and lights.

**Steps for whoever runs Den Dash:** none required. To have the house join in, pick what it does on **Settings → Clean-up
sprint**.

**Upgrading:** make an export first (`sudo den-dash-admin export` on a kiosk, `den-dash export` elsewhere). Run the installer
again with `--version v0.1.0-beta.29` and the same `--listen` (it restarts the service), or move to the `0.1.0-beta.29`
image or chart. The database schema goes to version 33 on the first start: an older release can't open it afterwards, so going back
means restoring the export.

### Added

- **The house joins in a clean-up sprint** (schema version 33). On the new **Settings → Clean-up sprint** page an adult picks
  the voice satellites that say when a sprint starts, has five minutes and one minute left, and ends; a playlist, album or
  station to play and the player it plays on; and a light scene for the start and one for the end. Nothing happens in the
  house until something is picked. The announcements are fixed phrases that nobody else can send: not a screen, an agent
  or the assistant. Whatever the house does is held to what whoever started the sprint may do at that moment
  ([displays](docs/displays.md#what-the-house-does)).

## [0.1.0-beta.28] - 2026-12-24

Notes on the wall, a clean-up sprint, and something to learn by heart each day.

**Steps for whoever runs Den Dash:** none required, on a kiosk or in Home Assistant. A day board made before gets the new
Notes, Sprint and Practice scenes with **Add the template's new scenes** on Settings → Displays.

**Upgrading from 0.1.0-beta.27.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere). Run the installer again with `--version v0.1.0-beta.28` and the same `--listen` (it restarts
the service), or move to the `0.1.0-beta.28` image or chart. The database schema goes to version 32 on the first start: an
older version refuses the upgraded database, and going back means restoring that export.

**Upgrading from 0.1.0-beta.26 or older** takes the steps of the versions between, too, as their sections below describe.

### Added

- **Practice: things to learn by heart, a few a day** (schema version 32). Someone unlocks the screen with their own PIN,
  and the new **Practice** card asks what is theirs for today. What they knew comes back later each time, and what they
  didn't comes back tomorrow. Add the times tables or some capitals on **Settings → Practice**, or write a deck of your own,
  one item a line. To anyone else the card shows nothing of a deck, and the log and agents never see its words. New day
  boards have a **Practice** scene; **Add the template's new scenes** gives it to one made before
  ([practice](docs/practice.md)).
- **A clean-up sprint** (schema version 31): everyone at the chores at once, against the clock. Start one of 10 to 30
  minutes on the day board's new **Sprint** scene; the other screens go there by themselves. It shows each person's open
  chores to tick off, what they have done and the time left, then who did what. With the Chore coins pack, each chore done
  in a sprint also proposes 2 bonus coins, for an adult to approve. **Add the template's new scenes** gives a board made
  before the scene and its rule. It works on the chores Den Dash keeps ([displays](docs/displays.md#a-clean-up-sprint)).
- **Notes: a sketch pad and short notes to a person** (schema version 30). Draw on the wall with a finger, in six
  colours, and leave someone a note that anyone at the display can read, or a private one that shows its words only once
  they unlock the screen with their own PIN. New day boards have a **Notes** scene; **Add the template's new scenes** gives
  it to one made before. Notes don't show where guests see the display unless an adult turns on **Show notes here**. Agents
  can only propose a note ([notes](docs/notes.md)).
- **A zoomed photo is sharper, when Immich keeps a full-size copy of it.** Zooming into an enlarged photo loads that copy.
  Immich makes one of photos it has to convert (HEIC, raw) when its **Full-size image** setting is on; a photo without
  one stays as it was, as Den Dash never serves an original ([Immich](docs/immich.md)).

### Changed

- **The day board's Week scene has a strip of pictures** under the week, where it was mostly empty. **Update a scene from its
  template** offers it to a board made before.
- **A card with only a notice shows it in the middle, larger:** why rewards or who's home aren't shown on a display, or that
  Practice waits for someone to unlock the screen. It was one small line in the corner.
- **The first scene rule that holds decides,** even when its scene shows already. Before, the picture show could take a
  scene away that an earlier rule holds.

### Fixed

- **A rule added with a template's new scenes goes where the template has it,** not after the display's own, where the
  picture show's would win over it.

## [0.1.0-beta.27] - 2026-12-24

Pictures fill the screen, a tapped picture enlarges, and cards are easier to read from across the room.

**Steps for whoever runs Den Dash:** none required, on a kiosk or in Home Assistant.

**Upgrading from 0.1.0-beta.26.** Run the installer again with `--version v0.1.0-beta.27` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.27` image or chart. The database schema is unchanged (version 29).
Screens reload by themselves after the upgrade.

**Upgrading from 0.1.0-beta.25 or older** takes the steps of the versions between, too: 0.1.0-beta.25 and 0.1.0-beta.26
were not published on their own, so this is the first release with what their sections below describe. Take an export first
(`sudo den-dash-admin export FILE` on the one-line install, `den-dash export` elsewhere). The schema goes to version 29 on
the first start, an older version refuses the upgraded database, and going back means restoring that export.

### Added

- **Tap a picture to enlarge it.** Any picture on a card (a photo, an album's cover) fills the screen when tapped: pinch,
  double-tap or **+** and **−** to zoom, drag to look around, swipe for the next, **Close** or a swipe down to put it
  away. In the idle picture show a tap on a picture enlarges it, and closing it brings the board back; a touch
  anywhere else still brings the board back at once ([displays](docs/displays.md)).

### Changed

- **Pictures fill the space.** A picture that would leave much of its card empty is joined by the next ones, up to four, as
  many as cover it best, each whole: on a 1920x860 panel two 4:3 photos cover about 90% of the picture show, where one
  covered 45%. The black bars are gone.
- **A this-day show with only a few memories goes on to other photos**, up to twelve in all, other ones each hour.
- **Hide photo is on the enlarged picture**, no longer over the picture on the card, and the picture show has it too. With
  several pictures showing together, "hide this picture" said to the assistant needs one enlarged first.
- **Cards are easier to read from across the room.** Text, badges and buttons are larger, lists have no bullets, a wide
  Lights card has two columns with its sliders in line and lamps that are off outlined, the Music card's tiles are
  larger on a large card, and a one-row timers card puts its timers side by side.
- **The Rewards card says why it shows nothing.** Where an adult turned **Show rewards here** off, the card (and the
  offer of the day board's Rewards scene on **Settings → Displays**) says rewards are turned off there, not that guests
  see the display. The Rewards scene's coins and timers take half its height each, so three timers fit
  ([displays](docs/displays.md)).

## [0.1.0-beta.26] - 2026-12-20

Rewards are complete: a person asks for one at the wall with their own PIN, an adult says yes or no there with the
display's PIN, and the day board has a new **Rewards** scene with the Rewards card.

**Steps for whoever runs Den Dash:** none required. Nothing to do on a kiosk, and nothing in Home Assistant. To put
rewards on a day board made before, see the first point below.

**Upgrading from 0.1.0-beta.25.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.26` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.26` image or chart. **The database schema goes from version 28 to 29**
on the first start: whether a display shows rewards (29). 0.1.0-beta.25 refuses the upgraded database, and an export
from this version, so going back means restoring the export you took first. Screens reload by themselves after the
upgrade.

What to know:

- **Rewards on a day board made before:** **Settings → Displays**, **Add the template's new scenes**, which offers the
  new **Rewards** scene (the Rewards card beside the chores, everyone's coins and the timers). The form says under
  its button when the Rewards card would show nothing there, and why ([displays](docs/displays.md)).
- **A day board shows the reason until an adult turns rewards on.** Rewards are household-facing, and a day board's
  audience includes guests, so its Rewards card says it isn't shown on a display guests see. **Show rewards here** on
  **Settings → Displays** (*as its audience says*, *on* or *off*, as **Show birthdays here** is) turns it on for that
  display; it is logged, and an export carries it.
- **Asking takes a person's own PIN every time,** even on a screen already unlocked as them, and deciding takes the
  display's PIN; agents can't ask. Adults can still decide on **Settings → Rewards → Waiting**
  ([ledger](docs/ledger.md#asking-at-the-wall)).

### Added

- **A Rewards scene on the day board, and Show rewards here.** The day board's new **Rewards** scene has the Rewards
  card beside the chores (a row each), everyone's coins and the timers; **Add the template's new scenes** offers it to
  a board made before, saying when its Rewards card would show nothing there and why. Each display has **Show rewards
  here** on **Settings → Displays**, as **Show birthdays here** does: *as its audience says* (off where guests see it,
  as on a day board), *on* or *off*, logged and exported ([displays](docs/displays.md)).
- **The Rewards card.** `ledger/rewards`, in the Chore coins pack, household-facing (not on a display guests
  see, unless an adult turns on Show rewards here), shows the rewards and their prices, everyone's
  requests waiting for an adult, and the last day's answers; on a screen unlocked as a person, their own coins free and
  held, and what they can ask for. **Ask** and **Withdraw** take the person's own PIN, typed for each tap (the screen's
  unlocked person, or one chosen on the pad), and **Yes** and **No** the display's; the card says in words what came
  of it ([ledger](docs/ledger.md#rewards)).
- **Asking for a reward at the wall** (D50, ADR 0005). A person asks on a paired screen with their own PIN every time,
  checked as an unlock is, and may withdraw their own waiting request the same way; an adult says yes or no at the
  panel with the display's PIN (a person's own PIN never decides). Safe mode doesn't stop an ask, and the screen
  stays locked. `rewards.request` and `rewards.withdraw` are refused to anyone but a person at a display, whatever
  their grants, so agents can't ask; `rewards.decide` isn't offered to agents at all. Children may ask by
  default. Refusals are logged by a fixed code, and the words go to the screen only
  ([ledger](docs/ledger.md#asking-at-the-wall)).

## [0.1.0-beta.25] - 2026-12-20

Rewards that coins buy (on Settings for now), a chores card with a row per person, the household's own names for scenes
and ledger units, seasonal themes, birthdays a family board may show, Unlock as… on any display, and an optional
network allowlist for screens.

**Steps for whoever runs Den Dash:** none. Nothing to do on a kiosk, and nothing in Home Assistant (the new
sentence-trigger recipe is optional: [Home Assistant](docs/home-assistant.md#fixed-sentences-when-the-assistant-is-down)).

**Upgrading from 0.1.0-beta.24.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.25` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.25` image or chart. **The database schema goes from version 25 to 28**
on the first start: whether a display shows birthdays (26), the household's own names for scenes and ledger units
(27), and rewards and their requests (28). 0.1.0-beta.24 refuses the upgraded database, and an export from this
version, so going back means restoring the export you took first. Screens reload by themselves after the upgrade.

What to know:

- **Rewards are for adults on Settings for now.** An adult adds rewards on **Settings → Rewards** and answers requests
  there, and gives or takes coins on the ledger report (`/ledger`). Asking for a reward at the wall, and the rewards
  card, come in the next release ([ledger](docs/ledger.md#rewards)).
- **`--display-networks` is off by default.** Nothing changes unless you set it; then screens answer only from the
  networks you name ([install](docs/install.md)).
- **Birthdays stay as they were** until an adult chooses otherwise: none where guests see a display. **Show birthdays
  here** on **Settings → Displays** changes that per display.

What's new: rewards that coins buy, held until an adult says yes; a row per person on the chores card; renaming a
scene and a ledger unit; seasonal themes by date; **Show birthdays here**; **Unlock as…** on a display not in safe
mode; a screen network allowlist; a recipe for Home Assistant's sentence triggers; and, for anyone changing Den Dash,
AGENTS.md and a "make it yours" page of data-only recipes ([make it yours](docs/make-it-yours.md)).

### Added

- **Rewards: coins buy something** (D50, ADR 0005, the server's part). **Settings → Rewards** adds, changes and
  removes rewards, each with a name, a unit and a price. A request holds its price until an adult says yes (the coins
  are spent, as one posting) or no on **Settings → Rewards → Waiting**; a yes that no longer fits is refused with the
  reason on the page. At most three wait per person, an ask never passes what is available, and a request not
  answered in 7 days is released. The ledger report and `/api/v0/ledger` show what is held and available beside each
  balance, and the report gains **Give or take**, for an adult to give or take coins directly (a take never takes held
  coins). The log keeps ids and numbers only, no rule feeds on rewards, and an export carries them. Asking at the
  wall, and the rewards card, come next ([ledger](docs/ledger.md#rewards)).
- **The chores card shows a row per person** when its list has two or more people's chores: their name, how many of
  theirs are done ("3 of 7 done"), and their open chores, each with a ✓ that ticks it off and "late" beside one that is.
  Chores nobody is down for come last, as "Anyone". On a small card (`compact = true`, set on the day board's Chores
  card), each person's open chores are one line of text, so two children's seven daily chores each fit, where it
  listed the first few and stopped; a tap on a person's line opens a sheet with their chores to tick off, which closes
  after a tick or 30 seconds. One person's list, and a card with an `assignee`, stay a list as before
  ([displays](docs/displays.md)). Templates' stacks gain `sheet = true` ([packs](docs/packs.md)).
- **Show birthdays here.** Each display has **Show birthdays here** on **Settings → Displays**: *as its audience says*
  (as before: none where guests see the display), *on* or *off*. On a family kitchen board whose guests are family,
  *on* brings its countdowns and birthday days back, with only the birthdays of the people its audience sees; *off*
  hides them on a household-only display. Agents still never read birthdays. The choice is logged and goes with an
  export ([household](docs/household.md)).
- **Unlock as a person on a display not in safe mode, too.** A small **Unlock as…** button in the bar opens the pad
  for someone's own PIN, so what they tap is theirs (a chore's coins, for one) and held to their grants as well
  ([displays](docs/displays.md#safe-mode)).
- **The household's own words: rename a scene and a ledger unit** (D63). **Settings → Displays** renames each of a
  display's scenes, and the Ledger page's **Unit names** gives a unit the household's word (Coins can be Acorns). The
  names are kept in the database, so an export carries them; the household's scene name wins over the theme's word and
  stays through **Update**, and empty gives back the default. Each rename is logged with ids only
  ([displays](docs/displays.md#naming-a-scene), [ledger](docs/ledger.md#seeing-it)).
- **Seasonal themes.** On **Settings → Theme**, theme rules pick a theme for part of the year: each is a condition on the
  household's date (`month`, `day`, `weekday`, as CEL) and a theme, and the first that holds is used, else the theme
  chosen with `den-dash theme use`. Displays switch at once when a rule changes, and within a minute when the date
  moves a rule on, without a reload
  ([packs](docs/packs.md#seasonal-themes-theme-rules)).
- **Displays for your own network only (optional).** `--display-networks` (`DEN_DASH_DISPLAY_NETWORKS`), such as
  `192.0.2.0/24`: a display's page and its pairing code, the display API and the pictures screens show then answer only
  connections from those networks and this machine. It reads the connection's address, never a forwarded header; the
  signed-in admin and agents aren't held to it, a paired screen is (on every route). Behind a reverse proxy on the same
  machine it lets every screen through: limit screens at the proxy. Off by default ([install](docs/install.md)).

### Fixed

- **The night clock, after a long press and on a locked screen.** A touch held for a while on the night clock no longer
  presses what is under it on the board it brings back, and a tap on a button that can't be pressed now (a timer's,
  on a locked screen) brings the board back like a tap anywhere else ([displays](docs/displays.md#scene-rules)).

## [0.1.0-beta.24] - 2026-12-20

A kiosk that re-attaches to its display by itself, each person's own PIN at the wall, safe mode that lets everyday
taps work on a locked day board, calendar views with a choice of calendars and people per display, birthdays, and
monthly chores.

**Steps for whoever runs Den Dash:**

- **On a kiosk Pi with Den Dash on it: run `kiosk-setup.sh` again** (from this release) once, then restart the
  desktop. That gives the screen its kiosk key, so it re-attaches to its display by itself
  ([ADR 0003](docs/adr/0003-kiosk-reattaches-by-itself.md), [kiosk](docs/kiosk.md#pairing-again-by-itself)); until
  then it pairs by hand as before.
- **Nothing to do in Home Assistant.** The dinner calendar and the **Calendars** form are Den Dash settings.

**Upgrading from 0.1.0-beta.23.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.24` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.24` image or chart. **The database schema goes from version 20 to 25**
on the first start: kiosk keys (21), chores that can repeat monthly (22), birthdays (23), each person's own PIN with
who a screen is unlocked as (24), and what a display's locked screens may do in safe mode (25). 0.1.0-beta.23 refuses
the upgraded database, and an export from this version, so going back means restoring the export you took first.
Screens reload by themselves after the upgrade.

What behaves differently:

- **Safe mode on a day board changes on upgrade** (D59): a display started from the day-board template lets everyday
  taps work while locked, as the template now does. A locked everyday board does every non-sensitive thing its roles
  may; a tap that needs an adult asks for the PIN there. Every other display keeps nothing until the PIN. Either can be
  changed under **While locked** on **Settings → Displays** ([displays](docs/displays.md#safe-mode)).
- **Changing a binding's address asks for its token again.** A saved token is never sent to a new address
  ([capabilities](docs/capabilities.md#binding-on-the-settings-page)).
- **An earlier scene rule wins over the scene a later one moved to:** an idle day board in the picture show goes to
  the night clock at 21:00, and a touch brings back the board ([displays](docs/displays.md#scene-rules)).
- **Birthdays never show on a display that guests may see** (the day board's default).

What's new: a kiosk that re-attaches by itself; each person's own PIN, and **Unlock as…** on the screen; a week and a
month on the calendar, with **Calendars** and **People** forms per display; birthdays; "dinner tonight is soup" on
the dinner calendar; chores that repeat monthly; speakers together on the Music card; pause, resume and cancel a
timer; tick off a grocery; the picture show's this-day show; a house floor plan; and a readable export.

### Added

- **The day board's picture show remembers this day.** When the photos include some taken on today's date in earlier
  years, the picture show shows those large, with how long ago ("3 years ago") and the caption, and the day's first
  calendar event as one line; otherwise it is the plain picture show. A board made before is offered it by
  **Update** on its Picture show scene ([displays](docs/displays.md#starting-a-display)).
- **A readable export.** `den-dash export --readable DIR` (and `sudo den-dash-admin export --readable DIR` on the
  one-line install) writes the household's people, places and lists, Den Dash's chores, the ledger's postings and the
  proposals as Markdown, and the event log as CSV, into a new private directory, with a README saying what each file
  holds. It's made from an export (`--from FILE` reads one you have), so it leaves out the same things: secrets, PINs,
  paired screens, tokens and keys. For reading; restore from the export file
  ([operations](docs/operations.md#a-readable-export)).
- **Pause, resume and cancel a timer on the Timers card** (its new `actions = true`). Each running timer has **Pause**
  and **Cancel**, a paused one **Resume** and **Cancel**, and a done one **Clear**, for Den Dash's own timers and Home
  Assistant's alike, as the display (safe mode and its grants apply). The day board turns them on for its Timers cards
  with room (the board, Home and Night scenes; not the strips); on a display started earlier, **Update a scene from its
  template** brings them. The new `timers.resume` intent runs a paused timer on with what it had left (on Home
  Assistant, `timer.start` with no duration, on a paused timer only), so agents can resume one too
  ([capabilities](docs/capabilities.md#timers-den-dash-keeps)).
- **Tick off a grocery on the Groceries card.** Each item has **Got it** (`tasks.complete_item`), and the screen
  offers Undo for 10 seconds after, as a chore's **Done** does ([packs](docs/packs.md)).
- **Each person's own PIN at the wall** (D49, [ADR 0004](docs/adr/0004-a-persons-own-pin-at-the-wall.md)). An adult
  sets a person's PIN on **Settings → Household**; a screen in safe mode can then be unlocked as that person, for
  the same 5 minutes. It acts as the display, held to that person's grants as well, logged as them, and a chore
  ticked that way pays them. It never confirms a sensitive intent: the display's PIN stays the adult key. A person's
  PIN is never a display's, wrong tries count at the display and for the person, and an export leaves the PINs out
  ([displays](docs/displays.md#safe-mode), [household](docs/household.md#editing-it-on-settings--household)).
- **Unlock as a person on the screen.** The safe-mode pad offers **Unlock as…** with the people who may unlock that
  display as themselves; choose one, then enter their own PIN. The bar then says who the screen is unlocked as and
  how many minutes are left ([displays](docs/displays.md#safe-mode)).
- **A week and a month on the calendar.** The `week` card shows today and the six days after it side by side, each
  with its events. The `month` card shows this month in weeks from Monday, each day with its number and the first of
  its events, today marked. The day board has a new **Week** scene with both. A display started earlier gets it with
  **Add the template's new scenes** on **Settings → Displays**. A calendar connection reads only so far ahead (Home
  Assistant 14 days), so the month's later days can be empty. Templates' `date` formatter gains `"weekday-short"`,
  `"day-number"` and `"month"` ([packs](docs/packs.md)).
- **Choose which calendars a display shows.** **Settings → Displays** has a **Calendars** form: pick the calendar
  connection the display's agenda, week and month cards read, and tick which of its calendars they show (none ticked:
  every one). When new events go to a calendar none of those cards shows, the form says so, and saves anyway. After
  an event is added on a display, its cards show it at once: the display waits (2 seconds at most) until the calendar
  lists it. A card's `skip_calendar` / `skip_calendars` still apply ([displays](docs/displays.md)).
- **Choose who a display's Who's home shows.** **Settings → Displays** has a **People** form: tick the people its Who's
  home cards show (none ticked: everyone). On Home Assistant, where every login is a person, that leaves out an
  assistant's login, always "not known". Ticking never shows Who's home to a display whose audience may not see it
  ([displays](docs/displays.md)).
- **A kiosk key, for a kiosk that re-attaches to its display by itself** ([ADR 0003](docs/adr/0003-kiosk-reattaches-by-itself.md)).
  `sudo den-dash-admin kiosk-key DISPLAY UID` makes a display's kiosk key for one desktop user on the Den Dash machine,
  prints it once, and sets up the kiosk socket for that user's group (`den-dash-kiosk.socket`). Den Dash trades the key
  for a ticket that lasts 30 seconds and works once, over that socket only, after checking the caller's uid. The ticket
  then attaches a browser on this machine to the display, at `/d/<display>/attach?ticket=…`, with no admin step.
  **Settings → Displays** lists the key with its last use, and **Revoke** unpairs the screens it attached. Making a new
  key revokes the old one; an export leaves kiosk keys out.
- **`kiosk-setup.sh` makes the kiosk key, and the launcher uses it** ([kiosk](docs/kiosk.md#pairing-again-by-itself)).
  When Den Dash runs on the same Pi, the script gets a kiosk key for the display (with `sudo`) and keeps it in
  `~/.local/share/den-dash-kiosk/key`, readable by the desktop user only. Before each browser start the launcher
  trades it for a one-time ticket and starts Chromium on the ticket's address, so a screen that lost its pairing
  attaches again by itself. Running the script again keeps a key that works; it makes a new one when the kept one is
  refused (revoked, say), or with the new `--new-key`.
- **Speakers together on the Music card** (with `group = true`, more than one speaker). **Join** plays a speaker along
  with the card's speaker (the one picked under **Play on**), and one playing along says with which and has **Leave**.
  Music Assistant groups them itself (`players/cmd/group`, `players/cmd/ungroup`); the new `media_player.join` and
  `media_player.leave` intents are everyday, as playing is, and a player says which it plays along with
  (`joined_to`, `joined_to_name`). A speaker Music Assistant can't group with another is left out by Music Assistant
  ([music assistant](docs/music-assistant.md)).
- **Chores that repeat monthly** (D57): on a day of the month (1 to 31), or on each month's last day. A day past a
  month's end falls on its last day, so the 31st is the 30th in April and the 28th in February (the 29th in a leap
  year). Missed days, turns and streaks follow the monthly days as they do the others. Set it on **Settings →
  Chores**, by an agent's `chores.add` or `chores.change` (`day_of_month`), or in a household file
  ([capabilities](docs/capabilities.md#chores-den-dash-keeps)).
- **"Dinner tonight is soup" on the dinner card.** While the assistant answers on a display, `calendar_add_event` may
  name the calendar that display's dinner card shows, and the event goes there, through the binding that card reads.
  It may still name only the calendar picked for new events otherwise, and an agent that isn't answering on a display
  can't name a dinner calendar. A proposal names its calendar, and is confirmed only while it is still that display's
  dinner calendar ([the recipe](docs/assistant.md#recipe-whats-for-dinner)).
- **Birthdays.** A person can have a birthday on **Settings → Household**: a month and a day, no year (not a service
  actor). The countdown card counts down to the household's birthdays by itself, beside its calendar's events, even
  with no calendar chosen (`birthdays = false` leaves them out). The agenda shows each birthday on its day as an
  all-day event on a calendar of its own, `den-dash/birthdays`, which a card's `skip_calendar` can leave out.
  Birthdays show only on household-facing displays, like who's home: none on a display that shows to guests (the day
  board's default), and only the people its audience sees. They aren't in what an agent reads of the calendar. A household file takes
  `birthday = "12-12"` on a person ([household](docs/household.md)).
- **A house floor plan.** The new `floor-plan` card draws the house's rooms to scale from a plan a pack provides:
  each room lit while one of its lights is on, a dot where there is motion now (never who: it reads motion and
  occupancy sensors only, and only where the display may see the sensors), and the display's own room outlined. A tap
  on a room turns its lights on, or its lit ones off, as the display (safe mode and its grants apply; a display that
  may not shows the plan without the taps). The whole house's scenes are buttons under it. The day board has a new
  **House** scene with it and the timers; a display started earlier gets it with **Add the template's new scenes**. A
  pack lists plans under `[[plans]]`, each room a rectangle or a polygon tied to a place and an area; the sample
  household has an invented one ([packs](docs/packs.md#floor-plans)).

### Changed

- **The picture show's "today" line follows the display's Calendars choice.** The day's first event under an
  on-this-day photo comes from the calendars the display shows, as its agenda does, not always from the default
  calendar ([displays](docs/displays.md#starting-a-display)).

- **Safe mode lets everyday taps work while locked** (D59; the ruling of 2026-12-06), per display: **While locked**
  on **Settings → Displays**, logged when changed.
  - **Everyday taps work** (the day board's and the picture frame's default): a locked screen acts as the display, so
    New event, timers, lights, music and a chore's Done work without the PIN. A tap that needs an adult becomes a
    proposal of that display's, shown in Den Dash's own words with **Confirm with the PIN**, or confirmed in Settings;
    at most 10 wait per display. A locked board then does every everyday thing its `act` roles may, so a child there
    can do more than unlocked as themselves; choose nothing until the PIN where that is unwanted.
  - **Nothing until the PIN** (any other display's default, and the lab's): a tap opens the PIN pad, then runs once the
    screen is unlocked.
  - No button is greyed out for safe mode any more, and the bar says what the PIN is for. A template sets the default
    (`while_locked`), and an export carries it ([displays](docs/displays.md#safe-mode)).

### Fixed

- **An earlier scene rule wins over the scene a later one moved to.** Found on a kitchen panel: the idle day board went
  to the picture show before 21:00 and stayed there all night, because a scene a rule had moved to kept every other
  rule out. Now the night clock (rule 1) takes over from the picture show (rule 2) at 21:00, and the morning, or a
  touch, brings back the board where it began. A touch now brings a screen back from a `back = "clear"` rule's scene
  too; the rule shows it again once the screen has been unused for a minute. A tap on a control there (a timer's
  **Pause** on the night clock) acts with one tap and stays, and the touch that changes the scene no longer also
  presses what is under it on the scene it comes back to. Screens reload by themselves
  ([displays](docs/displays.md#scene-rules)).

- **A saved token never follows a new address.** Editing a binding's address with its token left empty kept the token
  and sent it to the new address. Now an edit that changes the address asks for the token again
  ([capabilities](docs/capabilities.md#binding-on-the-settings-page)).

- **A household file's chore can say `day_of_month = "Last"`** (or `"LAST"`, with spaces around it): the last day is
  read in any case, as Settings and agents already did.

## [0.1.0-beta.23] - 2026-12-20

A security update for the components' sandbox (wasmtime), reusing a binding's connection for another capability,
choosing who may see a binding, and a scene update that asks before it adds cards.

**Upgrading from 0.1.0-beta.22.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.23` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.23` image or chart. **The database schema goes from version 19 to 20**
on the first start: which binding a new binding's connection was copied from (20). 0.1.0-beta.22 refuses the upgraded
database, and an export from this version, so going back means restoring the export you took first. Screens reload
by themselves after the upgrade. Nothing to do on a kiosk, and nothing in Home Assistant.

- **Upgrade soon: it carries a security fix.** wasmtime 36.0.25 fixes RUSTSEC-2026-0693 and RUSTSEC-2026-0691, two
  ways a component could crash Den Dash's process (see Security below).
- **Bind Voice satellites or a Home Assistant calendar without the token again.** On **Settings**, bind the
  capability to Home Assistant, choose your Home Assistant binding under **Use the connection of**, and leave the
  address and token empty: Den Dash copies them itself
  ([Home Assistant](docs/home-assistant.md#binding-home-assistant)).
- **Who may see a binding** is now on its edit form. If Who's home stays empty on a display that shows to guests
  (its default is the household and service actors), that is where to widen it
  ([capabilities](docs/capabilities.md#binding-on-the-settings-page)).
- **A scene update leaves the display's layout alone.** A template change that only moves or resizes a card no longer
  offers **Update a scene from its template**; one that adds cards asks which to add
  ([displays](docs/displays.md#starting-a-display)).

### Added

- **A new binding can use the connection of one you already have.** When you bind another capability to Home
  Assistant (or another provider with a token), **Use the connection of** copies the address and token from a binding
  of the same provider.
  - The copy happens inside Den Dash, and the token is never sent to the browser.
  - It's a copy, so changing or removing one binding leaves the other as it is.
  - Settings says which binding the token came from ([Home Assistant](docs/home-assistant.md#binding-home-assistant)).
- **Choose who may see a binding on its edit form.** Under **Who may see it**, keep the capability's default or tick
  adults, children, guests, or agents and robots. Settings shows the choice under the binding, and a change is logged
  ([capabilities](docs/capabilities.md#binding-on-the-settings-page)).

### Changed

- **The Music card plays on the display's own speaker.** "Play on" starts on the card's `player` if it is set, else
  on the speaker whose name has the display's place in it as a word ("Kitchen speaker" for the kitchen), else on one
  in the place's area, else the first; a new `players` setting limits which speakers a display offers (Music and Now
  playing). **Settings → Displays** has a Speakers form for both ([music](docs/music-assistant.md)).
- **The Lights card shows the room's lights first,** and leaves out Home Assistant's config and diagnostic entities
  (a camera's status LED or floodlight switch): the lights in the display's place's area come first, then the rest
  by area. A new `lights` setting, chosen on **Settings → Displays**, picks which lights a display shows and in what
  order ([Home Assistant](docs/home-assistant.md)). Templates can read the display's place as `display.place`.
- **The Calendar card is titled "Calendar"**, or its `title` setting, not the calendar binding's name.
- **Update a scene from its template asks before it adds.** The comparison lists the template's new cards, each to
  untick. A card whose data isn't there starts unticked, with a line saying why: nothing bound for its capability, or
  no coins given yet for the coins card. A new dinner, countdown or groceries card asks for its calendar or list, as
  New display does. The scene keeps the display's layout: a card moves only where a new one needs the room, so a board
  updated without the new cards keeps its agenda as tall as it was. **Show the result** draws the scene as chosen
  before **Update** ([displays](docs/displays.md#starting-a-display)).

### Fixed

- **Saving a binding keeps who may see it.** Editing a binding, or making it the default, reset who may see it to the
  capability's default.
- **A light that is on at its lowest brightness shows at least 1%** on its slider, not 0%.

### Security

- **wasmtime 36.0.25**, for the components' sandbox: it fixes RUSTSEC-2026-0693 (garbage collection on another thread
  could miss a component's stack roots and corrupt its heap, panicking the host) and RUSTSEC-2026-0691 (a nested
  call into a component on an async fiber got a fresh stack limit, so a component could abort the host). Only the
  lock file changes; nothing else does.

## [0.1.0-beta.22] - 2026-12-16

Chores Den Dash keeps (D48): repeats, turns and streaks, coins per chore and Settings → Chores; a kiosk that keeps its
pairing without a keyring; a hint for a screen that lost its pairing; and ledger rules that say when they fail.

**Upgrading from 0.1.0-beta.21.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.22` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.22` image or chart. **The database schema goes from version 15 to
19** on the first start: chores Den Dash keeps, and each day of them (16), their turns (17), their coins (18), and which
chore and day a coin proposal is for (19). 0.1.0-beta.21 refuses the upgraded database, and an export from this version,
so going back means restoring the export you took first. Screens reload by themselves after the upgrade.

- **Chores can live in Den Dash now.** They repeat, take turns, keep streaks and earn their own coins; set them on
  **Settings → Chores**, which can also bring the open items of a bound list in as chores. Bound lists keep working as
  they did ([capabilities](docs/capabilities.md#chores-den-dash-keeps)).
- **A Den Dash chore without coins of its own earns nothing.** The Chore coins pack (0.3.0) still pays its flat 5 coins
  for chores on bound lists, but not for Den Dash's chores, so nobody is paid twice. Give a chore its coins on
  **Settings → Chores** if it should earn them ([ledger](docs/ledger.md#a-chores-own-coins)).
- **On a kiosk, run `kiosk-setup.sh` again**, restart the desktop and pair once more, so the pairing survives a reboot
  without a keyring. For a kiosk set up by hand, add the flags as the troubleshooting section says
  ([kiosk](docs/kiosk.md#6-troubleshooting)).
- **Rule budgets count CPU time now**, so a busy machine no longer blanks a card or skips a chore's coins, and a ledger
  rule that fails shows on `/ledger` ([ledger](docs/ledger.md#a-rule-that-fails)). Nothing to do.

### Added

- **A screen that lost its pairing is told why.** When a screen is asked to pair again and the display has a paired
  screen of the same kind (the few words Settings shows, such as "Chromium on Linux (ARM)"), the pairing page adds:
  "This display had a paired screen like this one, last seen Sun 13 Dec. If this screen lost its pairing, an adult
  can remove the old one on Settings → Displays." It says nothing else about the old screen
  ([displays](docs/displays.md#pairing-a-screen)).
- **Chores Den Dash keeps** (D48, [ADR 0001](docs/adr/0001-chores-den-dash-keeps.md), step 1 of 5). A chore repeats
  once, daily, on weekdays or weekly on chosen days, optionally by a time, for one person or anyone; each day it's due
  shows as a task on a **Chores** list of the `tasks` capability, beside any bound lists, with nothing bound needed.
  Done and Undo work on it as on any list, with the same checks, and the ledger's chore rule finds its assignee. A day
  left open is recorded missed when the next one comes (also across days Den Dash was off), so there is only ever one
  open chore of each. Set them in a household file's `[[chores]]` for now; turns, streaks, coins per chore and a
  Settings page follow ([capabilities](docs/capabilities.md#chores-den-dash-keeps)).
- **Turns and streaks on chores** (D48, step 2 of 5). A chore can rotate among people (`turns` in a household file):
  each day it's due goes to the next person by the schedule, so whose turn a day is is known ahead; an adult can swap
  one day, and a new order applies from the next day. A streak is how many of a person's days of a chore in a row
  were done by the end of the day (a missed day ends it; no forgiven day). The chores card says "6 in a row" from two
  in a row, and agents read each Den Dash chore's `repeats`, `by`, `turns` (whose the next days are) and `streak`
  ([capabilities](docs/capabilities.md#chores-den-dash-keeps)).
- **Coins per chore** (D48, step 3 of 5). A Den Dash chore can earn its own coins (`coins`, and a `unit` such as
  `ledger/coins`, in a household file): ticked off, it proposes them for the day's person (for a turn chore, whoever's
  turn it was), to wait for an adult as every posting does, and an undo on the display withdraws them. A chore with
  nobody earns nothing. The Chore coins pack's flat 5 coins stay for chores on bound lists and give way on Den Dash's
  chores, so nobody is paid twice: a Den Dash chore without coins of its own earns nothing, not the flat 5. The chores card shows "+5" on an open chore that earns coins. An installed pack
  can't take the id `den-dash`, which Den Dash's own things are named under ([ledger](docs/ledger.md)).
- **Settings → Chores** (D48, step 4 of 5). Adults add, change, pause and remove Den Dash's chores there: repeats and a
  time, one person or turns (a new order applies from tomorrow; swap one day), and coins in a unit a pack declares. It
  **names who did a chore** when it wasn't the day's person, so its coins go to them (still for an adult to approve),
  and **brings chores in from a bound list**: it shows what it will add first, then copies the open items as one-off
  chores, matching each person by id or by name, and leaves the list itself as it was. Agents get `chores.add`,
  `chores.change`, `chores.remove` and `chores.swap_turn`, all sensitive, so an agent's request is a proposal an adult
  confirms. Errors and the event log name no chore or person
  ([capabilities](docs/capabilities.md#chores-den-dash-keeps), [agents](docs/mcp.md)).
- **The sample household keeps its chores in Den Dash** (D48, step 5 of 5). Its chores now repeat (daily, on weekdays,
  on chosen days, by a time), one takes turns, and some earn their own coins; a tick on the sample's board is kept
  across a restart instead of living in memory, and the sample has one Chores list. A chore added on Settings → Chores
  or by an agent starts today or later. A read of the chores Den Dash keeps costs a few database statements per chore
  however long their history ([getting started](docs/getting-started.md)).

### Changed

- **Settings → Displays marks a screen not seen for a week**, with "not seen since" the day in the household's time
  zone. It used to mark one after a day, so a screen switched off for a weekend looked stale.

### Fixed

- **A ledger rule that fails says so.** A rule that couldn't be worked out for a tick (out of its time budget, or an
  error in it) counted as not matching, and the ledger moved on, so that tick's coins were never proposed and nobody
  knew. Now the failure is logged and kept as a `ledger.rule_failed` event (the rule and the tick, ids only), and
  `/ledger` lists the rules that failed in the last day (also in `/api/v0/ledger`). A tick whose task can no longer be
  read when the ledger reads it (removed meanwhile) is no failure: the Chore coins pack's rule simply doesn't match it
  ([ledger](docs/ledger.md#a-rule-that-fails)).
- **The ledger's "withdrawn in the last day" follows a demo install's clock** (`DEN_DASH_NOW`), as its events do.
- **A demo install acts on its fixed day.** With `DEN_DASH_NOW` (screenshots and demos of a sample), the cards were
  drawn at the fixed moment but a tick, a timer and the chores' day took the real clock, so a chore ticked from the card
  could be found missed. Den Dash's timers, chores and their days, Settings → Chores, the agent surface, the event
  log's times, a display's Undo and the ledger's chore day now all follow that one clock; sign-ins and pairing codes
  keep the real one. Nothing changes on an install without it.
- **A chore pays once a day.** Ticking a chore off again the same day (on a display or by an agent) proposed its coins
  again, so an adult could approve both. Now a chore and day has at most one proposal waiting or approved in each
  unit, whichever rule made it (stars beside coins both pay, two coin rules don't), for Den Dash's chores and for
  chores on bound lists alike (a bound list's day is the tick's
  day in the household's zone). An undo, an adult's decline or an expired proposal frees the day for a later tick
  ([ledger](docs/ledger.md)).
- **A busy machine no longer blanks a card or skips coins.** A card's conditions, scene rules and ledger rules share a
  time budget, which was measured on the clock: when the machine paused the thread mid-render, the budget ran out, a
  card's later conditions counted as false and the card could come back empty (a chores card with no chores, seen
  once on a CI runner), and a ledger rule could skip a tick's coins for good. The budget now counts the thread's own
  work (its CPU time), so a pause no longer spends it ([templates](docs/templates.md)).
- **Reopening a chore after the time zone moved back** could leave two open days of it; it's refused now, like any day
  that isn't today.
- **A kiosk stays paired across a restart without a keyring.** Found on a kitchen panel: after a reboot the screen asked
  to pair again, because Chromium couldn't get its cookie key from the desktop portal at that start (a keyring
  daemon still starting under autologin) and dropped the cookies it couldn't read. `kiosk-setup.sh` now starts
  Chromium with `--password-store=basic` and
  `--disable-features=DbusSecretPortal,SecretPortalKeyProviderUseForEncryption` (one list, with any features
  Chromium's own flags files disable, leaving out what they only mention in a comment). Run `kiosk-setup.sh` again
  and pair once more ([kiosk](docs/kiosk.md)).

## [0.1.0-beta.21] - 2026-12-13

Choosing a theme with `den-dash-admin` on the one-line install, adding an event from the board's agenda, and the
timer countdown counting by Den Dash's clock again.

**Upgrading from 0.1.0-beta.20.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.21` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.21` image or chart. The database schema is unchanged (version 15).
Screens reload by themselves after the upgrade.

- **On the one-line install, choose a theme with `sudo den-dash-admin theme use casita`** (`sudo den-dash-admin
  pack list` shows the packs). It replaces the `systemd-run` line the 0.1.0-beta.20 note gave. Run the installer
  again, as above, to get the new `den-dash-admin` ([install](docs/install.md)).
- **The timers card counts down by Den Dash's clock again**, as 0.1.0-beta.20 meant to. Nothing to do: screens reload
  by themselves.
- **The agenda's Add** is on the day board's agenda card for a display started from the template now. On one you
  already have, **Update a scene from its template** on **Settings → Displays** brings it to the board scene. It adds
  to the calendar picked on **Settings → New calendar events** ([displays](docs/displays.md#starting-a-display)).

### Added

- **Choose a theme on the one-line install with `den-dash-admin`:** `sudo den-dash-admin theme use casita` (and
  `sudo den-dash-admin pack list` to see the packs), run as the service's own user like its other commands, in place
  of the long `systemd-run` line the 0.1.0-beta.20 upgrade note gives ([install](docs/install.md)).
- **Add to the calendar from the board.** The agenda card with `add = true` (the day board's has it) adds an event:
  a title, today or tomorrow, all day, into the calendar the household picked for new events (`calendar.add_event`,
  so safe mode and the display's grants apply). Templates' `date` formatter gives `"day"` and `"next-day"`, and an
  `entry` takes a `choose` as a button does ([packs](docs/packs.md), [templates](docs/templates.md)).

### Fixed

- **Timers count down by Den Dash's clock again.** In 0.1.0-beta.20 the timers card's countdown counted by the
  screen's own clock, not Den Dash's (the card read the server's time from the wrong place), so a screen whose clock
  is off counted wrong. It now counts from how long was left by Den Dash's clock, as intended.
- **The sample household's Pasta timer is running** at the sample's Saturday morning, so the screenshots show a
  timer counting down, not one already done.
- **A display stops sending a refused `/showing` report.** A report the server refuses (a 4xx other than 408 or 429)
  is no longer sent again every minute; one that couldn't get through, or met a server error, still is.
- **Who's home says "since 07:40" for today,** and the day too ("since Fri 4 Dec, 22:15") only for an earlier day, in
  the household's zone ([packs](docs/packs.md)).

## [0.1.0-beta.20] - 2026-12-12

Themes with their own fonts, art, sounds and night colours, and casita, a second built-in theme; the lights and who's
home on a new Home scene; adding to the groceries and the family calendar from the board, with Undo; timers that count
down and chime on time, with presets; Play on another speaker; and a kiosk that starts its browser again if it ends.

**Upgrading from 0.1.0-beta.19.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.20` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.20` image or chart. The database schema is unchanged (version 15).
Screens reload by themselves after the upgrade.

- **Casita, the second built-in theme:** `den-dash theme use casita`, and `den-dash theme use sample-theme` goes
  back. On the one-line install, run it as the service's own user:
  `sudo systemd-run --quiet --pipe --wait --collect -p DynamicUser=yes -p User=den-dash -p StateDirectory=den-dash
  -p StateDirectoryMode=0700 /usr/local/bin/den-dash --data-dir /var/lib/den-dash theme use casita`. The next page a
  screen loads uses it ([packs](docs/packs.md)).
- **Theme packs in format 1** (`den-dash/pack@1`: fonts, art, sounds, words and a night palette) need this version
  or later ([ADR 0002](docs/adr/0002-theme-pack-format-1.md)).
- **On a display you already have,** **Add the template's new scenes** on **Settings → Displays** brings the day
  board's Home scene (the lights, who's home), and **Update a scene from its template** brings a scene's newer cards,
  such as the board's timer presets, keeping what the display set ([displays](docs/displays.md#starting-a-display)).
  Who's home is the household's by default, so on a day board, which also shows to guests, it says **Not shown on
  this display** until an adult lets guests see the presence binding.
- **The family calendar through Home Assistant:** adding an event goes to the calendar an adult picks on **Settings →
  New calendar events**, and is refused until one is picked. Removing one, and a display's **Undo** of an event it
  added, need **Home Assistant 2026.5 or later** ([Home Assistant](docs/home-assistant.md)).
- **On a kiosk, run `kiosk-setup.sh` from this release again** (`--dry-run` first). Chromium then starts again if it
  ends, so Alt+F4 no longer gets out of the kiosk: `systemctl --user stop den-dash-kiosk` does, for now. A screen set
  up with `--profile` keeps that profile ([kiosk](docs/kiosk.md)).

### Added

- **Undo an event a display just added.** For 10 seconds after a display adds an event to the family calendar, its
  screen offers **Undo**, as after ticking off a chore. Undo removes that event at once, with no adult's confirmation,
  on Home Assistant 2026.5 or later. A removal proposed any other way now shows the event's title and start, read
  from the calendar, to the adult who confirms it ([displays](docs/displays.md)).
- **Theme packs can carry fonts, art, sounds and a night palette** (`den-dash/pack@1`,
  [ADR 0002](docs/adr/0002-theme-pack-format-1.md)). A font is WOFF2 under OFL-1.1 or Apache-2.0 with its licence in
  the pack. A sound is a short Ogg Opus or WAV cue. Art is SVG that Den Dash checks against an allowlist and writes out
  again, so a pack's art can't run or load anything. Each file is checked by its content on install and on every
  load, and served from Den Dash's own address. Fonts and the night palette take effect now: a dim scene uses the
  theme's own dark colours, within darkness limits and at 4.5:1 or better. The page draws the art and plays the sounds
  in a later release ([packs](docs/packs.md#fonts-art-sounds-and-a-night-palette-format-1)).
- **A theme's art and sounds on the page.** Den Dash draws a format-1 theme's art in four places: along the top bar's
  foot, above the clock, once across a new photo in the picture show (not at night, nor with reduced motion), and in the
  listening mark. It plays the theme's timer chime in place of the built-in one, and its cues when the display's ear
  starts listening and when an answer is done ([packs](docs/packs.md#fonts-art-sounds-and-a-night-palette-format-1)).
- **Remove an event from the family calendar** (`calendar.remove_event`, sensitive: an adult confirms it), on the
  calendar picked for new events and nowhere else, by the event's id as `read` shows it. It needs **Home Assistant
  2026.5 or later**, the first to give events' uids: Den Dash now subscribes to a calendar's events there, so changes
  arrive as they happen. On an older Home Assistant, events are read as before and removing one is refused, naming
  the version. A repeating event is removed in the calendar itself. Confirming an addition or a removal is refused if
  an adult picked another calendar since it was proposed ([Home Assistant](docs/home-assistant.md),
  [the agent surface](docs/mcp.md)).
- **A second built-in theme, `casita`**: a sunlit little house, with limewash walls, plaster cards, cocoa text, a teal
  painted-door accent, terracotta tile for warnings and rounder corners. `den-dash theme use casita` chooses it. Every
  built-in theme is now tested for text at 4.5:1 or better on each background it is drawn on ([packs](docs/packs.md)).
  Casita is a format-1 pack: Fraunces for titles and Atkinson Hyperlegible for text (both under the SIL Open Font
  License, shipped with it), a roof-tile edge under the top bar, an arch over the clock, a swallow that crosses a new
  photo, a lit candle while the display listens, a warm three-note timer chime, and a night palette of ember and candle
  gold for dim scenes.
- **Update a scene from its template.** On **Settings → Displays**, a scene that differs from its template's version
  (a night scene from before it showed what's next) has a link to a comparison of the two and an **Update** that takes
  the template's version while keeping what the display set: its cards' settings, the Assistant's chat card, whether the
  scene is drawn dark and dim, and its paired screens, voice keys, PIN and ear. It updates only the scene as it was
  shown, and is logged ([displays](docs/displays.md#starting-a-display)).
- **Add an event to the family calendar** (`calendar.add_event`: a title, a start and an optional end) through Home
  Assistant's `calendar.create_event`. A day is an all-day event; a time is the household's, an hour long unless an end
  is given. It goes only to the calendar an adult picks on **Settings → New calendar events**; with none picked it is
  refused in plain words. Agents get it as `calendar_add_event` ("add an event to the family calendar"), and the
  assistant through them. It can't be undone from Den Dash yet, and the answer says so. Home Assistant calendars and
  their next 14 days of events are now read too ([Home Assistant](docs/home-assistant.md),
  [the agent surface](docs/mcp.md)).
- **Lights and Who's home on the day board.** A new **Home** scene: the lights, by area, each a button that turns it
  on or off, a brightness slider for one that dims, and the scenes as buttons, all through the lights intents (safe
  mode and the display's grants apply); beside it who's home, each person home or away and since when, never where.
  The cards are `lights` (`area`, `title`) and `presence`; templates gain a `slider` widget for an intent's 0-100
  parameter ([packs](docs/packs.md)). A display started from the day board before this gets the scene with **Add the
  template's new scenes** on **Settings → Displays**. Who's home and away is the household's by default (adults,
  children and service actors): a guest-facing screen, the day board included, says **Not shown on this display**
  until an adult lets guests see the presence binding on **Settings**
  ([displays](docs/displays.md#what-a-display-may-show)).
- **Add to the groceries from the panel.** The groceries card has an Add field above its list (the page's own keyboard
  on a touch screen); it adds the item to that list (`tasks.add_item`, so safe mode and the display's grants apply).
  Templates gain an `entry` widget ([packs](docs/packs.md)).
- **Timer presets.** A timers card with `presets = true` starts a 5, 10, 15 or 30 minute timer with one tap
  (`timers.start`); the day board's Timers cards on the board and the Home scene have them. A display started from
  the day board earlier gets them with **Update a scene from its template** on **Settings → Displays**.
- **Play on another speaker.** With more than one speaker, the Music card has **Play on**: pick a speaker on the screen
  and the tiles play there (it lasts on that screen until the scene changes). Templates gain a `choose` widget and a
  button's `choose`.
- **"Not shown on this display" says who can change it**: an adult on Settings, the binding's audience.
- **A theme's words.** A format-1 theme may rename scenes, card titles and a card's empty line ("Nothing on the
  stove.") with a vocabulary file, and put art beside empty lines. Only defaults change: a scene an adult renamed and a
  card with its own title keep theirs. A word for a scene or card kind that doesn't exist is refused on install
  ([packs](docs/packs.md#fonts-art-sounds-and-a-night-palette-format-1)).

### Changed

- **The kiosk recipe keeps the board up** (`kiosk-setup.sh`, [kiosk](docs/kiosk.md)). Chromium starts again 3 seconds
  after it ends, a crash included: under a systemd user unit (`Restart=always`) on a system with a user manager, else
  in a loop of the launcher the autostart entry now runs. It also starts with `--overscroll-history-navigation=0`,
  `--disable-pinch`, `--disable-session-crashed-bubble` and `--check-for-update-interval=31536000`, so a swipe
  doesn't go back, two fingers don't zoom, and no "Restore pages?" or update notice covers the board. `--profile DIR`
  keeps a browser profile a screen already uses, so it needn't pair again (and a later run keeps it), and an executable
  `~/.config/den-dash-kiosk-pre-start` runs before the browser at each desktop start (to pin the sound output, say).
  Alt+F4 now closes Chromium only until it starts again; to stop the kiosk for now, `systemctl --user stop
  den-dash-kiosk`. Run `kiosk-setup.sh` from this release again to get it.
- **Memory on a Pi, from a home:** [operations](docs/operations.md#results) gains a row measured on a Raspberry Pi 5
  (16 GB) running 0.1.0-beta.18 with nine integrations: 47 MB resident 85 minutes after start, at most 52 MB. It isn't
  the 2 GB board D25 is about, so the D25 rows stay to be measured.
- **"Play Sample Band" is one call.** `media_player.play_item` given a name the library doesn't have searches Music
  Assistant and plays the best match: an item called exactly that (an artist first); else one called that with a
  version, like "- Remastered" (a track first); else the search's first result.
  The agent's answer says what was played (`played`: kind, name, id), so the assistant can say it. It needs the
  search's grant too; still only items from the library or a search are played, never an address. A name the search
  finds nothing for is refused with the library's choices ([the agent surface](docs/mcp.md)).

### Fixed

- **Timers count down, and chime on time.** Found on 0.1.0-beta.18: a 1-minute timer chimed about 20 seconds late (at
  the screen's next read), and its card showed only when it ends, with no seconds. A running timer now counts down on
  the screen, second by second, from how long was left by Den Dash's clock (so a screen whose clock is off still counts
  right), and the screen chimes at zero, then says "done"; the read that follows doesn't chime again, and a timer run
  again chimes again. A timer that ended before the page loaded stays quiet, as before. Templates gain a `countdown`
  widget ([packs](docs/packs.md)).
- **No empty Timers strip under the picture show.** With no timers the strip shows nothing, and the picture takes its
  row (the timers card's new `hide_empty` setting; a row only an empty card used goes to the cards around it).
- **A quieter safe mode.** The bar shows a small padlock instead of "safe mode: read-only" on every screen; tapping it
  says why the screen is read-only and opens the PIN pad, and an open padlock locks it again
  ([displays](docs/displays.md#safe-mode)).
- **The night clock fits.** It is centred in a card only as tall as it needs, and what's next and the timers have the
  rest (up to three events).

## [0.1.0-beta.19] - 2026-12-12

Never show this picture again (a tap on a photo card, or said to a display's assistant), Immich without screenshots,
and the day board's new scenes, such as Music, on a display you already have.

**Upgrading from 0.1.0-beta.18.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.19` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.19` image or chart. **The database schema goes from version 13 to
15** on the first start: the template each display was started from (14), and the photos the household hid (15).
0.1.0-beta.18 refuses the upgraded database, and an export from this version, so going back means restoring the
export you took first. Screens reload by themselves after the upgrade.

- **To get the Music scene on a display started before 0.1.0-beta.18,** open **Settings → Displays** and choose **Add
  the template's new scenes** under the display. For a display started before Den Dash recorded its template, it names
  the template the display fits. Nothing else on the display changes ([displays](docs/displays.md#starting-a-display)).
- **Immich now leaves screenshots out**, existing bindings included. To keep them, turn off the binding's **Leave out
  screenshots** setting.
- **A photo card on a board has a Hide photo button.** Adults may use it by default; a hidden photo comes back with
  Unhide on **Settings → Photos** ([displays](docs/displays.md#hiding-a-photo)).

### Added

- **Add a template's new scenes to a display you already have.** On **Settings → Displays**, a display whose
  template has gained scenes (the day board's Music scene) offers **Add the template's new scenes**: those scenes,
  where the template has them, and their scene rules, and nothing else changes (its paired screens, voice keys, PIN,
  ear, assistant, dims, card settings and own scenes stay). Running it again adds nothing. Den Dash now records the
  template a new display is started from; for an older display, choose its template once
  ([displays](docs/displays.md#starting-a-display)).
- **Never show this picture again.** `photos.hide` hides a photo from every photo card and the picture show, on
  every display. Said to a display's assistant, "this picture" is the one the display's screen showed when the
  question was asked: each screen now tells Den Dash which photo it shows (`POST /api/v0/displays/<id>/showing`).
  Den Dash keeps the list (nothing changes in the photo service), and **Settings → Photos** lists the hidden photos
  with their pictures, and Unhide ([displays](docs/displays.md#hiding-a-photo), [the agent surface](docs/mcp.md)).
- **Hide photo on a photo card**: a button in the picture's corner hides that photo with a tap (`photos.hide`, so safe
  mode and the display's grants apply), and the card moves on to the next one. A picture show has none: a touch there
  only brings the board back. The screen reports the photo it shows as it changes, and none when it leaves the photos
  ([displays](docs/displays.md#hiding-a-photo)).
- **Immich leaves out screenshots**, from albums, the favourites, the whole library and on this day, unless the new
  binding setting **Leave out screenshots** says no (yes by default, existing bindings included). A screenshot is told
  by what Immich already lists, with no extra request per photo: no place (no GPS, city or country) and a screen's
  shape, taller than 9:16 (a phone's screen is 18:9 to 9:20) or wider than 16:9; on this day also by a `Screenshot…`
  file name or a PNG with no camera make. A camera photo of a usual shape stays. See `docs/immich.md`, Screenshots.

## [0.1.0-beta.18] - 2026-12-11

Media through Music Assistant (D47): the library, search and playing an item from either, a **Music** card of tiles on
a new Music scene of the day board, and buttons on Now playing (back, play or pause, next, and the volume).

**Upgrading from 0.1.0-beta.17.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.18` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.18` image or chart. The database schema is unchanged (version 13).
Screens reload by themselves after the upgrade.

- **The library and search come through Music Assistant**, with nothing new to set up in Den Dash. For Spotify, add
  Music Assistant's Spotify provider in Music Assistant and sign it in there (it needs Spotify Premium); Den Dash
  stores no Spotify login ([Music Assistant](docs/integrations/music-assistant.md)).
- **A display started from the day board before this has no Music scene**; start a new display from the template to
  get it. The Music card plays on the first speaker Music Assistant lists until its `player` setting names one (the
  panel's own, usually).
- **Children and guests can play from the library and from search** on the household's speakers, Spotify included:
  playing an item is a media control, not sensitive, and their roles already hold `media_player.*`. To stop that,
  set those roles' grants without it ([intents](docs/intents.md#grants)).

### Added

- **An integration's action can wait for the service's answer** (D47, for search). A connection component's action
  pattern may name a `{reply}` field: the host then gives the action a fresh key, the frame must carry it, and the
  action returns what the component reports for that key when the service answers, within 10 seconds and 64 KiB.
  Only the action's own frame can be answered for it ([capabilities](docs/capabilities.md)).
- **Search Music Assistant** (D47): `media_player.search` (`query`, optional `kind`) asks Music Assistant to search
  every provider it has (Spotify through its own login, local files, radio) and returns up to ten artists, albums,
  tracks, playlists or stations, each with the id `media_player.play_item` plays. So "play the Sample Quartet on
  Spotify" works for an artist the library doesn't hold. Den Dash checks the answer's shape before an agent sees it,
  and offers only ids `play_item` takes: a catalog item, never a web or file address
  ([Music Assistant](docs/music-assistant.md)).
- **A media library** (D47, step 1): the `media_player` capability gains `library`, what can be played: Music
  Assistant's playlists, albums, artists and radio stations, favourites first, at most 200, each by Music Assistant's
  own address for it (only items `play_item` can play; ids up to 500 characters). With Music Assistant's Spotify
  provider, Spotify's playlists are among them; Den Dash stores no Spotify login. Read once per connection
  ([Music Assistant](docs/integrations/music-assistant.md)).
- **Play from the library** (D47, step 2): `media_player.play_item` plays an item on a player, in place of what it
  was playing, as one Music Assistant `player_queues/play_media`. The player and the item are each named by id or by
  the name `read` shows, in any case; an item's id from a search plays as it is. An item is a catalog id
  (`library://playlist/12`), never an address: a URL or file path is refused from any caller, so the media server can't
  be made to fetch an address on the house network or the internet. Not sensitive: children and guests,
  who may already use the media controls, can too ([the agent surface](docs/mcp.md)).
- **A Music card** (D47, step 4): the library as tiles, as many as fit, then "+N more"; a tap plays that item on the
  speaker the card's `player` setting names (the panel's own, usually), or on the first one listed, and the card says
  which. The day board gains a **Music** scene: Now playing beside the Music card, with the timers. A display made
  from the template before this has no Music scene ([packs](docs/packs.md), [displays](docs/displays.md)).
- **Buttons on Now playing** (D47): back, play or pause, next, and the volume a step of 10 quieter or louder, for the
  player the card shows, through the existing `media_player` intents. Templates gain two formatters, `add n` and
  `clamp lo hi` ([templates](docs/templates.md)), and a button's parameter that its intent takes as a number is
  sent as one ([music assistant](docs/music-assistant.md)).

## [0.1.0-beta.17] - 2026-12-09

Fixes from the field: the picture show moves on to the next photo, a spoken reply starts at its first word, an agent
can name a media player as it reads it, and the one-line install stops warning about its data directory on every
start.

**Upgrading from 0.1.0-beta.16.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.17` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.17` image or chart. The database schema is unchanged (version 13).
Screens reload by themselves after the upgrade.

- **On the one-line install, run the installer again** (as above) rather than replacing only the binary: it writes
  the unit and `den-dash-admin` with the data directory's mode (`StateDirectoryMode=0700`), so the start no longer
  logs "made /var/lib/den-dash private".
- **The picture show now moves on** every 30 seconds, and a photo card on a board every 2 minutes. To keep one
  picture, or to change the pace, set the card's `every_secs` (`0` stays on one picture)
  ([displays](docs/displays.md)).

### Fixed

- **No "made /var/lib/den-dash private (755 -> 700)" warning on every start** of the one-line install. Found on
  0.1.0-beta.16: the unit left the data directory's mode to systemd, which put its default `0755` back on each start
  (and on each `den-dash-admin` command), and Den Dash then tightened it again and said so. The unit and
  `den-dash-admin` now ask systemd for `0700` (`StateDirectoryMode`), so the directory stays private and nothing is
  logged. Run the installer again to get the new unit.
- **A spoken reply starts with its first word.** Found on 0.1.0-beta.16: the voice endpoint passed a model's leading
  blank lines through, so a voice system's answer began with `\n\n`. Leading whitespace is now left out of the reply
  (a streamed piece that is only that is not sent), for both stream modes and on the display's screens; what follows
  is kept as it came ([voice](docs/assistant.md#voice-d19)).
- **An agent names a media player as it reads it.** Found in the field on 0.1.0-beta.15: "set the volume to 40%",
  said to the kitchen panel, failed three times with "That player isn't on the Music Assistant server now", because
  the assistant passed the player's name; the panel's own player has an id of zeros, which it took for a placeholder.
  The media tools now take a player by its id or by the name `read` shows, in any case. A name that matches nothing,
  or more than one player, is refused with the players to choose from, so one more try is enough
  ([the agent surface](docs/mcp.md)).
- **The picture show moves on.** Found on 0.1.0-beta.16: a picture show showed the same photo all day, since the photo
  card only ever showed the first picture its source listed (with Immich, today's "on this day" memories). Now it
  shows each picture in turn, the next every 30 seconds (a photo card on a board every 2 minutes; a card's
  `every_secs` setting changes it, `0` keeps one picture). The next picture is loaded before it shows, so the screen
  is never blank, and fades in over the last one, at once where the screen asks for reduced motion. A new list from
  the source carries on from the picture showing rather than the first ([displays](docs/displays.md)). Templates
  can show any list this way with `rotate` ([packs](docs/packs.md)).

## [0.1.0-beta.16] - 2026-12-09

Den Dash stops promptly: a stop or restart ends the screens' event streams at once and takes a few seconds, not
systemd's 90, and screens reconnect to the new process by themselves.

**Upgrading from 0.1.0-beta.15.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.16` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.16` image or chart. The database schema is unchanged (version 13).
Screens reload by themselves after the upgrade.

- **This upgrade's own restart can still take up to 20 seconds, once.** It stops the running 0.1.0-beta.15, which
  waits for its screens' event streams to close; the installer writes the unit's new 20-second bound
  (`TimeoutStopSec`) before it restarts, so systemd stops it then. A container stops within its runtime's grace, as
  before. From then on a stop or restart takes a few seconds ([operations](docs/operations.md#upgrading-in-place)).
- **Run the installer again** (as above) for the unit's new stop bound; replacing only the binary leaves systemd's
  90 seconds in place for a stop that hangs.

### Fixed

- **Den Dash stops promptly.** Found on 0.1.0-beta.15: `systemctl stop` and `restart` (and so the installer's upgrade)
  waited systemd's whole 90 seconds and then killed it, and the reverse proxy answered `502` all that time. A stop
  waited for every connection to close, and a screen's display event stream (since 0.1.0-beta.14) never does. Now a
  stop ends the event streams and any assistant answer still streaming at once, gives other requests up to 5 seconds,
  closes the integrations' connections and exits with code 0, logging `shutting down` and `stopped`. A screen
  reconnects a second after its stream ends, and opens it again if the restart's `502` made its browser give up. The
  one-line install bounds a stop at 20 seconds and says what it waits for while it restarts
  ([operations](docs/operations.md#upgrading-in-place)).

## [0.1.0-beta.15] - 2026-12-09

Voice through a display, after its first runs: an assistant answers one display at a time, so a proposal always has
one home and a second display hears that it is busy; a screen hears its ear's state once on connect; the log times
each answer; and Home Assistant's llama.cpp integration can add Den Dash as a conversation agent.

**Upgrading from 0.1.0-beta.14.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.15` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.15` image or chart. The database schema is unchanged (version 13).
Screens reload by themselves after the upgrade.

- **Displays that share an assistant now take turns.** A question on a second display while the first is being
  answered gets "ask again in a moment"; to let displays talk at the same time, give each its own assistant
  ([the assistant](docs/assistant.md#voice-d19)).
- **Home Assistant's llama.cpp integration can now add Den Dash as a conversation agent:** base URL
  `https://dash.example.com/v1`, the display's voice key as the API key, model `den-dash`, and **Control Home
  Assistant** off. Its two check questions run as real turns, so they show on the display's screens
  ([voice](docs/assistant.md#voice-d19)).

### Changed

- **An assistant answers one display at a time, so its proposal has one home** (D46). While an assistant's service
  actor answers a question on one display, a question typed on another display using the same service actor gets
  `429` ("the assistant is answering on Kitchen panel: ask again in a moment"), and a spoken one is answered with a
  sentence to say ("Sorry, I'm answering on the Kitchen panel screen right now. Ask me again in a moment."), as is a
  second spoken question while the display's own is being answered. For displays that should talk at the same time,
  the guide says how to give one its own assistant. Hermes calls Den Dash
  with one token for every conversation, so a proposal can't say which turn it came from; before, a proposal made while
  two displays' turns overlapped belonged to neither, and only Settings could confirm it. Now it belongs to the display
  being answered, and its PIN pad shows there ([the assistant](docs/assistant.md#voice-d19)).

### Added

- **The assistant's timings in the log.** `assistant.replied` and `assistant.failed` now carry `first_ms` (from the
  question to the first piece of the reply, `null` when none came) and `total_ms` (to its end), for typed and spoken
  turns alike: numbers only, never words. So the time a voice turn's extra hop adds can be read off the log
  ([the assistant](docs/assistant.md)).

### Fixed

- **A screen hears its ear's state once on connect.** Found in the end-to-end check of the screen side: right after
  an ear was set, a newly connected screen got `voice_state` twice, both idle. A display's event stream now leaves
  out a `voice_state` that is the same as the last one it sent ([the assistant](docs/assistant.md)).
- **Home Assistant's llama.cpp integration can add Den Dash as a conversation agent.** Found on 0.1.0-beta.14: it lists
  the models before it talks (`GET /v1/models`), and Den Dash answered 404, so Home Assistant said "Connection
  validation failed". Den Dash now lists one model, `den-dash`, to a voice key (the same key, refusals and log as
  `/v1/chat/completions`), and the two questions Home Assistant asks to check the model (with a tool and
  `max_tokens`, streamed and not) are answered. The voice guide says how to set the integration up
  ([voice](docs/assistant.md#voice-d19)).

## [0.1.0-beta.14] - 2026-12-09

Voice through a display: a voice system asks a display's assistant with a voice key at `/v1/chat/completions`, a
display's ear (a voice capability, with Home Assistant's `assist_satellite` first) is chosen per display and followed
live on the display's new event stream, and the screens show spoken turns on the chat card, an overlay over a board
with no chat card, and the ear's indicator in the bar.

**Upgrading from 0.1.0-beta.13.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.14` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.14` image or chart. **The database schema goes from version 11 to
13** on the first start: displays' voice keys (12), and a display's ear (13). 0.1.0-beta.13 refuses the upgraded
database, and an export from this version, so going back means restoring the export you took first. Screens reload by
themselves after the upgrade.

- **To talk to a display,** on **Settings → Displays**, make a voice key for it, give the key to the voice system, and
  under the display's **Voice** choose the satellite that hears for it ([voice](docs/assistant.md#voice-d19)).
- **Behind a reverse proxy,** pass `/v1/` through with its `Authorization` header, and let the display's events
  stream stay open: no buffering and a read timeout longer than 15 seconds ([reverse proxy](docs/reverse-proxy.md)).

### Added

- **Voice through a display (D46).** A voice system asks a display's assistant at `POST /v1/chat/completions`, in the
  OpenAI chat-completions shape (streamed or not), with a voice key made for that display on **Settings → Displays**:
  shown once, kept by hash, revocable, its last use shown. The turn runs exactly as one asked on the display's chat
  card (its assistant binding, the display's audience and grants, one question at a time, the same limits), and the
  assistant is told it is a spoken turn, to answer in a sentence or two. A sensitive proposal it makes belongs to that
  display, whose screens show its PIN pad, and the spoken reply says to confirm it on that screen. The display's
  screens see the turn as it happens on a new events stream, `GET /api/v0/displays/<id>/events`
  ([voice](docs/assistant.md#voice-d19), [proxy](docs/reverse-proxy.md)).
- **A display's ear** (D46): a `voice` capability for voice satellites, what each is doing (idle, listening,
  processing, responding, or unavailable), with Home Assistant's `assist_satellite` entities as its first provider,
  pushed over the connection Den Dash already holds. On **Settings → Displays**, each display's **Voice** chooses the
  satellite that hears for it. A scene's JSON says what that satellite is doing (`voice`), and each change reaches the
  display's event stream as it happens, once, so the board can show when it is listening
  ([a display's ear](docs/displays.md#voice-a-displays-ear)).
- **Spoken turns on the display (D46).** When a display's voice satellite is its ear, what it hears and the reply
  show on the display's chat card, marked with a mic, and the card opens as for a typed turn; a proposal the turn
  made shows under it with the display's PIN pad. On a scene with no chat card, the exchange shows over the board for
  ten seconds (or while its proposal waits). The bar shows when the satellite listens, thinks or speaks
  ([displays](docs/displays.md)).

### Fixed

- **The assistant guide says how to try again after a confirmation didn't work:** ask the assistant again; the screen
  doesn't retry it ([the assistant](docs/assistant.md)).

### Security

- The voice endpoint is a new credential on a LAN-reachable path. A voice key answers only for its display; what the
  caller sends is treated as conversation only (its `system`, `developer` and `tool` messages and any `tools` are
  dropped); a revoked key stops at once and its use is logged as `voice.refused`; a request from a browser on another
  site is refused; and the log keeps sizes, never words. The display events stream checks its screen or admin again
  before every event and keep-alive, so a forgotten screen or a signed-out admin stops hearing at once, and a display
  may have at most 16 streams open.

## [0.1.0-beta.13] - 2026-12-08

Timers Den Dash keeps itself, reminders with a due time, and the third field round on the kiosk panel: the safe-mode
unlock on the on-screen digit pad with no "Save password?", a chat card's proposal under its turn saying what became of
it, Done beside Send, and the admin's own browser told why it can't be a screen.

**Upgrading from 0.1.0-beta.12.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.13` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.13` image or chart. **The database schema goes from version 10 to
11** on the first start (the timers Den Dash keeps). 0.1.0-beta.12 refuses the upgraded database, and an export from
this version, so going back means restoring the export you took first. Screens reload by themselves after the upgrade.

- **On a kiosk, run `kiosk-setup.sh` from this release again** (`--dry-run` first). It turns Chromium's password
  manager off with a managed policy, written with `sudo` (it may ask for your password once), so the panel never offers
  to save a PIN. Restart the desktop after, so Chromium reads the policy ([kiosk](docs/kiosk.md)).
- **"Set a timer for ten minutes" works with nothing set up in Home Assistant:** Den Dash keeps such timers itself and
  shows them on the Timers card beside Home Assistant's. A timer helper made in Home Assistant still starts there when
  a timer names it.

### Added

- Timers Den Dash keeps itself: `timers.start` with a name and a number of seconds always works, with or without a
  timers provider bound. Found on the 0.1.0-beta.11 field run, where "set a timer" failed because Home Assistant can
  only start a timer helper made there beforehand. Den Dash's timers are kept in the database (so they end on time
  across a restart), shown on the Timers card beside the bound provider's, and chimed by the screen when done; a done
  timer stays 15 minutes. Home Assistant's timers still show, pause and cancel, and a start naming one of them (in any
  case) still starts it there. `timers.pause` and `timers.cancel` act on Den Dash's own by id. An agent reads and sets
  them with nothing bound. 1 second to 24 hours, at most 20 at once
  ([timers](docs/capabilities.md#timers-den-dash-keeps)).
- **Reminders: a to-do item with a due time.** `tasks.add_item` takes an optional `due`: a day, or a time in the
  household's zone (`2026-12-07T21:30`) or with its own offset. So "remind me in an hour" is an item due at that time.
  Home Assistant gets it as the to-do item's due date or due time, a due time read back from Home Assistant keeps its
  time, and the Tasks card shows the time beside the day ([the agent surface](docs/mcp.md)).

### Fixed

- **No "Save password?" over the board.** After a PIN on the kiosk panel, Chromium offered to save it, and its bubble
  covered the board. Safe mode is now unlocked on the page's own digit pad, with no password field, so no browser
  offers to save it; a real keyboard's digits still work. `kiosk-setup.sh` also turns Chromium's password manager off
  with a managed policy (written with `sudo`), so a household screen never offers to save a PIN ([kiosk](docs/kiosk.md)).
- **A chat card's proposal stays with its turn and says what became of it.** Found on the panel on 0.1.0-beta.12: a
  proposal sat at the bottom of the conversation forever, below later turns; after it was confirmed it still said
  "proposed", with its PIN button; and when the provider refused it, the card said only "confirmed, but it didn't
  work". Now each proposal is shown under the reply it came with, its badge says **done** or **didn't work** once
  confirmed, with no PIN button, and a failure shows the provider's reason in its own words. It is forgotten with the
  conversation. Opening and closing a chat card are now a short transition rather than a jump, and the open card
  never covers the bar ([the assistant](docs/assistant.md)).
- **An open chat card's Done is always in reach.** While someone typed, the on-screen keys docked over the top of the
  open card and covered **Done**, so closing it took **hide** first. **Done** is now beside **Send**, in the row the
  keys never cover ([displays](docs/displays.md)).
- **The admin's browser says why it can't be a screen.** A phone signed in to Settings and opened on a display showed
  the admin's preview, dropped the code it was shown without a word, and the code then came back "wrong, used or
  expired"; its chat card failed with "not paired". Now the preview says "This browser is signed in to Settings, so
  it shows a preview and can't be one of this display's screens. To use this device as a screen, open this page in a
  private window or another browser.", its chat card says the same and sends nothing, and a code dropped that way is
  refused on **Displays** with that reason for ten minutes. A dropped code still never pairs
  ([displays](docs/displays.md#pairing-a-screen)).

## [0.1.0-beta.12] - 2026-12-07

The second field round with the assistant on the kitchen panel: a chat card that keeps its box in view and opens
larger while in use, one proposal for one question, an agent that finds a task list by the name it reads, and
Settings → Displays telling a display's paired screens apart.

**Upgrading from 0.1.0-beta.11.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.12` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.12` image or chart. **The database schema goes from version 9 to
10** on the first start (when each paired screen was last seen, and what it is). 0.1.0-beta.11 refuses the upgraded
database, and an export from this version, so going back means restoring the export you took first. Screens reload by
themselves after the upgrade.

- **A day board's chat card opens larger while in use**, over the right of the board, and goes back to its cell a
  minute after its last use, or on **Done**.
- **Set the PIN on the display you confirm on.** **Settings → Displays** now shows each display's id, whether its PIN
  is set, and its paired screens, each with what it is and when it was last seen. A sensitive proposal asked for on a
  display without a PIN says so there and names the display; set its **Safe-mode PIN** to confirm on that screen. A
  screen paired before this upgrade shows as "not seen since this was recorded" until it next loads.

### Changed

- **Settings → Displays tells a display's paired screens apart.** Each one is listed with what it is ("Chromium on
  Linux (ARM)", "Safari on iPhone": a few fixed words from its browser, never the full user agent), when it was paired
  and when it was last seen; one not seen for a day stands out. **Forget this screen** unpairs just that one. Each
  display also shows its id and whether its PIN is set, in safe mode or not. A screen paired before this shows as
  "not seen since this was recorded" until it next loads ([displays](docs/displays.md#pairing-a-screen)).

### Fixed

- **One question no longer leaves two identical proposals waiting.** Found in the field on 0.1.0-beta.11: the
  assistant retried a sensitive call, and Settings showed the same removal twice. A proposal the same proposer has
  already waiting (the same intent, arguments and asking display, not decided or expired) isn't made again: the
  answer is that one's id, and over MCP `already_waiting` says so ([the agent surface](docs/mcp.md)).
- When an agent names a task list that doesn't exist, the event log says so in fixed words; the lists there are go to
  the agent only.
- **An agent names a task list as it reads it.** Found in the field on 0.1.0-beta.11: adding to "Reminders" failed
  with "Home Assistant has no todo Reminders", though `read` showed that list by that name (its id is
  `todo.reminders`), and the assistant gave up after three tries. The tasks tools now take a list by the name `read`
  shows, in any case, or by its id; with only one list it may be left out; and a name that matches nothing is refused
  with the lists there are, so one more try is enough ([the agent surface](docs/mcp.md)).
- The sensitive tools' descriptions, and the MCP server's instructions, said only Settings could confirm a proposal.
  Since 0.1.0-beta.11 the display an assistant was answering may confirm it with its PIN too; they say so now.
- **A chat card keeps its box and Send in view.** After a few exchanges the conversation grew past a day board's
  chat card and pushed the box and **Send** out of it, with nothing to scroll, so nobody could answer until the page
  reloaded. Now the box and **Send** stay at the card's bottom and the turns above them scroll, following the newest
  unless you've scrolled up; a proposal's PIN pad scrolls itself into view. A small chat card opens over the right of
  the board while in use and goes back to its cell a minute after, or on **Done**. A reply is shown without the blank
  lines it may start or end with, and holding a finger on one no longer selects it
  ([displays](docs/displays.md)).
- **A proposal asked for on a display without a PIN says how to fix that:** "This screen has no PIN, so confirm it in
  Settings, or set a PIN for *the display* on Settings → Displays", with the display's own name, instead of only that
  an adult must confirm it in Settings ([the assistant](docs/assistant.md)).

## [0.1.0-beta.11] - 2026-12-07

The assistant on a display, made safe to leave on a shared screen: while it answers it acts with that display's
audience, its sensitive proposals can be confirmed right there with the display's PIN, and what someone typed is
forgotten after five quiet minutes. Also serde_json 1.0.157, for two RustSec advisories.

**Upgrading from 0.1.0-beta.10.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.11` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.11` image or chart. **The database schema goes from version 8 to 9**
on the first start (the display a proposal was asked for on). 0.1.0-beta.10 refuses the upgraded database, and an
export from this version, so going back means restoring the export you took first. Screens reload by themselves after
the upgrade.

- **An assistant binding must name its Service actor.** On **Settings**, edit each assistant binding: its **Service
  actor** is the agent Hermes acts as on Den Dash's MCP server. Without one, a display's questions are refused. That
  actor also needs a token that isn't revoked (**Settings → Agents and robots**): without one, the assistant answers
  but can't act on Den Dash. Settings warns when either is missing.
- **While it answers on a display, the assistant acts with that display's audience**, not only its own grants (this
  replaces 0.1.0-beta.10's note that an ask could do whatever the assistant's own grants allowed). A display asks one
  question at a time.
- **Confirming a sensitive ask on the screen needs the display's PIN.** Set a **Safe-mode PIN** on **Settings →
  Displays** for the displays where that should work. Without one, the proposal waits for an adult on **Settings**,
  as before.

### Added

- **Confirm the assistant's sensitive proposal on the display that asked, with its PIN** (ruling 2026-12-07). The chat
  card shows what it would do in Den Dash's own words, made from the intent and its stored parameters, never from the
  assistant's text, with **Confirm with the PIN** and an on-screen digit pad. The PIN confirms exactly that proposal
  (bound to its id, parameters and expiry) and carries it out as the display's confirmation; wrong PINs count with the
  display's unlocking. A display with no PIN says to confirm in Settings. Core changes stay on the settings pages
  ([the assistant](docs/assistant.md)). The database goes to version 9 (the display a proposal was asked for on).

### Fixed

- **A chat card forgets text typed but never sent.** On a shared screen the next person saw the last one's unsent
  text, however long ago it was typed. Now it goes with the conversation after five quiet minutes (no turn and no
  typing), and an earlier turn's quiet minutes no longer forget a reply still arriving. A scene chosen by hand counts
  as chosen by hand only until its five-minute hold ends ([scene rules](docs/displays.md#scene-rules)).

### Security

- **serde_json 1.0.157**, in the server and in every built-in component, for RUSTSEC-2026-0649 (a `RawValue` read
  from a map skipped JSON validation) and RUSTSEC-2026-0650 (parsing untrusted JSON into a `Value` could overflow the
  stack). Den Dash parses JSON from integrations and over HTTP. The components are rebuilt and pinned again.
- **While an assistant answers on a display, it acts with that display's audience.** Before, an ask let the assistant
  do anything its own service actor was granted, whoever stood at the display. Now, while a turn runs, the assistant's
  MCP calls may do only what both its grants and the display's `audience.act` roles allow, and read only what the
  display's audience may see; `tools/list` and `discover` list only those intents. Its calls outside an ask are as
  before. The hold lasts until the assistant's answer has ended, read to its end even if the screen goes away, and a
  while after, longer after an error or a timeout. An assistant binding must name its **Service actor**, and Settings
  warns when it names none or that actor has no active token; without one, a display's question is refused. A display
  asks one question at a time: a second while the first is answered is refused (`429`)
  ([the assistant](docs/assistant.md)).

## [0.1.0-beta.10] - 2026-12-07

The first field round on the kiosk panel: taps that reach the page, an on-screen keyboard for the PIN and the
assistant, asking the assistant without the PIN, a scene that stays while someone uses the screen, and agents that
know the household's date.

**Upgrading from 0.1.0-beta.9.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.10` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.10` image or chart. The database schema is unchanged (version 8).
Screens reload by themselves after the upgrade.

- **On a kiosk, run `kiosk-setup.sh` from this release again** (`--dry-run` first) for native touch: it makes
  `~/.config/labwc/rc.xml` say `mouseEmulation="no"` for the touchscreen, starting from a copy of the system's if you
  have none, and keeps a copy of a file it changes. If it changed the file, run `labwc --reconfigure` or restart the
  desktop once ([kiosk](docs/kiosk.md)).
- **Typing on the panel needs no system keyboard:** a touch display draws its own keys for the PIN and the
  assistant's box. Check it as [the kiosk recipe](docs/kiosk.md#6-troubleshooting) says, and record it in
  [displays](docs/displays.md#record-your-result-on-a-real-panel).
- **Asking a display's assistant needs no PIN now**, even in safe mode. Safe mode still guards a tap that changes
  something on the board. What the assistant does in answer is its own service actor's grants, so check those on
  **Settings → Intents**: keep them to what anyone at its displays may do ([displays](docs/displays.md)).

### Added

- **An on-screen keyboard on a touch screen.** A wall panel has no keyboard, and the system's (squeekboard) sat under
  the full-screen kiosk browser, so nobody could type to the assistant or enter a PIN. A display whose screen takes
  touch now draws its own keys while a field has focus, docked away from the field: letters for the assistant's box,
  digits for the PIN. The fields ask the system for no keyboard of its own; a real keyboard still types. The digit pad
  is a reusable piece (`Keys` in ui/src/keyboard.tsx) for any PIN pad on a display ([kiosk](docs/kiosk.md)).
- **Agents are told the household's date and time.** `discover`, and a `read` of the calendar or timers, carry `time`:
  the household's time zone and the local date, time, weekday and offset in it. The assistant's first message says the
  same in a sentence. Found in the field: an agent reading the calendar in the evening, west of UTC, took UTC's date as
  today and placed tomorrow's event on today. docs/mcp.md now says how to read dates and times: a timed event's offset,
  an all-day event's dates in the household's zone, and its end the day after
  ([dates and times](docs/mcp.md#dates-and-times)).

### Changed

- **Asking a display's assistant never needs the PIN**, in safe mode or not (ruling 2026-12-07). Safe mode still
  guards a direct tap that changes something on the board. What the assistant does in answer is still its own service
  actor's grants, so keep those to what anyone at its displays may do ([displays](docs/displays.md)).

### Fixed

- A kiosk panel's taps reach the page. On Raspberry Pi OS with labwc and a USB touchscreen, labwc was set to emulate a
  mouse for touch (`mouseEmulation="yes"` in `~/.config/labwc/rc.xml`), and the taps reached the system but not
  Chromium. `kiosk-setup.sh` now makes the user's `rc.xml` say `"no"`, whether the setting came from it or from
  the system's `/etc/xdg/labwc/rc.xml`. With no `rc.xml` of the user's own it starts from a copy of the system's. It
  changes only `<touch>` elements and adds a catch-all, keeps a copy of a file it changes, and changes nothing on a
  second run. docs/kiosk.md has a troubleshooting step: see the touches with
  `libinput debug-events`, then check the touch line.
- A display's **Assistant** choice on **Settings → Displays** answers with a plain message, and changes nothing, when
  the cards it would write don't fit the display's layout (a chat card giving back a card that doesn't fit), instead
  of a server error.
- **No scene rule moves a screen in use.** A rule took a scene back within ten seconds: the day board chosen at night
  went back to the night clock while someone was typing to the assistant. Now no rule moves the screen until a minute
  after its last use (a tap, a key, a reply still arriving), and a scene chosen by hand holds for five minutes after,
  then the rules take over again; an idle board still goes on to the picture show. A chat card keeps its conversation and typed text when the
  scene changes ([scene rules](docs/displays.md#scene-rules)).

## [0.1.0-beta.9] - 2026-12-06

An assistant on a display (a chat card on the day board, or the lab's Workshop), chosen on New display or on a
display's row, a log line each time a binding starts working, fails or recovers, a paused admin sign-in after wrong
codes, and a guide to running behind an HTTPS reverse proxy.

**Already in 0.1.0-beta.8.** The reverse-proxy guide (#110) and the binding log lines (#111) merged before
0.1.0-beta.8 was tagged, so that release has them, but its section was written first. They are listed here, and the
0.1.0-beta.8 section stays as it was released. So does #109 (a photo card's badge and notes over its picture, and the
sample pictures only for photos bindings), which has no entry of its own.

**Upgrading from 0.1.0-beta.8.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.9` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.9` image or chart. The database schema is unchanged (version 8).
Screens on 0.1.0-beta.8 reload by themselves after the upgrade.

- **Wrong admin codes now pause `/admin`**: five in 10 minutes pause it for a minute, then twice as long each time, up
  to 15 minutes. A right code, or 15 quiet minutes, starts the next pause at a minute again. While paused, even the right
  code waits (it isn't used up). Behind a reverse proxy every request counts as one source, so wrong codes from anyone
  can pause the admin too. A restart ends a pause at once ([install](docs/install.md)).
- **An assistant on the day board:** choose it on the display's row on **Settings → Displays**. A chat card takes the
  photo card's place, and anyone at the unlocked board, a child too, may ask. What an ask can do is the assistant's
  own grants, so keep its service actor's grants to what anyone there may do ([displays](docs/displays.md)).

### Added

- [Behind an HTTPS reverse proxy](docs/reverse-proxy.md): what the proxy must do (pass the browser's `Host`, say
  `X-Forwarded-Proto: https`, not buffer the assistant's stream, serve at the root), why Den Dash needs no
  trusted-proxy setting, how to keep plain HTTP on port 8080 to the proxy alone, and Caddy and nginx examples. Linked
  from the install and getting-started pages.
- **New display** offers an **Assistant** for the new display's chat cards: the household's assistant bindings by
  name (a Hermes profile for the house, another for the workshop, say), or the default. A chosen one must be an
  assistant binding of this install. The lab pack has a new **Workshop** template (1920x1080): the assistant beside
  the clock, the alerts and the job queue. It starts in safe mode; once unlocked with its PIN, an adult may ask the
  assistant, and the screen has the same reach as an unlocked day board for its adults (sensitive intents only
  become proposals). The command center stays read-only ([displays](docs/displays.md), [lab](docs/lab.md)).

### Changed

- The **Assistant** choice now puts the assistant on a display, not only names it: on **New display** and on each
  display's row on **Settings → Displays** (no chat card, the default assistant, or one by name). The day board takes
  a chat card in its photo's place on the board (the picture show keeps the photos; choosing no chat card puts the
  photo card back as it was), the Workshop's own chat card talks to the one chosen, and the command center and the
  picture frame keep no place for one. **Settings** says under each assistant which displays show it, or that none
  does yet, and that anyone who can ask there can have the assistant do what its own grants allow. Safe mode is
  unchanged: a display asks nothing until it's unlocked with its PIN. A template says where a chat card goes with
  `assistant = { scene, card }` ([displays](docs/displays.md)).
- The log says when each polling or connected binding starts working, stops and works again, one line each, naming
  the integration and the binding (never its address or secret): `binding <id> is working` on its first answer with
  its current settings, so a token just saved shows up as soon as it works; a warning `is not working: <why>` once
  each time it fails or the reason changes; and `is working again` when it recovers. Found on the 0.1.0-beta.7 field
  run, where a Music Assistant binding went from waiting to working with nothing logged either way
  ([integrations](docs/integrations/README.md)).

### Security

- Wrong admin codes pause the sign-in. Five wrong codes in 10 minutes pause `/admin` for a minute, then twice as long
  each time, up to 15 minutes; it always ends, and a restart ends it at once. The doubling is forgotten after a right
  code, or after 15 minutes with no wrong code and no pause, so a later pause starts at a minute again. One count for
  all requests, since behind a reverse proxy they all come from the proxy. The log has one warning when a pause starts,
  never the code (docs/install.md).

## [0.1.0-beta.8] - 2026-12-05

The fixes from the first 0.1.0-beta.7 field run: a screen that recovers by itself after the server restarts or is
upgraded, a picture show that shows the whole photo, a binding that says where it is stuck instead of waiting for good,
Immich pictures that can't be fetched skipped, and an older Immich that shows its albums again.

**Upgrading from 0.1.0-beta.7.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.8` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.8` image or chart. The database schema is unchanged (version 8).

- **Restart each screen's browser once after this upgrade** (or reboot the kiosk). A screen still runs the 0.1.0-beta.7
  page until it reloads, and that page can't recover by itself. From 0.1.0-beta.8 on, a screen recovers and reloads
  by itself after a restart or an upgrade ([kiosk](docs/kiosk.md)).
- **A binding that waits says why** after a minute, under the binding on **Settings**, and the log names it. For Music
  Assistant as a Home Assistant add-on, check its port and the add-on's Network settings
  ([Music Assistant](docs/integrations/music-assistant.md)).
- **Photos are no longer cropped:** the picture show and the photo card show the whole picture on a dark backdrop. A
  card that should crop as before takes `fit = "cover"` in its settings.

### Added

- **New display** offers a **Picture album** for the display's photo cards and picture show (every album to start
  with). The sample household has three invented pictures (a landscape, a portrait and a panorama), served at `/media`
  like any photo source's, so its picture show has something to show ([displays](docs/displays.md)).

### Changed

- The picture show and the photo card show the whole picture, on a plain dark backdrop where it doesn't fill the
  space, rather than cropping it to fill: a portrait on the 1920x860 panel was cut down to a strip of its middle. A
  card that would rather crop takes `fit = "cover"` in its settings.
- The 0.1.0-beta.7 field results are recorded, from the same Raspberry Pi 5: Immich 3.4.2 shows real photos again,
  Home Assistant and iCal work, and Music Assistant asks for its token as designed. One open issue: after the service
  restarts, a screen can keep an old picture show error until its browser is restarted (docs/integrations/README.md,
  docs/displays.md).

### Fixed

- A binding no longer says "Waiting for the first answer" for good. Found with Music Assistant 2.10 as a Home Assistant
  add-on on 0.1.0-beta.7: with a token set, the binding waited over 20 minutes and the log said nothing about it. A
  polling or connected binding that has shown neither data nor an error for a minute now says where it is stuck
  (still connecting, connected but silent, not polled yet, or the integrations loop stopped), in plain words with a
  next step, and the log gets one warning naming the integration, the binding and the stage. Music Assistant's next
  step covers its port and the add-on's Network settings. Each connection's log lines now name the integration
  (`integration socket <provider>: could not connect: …`, and `connected`), and sending the sign-in has the same
  time limit as dialling and the handshake ([Music Assistant](docs/integrations/music-assistant.md)).
- A picture Immich doesn't give when a screen asks (not found, an error, an empty answer) no longer leaves a broken
  image: the screen hides it and moves to the next picture straight away, the portal leaves it out for a while and
  doesn't ask for it again until then (5 minutes, doubling up to an hour), and the log says so once per picture.
- A screen recovers by itself after the server restarts or is upgraded. Found on a Raspberry Pi 5 kiosk updated to
  0.1.0-beta.7: the picture show kept an old Immich error until the kiosk's browser was restarted. A display page now
  asks the server now and then. While it's away, the board says "reconnecting" and asks again sooner, backing off
  from 2 to 30 seconds. When it's back or restarted, the page reads everything again, so no card keeps an old error.
  When its version changed, the page reloads, so the new screen script runs too. A first load that fails is tried
  again rather than leaving the page as the server first drew it. `/readyz` now carries `x-den-dash-version` and
  `x-den-dash-start` (random per start), and no other route does; a page reloads at most once per version
  ([kiosk](docs/kiosk.md)).
- An Immich older than 1.133 with no album named shows its albums again, as before 0.1.0-beta.7, instead of nothing and a
  note that there are no favourites: that older timeline can't be asked for favourites (or for the whole library), so
  its albums are read the old way in their place. And the Settings note for an Immich with nothing to show no longer
  has a run of spaces in it.

## [0.1.0-beta.7] - 2026-12-05

A day board readable from across the room, undo for a chore ticked off on the wall, countdowns, a board with nothing
connected that looks intentional, withdrawn coins on the ledger, a Music Assistant that never waits for good, Immich 3
albums with their photos again, and the first field results.

**Upgrading from 0.1.0-beta.6.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.7` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.7` image or chart. The database schema is unchanged (version 8).

- **Undo is new:** for 10 seconds after a chore is ticked off on the wall, the screen offers **Undo**, through the
  new intent `tasks.reopen_item`. Children have it by default. A household that set the child role's grants itself
  keeps exactly those grants, so add `tasks.reopen_item` on **Settings → Intents** for its screens to offer Undo.
- **Countdowns need a calendar of their own**, chosen as **Countdown calendar** on **New display**. A display started
  from the day board template before 0.1.0-beta.7 keeps its scenes, without the countdown card; start a new one from
  the template to get it.
- **Immich 3.x albums show their photos again.** An Immich binding with no album named now shows your **favourites**
  in Immich, not every album; the whole library is an opt-in. Name albums on the binding (**Settings**, Edit), mark
  favourites in Immich, or set **Without albums** for the whole library.

### Added

- Undo a chore ticked off on the wall: for 10 seconds the screen offers **Undo**, which reopens the chore through the
  same checks as the tick (the same paired screen, unlocked in safe mode, its audience's grants) and withdraws the coins
  it proposed while they still wait for an adult. A new intent, `tasks.reopen_item`, reopens a done item (Home
  Assistant: `todo.update_item` with status needs_action; children may by default). A display may only undo its own
  tick, and only within the window; after that it is an adult's job.
- Countdowns on the day board: a countdown card says "14 days until the winter holidays" for each event in a calendar
  the admin picks (**Countdown calendar** on **New display**, one named "countdown" to start with), and **Tomorrow** and
  **Today** near the day. The calendar card leaves that calendar out (`skip_calendars`). The sample household counts
  down to the winter holidays and a birthday ([displays](docs/displays.md)). The server gives each calendar event
  ahead its `days_until`, in the household's time zone.

### Changed

- On the day board, the time and the next event are legible from about 3 m with good eyesight. The time is as large
  as its card allows (a 12-hour time has its AM/PM beside the digits, smaller), and the next event (the calendar's
  first) is larger than the rest and free to wrap. **New display** offers a **Clock** choice, 24-hour or 12-hour, and
  the `time` formatter takes `"12h-short"` and `"ampm"`. The night scene's text is lighter, at least 7:1 against
  its dark cards, which stay dark. CI checks the board at 1920x860, by day, at night, with a 12-hour clock and with nothing
  connected: nothing cut off, the time at least 100 px, the next event at least 36 px, both at least 7:1, and every text at least 4.5:1
  ([displays](docs/displays.md), "Read from across the room"). And the calendar card ignores a `skip_calendars` that
  isn't a list, rather than hiding every event.
- Coins an undo on the wall withdrew no longer just vanish: for a day, the Balances card says "N withdrawn (undone
  on the display)" beside the person, and `/ledger` lists each one (who, how much, the memo, which display, when) under
  **Withdrawn**. An adult's decline isn't shown as withdrawn.
- The first field results are recorded: 0.1.0-beta.5 on a Raspberry Pi 5 (Raspberry Pi OS trixie, 16 KiB pages), with
  Home Assistant and iCal working, and the Immich 3.x and Music Assistant failures that 0.1.0-beta.6 fixes
  (docs/integrations/README.md, docs/m0-proofs.md). Rows wait for the 0.1.0-beta.6 confirmation and the night scene
  and chime check on a real panel.
- A display with nothing connected looks intentional. A paired screen leaves out each card whose service nothing is
  bound to, instead of a row of "No … is connected" boxes, and on an install with nothing bound at all it shows one
  calm **Nearly ready** card that says an adult connects things on **Settings**. The admin's preview still shows every
  card, with the unconnected ones marked "Only you see this" ([displays](docs/displays.md)).

### Fixed

- Immich 3's albums show their photos again. Immich 3 no longer lists an album's assets with the album, so the picture
  show had only "on this day". Albums are now read through Immich's timeline, by the month: a refresh asks for each
  album's months and up to six of them at random, about nine small requests for a 75,000-photo library (under a
  megabyte together), the same whatever the library's size, and the show changes with each refresh. Videos are still
  left out, and pictures are still only ever fetched at preview or thumbnail size. An Immich older than 1.133 is read
  as before ([Immich](docs/immich.md)).
- With no album named, an Immich binding shows your **favourites** in Immich, no longer every album; the whole library
  only if **Without albums** says so (it can show anything in it). With no album and no favourites, Settings says what
  to do and the card says, calmly, "Pick an album or mark favourites in Immich". Album and favourites photos are
  captioned with where they're from and the day, as Immich's timeline has no description.
- A Music Assistant that answers the sign-in with an error that isn't a refusal (an older server, or one whose
  first frame names no API schema) no longer leaves its binding waiting: the players are asked for. And a connection
  that is up but has shown nothing for 30 seconds says the service hasn't answered, with what to check, rather than
  "waiting for the first answer" for good; an answer that comes later still counts.

## [0.1.0-beta.6] - 2026-12-05

Chores ticked off from the wall, dinner and groceries on the day board, a dark night scene, a picture show that's never
blank, sample data that stays current, Music Assistant sign-in, Immich 3.x memories, and plainer integration errors.

**Upgrading from 0.1.0-beta.5.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.6` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.6` image or chart. The database schema is unchanged (version 8).

- **Music Assistant needs an Access token** (2.7 and later). In Music Assistant open **Settings**, then **Profile**,
  create a long-lived access token, and paste it into the Music Assistant binding's new **Access token** field on
  **Settings** (Edit). Until then the binding says "Music Assistant needs a token". An older server without sign-in
  still works.
- **Immich 3.x memories work again.** "On this day" reads on Immich 3.2 and later, and a memories failure no longer
  fails the binding.
- **The night scene is dark.** A display made from the day board template before 0.1.0-beta.5 kept its old scenes: on
  **Settings → Displays**, draw its night scene dark and dim.
- **Ticking chores off from the wall is new:** a display's to-do card has a **Done** button. A display in safe mode
  refuses it until unlocked, it shows only where the display's audience may act (`audience.act`, from its template or
  household file), and a screen ticks off only the chores of people whose role may act there. A display with
  `act = []`, like the lab's command center, shows chores without the button.

### Added

- Chores are ticked off from the wall: the to-do card has a **Done** button per open chore (D13). A new `button` widget
  in the view language asks for a capability's intent as the display. Den Dash leaves a button out where the
  display's audience may not ask for it, and checks each tap like any request from a screen: refused while locked in
  safe mode (D37), and a display ticks off only the chores of people whose role may act there. With the Chore coins
  pack, a chore done proposes its coins for an adult to approve. `GET /api/v0/displays/<display>` says whether the
  caller `acts` (a paired screen) or only previews (the admin).
- A `docs` check that every released CHANGELOG section still matches its text at its release tag. A merge can put a new
  entry inside a released section without a conflict (it happened to 0.1.0-beta.4); this fails and names the lines to
  move to [Unreleased]. A deliberate correction to released notes is recorded in `.github/changelog-corrections`,
  pinned by the corrected text's SHA-256; 0.1.0-beta.2's installer note is the first.
- Dinner and groceries on the day board. **New display** offers a dinner calendar and a groceries list for a template
  with those cards (the default bindings' calendars and lists, one whose name says so chosen to start with), and the
  calendar card then leaves the dinner calendar out. The dinner card marks tonight's and tomorrow's and leaves out past
  ones. The sample household has a dinners calendar.
- A picture show with nothing to show (no photo source, or one without pictures) shows the time and date instead of an
  empty screen, and **Settings** says under Photos that no photo source with pictures is bound.
- A static integration can say which day its data is written for (`dates_from`); its dates then move with today. The
  sample household and the sample lab do, so their calendars, chores, timers and logs never go stale.
- **Settings → Displays** can draw any of a display's scenes dark and dim, or back as the theme has it: for a night
  scene on a display started from the day board template before 0.1.0-beta.5, which kept its scenes as they were.

### Changed

- The released-changelog check prints how many released sections it compared and names any tag it skipped (no
  changelog at the tag, or no section for it), so a run that checks less says so. For a version that already has a
  correction, its message says to replace that line rather than add one.
- Settings repeats an HTTP status in a binding's "Not working" line only when it is a three-digit number, and a
  service that closes the connection while Den Dash signs in is said plainly ("closed the connection while Den Dash
  was signing in"), with what to do, instead of in general words.
- The day board's night scene shows what's next on the calendar beside the low clock and the timers, all dark and dim.
- The sample household's kitchen panel is the day board template's 1920x860 board (with its picture show and its dark
  night scene, and the sample's dinners and groceries chosen), not the older 1280x800 layout. Its family, chores and
  lists scenes stay.

### Fixed

- A night (dim) scene is dark from the server's first page, before the display's script runs. Its muted text and badges
  are now at least 4.5:1 on what they are drawn on.
- Setting `DEN_DASH_NOW` logs a warning at startup, so a real install can't keep a fixed clock unnoticed.
- Immich 3.2 and later answered "HTTP 400" to Den Dash's memories request, and the whole binding failed. Memories
  are now asked for with a plain date, as those versions want, and again with a date and time for an Immich that
  answers 400 to that (older versions). And memories never fail the binding any more: when they can't be read, the
  albums show as usual, there is no "On this day", and **Settings** says the binding works, with a note.
- Music Assistant 2.7 and later need a token, and Den Dash now sends one. The Music Assistant binding has an
  **Access token** field (a long-lived access token from Music Assistant's **Settings**, then **Profile**), kept
  secret like Home Assistant's: never shown again, never in exports. Den Dash signs in with it before asking for
  anything. A binding without one, or with one the server turns down, says "Music Assistant needs a token" on
  Settings and on its cards, with where to create one, instead of "isn't working"; a refused token isn't tried again
  until the binding is saved. An older server without sign-in still works. Before this, a current Music Assistant
  answered nothing and every Music Assistant binding said it wasn't working.
- **Done** works on a sample install: the sample's chores are ticked off in memory (until a restart), so the chores card
  and the coins they propose can be tried without a to-do service. Before, the sample declined the tap.
- A tap that waits for an adult says so in the accent colour, not as a warning; refusals stay warnings.
- The docs say that a display's "chores of people who act here" rule applies only to a chore assigned to one of the
  household's people; any other chore follows the display's grants alone.

### Security

- A request that sends an agent token is refused on a display's routes and pictures, even with the admin's or a
  screen's cookie beside it: an agent is never a display's caller, and an unknown or revoked token is refused on every
  route, as the rest of the API already did. Anything else in `Authorization`, such as a reverse proxy's Basic
  credentials or its own bearer token, isn't Den Dash's and is now ignored rather than refusing the request. The
  `Bearer` scheme is matched in any case, on the API and on `/mcp`.

## [0.1.0-beta.5] - 2026-12-05

The JSON API now needs a caller, the day board knows what day it is and dims at night, integration errors say what to
do, and a getting-started page takes a new person from the install command to a wall panel.

**Upgrading from 0.1.0-beta.4.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.5` and the same `--listen` (it
restarts the service), or move to the `0.1.0-beta.5` image or chart. The database schema is unchanged (version 8).
**Every read under `/api/v0/` now needs a caller:** the signed-in admin, a paired screen, or an agent with its token
([who may read it](docs/api.md)). A script that read the API anonymously gets `401` now. An agent token
(**Settings → Intents → Agents and robots**, sent as `Authorization: Bearer ...`) reads itself and the person it acts for,
the places, the packs, capabilities and intents, but no display, binding or the ledger.
Displays and the settings pages work as before.

### Added

- The day board knows what day it is. The calendar card leaves out events that are over and marks today's and
  tomorrow's instead of their date; the weather card starts its forecast at today; a chore past its due date is marked
  late. The server works this out in the household's time zone (src/today.rs), since providers send times with any
  offset. `DEN_DASH_NOW` draws the cards at a fixed moment, for screenshots and demos of a sample.
- A scene can be `dim = true`: drawn in a fixed dark palette whatever the theme. The day board's night scene is, so the
  kitchen screen no longer lights the room from 21:00 to 06:00.
- docs/getting-started.md: one page from the install command to your own household on a wall panel (install, setup,
  sign-in, your household and time zone, the four services, a day board, the kiosk, pairing, safe mode, upgrading,
  help), each step with what you should now see. The README links it first.
- A `docs` check on every pull request: every relative link in the README, CONTRIBUTING, the changelog and docs/
  names a file that exists, and every `#anchor` a heading in it (`.github/scripts/check_links.py`).
- Two end-to-end tests (tests/end_to_end.rs), driven only through the setup page, the settings pages and a paired
  screen. In one, a fresh install binds Home Assistant, an iCal feed, Immich and Music Assistant against fake servers,
  starts a display from the day board template and pairs a screen by its code, and every card on the board shows its
  data. In the other, one install runs a day board and a lab command center: the day board pauses a timer in Home
  Assistant, and the command center, even unlocked, has every intent refused, with nothing run or proposed.

### Changed

- CI's display screenshots (the day board and the lab's command center) fail when a button, link or form field is under
  48 px either way, and name each one; before, they only counted them.
- The day board's chores show who does each by name, not by id, and the board has the household's coins
  (`ledger/balances`) under the calendar.
- docs/m0-proofs.md: running on a Raspberry Pi (1c) is proved, by the first one-command install on a Raspberry Pi 5
  on 2026-12-04, with what wasn't recorded that day and a table for the next runs.
- docs/operations.md says how to fill a Pi memory row from `measure-memory.py`'s output, and records CI's Arm proxy
  numbers. CI keeps them as an `idle-memory-arm64` artifact for 90 days, as well as in the job summary.
- "Record your result" sections for the checks only a real panel can make: binding the four services
  (docs/integrations/README.md), and the night scene, the chime and the picture show (docs/displays.md).
- docs/assistant.md: an install started from a sample, not any new install, binds the sample assistant.
- The README no longer says that nothing can be changed after setup and that there are no releases yet.
- When a Home Assistant, iCal, Immich or Music Assistant binding isn't working, **Settings** says what happened in
  plain words and what to do next, never the raw error, the address or a secret. That covers a name that doesn't
  resolve, nothing listening at the address, no answer in time, a refused token or API key, an HTTPS certificate this
  machine doesn't trust (with the trusted way to bind it; certificate checks are never skipped), something other than
  the service at the address, an iCal address that answers with a web page or is gone, and a Music Assistant player
  that isn't there any more. The binding form says how to write an address it refuses without repeating it. Each
  integration's "If it doesn't work" section uses the same words, and tests check every case against fake services.
  What Den Dash may reach is unchanged.

### Fixed

- Component integrations (iCal, Immich, Home Assistant, Music Assistant, the JSON feed) load on the one-line install
  again where systemd gives the service its state directory as an id-mapped `noexec` bind mount, as systemd 257 does
  where the kernel and filesystem support id-mapped mounts (a Raspberry Pi OS install, for one). Den Dash mapped each
  compiled component's cache file and made part of it executable, which such a mount refuses, so every binding failed
  with "unable to make memory executable: Permission denied" and its cards said nothing was connected. It now reads
  the file and lets the WebAssembly runtime make its own copy executable, in memory no mount governs. Components are
  still compiled once, at install, and only Den Dash's own cache is loaded. CI installs on a real systemd (Ubuntu's
  and Debian trixie's, amd64 and arm64, and with a noexec state directory) and checks that a component's data
  reaches a card; a test loads a cached component from a noexec mount.
- A binding whose integration can't start (its code can't be loaded on this machine) no longer looks unbound. Its cards
  say "Could not start this integration", with a short plain reason and "See Settings", and **Settings** says the same
  next to the binding, with what to do; the full error goes to the journal only, never a path or a secret. Every
  capability card now tells the three cases apart: nothing bound ("No calendar is connected"), bound but failing ("Not
  working: …", with the plain reason Settings gives), and bound but not answered yet ("Waiting for the first answer").
  A connection that hasn't failed yet is no longer shown as not working while it starts.

### Security

- Every read under `/api/v0/` now needs a caller: the signed-in admin, an agent with its token, or a paired screen.
  Until now the people (names and roles), places, displays and packs lists, the capabilities and the intents
  answered anyone who could reach Den Dash, which matters once it listens beyond this machine (`--listen 0.0.0.0`).
  Anyone else gets `401` and no data, the same whether what they asked for exists or not. A paired screen reads only
  the people its display's audience sees, its own place and its own display; an agent, itself and the person it acts
  for. Bindings and the ledger stay the admin's. [Who may read the API](docs/api.md) lists every route.

## [0.1.0-beta.4] - 2026-12-05

The rest of milestone 2: an assistant on the displays (a chat card, with Hermes or any OpenAI-compatible chat server
as the first assistant), a notice on adults-only displays of what agents have proposed, the lab pack with its
command center, and more clean-up when a person is removed or changes role.

**Upgrading from 0.1.0-beta.3.** Take an export first (`sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere), then run the installer again with `--version v0.1.0-beta.4` and the same `--listen`
(it restarts the service), or move to the `0.1.0-beta.4` image or chart. The database schema is unchanged (version 8).
Nothing new is switched on by an upgrade: the assistant has no binding until an admin adds one under **Assistant**
on **Settings** (no key is needed to try it; a fresh install's sample assistant answers with a fixed reply), and no
display shows a chat card until one is placed in a scene.

### Added

- The assistant on the displays (docs/assistant.md):
  - **The capability and the card.** An `assistant` capability (its intent `assistant.ask`) and a `chat` card: type a
    message, and the reply appears as it is written.
  - **Hermes as the first assistant.** Den Dash passes each turn to Hermes, or any server with an OpenAI-compatible
    chat API, at an address the admin binds on the house network. It runs no model and gives the assistant no tools:
    the assistant acts through the MCP server with its own token.
  - **Proposals on the card.** Actions the assistant proposed during the turn, that the display's audience may see,
    show on the card as waiting for an adult.
  - **Not kept.** The screen keeps the conversation and forgets it after five quiet minutes; the event log records
    only that a turn happened.
  - **Works out of the box.** A fresh install's sample assistant answers with a fixed reply.
  - **Voice** is documented as the same path.
- A display whose audience is adults alone says, under its bar, what an agent or robot has proposed that waits for an
  adult: the action, the agent and who it acts for, never the parameters, with "Confirm or decline in Settings". It
  has no buttons: displays never confirm (D44). It goes once an adult decides.
- The lab pack (docs/lab.md): read-only cards for a lab's command center (Kubernetes and Proxmox state, GPUs, the
  job queue, sensor panels, camera tiles, an alert feed, runbooks and an experiment log), and the **Command center**
  display template at 1920x1080 built from them. The cards read the existing status, sensors, photos and tasks
  capabilities, so any provider of those fills them. The sample lab's shelf screen is now this command center, with
  invented data for every card, and CI draws its two scenes and checks they fit.

### Fixed

- A ledger posting still waiting for an adult expires when the person it is for is removed, and changing someone's
  role to or from service actor revokes the agent tokens that no longer fit (theirs, or the ones acting for them).

## [0.1.0-beta.3] - 2026-12-05

The kitchen day board made for a 1920x860 wall panel, the agent surface (an MCP server and tokens for agents and
robots), the ledger, step-by-step walkthroughs for connecting services, an installer that restarts the service when
it upgrades it, and household changes that clean up after a removed person (their agent tokens are revoked).

**Upgrading from 0.1.0-beta.2.** Take an export first: `sudo den-dash-admin export FILE` on the one-line install,
`den-dash export` elsewhere ([operations](docs/operations.md)).

- **One-line install:** run the installer again with `--version v0.1.0-beta.3`, and with the same `--listen` you used if
  any (without it the service goes back to `127.0.0.1:8080`). This installer restarts a running service on the new
  version; the 0.1.0-beta.2 installer and earlier only started a stopped one, so after those a manual
  `sudo systemctl restart den-dash` was needed.
- **Container image or Helm chart:** move to the `0.1.0-beta.3` image or chart; the volume keeps the data.

The database goes from schema 6 to 8 when the new version starts (the ledger, then the agent tokens); CI upgrades a used
0.1.0-beta.2 install, and 0.1.0-beta.1 and 0.1.0-alpha.1 ones, on every pull request. Agent tokens are new and do
nothing until an admin issues one on **Settings → Agents and robots**: an upgraded install exposes no new way in.

### Added

- `den-dash-admin household-replace FILE [--dry-run]` on the one-line install. It reads the household file as root,
  so the file can stay private to its owner, and runs the replace as the service's own user. CI runs it on a real
  systemd install with a file only root can read.
- The agent surface (docs/mcp.md): an MCP server at `/mcp` (streamable HTTP, JSON answers) through which agents and
  robots, as service actors, reach the same intents as a finger on a card, with the same grants, sensitivity rule and
  event log. `discover` returns the agent, the person it acts for, its place and the state it may see in one call;
  `read` reads one capability; each granted intent is a tool that names its related tools. A sensitive intent is only
  proposed, and waits for an adult on **Settings → Intents**; the core's own changes are not offered at all.
  - Tokens for service actors: issued and revoked on **Settings → Agents and robots** (the core intents
    `tokens.issue` and `tokens.revoke`), shown once, stored hashed. A token can act for a person, and may then do only
    what both may do. Exports leave tokens out.
- The ledger (D16, docs/ledger.md): accounts per person, units from packs (coins, points, minutes), and rule tables that
  propose postings when logged events match, held for an adult's approval like any sensitive intent. Postings are
  append-only, and an export carries them. The built-in Chore coins pack earns a chore's assignee 5 coins when it is
  ticked off, with a Balances card (on the sample kitchen panel's new Chores scene) and a report at `/ledger`.
  `ledger.post` is a sensitive intent in the named-intent registry. Schema version 7. A posting moves a whole,
  non-zero amount within the ledger's range, checked at every step from an intent or an agent's MCP call to the
  append-only table, so no amount can overflow a balance.
- The upgrade drill runs from every published build: 0.1.0-alpha.1, 0.1.0-beta.1 and 0.1.0-beta.2. From a build that
  pairs screens, it first uses the install through its own pages (pairs a screen, sets a PIN, binds a service with a
  secret) and checks that those survive the upgrade and are left out of an export.
- The day board template is made for a 1920x860 wall panel and fills it with nothing to scroll: the time and date,
  the weather, the calendar, the chores with who does each, the timers, now playing and a picture; idle, the picture
  show; from 21:00 to 06:00, a quiet clock with the timers. CI draws each scene at 1920x860 from the sample household,
  fails if anything scrolls or is cut off, and keeps the screenshots.
- A `chime` card widget: timers that are done show so, and a screen with sound chimes when one becomes done.
- The to-do card says who does each item, and can show one person's items (`assignee`).
- Walkthroughs for connecting Home Assistant, an iCal calendar, Immich and Music Assistant on the settings pages, from
  a new install to the cards showing the service's data (`docs/integrations/`), linked from the landing page's next
  steps and the install guide. A test follows each one through the real settings forms against a fake service with
  invented data and takes its screenshot, so the steps and the forms can't drift apart.
- The settings page says how each service binding is doing: *Working*, *Waiting for the first answer*, or *Not
  working* with the reason (such as Home Assistant refusing the access token), which was only on the cards before.

### Fixed

- Removing a person, on **Settings → Household** or by a household replace, now also ends what they left behind:
  their proposals still waiting for an adult expire (also those made by an agent token of theirs or acting for them),
  and every agent token that belongs to them or acts for them is revoked. Before, a token stayed in the store, and
  adding someone again under the same id brought it back to life.
- Renaming a place and removing a list are logged once each, and either happens whole or not at all.
- Installing again over a running service restarts it, so an upgrade or a new `--listen` takes effect at once. Before,
  the service kept running the replaced binary and the old settings until it was restarted (the 0.1.0-beta.2 upgrade
  notes assumed it had been stopped first). CI installs over the running service and checks the new binary runs.
- Immich can be bound on the settings page at an `http://` address on the house network. Its address was held to
  the rule for internet feeds (https, public) and refused.
- A bind form the settings page refuses keeps what was typed (secrets excepted), instead of coming back empty.
- An address without `http://` is refused with what to write instead ("write the whole address, starting with
  http://…") rather than "not a usable URL", and a `webcal://` calendar address is refused with "write https:// in
  place of webcal://".

### Changed

- Intents that are carried out or fail are logged with their id and number parameters (no free text), for ledger rules.

## [0.1.0-beta.2] - 2026-12-04

Fixes for installing on a Raspberry Pi and living with the result: a time zone for the household, a household you can
edit after setup, a kiosk recipe, an admin path that keeps codes out of the journal, clearer pairing, and wasmtime
36.0.24 for nine sandbox advisories.

**Upgrading from 0.1.0-beta.1.**

- **One-line install:** for a backup, stop the service and copy its data directory
  (`sudo systemctl stop den-dash && sudo cp -a /var/lib/private/den-dash /root/den-dash-beta1`); 0.1.0-beta.1 has
  no `den-dash-admin` to export with, and running `den-dash` as root on the service's data could leave files the
  service can't write. Then run the installer again with `--version v0.1.0-beta.2`, and with the same `--listen` you used
  if any (without it the service goes back to `127.0.0.1:8080`). It starts the stopped service again on the new
  version (0.1.0-beta.2's installer doesn't restart a running one: if you skipped the backup and the service was
  running, run `sudo systemctl restart den-dash` afterwards), keeps the data and adds `den-dash-admin`
  (`/usr/local/sbin`): get admin codes and exports with `sudo den-dash-admin code` and
  `sudo den-dash-admin export FILE` from now on.
- **Container image:** export first (`docker exec den-dash /usr/local/bin/den-dash export --to /data/den-dash-beta1.db`,
  which lands in the volume), then run the `0.1.0-beta.2` image on the same volume.
- **Helm chart:** export the same way with `kubectl exec`, then upgrade to the `0.1.0-beta.2` chart; the volume keeps the
  data.

The database is brought up to date in place when the new version starts. Clocks and dates now follow the household's
time zone, which is the machine's until you choose one under **Settings → Time zone**: set it if the machine runs on
UTC.

### Added

- The household has a time zone (**Settings → Time zone**, an IANA name like `Europe/Lisbon`). Until one is chosen it
  is the machine's (`TZ`, `/etc/localtime`, `/etc/timezone`), else UTC, and Settings says which. Clocks, dates, the
  date-showing cards and scene time rules use it, and iCal and Immich bindings whose own time zone is empty do too.
  It is kept with the install's data, so an export carries it.
- `packaging/measure-memory.py`: measures Den Dash's and the kiosk browser's idle memory on a Raspberry Pi by the
  method in docs/operations.md (10 minutes' settle, three readings a minute apart, the worst kept), as PSS, with the
  browser's processes summed. It prints one line and writes a JSON file, and names nothing about the device but its
  model. The method now measures PSS rather than RSS.
- A Raspberry Pi kiosk recipe (docs/kiosk.md) and `kiosk-setup.sh`. It's POSIX `sh`, run with
  `sh kiosk-setup.sh --display <display> [--ssid <ssid>] [--dry-run]`, and is also a release asset. It starts
  Chromium full screen on one display at desktop start, with a persistent profile of its own so the screen stays
  paired, scale 1, and sound allowed. It can also turn Wi-Fi power save off for a connection. It prints every
  change, and a second run changes nothing. The recipe also covers resolution, screen blanking, the sound output,
  and reaching Settings over an SSH tunnel. CI checks the script as `sh` and runs it under dash and bash.
- The landing page says what to do next on a new install: get an admin code, sign in and pair the screen, connect
  Home Assistant and other services. It goes once the admin has signed in and a screen is paired or a service is
  connected.
- `den-dash-admin` on the one-line install: a root-only script that runs the admin commands as the service's own
  user (`code`, `setup-code`, `export FILE`, `restore FILE`), so the database keeps its owner and nothing goes to the
  journal. `den-dash export --to -` and `den-dash restore -` stream through standard output and input. CI runs each
  of them against a real systemd install. Its export writes through the same new file it creates, never through one
  put there by someone else; a failed restore leaves the data directory as it was, and says where anything it wrote
  went. The installer checks `--prefix` (written into the script) before it downloads or writes anything.
- The household can change after setup (docs/household.md):
  - **Settings → Household** adds, renames and removes people (with their role), places and lists, and edits list
    items. At least one adult always remains. A place with a display in it stays. A removed person's own grants go
    with them. Each change is logged.
  - **`den-dash admin household replace FILE`** (`--dry-run` first; `-` reads standard input) starts over from a
    household file of your own. It replaces people, places, lists and machines, and keeps displays, pairings and
    bindings. It refuses, with nothing changed, if a display would lose its place.
  - A list card whose list was removed says so instead of showing an empty list.
  - `--fixture` given to an install that's already set up logs that it is ignored and what to run instead.
- Pairing feedback on **Settings → Displays**: after a code is entered the page says it is accepted and waiting for
  the screen, checks again every few seconds, and says when the screen has paired. Waiting codes show how long ago
  they were shown.

### Changed

- The clock card no longer says "(UTC)": it shows the household's local time.
- The first-run setup code no longer goes to the journal on the one-line install (members of `adm` and
  `systemd-journal` can read it): it is kept in a file only root and the service can read, removed after setup, and
  the log says to run `sudo den-dash-admin setup-code`. Any install can do the same with `--setup-code-file`.
- The installer's last lines say how to get the setup and admin codes, that the service answers on the device only,
  how to reach it over an SSH tunnel, and what `--listen 0.0.0.0:8080` opens up.
- Pairing codes last 5 minutes (was 10); an entered code gives the screen 2 minutes to pick it up. A browser that
  signs in as the admin, or the admin opening a display, drops the code that browser was shown, so none is left
  waiting for a screen that never comes.
- The installer says how it runs: it is POSIX `sh`, run by the `sh` in the documented one-liner, so the login shell
  (bash, zsh, fish, ...) doesn't matter. CI runs it under dash and bash, piped as documented and from a zsh prompt,
  and `--help` now works when it is piped.

### Security

- wasmtime 36.0.24 (from 36.0.23), with its Cranelift and WASI crates, for nine advisories published on 2026-12-04:
  - critical: RUSTSEC-2026-0637 (Cranelift jump offsets could overflow at the far ends of their ranges) and
    RUSTSEC-2026-0634 (Cranelift spill-slot offsets wrap in very large function frames);
  - high: RUSTSEC-2026-0639 (`memory.copy` and `memory.fill` lacked Spectre guards) and RUSTSEC-2026-0638 (Cranelift's
    loop-invariant code motion can make execution time grow faster than the fuel it uses);
  - medium: RUSTSEC-2026-0633 (memory corruption when a component instantiates a module it does not export) and
    RUSTSEC-2026-0646 (a component instantiating itself with resources can panic the runtime);
  - low: RUSTSEC-2026-0642 (a stale stack limit on re-entry from another thread), RUSTSEC-2026-0640 (invalid roots from
    struct and array downcasts) and RUSTSEC-2026-0648 (lists of zero-sized types use no hostcall fuel, so a guest can
    stall the host).

  Den Dash runs installed components in wasmtime, so these touch the sandbox that keeps a component from the rest of the
  install. Upgrade to the next pre-release when it is out; until then, install only components you trust.

## [0.1.0-beta.1] - 2026-12-04

The first milestone-1 pre-release: Den Dash reads real household services, pairs real screens, and can be exported,
restored and upgraded in place. The Raspberry Pi memory number is still to be measured (docs/operations.md).

**Upgrading from 0.1.0-alpha.1.** Stop it, copy its data directory as a backup (0.1.0-alpha.1 has no `export`),
then start this version on the same directory: the database is brought up to date in place, and nothing it holds is
lost (CI upgrades a real 0.1.0-alpha.1 install on every pull request). Displays now need pairing: each screen shows a
code the first time, to enter on `/settings`. From this version on, take a backup with `den-dash export`.

### Added

- Export and restore (docs/operations.md): `den-dash export` writes an install's data, with its installed packs, to one
  file; `den-dash restore` reads it into an empty data directory. Secrets, display PINs, paired screens and admin
  sessions are left out, and listed to enter or pair again. A restore refuses an export from a newer Den Dash. CI runs
  an export, wipe and restore drill, and an upgrade drill from the published v0.1.0-alpha.1 build, on every pull
  request.
- The Raspberry Pi memory method and the proposed D25 number (docs/operations.md), with an arm64 proxy in CI.
- Music Assistant album art: each playing player's art, served at `/media/<binding>/<id>` from the server's image
  proxy at the bound address only. A connection integration's component may name pictures (`media`); the host keeps
  those under the manifest's media prefix and gives them ids of its own.
- The first-party cards (docs/packs.md): date, weather, tasks, groceries, dinner, timers, now playing and photo, next to
  the clock, agenda, list and status cards. Each says when nothing is connected and marks data that isn't fresh.
  Groceries and dinner use a tasks list and a calendar the admin picks.
- An `image` widget for cards. Its picture comes only from the portal's `/media/` route; anything else is left out.
- Template formatters: `duration`, and `date "short"` and `date "weekday"`; `date` also takes a plain date. Plain
  lists (`plain = true`): no bullets and no "+N more".
- A `local_url` setting can name an MQTT broker: `mqtt://` or `mqtts://` (ports 1883 and 8883 by default), held to the
  same rules as any bound address.
- An MQTT status pack (docs/mqtt-status.md): a status list from a broker's allow-listed topics, one line per topic,
  grouped by the topic's first level, updated live. Each message is a state word or a small JSON object.
- Read-only MQTT connections for component integrations (`connection = { kind = "mqtt", ... }`): the host signs in
  (password from a secret setting), subscribes to the admin's allow-listed topic filters (each with at least one named level: never `#` or `+/#`),
  caps each message at 64 KiB, verifies the broker's certificate for `mqtts`, and never publishes. A broker
  address and a web address are told apart when the admin binds.
- JSON feeds on the house network: the `json-feed` pack's `local` integration polls a `local_url` address every 15
  seconds.
- Displays for real (docs/displays.md):
  - **Pairing by an on-screen code (D32).** Display pages and their API answer only paired screens and the admin.
  - **Safe mode with a PIN (D37).** A locked display refuses every action, and an unlocked one acts with its
    audience's grants.
  - **Audience-bounded data.** A card whose binding a display's audience may not see is sent without its data.
  - **Scene rules as data (D34).** For example: idle, then a picture show; a touch, then back.
  - **Display templates in packs (D36),** with built-in "day board" and "picture frame" templates and a page to
    start a display from one.
  - Schema version 6.
- A connection's `on_events` patterns: what a component may send when it hears from the service. Anything else is
  refused, logged and shown on its cards; actions stay behind intents. The Home Assistant pack declares its
  read-only requests. Only built-in packs run connection components, and none may load without this gate and a
  constraint on the frames actions send.
- A connection's `on_act` patterns: which call each intent may make. An action that sends anything else is refused
  whole, logged and shown on its cards. The Home Assistant pack declares its ten actions.
- Action patterns can pin the call's target: dotted paths (`target.entity_id`) and `{params.<name>}` values that
  must equal the intent's own parameter, and `{any}`. Action patterns are closed: a frame may carry only the fields
  its pattern names. Home Assistant's light, scene, to-do and timer actions are pinned to the entity (and item) they
  name.
- JSON feeds: the built-in `json-feed` pack polls an https address that answers with a capability's data as JSON,
  with an optional bearer token, so a status page can feed the command center.
- Music Assistant: each player's state, title, artist, album and volume, live over a held WebSocket, with play,
  pause, next, previous and volume as intents (see docs/music-assistant.md).
- Pushing data in: `POST /api/v0/push/<binding>` takes a capability's data as JSON from any program, proven with the
  binding's push secret as a bearer token or an HMAC signature with a timestamp. The built-in `push` pack's webhook
  connector takes any capability, so a status script can feed the command center.
- A `status` card in the basic cards: one group of a status list, or all of them, each entry with its state as a
  badge. The sample lab's shelf screen is now a command center built from it: cluster, running tasks, agents and
  hardware.
- A read-only `status` capability for status lists (machines, hardware, agents and running jobs, each with a
  state), with the sample lab's invented data.
- A `local_url` setting kind: the one way an integration reaches a service on the house network. Den Dash connects
  to exactly the scheme, host and port the admin bound, follows no redirects off it, checks the address again before
  every connection, and never contacts link-local, multicast, broadcast or unspecified addresses.
- Connections held by the host for component integrations (`connection = { kind = "websocket", ... }`): the host dials
  the admin-bound address, signs in with a secret the component never sees, reconnects with backoff, and passes
  each event to the component; bindings with the same settings share one connection, and actions go out on it.
- A built-in Home Assistant pack: weather, lights and scenes, sensors, who is home, to-do lists and timers, updated
  live, with actions for lights, scenes, to-do items and timers.

## [0.1.0-alpha.1] - 2026-12-04

The first pre-release, so the installer, the image and the Helm chart can be tried and the signed release
provenance gets exercised. It is not ready for a household yet:

- **Works:** one binary on Linux amd64 and arm64 with its SQLite database, the setup page, displays drawn in the
  browser, installing pinned theme and card packs, card templates with CEL conditions, typed capabilities and
  admin-made bindings, remembered secret settings, and intents with sensitive ones held for an adult to confirm.
- **Not yet:**
  - No proof on a Raspberry Pi yet; arm64 is tested on CI's arm64 runners only.
  - Milestone 1 is in progress; the rest of it lands in later pre-releases.
  - Admin access uses an interim one-time code (`den-dash admin code`) until accounts and sign-in arrive.
  - `pack install` fetches only from public hosts, over https; packs on a local network can't be installed yet.
- Pre-releases are not GitHub's "latest" release, so install this one by its version (see docs/install.md).

### Added

- The display renderer: a Preact and TypeScript app built with Vite and embedded in the binary. It draws each
  card's view tree from the API, switches scenes with large touch targets, refreshes every 30 seconds and marks a
  board it could not refresh, and never scrolls at any screen size: type scales with its card and a list that
  doesn't fit ends in "+N more". Display pages are served under a strict Content-Security-Policy, with the
  server-drawn page as the first paint and the fallback without scripts.
- The template language: a card's face is a tree of widgets whose text binds the card's data through lookups,
  a fixed set of formatters and `each`, with conditions written in CEL and held to a cost limit. Hostile
  expressions are refused at load or stopped at the budget. See docs/templates.md.
- Release tooling: static Linux binaries for amd64 and arm64, a multi-arch container image, a one-line installer
  with a systemd service, and a Helm chart, all built and tested on every pull request.
- The core skeleton: one binary with an embedded SQLite database, a first-run setup page, displays with scenes, and
  a read-only API.
- The pack tier: a pack manifest, installing a pack pinned to a Git commit, and theme and card packs.
- A WebAssembly component host with time, memory and call limits and an approved-host list, proven on arm64;
  packs start using it later in milestone 1.
- Signed build provenance for every release asset and for the image.
- Pack fetching with Git built into the binary, from public hosts only, with a cap on how much a fetch may
  download.
- Typed capabilities, integrations and bindings made by an admin, with a settings page.
- Secret settings are remembered and kept out of pages and logs; the session cookie is Secure behind https.
- Intents: named actions that need a grant, with sensitive ones held as proposals until an adult confirms them,
  and every attempt logged.
- Invented sample household and sample lab fixtures.
- Privacy and secret-scanning gates for the public repository.
