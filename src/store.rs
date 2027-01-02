//! The embedded database: one SQLite file per install (D7, D21).
//!
//! Layouts, screen profiles and audiences are stored as JSON data, not as code or columns, so a
//! layout can change without a schema change (D12). Every write goes through a transaction and
//! leaves a row in the append-only `events` table, the event log that later rules, engagement and
//! agents read (D22).

use crate::capability::{Binding, Capability};
use crate::fixture::{self, Fixture, Role};
use crate::pack::Installed;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub mod chores;
pub mod household;
pub mod ledger;
pub mod notes;
pub mod pins;
pub mod practice;
pub mod rewards;
pub mod sprints;
pub mod timers;
pub mod updates;
pub use household::ReplacePlan;

/// The schema version this build writes: the number of migrations in [`MIGRATIONS`].
const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// The schema version this build writes (and the newest it reads).
pub fn schema_version() -> i64 {
    SCHEMA_VERSION
}

/// The database file's name inside the data directory.
pub const DB_FILE: &str = "den-dash.db";

/// Make the data directory and the database file private to this user, and return the database
/// path. It holds everyone's details, so on Unix the directory must end up `0700` and the database
/// (with SQLite's `-wal` and `-shm` files) `0600`, whether or not they existed before: an existing
/// directory or file with group or other access is tightened, and if that isn't possible (say it
/// belongs to another user) this refuses rather than start with readable data.
pub fn prepare_data_dir(dir: &Path) -> std::io::Result<PathBuf> {
    let db = dir.join(DB_FILE);
    #[cfg(unix)]
    {
        use std::fs::{DirBuilder, OpenOptions, Permissions};
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        restrict(dir, 0o700)?;
        // Create the database owner-only, so SQLite never makes it with the process's umask.
        // SQLite gives its -wal and -shm files the database file's mode.
        if !db.exists() {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&db)?;
        }
        for path in [
            db.clone(),
            dir.join(format!("{DB_FILE}-wal")),
            dir.join(format!("{DB_FILE}-shm")),
        ] {
            if path.exists() {
                restrict(&path, 0o600)?;
            }
        }

        fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
            let current = std::fs::metadata(path)?.permissions().mode() & 0o777;
            if current & 0o077 != 0 {
                std::fs::set_permissions(path, Permissions::from_mode(mode)).map_err(|e| {
                    std::io::Error::new(
                        e.kind(),
                        format!(
                            "{} is readable by other users ({current:o}) and could not be made \
                             private: {e}",
                            path.display()
                        ),
                    )
                })?;
                tracing::warn!("made {} private ({current:o} -> {mode:o})", path.display());
            }
            Ok(())
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)?;
    }
    Ok(db)
}

const SCHEMA_V1: &str = r#"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE places (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL
);
-- Actors (D17): people, and service actors such as agents and robots.
CREATE TABLE people (
    id   TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('adult', 'child', 'guest', 'service')),
    kind TEXT CHECK (kind IN ('agent', 'robot')),
    CHECK ((role = 'service') = (kind IS NOT NULL))
);
-- Displays (D32). profile and audience are JSON.
CREATE TABLE displays (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    place      TEXT NOT NULL REFERENCES places (id),
    purpose    TEXT NOT NULL DEFAULT '',
    home_scene TEXT NOT NULL,
    safe_mode  INTEGER NOT NULL DEFAULT 0,
    profile    TEXT NOT NULL,
    audience   TEXT NOT NULL
);
-- Scenes (D33). layout is JSON: {"grid": {...}, "cards": [...]} (D12).
CREATE TABLE scenes (
    display  TEXT NOT NULL REFERENCES displays (id),
    id       TEXT NOT NULL,
    name     TEXT NOT NULL,
    position INTEGER NOT NULL,
    layout   TEXT NOT NULL,
    PRIMARY KEY (display, id)
);
CREATE TABLE lists (
    id    TEXT PRIMARY KEY,
    name  TEXT NOT NULL,
    items TEXT NOT NULL
);
CREATE TABLE machines (
    id       TEXT PRIMARY KEY,
    hostname TEXT NOT NULL,
    address  TEXT NOT NULL,
    role     TEXT NOT NULL
);
-- The event log: append-only, one row per write, with who did it.
CREATE TABLE events (
    seq     INTEGER PRIMARY KEY AUTOINCREMENT,
    at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    actor   TEXT NOT NULL,
    action  TEXT NOT NULL,
    subject TEXT NOT NULL,
    detail  TEXT NOT NULL DEFAULT '{}'
);
CREATE TRIGGER events_append_only_update BEFORE UPDATE ON events
    BEGIN SELECT RAISE(ABORT, 'the event log is append-only'); END;
CREATE TRIGGER events_append_only_delete BEFORE DELETE ON events
    BEGIN SELECT RAISE(ABORT, 'the event log is append-only'); END;
"#;

/// Version 2: installed packs (D5). The theme in use is `meta.active_theme`, and `meta.packs_rev`
/// changes whenever packs or the theme do, so a running server knows to reload them.
const SCHEMA_V2: &str = r#"
CREATE TABLE packs (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    version      TEXT NOT NULL,
    source_url   TEXT NOT NULL,
    commit_id    TEXT NOT NULL,
    manifest     TEXT NOT NULL,
    installed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
"#;

/// Version 3: capability bindings (D14), and the admin's sign-in codes and sessions. Codes and
/// session tokens are stored only as SHA-256 hashes.
const SCHEMA_V3: &str = r#"
CREATE TABLE bindings (
    id         TEXT PRIMARY KEY,
    capability TEXT NOT NULL,
    provider   TEXT NOT NULL,
    label      TEXT NOT NULL,
    settings   TEXT NOT NULL DEFAULT '{}',
    is_default INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX bindings_one_default ON bindings (capability) WHERE is_default = 1;
CREATE TABLE admin_codes (
    hash       TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
CREATE TABLE admin_sessions (
    hash       TEXT PRIMARY KEY,
    expires_at INTEGER NOT NULL
);
"#;

/// Version 4: which of a binding's settings were saved as secrets (a JSON list of keys), so they
/// stay hidden if a provider's manifest later stops declaring them secret.
const SCHEMA_V4: &str = r#"
ALTER TABLE bindings ADD COLUMN secret_keys TEXT NOT NULL DEFAULT '[]';
"#;

/// The numbered schema migrations, applied in order from a database's `user_version`.
/// Version 5: intents (D44). Grants per role or person (intent patterns), the roles whose grants
/// an admin has set (so an empty set means "nothing", not "the defaults"), the admin's sensitivity
/// overrides, and proposals waiting for an adult.
const SCHEMA_V5: &str = r#"
CREATE TABLE grants (
    subject TEXT NOT NULL,
    pattern TEXT NOT NULL,
    PRIMARY KEY (subject, pattern)
);
CREATE TABLE grant_roles_set (
    role TEXT PRIMARY KEY
);
CREATE TABLE intent_policy (
    intent    TEXT PRIMARY KEY,
    sensitive INTEGER NOT NULL
);
CREATE TABLE proposals (
    id          TEXT PRIMARY KEY,
    intent      TEXT NOT NULL,
    binding     TEXT,
    params      TEXT NOT NULL,
    proposed_by TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL,
    status      TEXT NOT NULL CHECK (status IN ('proposed', 'confirmed', 'declined')),
    decided_by  TEXT,
    decided_at  INTEGER
);
"#;

/// Version 6: displays for real (D32 to D37).
/// - `display_pairings`: codes shown on unpaired screens, stored hashed with the hash of the
///   browser's pairing token; an admin's approval marks one, and the screen claims it once.
/// - `display_devices`: paired screens, by the hash of their device token, with how long an
///   unlock by PIN lasts.
/// - `displays.pin`: the safe-mode PIN as an Argon2id PHC string; `displays.rules`: the scene
///   rules (D34) as JSON.
/// - `bindings.audience`: the roles that may see a binding's data (D37), as a JSON list; NULL
///   means the capability's default.
const SCHEMA_V6: &str = r#"
CREATE TABLE display_pairings (
    code_hash    TEXT PRIMARY KEY,
    request_hash TEXT NOT NULL UNIQUE,
    display      TEXT NOT NULL REFERENCES displays (id),
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    approved_at  INTEGER
);
CREATE TABLE display_devices (
    token_hash     TEXT PRIMARY KEY,
    display        TEXT NOT NULL REFERENCES displays (id),
    paired_at      INTEGER NOT NULL,
    unlocked_until INTEGER NOT NULL DEFAULT 0
);
ALTER TABLE displays ADD COLUMN pin TEXT;
ALTER TABLE displays ADD COLUMN rules TEXT NOT NULL DEFAULT '[]';
ALTER TABLE bindings ADD COLUMN audience TEXT;
"#;

/// Version 7: the ledger (D16). Postings are append-only, like the event log: a correction is
/// another posting. `ledger_matched` remembers which rule has proposed for which event, so each
/// proposes once; the cursor over the event log is `meta.ledger_cursor`.
const SCHEMA_V7: &str = r#"
CREATE TABLE ledger_entries (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    person      TEXT NOT NULL,
    unit        TEXT NOT NULL,
    amount      INTEGER NOT NULL CHECK (amount != 0),
    memo        TEXT NOT NULL DEFAULT '',
    rule        TEXT,
    event       INTEGER,
    proposal    TEXT,
    approved_by TEXT NOT NULL
);
CREATE INDEX ledger_entries_person ON ledger_entries (person, unit);
CREATE TRIGGER ledger_entries_append_only_update BEFORE UPDATE ON ledger_entries
    BEGIN SELECT RAISE(ABORT, 'ledger postings are append-only'); END;
CREATE TRIGGER ledger_entries_append_only_delete BEFORE DELETE ON ledger_entries
    BEGIN SELECT RAISE(ABORT, 'ledger postings are append-only'); END;
CREATE TABLE ledger_matched (
    rule  TEXT NOT NULL,
    event INTEGER NOT NULL,
    at    INTEGER NOT NULL,
    PRIMARY KEY (rule, event)
);
-- Rules see only what happens from now on: an install upgraded to this version, or a pack added
-- later, never sweeps the history already in the log.
INSERT OR REPLACE INTO meta (key, value)
    SELECT 'ledger_cursor', CAST(COALESCE(MAX(seq), 0) AS TEXT) FROM events;
"#;

/// Version 8: tokens for service actors (D17, D18): agents and robots reaching the MCP server.
/// Each token belongs to a service actor (a person with role `service`) and, when it acts for
/// someone, to that person too. Stored by the hash of the token; `revoked_at` set ends it.
const SCHEMA_V8: &str = r#"
CREATE TABLE agent_tokens (
    id         TEXT PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    person     TEXT NOT NULL,
    for_person TEXT,
    label      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    revoked_at INTEGER
);
"#;

/// Version 9: the display a proposal was asked for on (ruling 2026-12-07): an assistant's
/// sensitive proposal made while it answered a display's question may be confirmed there, with
/// that display's PIN. Null for every other proposal (Settings only, as before).
const SCHEMA_V9: &str = r#"
ALTER TABLE proposals ADD COLUMN display TEXT;
"#;

/// Version 10: telling a display's paired screens apart on Settings → Displays. When each was
/// last seen (written at most once a minute), and what it is in a few fixed words ("Chromium on
/// Linux (ARM)"), never the raw user agent. Both are unknown for a screen paired before.
const SCHEMA_V10: &str = r#"
ALTER TABLE display_devices ADD COLUMN last_seen INTEGER;
ALTER TABLE display_devices ADD COLUMN kind TEXT;
"#;

/// Version 11: timers Den Dash keeps itself (`timers.start` by name and duration). A running
/// timer has `ends_at`; a paused one has `remaining_seconds` instead. One is done once `ends_at`
/// has passed, so it ends on time across a restart.
const SCHEMA_V11: &str = r#"
CREATE TABLE timers (
    id                TEXT PRIMARY KEY,
    name              TEXT NOT NULL,
    duration_seconds  INTEGER NOT NULL CHECK (duration_seconds > 0),
    started_at        INTEGER NOT NULL,
    ends_at           INTEGER,
    remaining_seconds INTEGER,
    started_by        TEXT NOT NULL,
    CHECK ((ends_at IS NULL) != (remaining_seconds IS NULL))
);
"#;

/// Version 12: voice keys (D46). A voice system (a satellite's conversation agent) reaches a
/// display's assistant with a key that names that display. Kept by hash; revoked keys stay listed.
const SCHEMA_V12: &str = r#"
CREATE TABLE voice_keys (
    id         TEXT PRIMARY KEY,
    display    TEXT NOT NULL,
    key_hash   TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_used  INTEGER,
    revoked_at INTEGER
);
"#;

/// Version 13: a display's ear (D46): the voice satellite that hears for it, as a `voice`
/// binding and the satellite's id in that binding's data. At most one per display.
const SCHEMA_V13: &str = r#"
CREATE TABLE display_ears (
    display   TEXT PRIMARY KEY,
    binding   TEXT NOT NULL,
    satellite TEXT NOT NULL
);
"#;

/// Version 14: the template a display was started from (`pack/template`), so Settings can add
/// the scenes that template gains later. Unknown for a display made before this, until the admin
/// names it.
const SCHEMA_V14: &str = r#"
ALTER TABLE displays ADD COLUMN template TEXT;
"#;

/// Version 15: photos the household hid ("never show this picture again"), by binding and the
/// photo's id there. Nothing changes in the photo service; Den Dash leaves them out of every card.
const SCHEMA_V15: &str = r#"
CREATE TABLE hidden_photos (
    binding   TEXT NOT NULL,
    photo     TEXT NOT NULL,
    hidden_at INTEGER NOT NULL,
    hidden_by TEXT NOT NULL,
    PRIMARY KEY (binding, photo)
);
"#;

/// Version 16: chores Den Dash keeps itself (ADR 0001, D48), and each day's chore
/// (`store::chores`). A chore repeats once, daily, on weekdays or weekly on its `days` (`mon` to
/// `sun`, comma-separated); `since` is the first day it can be due, in the household's zone. A
/// day's chore is open, done or missed, one row per chore and day.
const SCHEMA_V16: &str = r#"
CREATE TABLE chores (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    repeats    TEXT NOT NULL CHECK (repeats IN ('once', 'daily', 'weekdays', 'weekly')),
    days       TEXT NOT NULL DEFAULT '',
    by_time    TEXT,
    assignee   TEXT,
    paused     INTEGER NOT NULL DEFAULT 0,
    since      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE chore_days (
    chore   TEXT NOT NULL REFERENCES chores (id) ON DELETE CASCADE,
    day     TEXT NOT NULL,
    state   TEXT NOT NULL CHECK (state IN ('open', 'done', 'missed')),
    done_by TEXT,
    done_at INTEGER,
    PRIMARY KEY (chore, day)
);
"#;

/// Version 17: turns on a chore (ADR 0001, step 2). `turns` is the order, person ids
/// comma-separated (empty for a chore without turns), and `turns_from` the first day that order
/// counts from (null: from the chore's first day), so a changed order applies from the next day.
/// Each day's chore records the person whose day it was (`assignee`), so a later change never
/// rewrites history; the days already kept get their chore's assignee. `chore_swaps` holds an
/// adult's swap of one day's turn to another person.
const SCHEMA_V17: &str = r#"
ALTER TABLE chores ADD COLUMN turns TEXT NOT NULL DEFAULT '';
ALTER TABLE chores ADD COLUMN turns_from TEXT;
ALTER TABLE chore_days ADD COLUMN assignee TEXT;
UPDATE chore_days SET assignee = (SELECT c.assignee FROM chores c WHERE c.id = chore_days.chore);
CREATE TABLE chore_swaps (
    chore  TEXT NOT NULL REFERENCES chores (id) ON DELETE CASCADE,
    day    TEXT NOT NULL,
    person TEXT NOT NULL,
    PRIMARY KEY (chore, day)
);
"#;

/// Version 18: a chore's coins (ADR 0001, step 3). `coins` is the whole amount it earns when done
/// (null: none) and `coins_unit` its ledger unit, `pack-id/unit-id`; both or neither.
const SCHEMA_V18: &str = r#"
ALTER TABLE chores ADD COLUMN coins INTEGER;
ALTER TABLE chores ADD COLUMN coins_unit TEXT;
"#;

/// Version 19: one coin proposal per chore and day (D16). `proposals.ledger_key` names the chore
/// and day a rule's `ledger.post` proposal pays for (null for any other proposal); while one with
/// that key waits or was approved, the ledger proposes nothing more for it
/// ([`Store::propose_posting`]).
const SCHEMA_V19: &str = r#"
ALTER TABLE proposals ADD COLUMN ledger_key TEXT;
CREATE INDEX proposals_by_ledger_key ON proposals (ledger_key) WHERE ledger_key IS NOT NULL;
"#;

/// Version 20: where a binding's connection came from. `bindings.connection_from` names the
/// binding whose connection settings (an address, a token) were copied into it when it was made,
/// so Settings can say where its token came from; null when they were typed. A copy, not a
/// reference: the two bindings are independent from then on.
const SCHEMA_V20: &str = r#"
ALTER TABLE bindings ADD COLUMN connection_from TEXT;
"#;

/// Version 21: kiosk keys (ADR 0003). A display's kiosk key lets the kiosk on the Den Dash machine
/// attach its browser again by itself: kept by hash with the uid of the desktop user it was made
/// for, at most one live per display; revoked keys stay listed. A device a kiosk key attached names
/// it (`display_devices.kiosk_key`), so revoking the key unpairs it.
const SCHEMA_V21: &str = r#"
CREATE TABLE kiosk_keys (
    id         TEXT PRIMARY KEY,
    display    TEXT NOT NULL,
    uid        INTEGER NOT NULL,
    key_hash   TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_used  INTEGER,
    revoked_at INTEGER
);
ALTER TABLE display_devices ADD COLUMN kiosk_key TEXT;
"#;

/// Version 22: chores that repeat monthly (D57). `repeats` may be `monthly`, with `month_day` the
/// day of the month it is due (1 to 31; a day past a month's end falls on its last day) or 0 for
/// each month's last day; only a monthly chore has one. SQLite can't change a table's checks, so
/// the three chore tables are rebuilt: their rows are copied aside, the tables dropped (the days
/// and swaps first, so dropping the chores cascades to nothing), made again with the new checks,
/// and the rows copied back as they were.
const SCHEMA_V22: &str = r#"
CREATE TEMP TABLE v22_chores AS SELECT rowid AS old_rowid, * FROM chores;
CREATE TEMP TABLE v22_chore_days AS SELECT * FROM chore_days;
CREATE TEMP TABLE v22_chore_swaps AS SELECT * FROM chore_swaps;
DROP TABLE chore_swaps;
DROP TABLE chore_days;
DROP TABLE chores;
CREATE TABLE chores (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    repeats    TEXT NOT NULL
        CHECK (repeats IN ('once', 'daily', 'weekdays', 'weekly', 'monthly')),
    days       TEXT NOT NULL DEFAULT '',
    by_time    TEXT,
    assignee   TEXT,
    paused     INTEGER NOT NULL DEFAULT 0,
    since      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    turns      TEXT NOT NULL DEFAULT '',
    turns_from TEXT,
    coins      INTEGER,
    coins_unit TEXT,
    month_day  INTEGER CHECK (month_day BETWEEN 0 AND 31),
    CHECK ((repeats = 'monthly') = (month_day IS NOT NULL))
);
CREATE TABLE chore_days (
    chore    TEXT NOT NULL REFERENCES chores (id) ON DELETE CASCADE,
    day      TEXT NOT NULL,
    state    TEXT NOT NULL CHECK (state IN ('open', 'done', 'missed')),
    done_by  TEXT,
    done_at  INTEGER,
    assignee TEXT,
    PRIMARY KEY (chore, day)
);
CREATE TABLE chore_swaps (
    chore  TEXT NOT NULL REFERENCES chores (id) ON DELETE CASCADE,
    day    TEXT NOT NULL,
    person TEXT NOT NULL,
    PRIMARY KEY (chore, day)
);
INSERT INTO chores
    (id, name, repeats, days, by_time, assignee, paused, since, created_at, turns, turns_from,
     coins, coins_unit)
    SELECT id, name, repeats, days, by_time, assignee, paused, since, created_at, turns,
           turns_from, coins, coins_unit
    FROM temp.v22_chores ORDER BY old_rowid;
INSERT INTO chore_days (chore, day, state, done_by, done_at, assignee)
    SELECT chore, day, state, done_by, done_at, assignee FROM temp.v22_chore_days;
INSERT INTO chore_swaps (chore, day, person)
    SELECT chore, day, person FROM temp.v22_chore_swaps;
DROP TABLE temp.v22_chores;
DROP TABLE temp.v22_chore_days;
DROP TABLE temp.v22_chore_swaps;
"#;

// Version 23: a person's birthday (D51), month and day, "MM-DD", with no year. Only for a person
// who isn't a service actor; checked where it is written (store::household).
const SCHEMA_V23: &str = r#"
ALTER TABLE people ADD COLUMN birthday TEXT;
"#;

/// Version 24: each person's own PIN at the wall (D49, ADR 0004). `person_pins` keeps a person's
/// PIN as an Argon2id PHC string, as a display's; it goes with the person. A screen unlocked as a
/// person names them (`display_devices.unlocked_as`); a display-PIN unlock leaves it null.
const SCHEMA_V24: &str = r#"
CREATE TABLE person_pins (
    person   TEXT PRIMARY KEY REFERENCES people (id) ON DELETE CASCADE,
    pin_hash TEXT NOT NULL,
    set_at   INTEGER NOT NULL
);
ALTER TABLE display_devices ADD COLUMN unlocked_as TEXT;
"#;

/// Version 25: what a display in safe mode lets its locked screens do (D59): `everyday` taps, or
/// nothing until the `pin`. A display started from the day-board template moves to everyday, as
/// the template now says; every other display stays as it was, nothing until the PIN.
const SCHEMA_V25: &str = r#"
ALTER TABLE displays ADD COLUMN while_locked TEXT NOT NULL DEFAULT 'pin'
    CHECK (while_locked IN ('everyday', 'pin'));
UPDATE displays SET while_locked = 'everyday' WHERE template = 'day-board/day-board';
"#;

/// Version 26: whether a display shows the household's birthdays (D62). NULL follows its audience
/// (none where guests see it, as #222 did for every display); 1 or 0 is an adult's choice on
/// Settings → Displays. Every display starts as it was: NULL.
const SCHEMA_V26: &str = r#"
ALTER TABLE displays ADD COLUMN show_birthdays INTEGER CHECK (show_birthdays IN (0, 1));
"#;

/// Version 27: the household's own words (D63). A scene an adult renamed in Settings
/// (`named`) keeps its name through a template's update and over the theme's word for it; a
/// ledger unit's name, as the household calls it, over the pack's (`unit_names`).
const SCHEMA_V27: &str = r#"
ALTER TABLE scenes ADD COLUMN named INTEGER NOT NULL DEFAULT 0;
CREATE TABLE unit_names (
    unit TEXT PRIMARY KEY,
    name TEXT NOT NULL
);
"#;

/// Version 28: rewards that spend coins (D50, ADR 0005). A reward has a name, a unit and a price;
/// removing it is soft (`removed_at`), so a request still names a reward that existed. A request
/// holds its price while it waits: `unit`, `price` and `name` are copied from the reward at the
/// ask. It ends spent (with the posting it became), declined, withdrawn or released; a released one
/// says why (`reason`). Times are unix seconds on the store's clock.
const SCHEMA_V28: &str = r#"
CREATE TABLE rewards (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    unit       TEXT NOT NULL,
    price      INTEGER NOT NULL CHECK (price BETWEEN 1 AND 1000000),
    created_at INTEGER NOT NULL,
    removed_at INTEGER
);
CREATE TABLE reward_requests (
    id         INTEGER PRIMARY KEY,
    reward     INTEGER NOT NULL REFERENCES rewards (id),
    person     TEXT NOT NULL,
    unit       TEXT NOT NULL,
    price      INTEGER NOT NULL CHECK (price BETWEEN 1 AND 1000000),
    name       TEXT NOT NULL,
    asked_at   INTEGER NOT NULL,
    display    TEXT,
    state      TEXT NOT NULL DEFAULT 'waiting'
        CHECK (state IN ('waiting', 'spent', 'declined', 'withdrawn', 'released')),
    decided_by TEXT,
    decided_at INTEGER,
    posting    INTEGER,
    reason     TEXT CHECK (reason IN ('expired', 'reward_removed', 'person_removed')),
    CHECK ((state = 'released') = (reason IS NOT NULL)),
    CHECK ((state = 'spent') = (posting IS NOT NULL))
);
CREATE INDEX reward_requests_waiting ON reward_requests (person, unit) WHERE state = 'waiting';
"#;

/// Version 29 (D50): whether a display shows the rewards card's rewards (`NULL`: as its audience
/// says, not where guests see it).
const SCHEMA_V29: &str = r#"
ALTER TABLE displays ADD COLUMN show_rewards INTEGER CHECK (show_rewards IN (0, 1));
"#;

/// Version 30 (D53, ADR 0006): the notes Den Dash keeps. A sketch for each sketch card, as strokes
/// (JSON), with what its last Clear took while Undo lasts; typed notes to one person, `private` or
/// not, and where one was dismissed (whose Undo that is); and whether a display shows typed notes
/// (`NULL`: as its audience says, not where guests see it).
const SCHEMA_V30: &str = r#"
CREATE TABLE sketches (
    display    TEXT NOT NULL REFERENCES displays (id) ON DELETE CASCADE,
    card       TEXT NOT NULL,
    strokes    TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    cleared    TEXT,
    cleared_at INTEGER,
    PRIMARY KEY (display, card)
);
CREATE TABLE notes (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    person       TEXT NOT NULL,
    written_by   TEXT NOT NULL,
    text         TEXT NOT NULL,
    written_at   INTEGER NOT NULL,
    private      INTEGER NOT NULL CHECK (private IN (0, 1)),
    dismissed_at INTEGER,
    dismissed_on TEXT
);
ALTER TABLE displays ADD COLUMN show_notes INTEGER CHECK (show_notes IN (0, 1));
"#;

/// Version 31 (D54, ADR 0007): clean-up sprints, one at a time. What was done in one is in the event
/// log; `after_event` is the last event before it.
const SCHEMA_V31: &str = r#"
CREATE TABLE sprints (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at  INTEGER NOT NULL,
    ends_at     INTEGER NOT NULL,
    ended_at    INTEGER,
    end_reason  TEXT CHECK (end_reason IN ('time', 'stopped', 'restored')),
    after_event INTEGER NOT NULL
);
"#;

/// Version 32 (D55, ADR 0008): practice decks, which box each person has each item in and when it is
/// due, and their reviews.
const SCHEMA_V32: &str = r#"
CREATE TABLE practice_decks (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    people      TEXT,
    per_day     INTEGER NOT NULL,
    new_per_day INTEGER NOT NULL,
    items       TEXT NOT NULL,
    next_item   INTEGER NOT NULL
);
CREATE TABLE practice_state (
    person TEXT NOT NULL,
    deck   INTEGER NOT NULL,
    item   INTEGER NOT NULL,
    box    INTEGER NOT NULL,
    due    TEXT NOT NULL,
    PRIMARY KEY (person, deck, item)
);
CREATE TABLE practice_reviews (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    person     TEXT NOT NULL,
    deck       INTEGER NOT NULL,
    item       INTEGER NOT NULL,
    day        TEXT NOT NULL,
    at         INTEGER NOT NULL,
    display    TEXT NOT NULL,
    knew       INTEGER NOT NULL,
    box_before INTEGER,
    due_before TEXT
);
CREATE INDEX practice_reviews_day ON practice_reviews (person, deck, day);
"#;

/// Version 33 (D54, ADR 0007): who started a sprint, as fields (JSON), so what the house does later in
/// it is held to what they may do then; and which of its moments the house has marked already.
const SCHEMA_V33: &str = r#"
ALTER TABLE sprints ADD COLUMN started_by TEXT;
ALTER TABLE sprints ADD COLUMN marked INTEGER NOT NULL DEFAULT 0;
"#;

const MIGRATIONS: [&str; 33] = [
    SCHEMA_V1, SCHEMA_V2, SCHEMA_V3, SCHEMA_V4, SCHEMA_V5, SCHEMA_V6, SCHEMA_V7, SCHEMA_V8,
    SCHEMA_V9, SCHEMA_V10, SCHEMA_V11, SCHEMA_V12, SCHEMA_V13, SCHEMA_V14, SCHEMA_V15, SCHEMA_V16,
    SCHEMA_V17, SCHEMA_V18, SCHEMA_V19, SCHEMA_V20, SCHEMA_V21, SCHEMA_V22, SCHEMA_V23, SCHEMA_V24,
    SCHEMA_V25, SCHEMA_V26, SCHEMA_V27, SCHEMA_V28, SCHEMA_V29, SCHEMA_V30, SCHEMA_V31, SCHEMA_V32,
    SCHEMA_V33,
];

/// The most pairing codes one display may have waiting at once; past that, no new ones until one
/// is used or expires.
pub const MAX_PAIRINGS_PER_DISPLAY: i64 = 5;

pub struct Store {
    conn: Mutex<Connection>,
    /// A fixed moment Den Dash takes for now (`DEN_DASH_NOW`, for screenshots and demos of a
    /// sample); the real clock when unset. See [`Store::now`].
    clock: Mutex<Option<jiff::Timestamp>>,
}

#[derive(Debug)]
pub enum StoreError {
    /// First-run setup has already been done; the install can't be set up twice.
    AlreadySetUp,
    Invalid(String),
    /// Refused for a reason with a fixed code (rewards, ADR 0005): the code is for the log, the
    /// words for the page or screen that asked.
    Refused(rewards::Refused),
    Db(rusqlite::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::AlreadySetUp => write!(f, "this install is already set up"),
            StoreError::Invalid(msg) => write!(f, "{msg}"),
            StoreError::Refused(r) => write!(f, "{}", r.message),
            StoreError::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Db(e)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        StoreError::Invalid(e.to_string())
    }
}

type Result<T> = std::result::Result<T, StoreError>;

/// Where a screen's pairing stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pairing {
    /// No waiting pairing matches this screen's token and code (or it expired).
    Unknown,
    Waiting,
    /// An admin approved it; the screen may claim it.
    Approved,
}

/// A paired screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub display: String,
    /// Unlocked by PIN right now (D37).
    pub unlocked: bool,
    /// Who it is unlocked as right now, when a person's own PIN unlocked it (D49); `None` for the
    /// display's PIN, or when it isn't unlocked.
    pub unlocked_as: Option<String>,
    /// While unlocked, how many seconds the unlock has left (0 when locked), on the server's clock,
    /// so a screen can say how long it stays unlocked whatever its own clock says.
    pub unlocked_secs_left: i64,
}

/// One paired screen, as Settings → Displays lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    /// A handle for forgetting it (not its token).
    pub id: i64,
    pub paired_at: i64,
    /// Unknown for a screen not seen since this was recorded (version 10).
    pub last_seen: Option<i64>,
    /// What it is, in a few fixed words; unknown likewise.
    pub kind: Option<String>,
}

/// A person's birthday (D51), for the displays' calendar cards: never in the APIs' `PersonRow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Birthday {
    pub id: String,
    pub name: String,
    pub role: String,
    /// "MM-DD".
    pub birthday: String,
}

#[derive(Debug, Serialize)]
pub struct PersonRow {
    pub id: String,
    pub name: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PlaceRow {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct DisplaySummary {
    pub id: String,
    pub name: String,
    pub place: String,
    pub purpose: String,
    pub home_scene: String,
    pub scenes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct DisplayView {
    pub id: String,
    pub name: String,
    pub place: String,
    pub purpose: String,
    pub home_scene: String,
    pub safe_mode: bool,
    /// What its locked screens may do in safe mode (D59).
    pub while_locked: fixture::WhileLocked,
    /// Whether it shows the household's birthdays (D62); `None` follows its audience.
    pub show_birthdays: Option<bool>,
    /// Whether its rewards card shows the rewards (D50); `None` follows its audience.
    pub show_rewards: Option<bool>,
    /// Whether its notes card shows typed notes (D53); `None` follows its audience.
    pub show_notes: Option<bool>,
    pub profile: fixture::Profile,
    pub audience: fixture::Audience,
    pub scenes: Vec<SceneView>,
    /// Who the requesting screen is unlocked as (D49), when a request's handler set it: the person
    /// a card's own panel (the rewards card's, D50) is drawn for. Never from the store itself.
    #[serde(skip)]
    pub viewer: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SceneView {
    pub id: String,
    pub name: String,
    /// Named by an adult in Settings (D63): the name stays through a template's update, and the
    /// theme's word for the scene doesn't replace it.
    pub named: bool,
    pub layout: Layout,
}

/// A scene's layout as stored: the grid and the cards placed on it.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Layout {
    pub grid: fixture::Grid,
    pub cards: Vec<fixture::Card>,
    /// Drawn dark and dim: a night scene (see fixture::Scene).
    #[serde(default)]
    pub dim: bool,
}

#[derive(Debug, Serialize)]
pub struct ListView {
    pub id: String,
    pub name: String,
    pub items: Vec<fixture::ListItem>,
}

#[derive(Debug, Serialize)]
pub struct EventRow {
    pub seq: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub subject: String,
}

impl Store {
    /// Open (or create) the database at `path` and bring its schema up to date.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    /// An in-memory database, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if !(0..=SCHEMA_VERSION).contains(&version) {
            return Err(StoreError::Invalid(format!(
                "the database has schema version {version}, newer than this build understands \
                 ({SCHEMA_VERSION}); use a newer Den Dash"
            )));
        }
        if version < SCHEMA_VERSION {
            // All pending migrations in one transaction: an upgrade either completes or leaves
            // the database as it was.
            let pending: String = MIGRATIONS[version as usize..].concat();
            conn.execute_batch(&format!(
                "BEGIN; {pending} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
            ))?;
        }
        // The fixed moment, where the event log's SQL can read it (empty: the real clock).
        conn.execute_batch("CREATE TEMP TABLE fixed_clock (at TEXT NOT NULL);")?;
        Ok(Self {
            conn: Mutex::new(conn),
            clock: Mutex::new(None),
        })
    }

    /// Take `at` for now from here on, whatever the real clock says (`DEN_DASH_NOW`): the cards,
    /// ticks, timers, chores and their days, and the times the event log records all follow it.
    /// The clock stands still at `at`.
    pub fn fix_clock(&self, at: jiff::Timestamp) -> Result<()> {
        let conn = self.conn();
        conn.execute("DELETE FROM temp.fixed_clock", [])?;
        conn.execute(
            "INSERT INTO temp.fixed_clock (at) \
             VALUES (strftime('%Y-%m-%dT%H:%M:%fZ', ?1, 'unixepoch'))",
            params![at.as_millisecond() as f64 / 1000.0],
        )?;
        *self.clock.lock().unwrap_or_else(|p| p.into_inner()) = Some(at);
        Ok(())
    }

    /// Now, as Den Dash takes it: the fixed moment when one is set ([`Store::fix_clock`]), the
    /// real clock otherwise.
    pub fn now(&self) -> jiff::Timestamp {
        self.clock
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .unwrap_or_else(jiff::Timestamp::now)
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock doesn't corrupt SQLite (every write is a transaction), so a
        // poisoned lock is still safe to use.
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A trivial query, for the readiness check.
    pub fn ping(&self) -> Result<()> {
        self.conn().query_row("SELECT 1", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn is_set_up(&self) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM meta WHERE key = 'setup_complete'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// First-run setup from a fixture (a sample, or a file given with `--fixture`).
    pub fn install_fixture(&self, f: &Fixture, actor: &str) -> Result<()> {
        f.validate().map_err(StoreError::Invalid)?;
        // The day its chores start: today in the household's zone (before the connection is held).
        let today = self.now().to_zoned(crate::zone::household(self)?.tz).date();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if setup_done(&tx)? {
            return Err(StoreError::AlreadySetUp);
        }
        for p in &f.places {
            tx.execute(
                "INSERT INTO places (id, name) VALUES (?1, ?2)",
                params![p.id, p.name],
            )?;
        }
        for p in &f.people {
            tx.execute(
                "INSERT INTO people (id, name, role, kind, birthday) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    p.id,
                    p.name,
                    p.role.as_str(),
                    p.kind.map(|k| k.as_str()),
                    p.birthday
                ],
            )?;
        }
        for d in &f.displays {
            insert_display(&tx, d)?;
        }
        for l in &f.lists {
            tx.execute(
                "INSERT INTO lists (id, name, items) VALUES (?1, ?2, ?3)",
                params![l.id, l.name, serde_json::to_string(&l.items)?],
            )?;
        }
        for m in &f.machines {
            tx.execute(
                "INSERT INTO machines (id, hostname, address, role) VALUES (?1, ?2, ?3, ?4)",
                params![m.id, m.hostname, m.address, m.role],
            )?;
        }
        for c in &f.chores {
            let days: Vec<jiff::civil::Weekday> =
                c.days.iter().filter_map(|d| chores::weekday(d)).collect();
            let turns: Vec<&str> = c.turns.iter().map(String::as_str).collect();
            chores::insert(
                &tx,
                &chores::NewChore {
                    id: Some(&c.id),
                    name: &c.name,
                    // Checked with the file (fixture::Fixture::validate).
                    repeats: c.repeats().unwrap_or(chores::Repeats::Once),
                    days: &days,
                    by: c.by.as_deref(),
                    assignee: c.assignee.as_deref(),
                    turns: &turns,
                    coins: c.coins.map(|amount| chores::Coins {
                        amount,
                        unit: c
                            .unit
                            .clone()
                            .unwrap_or_else(|| chores::DEFAULT_UNIT.to_string()),
                    }),
                    paused: c.paused,
                    since: today,
                },
                actor,
            )?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('install_name', ?1), ('setup_complete', ?2)",
            params![f.name, f.id],
        )?;
        log_event(
            &tx,
            actor,
            "setup.fixture",
            &f.id,
            &serde_json::json!({ "kind": f.kind }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// First-run setup with no sample data: just the first adult, who will administer the install.
    pub fn install_empty(&self, install_name: &str, first_adult: &str, actor: &str) -> Result<()> {
        let install_name = install_name.trim();
        let first_adult = first_adult.trim();
        if install_name.is_empty() || first_adult.is_empty() {
            return Err(StoreError::Invalid(
                "a name for the install and for the first adult are required".into(),
            ));
        }
        if install_name.chars().count() > 80 || first_adult.chars().count() > 80 {
            return Err(StoreError::Invalid(
                "names are limited to 80 characters".into(),
            ));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if setup_done(&tx)? {
            return Err(StoreError::AlreadySetUp);
        }
        tx.execute(
            "INSERT INTO people (id, name, role, kind) VALUES ('person-1', ?1, ?2, NULL)",
            params![first_adult, Role::Adult.as_str()],
        )?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('install_name', ?1), ('setup_complete', 'empty')",
            params![install_name],
        )?;
        log_event(
            &tx,
            actor,
            "setup.empty",
            "person-1",
            &serde_json::json!({}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn install_name(&self) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM meta WHERE key = 'install_name'",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The household's time zone as the admin chose it (an IANA name), if they have; see
    /// [`crate::zone::household`] for the zone in use.
    pub fn time_zone(&self) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM meta WHERE key = 'time_zone'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Where new calendar events go (Settings): a binding and one of its calendars.
    pub fn event_calendar(&self) -> Result<Option<(String, String)>> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT value FROM meta WHERE key = 'event_calendar'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|r| {
            let v: serde_json::Value = serde_json::from_str(&r).ok()?;
            Some((
                v["binding"].as_str()?.to_string(),
                v["calendar"].as_str()?.to_string(),
            ))
        }))
    }

    /// Choose where new calendar events go (checked by the caller), or none with `None`.
    pub fn set_event_calendar(&self, to: Option<(&str, &str)>, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        match to {
            Some((b, c)) => tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('event_calendar', ?1)",
                [serde_json::json!({ "binding": b, "calendar": c }).to_string()],
            )?,
            None => tx.execute("DELETE FROM meta WHERE key = 'event_calendar'", [])?,
        };
        log_event(
            &tx,
            actor,
            "settings.event_calendar",
            to.map(|(b, _)| b).unwrap_or(""),
            &serde_json::json!({ "calendar": to.map(|(_, c)| c) }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Choose the household's time zone (already checked by the caller), or go back to the
    /// machine's with `None`.
    pub fn set_time_zone(&self, name: Option<&str>, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        match name {
            Some(n) => tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('time_zone', ?1)",
                [n],
            )?,
            None => tx.execute("DELETE FROM meta WHERE key = 'time_zone'", [])?,
        };
        log_event(
            &tx,
            actor,
            "household.time_zone_set",
            "household",
            &serde_json::json!({ "time_zone": name }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn people(&self) -> Result<Vec<PersonRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, name, role, kind FROM people ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok(PersonRow {
                id: r.get(0)?,
                name: r.get(1)?,
                role: r.get(2)?,
                kind: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn person(&self, id: &str) -> Result<Option<PersonRow>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, role, kind FROM people WHERE id = ?1",
                [id],
                |r| {
                    Ok(PersonRow {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        role: r.get(2)?,
                        kind: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Write one event to the log.
    pub fn log(
        &self,
        actor: &str,
        action: &str,
        subject: &str,
        detail: &serde_json::Value,
    ) -> Result<()> {
        log_event(&self.conn(), actor, action, subject, detail)
    }

    // --- intents (D44) ----------------------------------------------------------------------------

    /// The grant patterns stored for a subject (`role:<role>` or `person:<id>`).
    pub fn grants(&self, subject: &str) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT pattern FROM grants WHERE subject = ?1 ORDER BY pattern")?;
        let rows = stmt.query_map([subject], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Whether an admin has set a role's grants (then they replace the role's defaults, even if
    /// empty).
    pub fn role_grants_set(&self, role: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM grant_roles_set WHERE role = ?1",
                [role],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Replace a subject's grants, and log it. The caller checks the patterns.
    pub fn set_grants(&self, subject: &str, patterns: &[String], actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM grants WHERE subject = ?1", [subject])?;
        for p in patterns {
            tx.execute(
                "INSERT OR IGNORE INTO grants (subject, pattern) VALUES (?1, ?2)",
                params![subject, p],
            )?;
        }
        if let Some(role) = subject.strip_prefix("role:") {
            tx.execute(
                "INSERT OR IGNORE INTO grant_roles_set (role) VALUES (?1)",
                [role],
            )?;
        }
        log_event(
            &tx,
            actor,
            "grants.changed",
            subject,
            &serde_json::json!({ "patterns": patterns }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The admin's sensitivity setting for an intent, if any.
    pub fn intent_sensitivity(&self, intent: &str) -> Result<Option<bool>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT sensitive FROM intent_policy WHERE intent = ?1",
                [intent],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Set (or, with `None`, clear back to the default) whether an intent is sensitive, and log it.
    pub fn set_intent_sensitivity(
        &self,
        intent: &str,
        sensitive: Option<bool>,
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        match sensitive {
            Some(v) => tx.execute(
                "INSERT OR REPLACE INTO intent_policy (intent, sensitive) VALUES (?1, ?2)",
                params![intent, v],
            )?,
            None => tx.execute("DELETE FROM intent_policy WHERE intent = ?1", [intent])?,
        };
        log_event(
            &tx,
            actor,
            "intents.sensitivity_set",
            intent,
            &serde_json::json!({ "sensitive": sensitive }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Record a proposal for a sensitive intent, and log it. Returns when it expires.
    pub fn add_proposal(
        &self,
        id: &str,
        intent: &str,
        binding: Option<&str>,
        params: &serde_json::Map<String, serde_json::Value>,
        proposed_by: &str,
        ttl_secs: i64,
    ) -> Result<i64> {
        let now = now_unix();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO proposals (id, intent, binding, params, proposed_by, created_at, expires_at, status) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'proposed')",
            params![
                id,
                intent,
                binding,
                serde_json::Value::Object(params.clone()).to_string(),
                proposed_by,
                now,
                now + ttl_secs
            ],
        )?;
        log_event(
            &tx,
            proposed_by,
            "intent.proposed",
            intent,
            &serde_json::json!({ "proposal": id, "binding": binding }),
        )?;
        tx.commit()?;
        Ok(now + ttl_secs)
    }

    /// Record a proposal, unless the same one is already waiting: the same proposer, intent,
    /// binding, parameters and asking display, not decided and not expired. Then that one's id and
    /// expiry come back, with `true`, and nothing new is made (an assistant that retries a sensitive
    /// call doesn't pile up copies for an adult to wade through). Checked and written in one
    /// transaction, so two retries at once make one proposal.
    #[allow(clippy::too_many_arguments)]
    pub fn add_proposal_once(
        &self,
        id: &str,
        intent: &str,
        binding: Option<&str>,
        params: &serde_json::Map<String, serde_json::Value>,
        proposed_by: &str,
        ttl_secs: i64,
        display: Option<&str>,
        at: Option<(&str, &str)>,
    ) -> Result<(String, i64, bool)> {
        let now = now_unix();
        let params = serde_json::Value::Object(params.clone()).to_string();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let waiting: Option<(String, i64)> = tx
            .query_row(
                "SELECT id, expires_at FROM proposals WHERE status = 'proposed' AND expires_at > ?1 \
                 AND proposed_by = ?2 AND intent = ?3 AND binding IS ?4 AND params = ?5 AND display IS ?6 \
                 ORDER BY created_at LIMIT 1",
                params![now, proposed_by, intent, binding, params, display],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((first, expires_at)) = waiting {
            log_event(
                &tx,
                proposed_by,
                "intent.already_proposed",
                intent,
                &serde_json::json!({ "proposal": first }),
            )?;
            tx.commit()?;
            return Ok((first, expires_at, true));
        }
        tx.execute(
            "INSERT INTO proposals (id, intent, binding, params, proposed_by, created_at, expires_at, status, display) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'proposed', ?8)",
            params![id, intent, binding, params, proposed_by, now, now + ttl_secs, display],
        )?;
        log_event(
            &tx,
            proposed_by,
            "intent.proposed",
            intent,
            &match at {
                // A person at a display (D49): who, and where, as fields.
                Some((d, p)) => serde_json::json!({
                    "proposal": id, "binding": binding, "display": d, "person": p,
                }),
                None => serde_json::json!({ "proposal": id, "binding": binding }),
            },
        )?;
        tx.commit()?;
        Ok((id.to_string(), now + ttl_secs, false))
    }

    /// Decide a waiting proposal, once: true marks it confirmed, false declined. `None` if it is
    /// not waiting (decided already, expired, or unknown). Logged.
    pub fn claim_proposal(&self, id: &str, confirm: bool, by: &str) -> Result<Option<Proposal>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE proposals SET status = ?2, decided_by = ?3, decided_at = ?4 \
             WHERE id = ?1 AND status = 'proposed' AND expires_at > ?4",
            params![
                id,
                if confirm { "confirmed" } else { "declined" },
                by,
                now_unix()
            ],
        )?;
        if changed != 1 {
            return Ok(None);
        }
        let p = tx.query_row(
            "SELECT id, intent, binding, params, proposed_by, expires_at, status FROM proposals WHERE id = ?1",
            [id],
            proposal_row,
        )??;
        log_event(
            &tx,
            by,
            if confirm {
                "intent.confirmed"
            } else {
                "intent.declined"
            },
            &p.intent,
            &serde_json::json!({ "proposal": id, "proposed_by": p.proposed_by }),
        )?;
        tx.commit()?;
        Ok(Some(p))
    }

    /// Say that proposal `id` was asked for on `display` (an assistant answering its question).
    pub fn set_proposal_display(&self, id: &str, display: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE proposals SET display = ?2 WHERE id = ?1",
            params![id, display],
        )?;
        Ok(())
    }

    /// The display proposal `id` was asked for on, if any.
    pub fn proposal_display(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT display FROM proposals WHERE id = ?1", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten())
    }

    /// Proposals still waiting for an adult, oldest first.
    pub fn waiting_proposals(&self) -> Result<Vec<Proposal>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, intent, binding, params, proposed_by, expires_at, status FROM proposals \
             WHERE status = 'proposed' AND expires_at > ?1 ORDER BY created_at",
        )?;
        let rows = stmt.query_map([now_unix()], proposal_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .collect()
    }

    /// How many proposals asked for on display `display` still wait for an adult (D59's cap).
    pub fn waiting_proposals_on(&self, display: &str) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT count(*) FROM proposals WHERE display = ?1 AND status = 'proposed' AND expires_at > ?2",
            params![display, now_unix()],
            |r| r.get(0),
        )?)
    }

    /// One proposal, whatever its state. A proposal still marked `proposed` past its expiry comes
    /// back as `expired`.
    pub fn proposal(&self, id: &str) -> Result<Option<Proposal>> {
        let found = self
            .conn()
            .query_row(
                "SELECT id, intent, binding, params, proposed_by, expires_at, status FROM proposals \
                 WHERE id = ?1",
                [id],
                proposal_row,
            )
            .optional()?;
        let Some(p) = found.transpose()? else {
            return Ok(None);
        };
        Ok(Some(
            if p.status == "proposed" && p.expires_at <= now_unix() {
                Proposal {
                    status: "expired".into(),
                    ..p
                }
            } else {
                p
            },
        ))
    }

    pub fn places(&self) -> Result<Vec<PlaceRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, name FROM places ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok(PlaceRow {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn displays(&self) -> Result<Vec<DisplaySummary>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT id, name, place, purpose, home_scene FROM displays ORDER BY rowid")?;
        let mut out: Vec<DisplaySummary> = stmt
            .query_map([], |r| {
                Ok(DisplaySummary {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    place: r.get(2)?,
                    purpose: r.get(3)?,
                    home_scene: r.get(4)?,
                    scenes: Vec::new(),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut scenes =
            conn.prepare("SELECT id FROM scenes WHERE display = ?1 ORDER BY position")?;
        for d in &mut out {
            d.scenes = scenes
                .query_map([&d.id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
        }
        Ok(out)
    }

    pub fn display(&self, id: &str) -> Result<Option<DisplayView>> {
        let conn = self.conn();
        let head = conn
            .query_row(
                "SELECT id, name, place, purpose, home_scene, safe_mode, profile, audience, \
                 while_locked, show_birthdays, show_rewards, show_notes FROM displays WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        (
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ),
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, Option<bool>>(9)?,
                        r.get::<_, Option<bool>>(10)?,
                        r.get::<_, Option<bool>>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            (id, name, place, purpose, home_scene),
            safe_mode,
            profile,
            audience,
            while_locked,
            show_birthdays,
            show_rewards,
            show_notes,
        )) = head
        else {
            return Ok(None);
        };
        // Anything else reads as the careful choice: nothing until the PIN.
        let while_locked = fixture::WhileLocked::parse(&while_locked).unwrap_or_default();
        let mut stmt = conn.prepare(
            "SELECT id, name, named, layout FROM scenes WHERE display = ?1 ORDER BY position",
        )?;
        let raw: Vec<(String, String, bool, String)> = stmt
            .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut scenes = Vec::with_capacity(raw.len());
        for (sid, sname, named, layout) in raw {
            scenes.push(SceneView {
                id: sid,
                name: sname,
                named,
                layout: serde_json::from_str(&layout)?,
            });
        }
        Ok(Some(DisplayView {
            id,
            name,
            place,
            purpose,
            home_scene,
            safe_mode,
            while_locked,
            show_birthdays,
            show_rewards,
            show_notes,
            profile: serde_json::from_str(&profile)?,
            audience: serde_json::from_str(&audience)?,
            scenes,
            viewer: None,
        }))
    }

    pub fn list(&self, id: &str) -> Result<Option<ListView>> {
        let row = self
            .conn()
            .query_row(
                "SELECT id, name, items FROM lists WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((id, name, items)) => Ok(Some(ListView {
                id,
                name,
                items: serde_json::from_str(&items)?,
            })),
        }
    }

    /// The installed packs (not the ones built into the binary).
    pub fn installed_packs(&self) -> Result<Vec<Installed>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, version, source_url, commit_id, installed_at FROM packs ORDER BY id",
        )?;
        let rows = stmt.query_map([], installed_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn installed_pack(&self, id: &str) -> Result<Option<Installed>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, version, source_url, commit_id, installed_at FROM packs WHERE id = ?1",
                [id],
                installed_row,
            )
            .optional()?)
    }

    /// Record an installed pack, replacing an earlier install of the same id, and log it.
    #[allow(clippy::too_many_arguments)]
    pub fn record_pack(
        &self,
        id: &str,
        name: &str,
        version: &str,
        source_url: &str,
        commit: &str,
        manifest_json: &str,
        actor: &str,
    ) -> Result<Installed> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let previous: Option<String> = tx
            .query_row("SELECT commit_id FROM packs WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        tx.execute(
            "INSERT OR REPLACE INTO packs (id, name, version, source_url, commit_id, manifest) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, version, source_url, commit, manifest_json],
        )?;
        bump_packs_rev(&tx)?;
        log_event(
            &tx,
            actor,
            "pack.installed",
            id,
            &serde_json::json!({
                "source": source_url,
                "commit": commit,
                "version": version,
                "replaced": previous,
            }),
        )?;
        let row = tx.query_row(
            "SELECT id, name, version, source_url, commit_id, installed_at FROM packs WHERE id = ?1",
            [id],
            installed_row,
        )?;
        tx.commit()?;
        Ok(row)
    }

    /// The theme pack chosen with `den-dash theme use`, if any.
    pub fn active_theme(&self) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT value FROM meta WHERE key = 'active_theme'",
                [],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Choose the theme. The caller checks that the pack exists and has a theme.
    pub fn set_active_theme(&self, id: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('active_theme', ?1)",
            [id],
        )?;
        bump_packs_rev(&tx)?;
        log_event(&tx, actor, "theme.chosen", id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(())
    }

    /// The theme rules kept on Settings (seasonal looks), in order.
    pub fn theme_rules(&self) -> Result<Vec<crate::theme_rules::ThemeRule>> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT value FROM meta WHERE key = 'theme_rules'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default())
    }

    /// Keep the theme rules (already checked), logged with how many there are. Displays pick up the
    /// theme they lead to at once: the packs' revision changes with them.
    pub fn set_theme_rules(
        &self,
        rules: &[crate::theme_rules::ThemeRule],
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('theme_rules', ?1)",
            [serde_json::to_string(rules)?],
        )?;
        bump_packs_rev(&tx)?;
        log_event(
            &tx,
            actor,
            "theme.rules_changed",
            "theme",
            &serde_json::json!({ "rules": rules.len() }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Bump the packs' revision: a theme rule switched the theme with the date (no change was
    /// saved), and the theme's file addresses must change with it. The new revision.
    pub fn bump_packs_rev(&self) -> Result<i64> {
        bump_packs_rev(&self.conn())?;
        self.packs_rev()
    }

    /// A number that changes whenever packs or the theme change.
    pub fn packs_rev(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM meta WHERE key = 'packs_rev'", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    // --- capability bindings (D14) ----------------------------------------------------------------

    pub fn bindings(&self) -> Result<Vec<Binding>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, capability, provider, label, settings, is_default, secret_keys FROM bindings \
             ORDER BY capability, is_default DESC, id",
        )?;
        let rows = stmt.query_map([], binding_row)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .collect()
    }

    pub fn binding(&self, id: &str) -> Result<Option<Binding>> {
        self.conn()
            .query_row(
                "SELECT id, capability, provider, label, settings, is_default, secret_keys FROM bindings WHERE id = ?1",
                [id],
                binding_row,
            )
            .optional()?
            .transpose()
    }

    pub fn default_binding(&self, cap: Capability) -> Result<Option<Binding>> {
        self.conn()
            .query_row(
                "SELECT id, capability, provider, label, settings, is_default, secret_keys FROM bindings \
                 WHERE capability = ?1 AND is_default = 1",
                [cap.id()],
                binding_row,
            )
            .optional()?
            .transpose()
    }

    /// Create or replace a binding, and log it. Making it the default takes that from any other
    /// binding of the same capability; the first binding of a capability becomes its default.
    /// What else the binding has (who may see it, where its connection came from) stays as it
    /// was; where its connection came from is forgotten once a secret of its own replaces it.
    pub fn save_binding(&self, b: &Binding, actor: &str) -> Result<()> {
        self.save_binding_from(b, None, actor)
    }

    /// [`Store::save_binding`], for a new binding whose connection settings were copied from
    /// binding `from` (when given): recorded, so Settings can say where its token came from.
    pub fn save_binding_from(&self, b: &Binding, from: Option<&str>, actor: &str) -> Result<()> {
        if !crate::capability::provider::is_binding_id(&b.id) {
            return Err(StoreError::Invalid("a binding id is a-z, 0-9 and -".into()));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT capability, settings FROM bindings WHERE id = ?1",
                [&b.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let existing = old.as_ref().map(|(c, _)| c.clone());
        if existing.as_deref().is_some_and(|c| c != b.capability.id()) {
            return Err(StoreError::Invalid(format!(
                "binding {} is for another capability",
                b.id
            )));
        }
        let has_default: bool = tx
            .query_row(
                "SELECT 1 FROM bindings WHERE capability = ?1 AND is_default = 1 AND id != ?2",
                params![b.capability.id(), b.id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        let make_default = b.is_default || !has_default;
        if make_default {
            tx.execute(
                "UPDATE bindings SET is_default = 0 WHERE capability = ?1",
                [b.capability.id()],
            )?;
        }
        // An update, not a replace: a replace would drop the row's other columns, and with them
        // who may see the binding (its audience) and where its connection came from.
        tx.execute(
            "INSERT INTO bindings \
             (id, capability, provider, label, settings, is_default, secret_keys) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT (id) DO UPDATE SET capability = excluded.capability, \
             provider = excluded.provider, label = excluded.label, settings = excluded.settings, \
             is_default = excluded.is_default, secret_keys = excluded.secret_keys",
            params![
                b.id,
                b.capability.id(),
                b.provider,
                b.label,
                serde_json::Value::Object(b.settings.clone()).to_string(),
                make_default,
                serde_json::to_string(&b.secret_keys)?,
            ],
        )?;
        // Where its connection came from: named when copied; forgotten once one of its secrets is
        // its own (changed since), so Settings never says a token came from elsewhere when it
        // didn't.
        let secrets_changed = old.as_ref().is_some_and(|(_, s)| {
            let before: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(s).unwrap_or_default();
            b.secret_keys
                .iter()
                .any(|k| before.get(k) != b.settings.get(k))
        });
        if from.is_some() || old.is_none() || secrets_changed {
            tx.execute(
                "UPDATE bindings SET connection_from = ?2 WHERE id = ?1",
                params![b.id, from],
            )?;
        }
        // The log names the provider (and a copied connection's binding), never the settings:
        // they may hold a token.
        let mut detail = serde_json::json!({
            "capability": b.capability.id(), "provider": b.provider, "default": make_default,
        });
        if let Some(f) = from {
            detail["connection_from"] = f.into();
        }
        log_event(
            &tx,
            actor,
            if existing.is_some() {
                "binding.updated"
            } else {
                "binding.created"
            },
            &b.id,
            &detail,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove a binding. If it was the default, another binding of the capability (if any)
    /// becomes the default.
    pub fn delete_binding(&self, id: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row: Option<(String, bool)> = tx
            .query_row(
                "SELECT capability, is_default FROM bindings WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((cap, was_default)) = row else {
            return Ok(false);
        };
        tx.execute("DELETE FROM bindings WHERE id = ?1", [id])?;
        if was_default {
            tx.execute(
                "UPDATE bindings SET is_default = 1 WHERE id = \
                 (SELECT id FROM bindings WHERE capability = ?1 ORDER BY id LIMIT 1)",
                [&cap],
            )?;
        }
        log_event(
            &tx,
            actor,
            "binding.deleted",
            id,
            &serde_json::json!({ "capability": cap }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    // --- admin sign-in (until people sign in, milestone 1 step 2 and later) -----------------------

    /// Store a new one-time admin code (its hash) that expires after `ttl_secs`.
    pub fn add_admin_code(&self, code: &str, ttl_secs: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM admin_codes WHERE expires_at <= ?1",
            [now_unix()],
        )?;
        conn.execute(
            "INSERT INTO admin_codes (hash, expires_at) VALUES (?1, ?2)",
            params![sha256_hex(code), now_unix() + ttl_secs],
        )?;
        Ok(())
    }

    /// Use a one-time admin code: true if it was valid. It can't be used again either way.
    pub fn use_admin_code(&self, code: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let found = tx.execute(
            "DELETE FROM admin_codes WHERE hash = ?1 AND expires_at > ?2",
            params![sha256_hex(code), now_unix()],
        )? == 1;
        if found {
            log_event(
                &tx,
                "admin",
                "admin.signed_in",
                "admin",
                &serde_json::json!({}),
            )?;
        }
        tx.commit()?;
        Ok(found)
    }

    pub fn add_admin_session(&self, token: &str, ttl_secs: i64) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM admin_sessions WHERE expires_at <= ?1",
            [now_unix()],
        )?;
        conn.execute(
            "INSERT INTO admin_sessions (hash, expires_at) VALUES (?1, ?2)",
            params![sha256_hex(token), now_unix() + ttl_secs],
        )?;
        Ok(())
    }

    pub fn admin_session_valid(&self, token: &str) -> Result<bool> {
        Ok(self
            .conn()
            .query_row(
                "SELECT 1 FROM admin_sessions WHERE hash = ?1 AND expires_at > ?2",
                params![sha256_hex(token), now_unix()],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn end_admin_session(&self, token: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM admin_sessions WHERE hash = ?1",
            [sha256_hex(token)],
        )?;
        Ok(())
    }

    // --- hidden photos ---------------------------------------------------------------------------

    /// Hide photo `photo` of binding `binding`: no card shows it again. Whether it was shown until
    /// now (hiding it twice changes nothing and logs nothing).
    pub fn hide_photo(&self, binding: &str, photo: &str, who: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "INSERT INTO hidden_photos (binding, photo, hidden_at, hidden_by) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (binding, photo) DO NOTHING",
            params![binding, photo, now_unix(), who],
        )?;
        if n == 1 {
            log_event(
                &tx,
                who,
                "photo.hidden",
                binding,
                &serde_json::json!({ "photo": photo }),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    /// Show photo `photo` of binding `binding` again. Whether it was hidden.
    pub fn unhide_photo(&self, binding: &str, photo: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "DELETE FROM hidden_photos WHERE binding = ?1 AND photo = ?2",
            params![binding, photo],
        )?;
        if n == 1 {
            log_event(
                &tx,
                actor,
                "photo.unhidden",
                binding,
                &serde_json::json!({ "photo": photo }),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    /// Every hidden photo, newest first.
    pub fn hidden_photos(&self) -> Result<Vec<HiddenPhoto>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT binding, photo, hidden_at, hidden_by FROM hidden_photos \
             ORDER BY hidden_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(HiddenPhoto {
                binding: r.get(0)?,
                photo: r.get(1)?,
                hidden_at: r.get(2)?,
                hidden_by: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// The ids of binding `binding`'s hidden photos.
    pub fn hidden_photo_ids(&self, binding: &str) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT photo FROM hidden_photos WHERE binding = ?1")?;
        let rows = stmt.query_map([binding], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // --- voice keys (D46) -----------------------------------------------------------------------------

    /// Make a voice key for `display` (D46): `key` is shown once and only its hash is kept.
    pub fn add_voice_key(&self, id: &str, display: &str, key: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let known: Option<String> = tx
            .query_row("SELECT id FROM displays WHERE id = ?1", [display], |r| {
                r.get(0)
            })
            .optional()?;
        if known.is_none() {
            return Err(StoreError::Invalid(format!("no display {display}")));
        }
        tx.execute(
            "INSERT INTO voice_keys (id, display, key_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, display, sha256_hex(key), now_unix()],
        )?;
        log_event(
            &tx,
            actor,
            "voice_key.made",
            display,
            &serde_json::json!({ "key": id }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The key `key` stands for, if any (revoked or not; the caller says which is which).
    pub fn voice_key(&self, key: &str) -> Result<Option<VoiceKey>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, display, created_at, last_used, revoked_at FROM voice_keys WHERE key_hash = ?1",
                [sha256_hex(key)],
                voice_key_row,
            )
            .optional()?)
    }

    /// A display's voice keys, newest first.
    pub fn voice_keys(&self, display: &str) -> Result<Vec<VoiceKey>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display, created_at, last_used, revoked_at FROM voice_keys WHERE display = ?1 \
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([display], voice_key_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Note a key's use: at most once a minute.
    pub fn used_voice_key(&self, id: &str) -> Result<()> {
        let now = now_unix();
        self.conn().execute(
            "UPDATE voice_keys SET last_used = ?2 WHERE id = ?1 AND (last_used IS NULL OR last_used <= ?2 - 60)",
            params![id, now],
        )?;
        Ok(())
    }

    /// Revoke display `display`'s key `id`: it stops working at once. Whether it was live.
    pub fn revoke_voice_key(&self, display: &str, id: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE voice_keys SET revoked_at = ?3 WHERE id = ?1 AND display = ?2 AND revoked_at IS NULL",
            params![id, display, now_unix()],
        )?;
        if n == 1 {
            log_event(
                &tx,
                actor,
                "voice_key.revoked",
                display,
                &serde_json::json!({ "key": id }),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    // --- kiosk keys (ADR 0003) ------------------------------------------------------------------------

    /// Make display `display`'s kiosk key for the desktop user `uid`: `key` is printed once and only
    /// its hash is kept. The display's earlier live key is revoked, and the devices it attached with
    /// it, so the new one is the only way in.
    pub fn make_kiosk_key(
        &self,
        id: &str,
        display: &str,
        uid: u32,
        key: &str,
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let known: Option<String> = tx
            .query_row("SELECT id FROM displays WHERE id = ?1", [display], |r| {
                r.get(0)
            })
            .optional()?;
        if known.is_none() {
            return Err(StoreError::Invalid(format!("no display {display}")));
        }
        let now = now_unix();
        let old: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT id FROM kiosk_keys WHERE display = ?1 AND revoked_at IS NULL")?;
            let rows = stmt.query_map([display], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for o in &old {
            tx.execute(
                "UPDATE kiosk_keys SET revoked_at = ?2 WHERE id = ?1",
                params![o, now],
            )?;
            tx.execute("DELETE FROM display_devices WHERE kiosk_key = ?1", [o])?;
            log_event(
                &tx,
                actor,
                "kiosk_key.revoked",
                display,
                &serde_json::json!({ "key": o, "replaced": true }),
            )?;
        }
        tx.execute(
            "INSERT INTO kiosk_keys (id, display, uid, key_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, display, uid, sha256_hex(key), now],
        )?;
        log_event(
            &tx,
            actor,
            "kiosk_key.created",
            display,
            &serde_json::json!({ "key": id, "uid": uid }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The kiosk key `key` stands for, if any (revoked or not; the caller says which is which).
    pub fn kiosk_key(&self, key: &str) -> Result<Option<KioskKey>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, display, uid, created_at, last_used, revoked_at FROM kiosk_keys                  WHERE key_hash = ?1",
                [sha256_hex(key)],
                kiosk_key_row,
            )
            .optional()?)
    }

    /// A kiosk key by its id.
    pub fn kiosk_key_by_id(&self, id: &str) -> Result<Option<KioskKey>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, display, uid, created_at, last_used, revoked_at FROM kiosk_keys                  WHERE id = ?1",
                [id],
                kiosk_key_row,
            )
            .optional()?)
    }

    /// A display's kiosk keys, newest first.
    pub fn kiosk_keys(&self, display: &str) -> Result<Vec<KioskKey>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display, uid, created_at, last_used, revoked_at FROM kiosk_keys              WHERE display = ?1 ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([display], kiosk_key_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Note a kiosk key's use (a ticket made with it).
    pub fn used_kiosk_key(&self, id: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE kiosk_keys SET last_used = ?2 WHERE id = ?1",
            params![id, now_unix()],
        )?;
        Ok(())
    }

    /// Revoke display `display`'s kiosk key `id`, and unpair the devices it attached. Whether it was
    /// live.
    pub fn revoke_kiosk_key(&self, display: &str, id: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE kiosk_keys SET revoked_at = ?3 WHERE id = ?1 AND display = ?2 AND revoked_at IS NULL",
            params![id, display, now_unix()],
        )?;
        if n == 1 {
            let devices = tx.execute("DELETE FROM display_devices WHERE kiosk_key = ?1", [id])?;
            log_event(
                &tx,
                actor,
                "kiosk_key.revoked",
                display,
                &serde_json::json!({ "key": id, "devices": devices }),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    /// A device for display `display`, attached by kiosk key `key_id`, with device token `token`. A
    /// key keeps at most [`KIOSK_DEVICES`] devices: the new one, and of the others the one seen most
    /// recently. The kiosk's own screen reads its display all day, so an attach by someone else
    /// drops their earlier device, never the kiosk's; one never seen goes first.
    pub fn attach_kiosk_device(&self, display: &str, key_id: &str, token: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = now_unix();
        let hash = sha256_hex(token);
        // Not seen yet: a device is seen when it reads its display (Store::saw_device).
        tx.execute(
            "INSERT INTO display_devices (token_hash, display, paired_at, last_seen, kind, kiosk_key) \
             VALUES (?1, ?2, ?3, NULL, 'kiosk', ?4)",
            params![hash, display, now, key_id],
        )?;
        // Beside the new one, the key's devices seen most recently stay; one never seen goes first.
        tx.execute(
            "DELETE FROM display_devices WHERE kiosk_key = ?1 AND token_hash != ?2 AND rowid NOT IN (\
               SELECT rowid FROM display_devices WHERE kiosk_key = ?1 AND token_hash != ?2 \
               ORDER BY coalesce(last_seen, 0) DESC, rowid DESC LIMIT ?3)",
            params![key_id, hash, KIOSK_DEVICES - 1],
        )?;
        log_event(
            &tx,
            "display",
            "kiosk_key.attached",
            display,
            &serde_json::json!({ "key": key_id }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The kiosk key a device token was attached with, if it was.
    pub fn device_kiosk_key(&self, token: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT kiosk_key FROM display_devices WHERE token_hash = ?1",
                [sha256_hex(token)],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    // --- service-actor tokens (D17, D18) ----------------------------------------------------------

    /// Issue a token for service actor `person`, acting for `for_person` when given. Only the hash
    /// of `token` is kept. Both must be people on this install, `person` a service actor.
    pub fn add_agent_token(
        &self,
        id: &str,
        token: &str,
        person: &str,
        for_person: Option<&str>,
        label: &str,
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let role = |p: &str| -> Result<Option<String>> {
            Ok(tx
                .query_row("SELECT role FROM people WHERE id = ?1", [p], |r| r.get(0))
                .optional()?)
        };
        if role(person)?.as_deref() != Some("service") {
            return Err(StoreError::Invalid(format!(
                "{person} is not a service actor on this install"
            )));
        }
        if let Some(f) = for_person {
            match role(f)?.as_deref() {
                None => return Err(StoreError::Invalid(format!("no person {f}"))),
                Some("service") => {
                    return Err(StoreError::Invalid(format!(
                        "{f} is a service actor; a token acts for a person"
                    )));
                }
                Some(_) => {}
            }
        }
        tx.execute(
            "INSERT INTO agent_tokens (id, token_hash, person, for_person, label, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, sha256_hex(token), person, for_person, label, now_unix()],
        )?;
        log_event(
            &tx,
            actor,
            "tokens.issued",
            id,
            &serde_json::json!({ "person": person, "for": for_person, "label": label }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The token presented, if it was ever issued. A revoked one comes back with `revoked_at` set,
    /// so a caller can refuse it and still tell it apart from a token never issued.
    pub fn agent_token(&self, token: &str) -> Result<Option<AgentToken>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, person, for_person, label, created_at, revoked_at FROM agent_tokens \
                 WHERE token_hash = ?1",
                [sha256_hex(token)],
                agent_token_row,
            )
            .optional()?)
    }

    /// Every token issued, newest first.
    pub fn agent_tokens(&self) -> Result<Vec<AgentToken>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, person, for_person, label, created_at, revoked_at FROM agent_tokens \
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], agent_token_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Revoke a token: true if it was live. It stops working at once.
    pub fn revoke_agent_token(&self, id: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let done = tx.execute(
            "UPDATE agent_tokens SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
            params![id, now_unix()],
        )? == 1;
        if done {
            log_event(&tx, actor, "tokens.revoked", id, &serde_json::json!({}))?;
        }
        tx.commit()?;
        Ok(done)
    }

    /// Add a display (from a template, D36). It must be valid for this install: a known place,
    /// lists that exist, and an id not taken.
    pub fn create_display(&self, d: &fixture::Display, actor: &str) -> Result<()> {
        self.create_display_from(d, None, actor)
    }

    /// Like [`Self::create_display`], recording the template it was started from.
    pub fn create_display_from(
        &self,
        d: &fixture::Display,
        template: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        let places: Vec<String> = self.places()?.into_iter().map(|p| p.id).collect();
        let lists: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT id FROM lists")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let place_ids = places.iter().map(String::as_str).collect();
        let list_ids = lists.iter().map(String::as_str).collect();
        let mut errs = Vec::new();
        fixture::check_display(
            d,
            Some(&place_ids),
            &list_ids,
            fixture::CardKinds::AnyPackCard,
            &mut errs,
        );
        if !crate::pack::is_id(&d.id) {
            errs.push(format!("display id {:?}: a-z, 0-9 and -", d.id));
        }
        if !errs.is_empty() {
            return Err(StoreError::Invalid(errs.join("; ")));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let taken: bool = tx
            .query_row("SELECT 1 FROM displays WHERE id = ?1", [&d.id], |_| Ok(()))
            .optional()?
            .is_some();
        if taken {
            return Err(StoreError::Invalid(format!(
                "display {} exists already",
                d.id
            )));
        }
        insert_display(&tx, d)?;
        if let Some(t) = template {
            tx.execute(
                "UPDATE displays SET template = ?2 WHERE id = ?1",
                params![d.id, t],
            )?;
        }
        log_event(
            &tx,
            actor,
            "display.created",
            &d.id,
            &serde_json::json!({ "name": d.name, "place": d.place }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The template display `id` was started from (`pack/template`), if it is known.
    pub fn display_template(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT template FROM displays WHERE id = ?1", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten())
    }

    /// Add to display `id` the scenes template `template` has and it lacks, with the template's
    /// scene rules for them, and record the template. Everything else stays: the display's own
    /// scenes and their cards, its pairings, keys, PIN, ear and assistant. The scenes go where the
    /// template has them, after the scene before them there. Nothing to add (and the template
    /// already recorded) changes nothing. Returns the scenes added.
    pub fn add_template_scenes(
        &self,
        id: &str,
        template: &str,
        scenes: &[fixture::Scene],
        rules: &[fixture::SceneRule],
        actor: &str,
    ) -> Result<Vec<String>> {
        let Some(view) = self.display(id)? else {
            return Err(StoreError::Invalid(format!("no display {id}")));
        };
        let current_rules: Vec<fixture::SceneRule> = match self.display_rules(id)? {
            Some(v) => serde_json::from_value(v)?,
            None => Vec::new(),
        };
        let have: Vec<String> = view.scenes.iter().map(|s| s.id.clone()).collect();
        let plan = fixture::plan_template_scenes(&have, &current_rules, scenes, rules);
        let recorded = self.display_template(id)?;
        if plan.added.is_empty() && recorded.as_deref() == Some(template) {
            return Ok(Vec::new());
        }
        // The display as it would be, checked as a new one is.
        let mut all: Vec<fixture::Scene> = view
            .scenes
            .iter()
            .map(|s| fixture::Scene {
                id: s.id.clone(),
                name: s.name.clone(),
                grid: s.layout.grid,
                cards: s.layout.cards.clone(),
                dim: s.layout.dim,
            })
            .chain(plan.added.iter().cloned())
            .collect();
        all.sort_by_key(|s| plan.order.iter().position(|o| *o == s.id));
        let candidate = fixture::Display {
            id: view.id.clone(),
            name: view.name.clone(),
            place: view.place.clone(),
            purpose: view.purpose.clone(),
            home_scene: view.home_scene.clone(),
            safe_mode: view.safe_mode,
            while_locked: view.while_locked,
            show_birthdays: view.show_birthdays,
            show_rewards: view.show_rewards,
            show_notes: view.show_notes,
            profile: view.profile.clone(),
            audience: view.audience.clone(),
            scenes: all,
            rules: plan.rules.clone(),
        };
        let places: Vec<String> = self.places()?.into_iter().map(|p| p.id).collect();
        let lists: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT id FROM lists")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut errs = Vec::new();
        fixture::check_display(
            &candidate,
            Some(&places.iter().map(String::as_str).collect()),
            &lists.iter().map(String::as_str).collect(),
            fixture::CardKinds::AnyPackCard,
            &mut errs,
        );
        if !errs.is_empty() {
            return Err(StoreError::Invalid(errs.join("; ")));
        }
        let added: Vec<String> = plan.added.iter().map(|s| s.id.clone()).collect();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // The scenes are as they were read: a change made meanwhile isn't overwritten.
        let now: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT id FROM scenes WHERE display = ?1 ORDER BY position")?;
            stmt.query_map([id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let rules_now: Option<String> = tx
            .query_row("SELECT rules FROM displays WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        let rules_now: Vec<fixture::SceneRule> = match rules_now {
            Some(r) => serde_json::from_str(&r)?,
            None => Vec::new(),
        };
        if now != have || rules_now != current_rules {
            return Err(StoreError::Invalid(
                "the display changed meanwhile: try again".into(),
            ));
        }
        for s in &plan.added {
            let layout = Layout {
                grid: s.grid,
                cards: s.cards.clone(),
                dim: s.dim,
            };
            tx.execute(
                "INSERT INTO scenes (display, id, name, position, layout) VALUES (?1, ?2, ?3, 0, ?4)",
                params![id, s.id, s.name, serde_json::to_string(&layout)?],
            )?;
        }
        for (pos, scene) in plan.order.iter().enumerate() {
            tx.execute(
                "UPDATE scenes SET position = ?3 WHERE display = ?1 AND id = ?2",
                params![id, scene, pos as i64],
            )?;
        }
        tx.execute(
            "UPDATE displays SET rules = ?2, template = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(&plan.rules)?, template],
        )?;
        log_event(
            &tx,
            actor,
            "display.template_scenes_added",
            id,
            &serde_json::json!({ "template": template, "scenes": added }),
        )?;
        tx.commit()?;
        Ok(added)
    }

    /// Replace display `id`'s scene `scene` with `new` (its template's version, as
    /// `fixture::merge_template_scene` makes it), if the scene is still the one shown (`shown`, its
    /// [`scene_digest`] when the admin looked), and record the template. The rest of the display
    /// stays. Checked as a new display is; logged.
    pub fn update_scene_from_template(
        &self,
        id: &str,
        new: &fixture::Scene,
        shown: &str,
        template: &str,
        actor: &str,
    ) -> Result<()> {
        let Some(view) = self.display(id)? else {
            return Err(StoreError::Invalid(format!("no display {id}")));
        };
        let Some(current) = view.scenes.iter().find(|s| s.id == new.id) else {
            return Err(StoreError::Invalid(format!("no scene {}", new.id)));
        };
        if scene_digest(&current.name, &current.layout) != shown {
            return Err(StoreError::Invalid(
                "the scene changed since it was shown: look at it again".into(),
            ));
        }
        let rules: Vec<fixture::SceneRule> = match self.display_rules(id)? {
            Some(v) => serde_json::from_value(v)?,
            None => Vec::new(),
        };
        let candidate = fixture::Display {
            id: view.id.clone(),
            name: view.name.clone(),
            place: view.place.clone(),
            purpose: view.purpose.clone(),
            home_scene: view.home_scene.clone(),
            safe_mode: view.safe_mode,
            while_locked: view.while_locked,
            show_birthdays: view.show_birthdays,
            show_rewards: view.show_rewards,
            show_notes: view.show_notes,
            profile: view.profile.clone(),
            audience: view.audience.clone(),
            scenes: view
                .scenes
                .iter()
                .map(|s| {
                    if s.id == new.id {
                        new.clone()
                    } else {
                        fixture::Scene {
                            id: s.id.clone(),
                            name: s.name.clone(),
                            grid: s.layout.grid,
                            cards: s.layout.cards.clone(),
                            dim: s.layout.dim,
                        }
                    }
                })
                .collect(),
            rules,
        };
        let places: Vec<String> = self.places()?.into_iter().map(|p| p.id).collect();
        let lists: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare("SELECT id FROM lists")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut errs = Vec::new();
        fixture::check_display(
            &candidate,
            Some(&places.iter().map(String::as_str).collect()),
            &lists.iter().map(String::as_str).collect(),
            fixture::CardKinds::AnyPackCard,
            &mut errs,
        );
        if !errs.is_empty() {
            return Err(StoreError::Invalid(errs.join("; ")));
        }
        let layout = Layout {
            grid: new.grid,
            cards: new.cards.clone(),
            dim: new.dim,
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // Still as shown, inside the write: a change made meanwhile isn't overwritten.
        let (name, raw): (String, String) = tx.query_row(
            "SELECT name, layout FROM scenes WHERE display = ?1 AND id = ?2",
            params![id, new.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let now: Layout = serde_json::from_str(&raw)?;
        if scene_digest(&name, &now) != shown {
            return Err(StoreError::Invalid(
                "the scene changed since it was shown: look at it again".into(),
            ));
        }
        tx.execute(
            // A name the household gave the scene stays (D63); otherwise the template's.
            "UPDATE scenes SET name = CASE WHEN named THEN name ELSE ?3 END, layout = ?4 \
             WHERE display = ?1 AND id = ?2",
            params![id, new.id, new.name, serde_json::to_string(&layout)?],
        )?;
        notes::prune_sketches(&tx, id)?;
        tx.execute(
            "UPDATE displays SET template = ?2 WHERE id = ?1",
            params![id, template],
        )?;
        log_event(
            &tx,
            actor,
            "display.scene_updated",
            id,
            &serde_json::json!({ "template": template, "scene": new.id }),
        )?;
        tx.commit()?;
        Ok(())
    }

    // --- pairing and paired screens (D32) ------------------------------------------------------

    /// Remember a pairing code shown on an unpaired screen of `display`, by its hash and the hash
    /// of the browser's pairing token. Expired codes go, and a display keeps at most
    /// [`MAX_PAIRINGS_PER_DISPLAY`] waiting: past that, no new code is made (false) until one is
    /// used or expires.
    pub fn add_pairing(
        &self,
        display: &str,
        code: &str,
        request: &str,
        ttl_secs: i64,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = now_unix();
        tx.execute("DELETE FROM display_pairings WHERE expires_at <= ?1", [now])?;
        // Full: no new code until one is used or expires. Waiting codes are never pushed out,
        // so a flood of new screens can't make the admin's code vanish.
        let waiting: i64 = tx.query_row(
            "SELECT COUNT(*) FROM display_pairings WHERE display = ?1",
            [display],
            |r| r.get(0),
        )?;
        if waiting >= MAX_PAIRINGS_PER_DISPLAY {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO display_pairings (code_hash, request_hash, display, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                sha256_hex(code),
                sha256_hex(request),
                display,
                now,
                now + ttl_secs
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Where a screen's pairing stands, by its pairing token and the code it was shown.
    pub fn pairing(&self, display: &str, request: &str, code: &str) -> Result<Pairing> {
        let row = self
            .conn()
            .query_row(
                "SELECT code_hash, approved_at FROM display_pairings \
                 WHERE request_hash = ?1 AND display = ?2 AND expires_at > ?3",
                params![sha256_hex(request), display, now_unix()],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?)),
            )
            .optional()?;
        Ok(match row {
            Some((hash, approved))
                if constant_time_eq(hash.as_bytes(), sha256_hex(code).as_bytes()) =>
            {
                if approved.is_some() {
                    Pairing::Approved
                } else {
                    Pairing::Waiting
                }
            }
            _ => Pairing::Unknown,
        })
    }

    /// An admin entered `code` for `display`: approve the waiting pairing it belongs to, if any.
    /// Each waiting code's hash is compared in constant time. A code approves once.
    pub fn approve_pairing(&self, display: &str, code: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let want = sha256_hex(code);
        let waiting: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT code_hash FROM display_pairings \
                 WHERE display = ?1 AND expires_at > ?2 AND approved_at IS NULL",
            )?;
            stmt.query_map(params![display, now_unix()], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut found = None;
        for h in &waiting {
            if constant_time_eq(h.as_bytes(), want.as_bytes()) {
                found = Some(h.clone());
            }
        }
        let Some(hash) = found else {
            return Ok(false);
        };
        // The screen picks an accepted code up on its next check (every few seconds); it has
        // [`CLAIM_SECS`] from now to do so, however old the code was.
        tx.execute(
            "UPDATE display_pairings SET approved_at = ?1, expires_at = ?2 WHERE code_hash = ?3",
            params![now_unix(), now_unix() + CLAIM_SECS, hash],
        )?;
        log_event(
            &tx,
            actor,
            "display.pairing_approved",
            display,
            &serde_json::json!({}),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The screen claims an approved pairing: the pairing is used up, and `token` becomes the
    /// screen's device token. False if there was nothing approved to claim.
    pub fn claim_pairing(
        &self,
        display: &str,
        request: &str,
        token: &str,
        kind: Option<&str>,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let used = tx.execute(
            "DELETE FROM display_pairings WHERE request_hash = ?1 AND display = ?2 \
             AND approved_at IS NOT NULL AND expires_at > ?3",
            params![sha256_hex(request), display, now_unix()],
        )? == 1;
        if used {
            tx.execute(
                "INSERT INTO display_devices (token_hash, display, paired_at, last_seen, kind) \
                 VALUES (?1, ?2, ?3, ?3, ?4)",
                params![sha256_hex(token), display, now_unix(), kind],
            )?;
            log_event(
                &tx,
                "display",
                "display.paired",
                display,
                &serde_json::json!({}),
            )?;
        }
        tx.commit()?;
        Ok(used)
    }

    /// The display a device token belongs to, and whether it is unlocked (by PIN) right now.
    pub fn device(&self, token: &str) -> Result<Option<Device>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT display, unlocked_until, unlocked_as FROM display_devices \
                 WHERE token_hash = ?1",
                [sha256_hex(token)],
                |r| {
                    let left = r.get::<_, i64>(1)? - now_unix();
                    let unlocked = left > 0;
                    Ok(Device {
                        display: r.get(0)?,
                        unlocked,
                        unlocked_as: r.get::<_, Option<String>>(2)?.filter(|_| unlocked),
                        unlocked_secs_left: left.max(0),
                    })
                },
            )
            .optional()?)
    }

    /// Note that a paired screen was just seen, and what it is: written at most once a minute per
    /// screen, since a display's page asks every few seconds.
    pub fn saw_device(&self, token: &str, kind: Option<&str>) -> Result<()> {
        let now = now_unix();
        self.conn().execute(
            "UPDATE display_devices SET last_seen = ?2, kind = coalesce(?3, kind) \
             WHERE token_hash = ?1 AND (last_seen IS NULL OR last_seen <= ?2 - 60 \
                OR kind IS NOT ?3 AND ?3 IS NOT NULL)",
            params![sha256_hex(token), now, kind],
        )?;
        Ok(())
    }

    /// The screens paired with `display`, most recently seen first: for telling them apart.
    pub fn screens(&self, display: &str) -> Result<Vec<Screen>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT rowid, paired_at, last_seen, kind FROM display_devices WHERE display = ?1 \
             ORDER BY coalesce(last_seen, paired_at) DESC, rowid",
        )?;
        let rows = stmt.query_map([display], |r| {
            Ok(Screen {
                id: r.get(0)?,
                paired_at: r.get(1)?,
                last_seen: r.get(2)?,
                kind: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Forget one paired screen of `display`: its device token stops working, and the screen asks
    /// to be paired again. False if there is no such screen.
    pub fn forget_screen(&self, display: &str, screen: i64, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let gone = tx.execute(
            "DELETE FROM display_devices WHERE rowid = ?1 AND display = ?2",
            params![screen, display],
        )? == 1;
        if gone {
            log_event(
                &tx,
                actor,
                "display.screen_forgotten",
                display,
                &serde_json::json!({}),
            )?;
        }
        tx.commit()?;
        Ok(gone)
    }

    /// How many screens are paired with `display`.
    pub fn paired_devices(&self, display: &str) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM display_devices WHERE display = ?1",
            [display],
            |r| r.get(0),
        )?)
    }

    /// How far a new install has come: whether the admin has ever signed in, how many screens are
    /// paired, and how many bindings reach a real service (the sample data doesn't count).
    pub fn first_steps(&self) -> Result<FirstSteps> {
        let conn = self.conn();
        let admin = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM events WHERE action = 'admin.signed_in') \
             OR EXISTS (SELECT 1 FROM admin_sessions)",
            [],
            |r| r.get(0),
        )?;
        let paired = conn.query_row("SELECT COUNT(*) FROM display_devices", [], |r| r.get(0))?;
        let bound = conn.query_row(
            "SELECT COUNT(*) FROM bindings WHERE provider NOT LIKE 'sample-data/%'",
            [],
            |r| r.get(0),
        )?;
        Ok(FirstSteps {
            admin,
            paired,
            bound,
        })
    }

    /// How many pairing codes `display` has waiting (not expired).
    pub fn waiting_pairings(&self, display: &str) -> Result<i64> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM display_pairings WHERE display = ?1 AND expires_at > ?2",
            params![display, now_unix()],
            |r| r.get(0),
        )?)
    }

    /// The pairing codes `display` has now (not expired), oldest first: when each was shown, and
    /// whether the admin has accepted it (then the screen has yet to pick it up).
    pub fn pairing_codes(&self, display: &str) -> Result<Vec<PairingCode>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT created_at, approved_at IS NOT NULL FROM display_pairings \
             WHERE display = ?1 AND expires_at > ?2 ORDER BY created_at",
        )?;
        let now = now_unix();
        let rows = q
            .query_map(params![display, now], |r| {
                Ok(PairingCode {
                    age_secs: (now - r.get::<_, i64>(0)?).max(0),
                    accepted: r.get(1)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Drop the pairing code a browser holds (by its pairing token), whatever display it is for
    /// and whether or not it was accepted: for when that browser turns out to be the admin's.
    pub fn drop_pairing_request(&self, request: &str, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let display: Option<String> = tx
            .query_row(
                "DELETE FROM display_pairings WHERE request_hash = ?1 RETURNING display",
                [sha256_hex(request)],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(d) = &display {
            log_event(
                &tx,
                actor,
                "display.pairing_dropped",
                d,
                &serde_json::json!({ "reason": "the admin's own browser" }),
            )?;
        }
        tx.commit()?;
        Ok(display.is_some())
    }

    /// Drop every pairing code `display` has waiting, so new screens can ask for one again.
    /// Paired screens stay paired. Returns how many were dropped.
    pub fn clear_pairings(&self, display: &str, actor: &str) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute("DELETE FROM display_pairings WHERE display = ?1", [display])?;
        log_event(
            &tx,
            actor,
            "display.pairing_codes_cleared",
            display,
            &serde_json::json!({ "codes": n }),
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Forget every screen paired with `display` (and its waiting codes).
    pub fn unpair_display(&self, display: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM display_devices WHERE display = ?1", [display])?;
        tx.execute("DELETE FROM display_pairings WHERE display = ?1", [display])?;
        log_event(
            &tx,
            actor,
            "display.unpaired",
            display,
            &serde_json::json!({}),
        )?;
        tx.commit()?;
        Ok(())
    }

    // --- a display's ear (D46) ---------------------------------------------------------------

    /// Make `ear` (a `voice` binding and a satellite id in its data) the display's ear, or, with
    /// `None`, give it none. Whether the display exists.
    pub fn set_display_ear(
        &self,
        display: &str,
        ear: Option<(&str, &str)>,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM displays WHERE id = ?1",
                [display],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok(false);
        }
        match ear {
            Some((binding, satellite)) => {
                tx.execute(
                    "INSERT INTO display_ears (display, binding, satellite) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (display) DO UPDATE SET binding = ?2, satellite = ?3",
                    params![display, binding, satellite],
                )?;
                log_event(
                    &tx,
                    actor,
                    "display.ear_set",
                    display,
                    &serde_json::json!({ "binding": binding, "satellite": satellite }),
                )?;
            }
            None => {
                if tx.execute("DELETE FROM display_ears WHERE display = ?1", [display])? > 0 {
                    log_event(
                        &tx,
                        actor,
                        "display.ear_removed",
                        display,
                        &serde_json::json!({}),
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// A display's ear: its `voice` binding and the satellite's id, if it has one.
    pub fn display_ear(&self, display: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT binding, satellite FROM display_ears WHERE display = ?1",
                [display],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Every display that has an ear.
    pub fn display_ears(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut st = conn.prepare("SELECT display FROM display_ears ORDER BY display")?;
        let out = st
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    // --- safe mode (D37) ----------------------------------------------------------------------

    /// Set what display `display`'s locked screens may do in safe mode (D59), logged with what it
    /// was. False when there is no such display; nothing is logged when it doesn't change.
    pub fn set_while_locked(
        &self,
        display: &str,
        to: fixture::WhileLocked,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let was: Option<String> = tx
            .query_row(
                "SELECT while_locked FROM displays WHERE id = ?1",
                [display],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was) = was else {
            return Ok(false);
        };
        if was != to.as_str() {
            tx.execute(
                "UPDATE displays SET while_locked = ?2 WHERE id = ?1",
                params![display, to.as_str()],
            )?;
            log_event(
                &tx,
                actor,
                "display.while_locked",
                display,
                &serde_json::json!({ "from": was, "to": to.as_str() }),
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Set whether display `display` shows the household's birthdays (D62): `None` follows its
    /// audience. Logged with what it was ("on", "off" or "audience"). False when there is no such
    /// display; nothing is logged when it doesn't change.
    pub fn set_show_birthdays(&self, display: &str, to: Option<bool>, actor: &str) -> Result<bool> {
        let word = |v: Option<bool>| match v {
            Some(true) => "on",
            Some(false) => "off",
            None => "audience",
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let was: Option<Option<bool>> = tx
            .query_row(
                "SELECT show_birthdays FROM displays WHERE id = ?1",
                [display],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was) = was else {
            return Ok(false);
        };
        if was != to {
            tx.execute(
                "UPDATE displays SET show_birthdays = ?2 WHERE id = ?1",
                params![display, to],
            )?;
            log_event(
                &tx,
                actor,
                "display.show_birthdays",
                display,
                &serde_json::json!({ "from": word(was), "to": word(to) }),
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Set whether display `display`'s rewards card shows the rewards (D50): `None` follows its
    /// audience (not where guests see it). Logged with what it was ("on", "off" or "audience").
    /// False when there is no such display; nothing is logged when it doesn't change.
    pub fn set_show_rewards(&self, display: &str, to: Option<bool>, actor: &str) -> Result<bool> {
        let word = |v: Option<bool>| match v {
            Some(true) => "on",
            Some(false) => "off",
            None => "audience",
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let was: Option<Option<bool>> = tx
            .query_row(
                "SELECT show_rewards FROM displays WHERE id = ?1",
                [display],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was) = was else {
            return Ok(false);
        };
        if was != to {
            tx.execute(
                "UPDATE displays SET show_rewards = ?2 WHERE id = ?1",
                params![display, to],
            )?;
            log_event(
                &tx,
                actor,
                "display.show_rewards",
                display,
                &serde_json::json!({ "from": word(was), "to": word(to) }),
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Set whether display `display`'s notes card shows typed notes (D53): `None` follows its
    /// audience (not where guests see it). Logged with what it was ("on", "off" or "audience").
    /// False when there is no such display; nothing is logged when it doesn't change.
    pub fn set_show_notes(&self, display: &str, to: Option<bool>, actor: &str) -> Result<bool> {
        let word = |v: Option<bool>| match v {
            Some(true) => "on",
            Some(false) => "off",
            None => "audience",
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let was: Option<Option<bool>> = tx
            .query_row(
                "SELECT show_notes FROM displays WHERE id = ?1",
                [display],
                |r| r.get(0),
            )
            .optional()?;
        let Some(was) = was else {
            return Ok(false);
        };
        if was != to {
            tx.execute(
                "UPDATE displays SET show_notes = ?2 WHERE id = ?1",
                params![display, to],
            )?;
            log_event(
                &tx,
                actor,
                "display.show_notes",
                display,
                &serde_json::json!({ "from": word(was), "to": word(to) }),
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Store a display's PIN, already hashed (an Argon2id PHC string); `None` removes it.
    pub fn set_display_pin(&self, display: &str, phc: Option<&str>, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE displays SET pin = ?1 WHERE id = ?2",
            params![phc, display],
        )?;
        if n == 1 {
            // A new PIN ends every unlock made with the old one.
            tx.execute(
                "UPDATE display_devices SET unlocked_until = 0 WHERE display = ?1",
                [display],
            )?;
            log_event(
                &tx,
                actor,
                if phc.is_some() {
                    "display.pin_set"
                } else {
                    "display.pin_removed"
                },
                display,
                &serde_json::json!({}),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    /// A display's PIN hash, if it has one.
    pub fn display_pin(&self, display: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT pin FROM displays WHERE id = ?1", [display], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten())
    }

    /// Unlock (for `secs` seconds) or lock (`secs = 0`) the screen with this device token, with
    /// the display's PIN.
    pub fn set_unlocked(&self, token: &str, secs: i64) -> Result<()> {
        self.set_unlocked_as(token, secs, None)
    }

    /// [`Store::set_unlocked`], unlocked as `person` with their own PIN (D49): the screen acts as
    /// them, at the display, until it locks. A lock, or a display-PIN unlock, forgets who.
    pub fn set_unlocked_as(&self, token: &str, secs: i64, person: Option<&str>) -> Result<()> {
        let until = if secs > 0 { now_unix() + secs } else { 0 };
        let person = person.filter(|_| secs > 0);
        let conn = self.conn();
        let before: Option<(String, Option<String>)> = conn
            .query_row(
                "SELECT display, unlocked_as FROM display_devices WHERE token_hash = ?1",
                [sha256_hex(token)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let display: Option<String> = conn
            .query_row(
                "UPDATE display_devices SET unlocked_until = ?1, unlocked_as = ?3 \
                 WHERE token_hash = ?2 RETURNING display",
                params![until, sha256_hex(token), person],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(d) = display {
            // Who it was unlocked as, on a lock; who it is, on an unlock.
            let who = if secs > 0 {
                person.map(str::to_string)
            } else {
                before.and_then(|(_, p)| p)
            };
            let detail = match who {
                Some(p) => serde_json::json!({ "as": p }),
                None => serde_json::json!({}),
            };
            log_event(
                &conn,
                "display",
                if secs > 0 {
                    "display.unlocked"
                } else {
                    "display.locked"
                },
                &d,
                &detail,
            )?;
        }
        Ok(())
    }

    /// The roles an admin let see a binding's data, or `None` for the capability's default (D37).
    pub fn binding_audience(&self, id: &str) -> Result<Option<Vec<Role>>> {
        let raw: Option<Option<String>> = self
            .conn()
            .query_row("SELECT audience FROM bindings WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(match raw.flatten() {
            Some(r) => Some(serde_json::from_str(&r)?),
            None => None,
        })
    }

    /// The binding whose connection settings were copied into binding `id` when it was made
    /// ([`Store::save_binding_from`]), while none of its secrets has been changed since.
    pub fn binding_connection_from(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT connection_from FROM bindings WHERE id = ?1",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Set (or, with `None`, reset to the default) the roles that may see a binding's data.
    pub fn set_binding_audience(
        &self,
        id: &str,
        roles: Option<&[Role]>,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let json = roles.map(serde_json::to_string).transpose()?;
        let n = tx.execute(
            "UPDATE bindings SET audience = ?1 WHERE id = ?2",
            params![json, id],
        )?;
        if n == 1 {
            log_event(
                &tx,
                actor,
                "binding.audience_set",
                id,
                &serde_json::json!({ "roles": roles }),
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    // --- scene rules (D34) ----------------------------------------------------------------------

    /// Draw a scene dark and dim, or as the theme has it (D33): a night scene on a wall in a dark
    /// room. False when there is no such scene.
    pub fn set_scene_dim(
        &self,
        display: &str,
        scene: &str,
        dim: bool,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT layout FROM scenes WHERE display = ?1 AND id = ?2",
                params![display, scene],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(false);
        };
        let mut layout: Layout = serde_json::from_str(&raw)?;
        layout.dim = dim;
        tx.execute(
            "UPDATE scenes SET layout = ?1 WHERE display = ?2 AND id = ?3",
            params![serde_json::to_string(&layout)?, display, scene],
        )?;
        log_event(
            &tx,
            actor,
            "display.scene_dim_set",
            &format!("{display}/{scene}"),
            &serde_json::json!({ "dim": dim }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Rename a display's scene (D63), as the household calls it. `None` gives it back its
    /// template's name (`default`), and the theme's word for it again. False when there is no
    /// such scene. The event log has the ids, not the name.
    pub fn rename_scene(
        &self,
        display: &str,
        scene: &str,
        name: Option<&str>,
        default: &str,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE scenes SET name = ?3, named = ?4 WHERE display = ?1 AND id = ?2",
            params![display, scene, name.unwrap_or(default), name.is_some()],
        )?;
        if n == 0 {
            return Ok(false);
        }
        log_event(
            &tx,
            actor,
            "display.scene_renamed",
            &format!("{display}/{scene}"),
            &serde_json::json!({ "named": name.is_some() }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The household's names for ledger units (D63), by unit (`pack-id/unit-id`).
    pub fn unit_names(&self) -> Result<std::collections::BTreeMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT unit, name FROM unit_names")?;
        let out = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(out)
    }

    /// Name a ledger unit as the household calls it (D63); `None` gives it back the pack's name.
    /// The event log has the unit, not the name.
    pub fn set_unit_name(&self, unit: &str, name: Option<&str>, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        match name {
            Some(n) => tx.execute(
                "INSERT INTO unit_names (unit, name) VALUES (?1, ?2) \
                 ON CONFLICT (unit) DO UPDATE SET name = excluded.name",
                params![unit, n],
            )?,
            None => tx.execute("DELETE FROM unit_names WHERE unit = ?1", params![unit])?,
        };
        log_event(
            &tx,
            actor,
            "ledger.unit_renamed",
            unit,
            &serde_json::json!({ "named": name.is_some() }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Set a scene's cards (the Assistant choice on a display's row places or drops a chat card).
    /// False when there is no such scene.
    pub fn set_scene_cards(
        &self,
        display: &str,
        scene: &str,
        cards: &[fixture::Card],
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT layout FROM scenes WHERE display = ?1 AND id = ?2",
                params![display, scene],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(false);
        };
        let mut layout: Layout = serde_json::from_str(&raw)?;
        fixture::check_cards(&layout.grid, cards).map_err(StoreError::Invalid)?;
        layout.cards = cards.to_vec();
        tx.execute(
            "UPDATE scenes SET layout = ?1 WHERE display = ?2 AND id = ?3",
            params![serde_json::to_string(&layout)?, display, scene],
        )?;
        notes::prune_sketches(&tx, display)?;
        log_event(
            &tx,
            actor,
            "display.scene_cards_set",
            &format!("{display}/{scene}"),
            &serde_json::json!({ "kinds": cards.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>() }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Set one setting (or, with `None`, remove it) on every card of a display whose kind is one of
    /// `kinds` (a basic card's kind, with or without its pack's `basic-cards/`), in all its scenes:
    /// the speakers a Music card offers, the lights a Lights card shows. How many cards changed;
    /// `None` when there is no such display. The event says the key and the count, never the value.
    pub fn set_card_setting(
        &self,
        display: &str,
        kinds: &[&str],
        key: &str,
        value: Option<&serde_json::Value>,
        actor: &str,
    ) -> Result<Option<usize>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let known: Option<String> = tx
            .query_row("SELECT id FROM displays WHERE id = ?1", [display], |r| {
                r.get(0)
            })
            .optional()?;
        if known.is_none() {
            return Ok(None);
        }
        let scenes: Vec<(String, String)> = {
            let mut stmt = tx.prepare("SELECT id, layout FROM scenes WHERE display = ?1")?;
            stmt.query_map([display], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut changed = 0;
        for (scene, raw) in scenes {
            let mut layout: Layout = serde_json::from_str(&raw)?;
            let mut touched = false;
            for c in &mut layout.cards {
                let kind = c.kind.strip_prefix("basic-cards/").unwrap_or(&c.kind);
                if !kinds.contains(&kind) {
                    continue;
                }
                if !c.settings.is_object() {
                    c.settings = serde_json::json!({});
                }
                let Some(s) = c.settings.as_object_mut() else {
                    continue;
                };
                let before = s.get(key).cloned();
                match value {
                    Some(v) => {
                        s.insert(key.into(), v.clone());
                    }
                    None => {
                        s.remove(key);
                    }
                }
                if s.get(key) != before.as_ref() {
                    changed += 1;
                    touched = true;
                }
            }
            if touched {
                tx.execute(
                    "UPDATE scenes SET layout = ?1 WHERE display = ?2 AND id = ?3",
                    params![serde_json::to_string(&layout)?, display, scene],
                )?;
            }
        }
        if changed > 0 {
            log_event(
                &tx,
                actor,
                "display.card_setting_set",
                display,
                &serde_json::json!({ "key": key, "cards": changed }),
            )?;
        }
        tx.commit()?;
        Ok(Some(changed))
    }

    /// A display's scene rules, as stored (JSON).
    pub fn display_rules(&self, display: &str) -> Result<Option<serde_json::Value>> {
        let raw: Option<String> = self
            .conn()
            .query_row("SELECT rules FROM displays WHERE id = ?1", [display], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(match raw {
            Some(r) => Some(serde_json::from_str(&r)?),
            None => None,
        })
    }

    pub fn recent_events(&self, limit: u32) -> Result<Vec<EventRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, at, actor, action, subject FROM events ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit], |r| {
            Ok(EventRow {
                seq: r.get(0)?,
                at: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                subject: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

fn setup_done(conn: &Connection) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM meta WHERE key = 'setup_complete'",
            [],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn binding_row(r: &rusqlite::Row) -> rusqlite::Result<Result<Binding>> {
    let cap: String = r.get(1)?;
    let settings: String = r.get(4)?;
    let id: String = r.get(0)?;
    Ok((|| {
        let capability = Capability::from_id(&cap).ok_or_else(|| {
            StoreError::Invalid(format!("binding {id}: unknown capability {cap}"))
        })?;
        let settings = match serde_json::from_str(&settings)? {
            serde_json::Value::Object(m) => m,
            _ => {
                return Err(StoreError::Invalid(format!(
                    "binding {id}: settings are not an object"
                )));
            }
        };
        Ok(Binding {
            id: id.clone(),
            capability,
            provider: r.get(2)?,
            label: r.get(3)?,
            settings,
            is_default: r.get(5)?,
            secret_keys: serde_json::from_str(&r.get::<_, String>(6)?)?,
        })
    })())
}

/// A photo the household hid, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenPhoto {
    pub binding: String,
    pub photo: String,
    pub hidden_at: i64,
    /// Who hid it, as the log names them (`display:kitchen-panel`, `person:ada`).
    pub hidden_by: String,
}

/// A display's voice key (D46), as Settings lists it: never the key itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceKey {
    pub id: String,
    pub display: String,
    pub created_at: i64,
    pub last_used: Option<i64>,
    pub revoked_at: Option<i64>,
}

fn voice_key_row(r: &rusqlite::Row) -> rusqlite::Result<VoiceKey> {
    Ok(VoiceKey {
        id: r.get(0)?,
        display: r.get(1)?,
        created_at: r.get(2)?,
        last_used: r.get(3)?,
        revoked_at: r.get(4)?,
    })
}

/// How many devices one kiosk key may have attached at once (ADR 0003): the kiosk's own, and one
/// more, so an attach by someone else never pushes out the kiosk's working one.
pub const KIOSK_DEVICES: i64 = 2;

/// A display's kiosk key (ADR 0003), as Settings lists it: never the key itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KioskKey {
    pub id: String,
    pub display: String,
    /// The desktop user it was made for: only that uid may trade it for a ticket.
    pub uid: u32,
    pub created_at: i64,
    pub last_used: Option<i64>,
    pub revoked_at: Option<i64>,
}

fn kiosk_key_row(r: &rusqlite::Row) -> rusqlite::Result<KioskKey> {
    Ok(KioskKey {
        id: r.get(0)?,
        display: r.get(1)?,
        uid: r.get(2)?,
        created_at: r.get(3)?,
        last_used: r.get(4)?,
        revoked_at: r.get(5)?,
    })
}

/// A token a service actor presents (the token itself is never stored).
#[derive(Debug, Clone, Serialize)]
pub struct AgentToken {
    pub id: String,
    /// The service actor it belongs to.
    pub person: String,
    /// The person it acts for, if any: it may then do only what both may do.
    pub for_person: Option<String>,
    pub label: String,
    pub created_at: i64,
    pub revoked_at: Option<i64>,
}

fn agent_token_row(r: &rusqlite::Row) -> rusqlite::Result<AgentToken> {
    Ok(AgentToken {
        id: r.get(0)?,
        person: r.get(1)?,
        for_person: r.get(2)?,
        label: r.get(3)?,
        created_at: r.get(4)?,
        revoked_at: r.get(5)?,
    })
}

/// A proposal for a sensitive intent.
#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    pub id: String,
    pub intent: String,
    pub binding: Option<String>,
    pub params: serde_json::Map<String, serde_json::Value>,
    pub proposed_by: String,
    pub expires_at: i64,
    pub status: String,
}

fn proposal_row(r: &rusqlite::Row) -> rusqlite::Result<Result<Proposal>> {
    let params: String = r.get(3)?;
    let id: String = r.get(0)?;
    Ok((|| {
        let params = match serde_json::from_str(&params)? {
            serde_json::Value::Object(m) => m,
            _ => {
                return Err(StoreError::Invalid(format!(
                    "proposal {id}: params are not an object"
                )));
            }
        };
        Ok(Proposal {
            id: id.clone(),
            intent: r.get(1)?,
            binding: r.get(2)?,
            params,
            proposed_by: r.get(4)?,
            expires_at: r.get(5)?,
            status: r.get(6)?,
        })
    })())
}

/// Write one display and its scenes.
fn insert_display(tx: &Connection, d: &fixture::Display) -> Result<()> {
    tx.execute(
        "INSERT INTO displays (id, name, place, purpose, home_scene, safe_mode, profile, audience, rules, \
         while_locked, show_birthdays, show_rewards, show_notes) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            d.id,
            d.name,
            d.place,
            d.purpose,
            d.home_scene,
            d.safe_mode,
            serde_json::to_string(&d.profile)?,
            serde_json::to_string(&d.audience)?,
            serde_json::to_string(&d.rules)?,
            d.while_locked.as_str(),
            d.show_birthdays,
            d.show_rewards,
            d.show_notes,
        ],
    )?;
    for (pos, s) in d.scenes.iter().enumerate() {
        let layout = Layout {
            grid: s.grid,
            cards: s.cards.clone(),
            dim: s.dim,
        };
        tx.execute(
            "INSERT INTO scenes (display, id, name, position, layout) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                d.id,
                s.id,
                s.name,
                pos as i64,
                serde_json::to_string(&layout)?
            ],
        )?;
    }
    Ok(())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A scene as it is now (its name and layout), for "update it, as you showed it to me".
pub fn scene_digest(name: &str, layout: &Layout) -> String {
    sha256_hex(&serde_json::json!({ "name": name, "layout": layout }).to_string())
}

fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// How far a new install has come ([`Store::first_steps`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstSteps {
    /// The admin has signed in at least once.
    pub admin: bool,
    /// Screens paired with any display.
    pub paired: i64,
    /// Bindings to a real service, not the sample data.
    pub bound: i64,
}

impl FirstSteps {
    /// Set up: the admin has signed in, and a screen is paired or a service is connected. Until
    /// then the landing page shows the next steps.
    pub fn done(&self) -> bool {
        self.admin && (self.paired > 0 || self.bound > 0)
    }
}

/// How long a screen has to pick up a code once the admin has accepted it.
pub const CLAIM_SECS: i64 = 2 * 60;

/// A pairing code waiting on a display ([`Store::pairing_codes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairingCode {
    /// Seconds since the screen showed it.
    pub age_secs: i64,
    /// The admin entered it; the screen hasn't picked it up yet.
    pub accepted: bool,
}

pub(crate) fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

fn installed_row(r: &rusqlite::Row) -> rusqlite::Result<Installed> {
    Ok(Installed {
        id: r.get(0)?,
        name: r.get(1)?,
        version: r.get(2)?,
        source_url: r.get(3)?,
        commit: r.get(4)?,
        installed_at: r.get(5)?,
    })
}

fn bump_packs_rev(conn: &Connection) -> Result<()> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES ('packs_rev', '1') \
         ON CONFLICT (key) DO UPDATE SET value = CAST(value AS INTEGER) + 1",
        [],
    )?;
    Ok(())
}

fn log_event(
    conn: &Connection,
    actor: &str,
    action: &str,
    subject: &str,
    detail: &serde_json::Value,
) -> Result<()> {
    // At the store's fixed moment when one is set (Store::fix_clock), so a tick's day in the log
    // is the day the cards show; the real clock otherwise, as the column's default has it.
    conn.execute(
        "INSERT INTO events (at, actor, action, subject, detail) VALUES ( \
         COALESCE((SELECT at FROM temp.fixed_clock), strftime('%Y-%m-%dT%H:%M:%fZ', 'now')), \
         ?1, ?2, ?3, ?4)",
        params![actor, action, subject, detail.to_string()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::{SAMPLE_HOUSEHOLD, SAMPLE_LAB};

    fn stub() -> Fixture {
        fixture::parse(SAMPLE_HOUSEHOLD).unwrap()
    }

    #[test]
    fn a_fresh_store_is_not_set_up() {
        let s = Store::open_in_memory().unwrap();
        assert!(!s.is_set_up().unwrap());
        s.ping().unwrap();
    }

    #[test]
    fn installing_a_fixture_stores_people_displays_scenes_and_layouts() {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(&stub(), "setup").unwrap();
        assert!(s.is_set_up().unwrap());
        assert_eq!(
            s.install_name().unwrap().as_deref(),
            Some("The Sample Household")
        );

        let people = s.people().unwrap();
        assert_eq!(people.len(), 6);
        let helper = people.iter().find(|p| p.id == "house-helper").unwrap();
        assert_eq!(
            (helper.role.as_str(), helper.kind.as_deref()),
            ("service", Some("agent"))
        );

        let displays = s.displays().unwrap();
        assert_eq!(displays.len(), 2);
        // The kitchen panel: the day board template's three scenes (day board, picture show,
        // night), the family and chores scenes of first-party cards, and the lists.
        assert_eq!(
            displays.iter().map(|d| d.scenes.len()).collect::<Vec<_>>(),
            [6, 2]
        );

        let panel = s.display("kitchen-panel").unwrap().unwrap();
        assert_eq!(panel.home_scene, "day-board");
        assert!(panel.safe_mode);
        assert_eq!(panel.scenes[0].layout.grid.columns, 12);
        assert_eq!(panel.scenes[0].layout.cards.len(), 11);
        // Its night scene is drawn dark and dim.
        assert!(panel.scenes.iter().any(|s| s.id == "night" && s.layout.dim));
        assert!(s.display("missing").unwrap().is_none());

        let today = s.list("today").unwrap().unwrap();
        assert_eq!(today.items.len(), 3);

        let events = s.recent_events(10).unwrap();
        assert_eq!(events[0].action, "setup.fixture");
    }

    #[test]
    fn the_sample_lab_installs_with_a_robot_and_machines() {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(&fixture::parse(SAMPLE_LAB).unwrap(), "setup")
            .unwrap();
        let people = s.people().unwrap();
        assert!(
            people
                .iter()
                .any(|p| p.role == "service" && p.kind.as_deref() == Some("robot"))
        );
        let machines: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM machines", [], |r| r.get(0))
            .unwrap();
        assert!(machines > 0);
    }

    #[test]
    fn setup_happens_once() {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(&stub(), "setup").unwrap();
        assert!(matches!(
            s.install_fixture(&stub(), "setup"),
            Err(StoreError::AlreadySetUp)
        ));
        assert!(matches!(
            s.install_empty("Home", "Alex", "setup"),
            Err(StoreError::AlreadySetUp)
        ));
    }

    #[test]
    fn empty_setup_creates_the_first_adult() {
        let s = Store::open_in_memory().unwrap();
        assert!(matches!(
            s.install_empty(" ", "Alex", "setup"),
            Err(StoreError::Invalid(_))
        ));
        s.install_empty("Our home", "Alex", "setup").unwrap();
        let people = s.people().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(
            (people[0].name.as_str(), people[0].role.as_str()),
            ("Alex", "adult")
        );
    }

    #[test]
    fn a_failed_install_leaves_nothing_behind() {
        let s = Store::open_in_memory().unwrap();
        // A row that collides with a person the install inserts after the places, so the
        // transaction fails part-way through.
        s.conn()
            .execute(
                "INSERT INTO people (id, name, role) VALUES ('teo', 'Someone', 'adult')",
                [],
            )
            .unwrap();
        assert!(matches!(
            s.install_fixture(&stub(), "setup"),
            Err(StoreError::Db(_))
        ));
        assert!(!s.is_set_up().unwrap());
        assert!(
            s.places().unwrap().is_empty(),
            "places inserted before the failure were rolled back"
        );
        assert!(s.recent_events(10).unwrap().is_empty());
    }

    #[test]
    fn the_event_log_is_append_only() {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(&stub(), "setup").unwrap();
        let conn = s.conn();
        assert!(
            conn.execute("UPDATE events SET actor = 'someone'", [])
                .is_err()
        );
        assert!(conn.execute("DELETE FROM events", []).is_err());
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_new_data_dir_and_its_database_are_private() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("nested").join("data");
        let db = prepare_data_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&db), 0o600);

        // SQLite's write-ahead log, created on the first write, takes the database's mode.
        let s = Store::open(&db).unwrap();
        s.install_fixture(&stub(), "setup").unwrap();
        let wal = dir.join(format!("{DB_FILE}-wal"));
        assert!(wal.exists());
        assert_eq!(mode(&wal) & 0o077, 0, "the -wal file is owner-only");
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_readable_data_dir_and_database_are_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        for name in [DB_FILE.to_string(), format!("{DB_FILE}-wal")] {
            let p = dir.join(name);
            std::fs::write(&p, b"").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        let db = prepare_data_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&db), 0o600);
        assert_eq!(mode(&dir.join(format!("{DB_FILE}-wal"))), 0o600);
    }

    fn calendar_binding(id: &str, default: bool) -> Binding {
        Binding {
            id: id.into(),
            capability: Capability::Calendar,
            provider: "sample-data/household".into(),
            label: id.into(),
            settings: Default::default(),
            is_default: default,
            secret_keys: vec![],
        }
    }

    #[test]
    fn one_default_per_capability_and_it_passes_on() {
        let s = Store::open_in_memory().unwrap();
        // The first binding of a capability is its default even when not asked.
        s.save_binding(&calendar_binding("a", false), "test")
            .unwrap();
        assert_eq!(
            s.default_binding(Capability::Calendar).unwrap().unwrap().id,
            "a"
        );
        s.save_binding(&calendar_binding("b", false), "test")
            .unwrap();
        assert_eq!(
            s.default_binding(Capability::Calendar).unwrap().unwrap().id,
            "a"
        );
        s.save_binding(&calendar_binding("b", true), "test")
            .unwrap();
        assert_eq!(
            s.default_binding(Capability::Calendar).unwrap().unwrap().id,
            "b"
        );
        assert!(!s.binding("a").unwrap().unwrap().is_default);
        // Removing the default passes it to another binding of the capability.
        assert!(s.delete_binding("b", "test").unwrap());
        assert_eq!(
            s.default_binding(Capability::Calendar).unwrap().unwrap().id,
            "a"
        );
        assert!(!s.delete_binding("b", "test").unwrap());
        // An id can't move to another capability, and must be a plain id.
        let mut moved = calendar_binding("a", true);
        moved.capability = Capability::Weather;
        assert!(s.save_binding(&moved, "test").is_err());
        assert!(
            s.save_binding(&calendar_binding("Not An Id", true), "test")
                .is_err()
        );
    }

    #[test]
    fn a_version_2_database_gains_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "{SCHEMA_V1} {SCHEMA_V2} PRAGMA user_version = 2; INSERT INTO places (id, name) VALUES ('den', 'Den');"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.places().unwrap()[0].name, "Den");
        s.save_binding(&calendar_binding("a", true), "test")
            .unwrap();
        let v: i64 = s
            .conn()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
    }

    #[test]
    fn a_version_21_database_keeps_its_chores_when_they_can_repeat_monthly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "foreign_keys", true).unwrap();
            conn.execute_batch(&format!(
                "{} PRAGMA user_version = 21; \
                 INSERT INTO people (id, name, role) VALUES ('kit', 'Kit', 'child'), \
                   ('sam', 'Sam', 'child'); \
                 INSERT INTO chores (id, name, repeats, days, assignee, since, created_at, turns, \
                   turns_from, coins, coins_unit) VALUES \
                   ('bins', 'Bins', 'weekly', 'tue,fri', NULL, '2026-12-01', 2, 'kit,sam', \
                    '2026-12-10', 5, 'ledger/coins'), \
                   ('cat', 'Feed the cat', 'daily', '', 'kit', '2026-12-01', 1, '', NULL, NULL, \
                    NULL); \
                 INSERT INTO chore_days (chore, day, state, done_by, done_at, assignee) VALUES \
                   ('bins', '2026-12-01', 'done', 'admin', 7, 'kit'), \
                   ('cat', '2026-12-01', 'missed', NULL, NULL, 'kit'); \
                 INSERT INTO chore_swaps (chore, day, person) VALUES ('bins', '2026-12-04', 'kit');",
                MIGRATIONS[..21].concat()
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        // Every chore, day and swap as it was, in the order the chores were kept.
        let kept = s.chores().unwrap();
        let ids: Vec<&str> = kept.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["cat", "bins"]);
        let bins = &kept[1];
        assert_eq!(bins.repeats, chores::Repeats::Weekly);
        assert_eq!(bins.turns, ["kit", "sam"]);
        assert_eq!(bins.coins.as_ref().map(|c| c.amount), Some(5));
        assert_eq!(
            bins.turns_from.map(|d| d.to_string()).as_deref(),
            Some("2026-12-10")
        );
        let day = jiff::civil::date(2026, 12, 1);
        let d = s.chore_day("bins", day).unwrap().unwrap();
        assert_eq!(d.state, chores::DayState::Done);
        assert_eq!((d.done_by.as_deref(), d.done_at), (Some("admin"), Some(7)));
        assert_eq!(d.assignee.as_deref(), Some("kit"));
        assert_eq!(
            s.chore_day("cat", day).unwrap().unwrap().state,
            chores::DayState::Missed
        );
        assert_eq!(
            s.chore_person("bins", jiff::civil::date(2026, 12, 4))
                .unwrap()
                .as_deref(),
            Some("kit")
        );
        // The foreign keys still hold, and still cascade.
        let broken: Option<String> = s
            .conn()
            .query_row("SELECT \"table\" FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })
            .optional()
            .unwrap();
        assert_eq!(broken, None);
        s.remove_chore("bins", "t").unwrap();
        let left: i64 = s
            .conn()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM chore_days WHERE chore = 'bins') + \
                 (SELECT COUNT(*) FROM chore_swaps WHERE chore = 'bins')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
        // And a chore can repeat monthly now.
        let c = s
            .add_chore(
                &chores::NewChore {
                    id: None,
                    name: "Rent",
                    repeats: chores::Repeats::Monthly(chores::MonthDay::Last),
                    days: &[],
                    by: None,
                    assignee: None,
                    turns: &[],
                    coins: None,
                    paused: false,
                    since: day,
                },
                "t",
            )
            .unwrap();
        assert_eq!(
            s.chore(&c.id).unwrap().unwrap().repeats,
            chores::Repeats::Monthly(chores::MonthDay::Last)
        );
    }

    #[test]
    fn a_version_3_binding_gains_an_empty_secret_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "{SCHEMA_V1} {SCHEMA_V2} {SCHEMA_V3} PRAGMA user_version = 3; \
                 INSERT INTO bindings (id, capability, provider, label, settings, is_default) \
                 VALUES ('cal', 'calendar', 'sample-data/household', 'Cal', '{{}}', 1);"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let b = s.binding("cal").unwrap().unwrap();
        assert!(b.secret_keys.is_empty());
        let mut b2 = b.clone();
        b2.secret_keys = vec!["token".into()];
        s.save_binding(&b2, "test").unwrap();
        assert_eq!(s.binding("cal").unwrap().unwrap().secret_keys, ["token"]);
    }

    #[test]
    fn admin_codes_and_sessions_are_kept_as_hashes() {
        let s = Store::open_in_memory().unwrap();
        s.add_admin_code("0123abcd", 60).unwrap();
        s.add_admin_session("feedbeef", 60).unwrap();
        let stored: Vec<String> = s
            .conn()
            .prepare("SELECT hash FROM admin_codes UNION ALL SELECT hash FROM admin_sessions")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert_eq!(stored.len(), 2);
        assert!(
            stored
                .iter()
                .all(|h| h.len() == 64 && h != "0123abcd" && h != "feedbeef")
        );
        assert!(s.use_admin_code("0123abcd").unwrap());
        assert!(!s.use_admin_code("0123abcd").unwrap());
        assert!(s.admin_session_valid("feedbeef").unwrap());
        s.end_admin_session("feedbeef").unwrap();
        assert!(!s.admin_session_valid("feedbeef").unwrap());
    }

    /// Version 25 (D59): a display started from the day-board template lets everyday taps work while
    /// locked, as the template now says; any other display stays with nothing until the PIN.
    #[test]
    fn version_25_moves_day_board_displays_to_everyday_taps_and_no_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            let v24: String = MIGRATIONS[..24].concat();
            conn.execute_batch(&format!(
                "{v24} PRAGMA user_version = 24; \
                 INSERT INTO places (id, name) VALUES ('den', 'Den'); \
                 INSERT INTO displays (id, name, place, home_scene, safe_mode, profile, audience, template) \
                 VALUES ('board', 'Board', 'den', 'b', 1, '{{}}', '{{}}', 'day-board/day-board'), \
                        ('lab', 'Lab', 'den', 'b', 1, '{{}}', '{{}}', 'lab/command-center'), \
                        ('old', 'Old', 'den', 'b', 1, '{{}}', '{{}}', NULL);"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let got: Vec<(String, String)> = {
            let conn = s.conn();
            let mut q = conn
                .prepare("SELECT id, while_locked FROM displays ORDER BY id")
                .unwrap();
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<std::result::Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            got,
            [
                ("board".to_string(), "everyday".to_string()),
                ("lab".to_string(), "pin".to_string()),
                ("old".to_string(), "pin".to_string()),
            ]
        );
        // Only these two values are stored.
        assert!(
            s.conn()
                .execute(
                    "UPDATE displays SET while_locked = 'maybe' WHERE id = 'old'",
                    []
                )
                .is_err()
        );
    }

    /// Version 26 (D62): every display starts following its audience (NULL), and only 0 or 1 is
    /// stored as an adult's choice.
    #[test]
    fn version_26_leaves_every_display_following_its_audience() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            let v25: String = MIGRATIONS[..25].concat();
            conn.execute_batch(&format!(
                "{v25} PRAGMA user_version = 25; \
                 INSERT INTO places (id, name) VALUES ('den', 'Den'); \
                 INSERT INTO displays (id, name, place, home_scene, safe_mode, profile, audience) \
                 VALUES ('board', 'Board', 'den', 'b', 1, '{{}}', '{{}}');"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let got: Option<bool> = s
            .conn()
            .query_row(
                "SELECT show_birthdays FROM displays WHERE id = 'board'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(got, None);
        assert!(s.set_show_birthdays("board", Some(false), "test").unwrap());
        assert!(
            s.conn()
                .execute(
                    "UPDATE displays SET show_birthdays = 2 WHERE id = 'board'",
                    []
                )
                .is_err()
        );
    }

    /// Version 29 (D50): every display starts following its audience for rewards (NULL), and only
    /// 0 or 1 is stored as an adult's choice, logged.
    #[test]
    fn version_29_leaves_every_display_following_its_audience_for_rewards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            let v28: String = MIGRATIONS[..28].concat();
            conn.execute_batch(&format!(
                "{v28} PRAGMA user_version = 28; \
                 INSERT INTO places (id, name) VALUES ('den', 'Den'); \
                 INSERT INTO displays (id, name, place, home_scene, safe_mode, profile, audience) \
                 VALUES ('board', 'Board', 'den', 'b', 1, '{{}}', '{{}}');"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        let got: Option<bool> = s
            .conn()
            .query_row(
                "SELECT show_rewards FROM displays WHERE id = 'board'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(got, None);
        assert!(s.set_show_rewards("board", Some(true), "test").unwrap());
        assert!(!s.set_show_rewards("nowhere", Some(true), "test").unwrap());
        let got: Option<bool> = s
            .conn()
            .query_row(
                "SELECT show_rewards FROM displays WHERE id = 'board'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(got, Some(true));
        assert!(
            s.conn()
                .execute(
                    "UPDATE displays SET show_rewards = 2 WHERE id = 'board'",
                    []
                )
                .is_err()
        );
    }

    /// Version 28 (ADR 0005): rewards and their requests, empty, with their checks: a price a
    /// posting may move, a known state, and a reason for exactly the released ones.
    #[test]
    fn version_28_adds_rewards_and_requests_with_their_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            let v27: String = MIGRATIONS[..27].concat();
            conn.execute_batch(&format!(
                "{v27} PRAGMA user_version = 27; \
                 INSERT INTO people (id, name, role) VALUES ('kit', 'Kit', 'child');"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert!(s.rewards().unwrap().is_empty());
        assert!(s.waiting_requests().unwrap().is_empty());
        let conn = s.conn();
        conn.execute(
            "INSERT INTO rewards (id, name, unit, price, created_at) \
             VALUES (1, 'Kite', 'ledger/coins', 5, 0)",
            [],
        )
        .unwrap();
        for bad in [
            "INSERT INTO rewards (name, unit, price, created_at) VALUES ('X', 'u/u', 0, 0)",
            "INSERT INTO rewards (name, unit, price, created_at) VALUES ('X', 'u/u', 1000001, 0)",
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at, state) \
             VALUES (1, 'kit', 'ledger/coins', 5, 'Kite', 0, 'maybe')",
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at, state) \
             VALUES (1, 'kit', 'ledger/coins', 5, 'Kite', 0, 'released')",
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at, reason) \
             VALUES (1, 'kit', 'ledger/coins', 5, 'Kite', 0, 'expired')",
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at, state) \
             VALUES (1, 'kit', 'ledger/coins', 5, 'Kite', 0, 'spent')",
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at) \
             VALUES (2, 'kit', 'ledger/coins', 5, 'Kite', 0)",
        ] {
            assert!(conn.execute(bad, []).is_err(), "{bad}");
        }
        conn.execute(
            "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at) \
             VALUES (1, 'kit', 'ledger/coins', 5, 'Kite', 0)",
            [],
        )
        .unwrap();
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        assert!(matches!(Store::open(&path), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn a_version_1_database_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den-dash.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "{SCHEMA_V1} PRAGMA user_version = 1; INSERT INTO places (id, name) VALUES ('den', 'Den');"
            ))
            .unwrap();
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(s.places().unwrap()[0].name, "Den");
        assert!(s.installed_packs().unwrap().is_empty());
        let v: i64 = s
            .conn()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, SCHEMA_VERSION);
    }

    #[test]
    fn packs_and_the_theme_are_recorded_and_logged() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.packs_rev().unwrap(), 0);
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        s.record_pack(
            "night",
            "Night",
            "1",
            "https://example.com/night",
            &a,
            "{}",
            "admin",
        )
        .unwrap();
        assert_eq!(s.packs_rev().unwrap(), 1);
        let again = s
            .record_pack(
                "night",
                "Night",
                "2",
                "https://example.com/night",
                &b,
                "{}",
                "admin",
            )
            .unwrap();
        assert_eq!(again.commit, b);
        assert_eq!(s.installed_packs().unwrap().len(), 1);
        s.set_active_theme("night", "admin").unwrap();
        assert_eq!(s.active_theme().unwrap().as_deref(), Some("night"));
        assert_eq!(s.packs_rev().unwrap(), 3);
        let actions: Vec<String> = s
            .recent_events(5)
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert_eq!(
            actions,
            ["theme.chosen", "pack.installed", "pack.installed"]
        );
    }

    #[test]
    fn a_new_install_is_set_up_once_the_admin_has_signed_in_and_a_service_or_screen_is_there() {
        let s = Store::open_in_memory().unwrap();
        let none = FirstSteps {
            admin: false,
            paired: 0,
            bound: 0,
        };
        assert_eq!(s.first_steps().unwrap(), none);
        assert!(!none.done());
        // Each half alone is not enough.
        assert!(!FirstSteps { bound: 1, ..none }.done());
        assert!(!FirstSteps { paired: 1, ..none }.done());
        assert!(
            !FirstSteps {
                admin: true,
                ..none
            }
            .done()
        );
        assert!(
            FirstSteps {
                admin: true,
                bound: 1,
                ..none
            }
            .done()
        );
        assert!(
            FirstSteps {
                admin: true,
                paired: 2,
                ..none
            }
            .done()
        );

        // An admin code used once counts after its session has gone.
        s.add_admin_code("code-1", 60).unwrap();
        assert!(s.use_admin_code("code-1").unwrap());
        assert!(s.first_steps().unwrap().admin);
        // The sample data the setup page binds is not a service.
        crate::settings::bind_samples(&s, "test").unwrap();
        assert_eq!(s.first_steps().unwrap().bound, 0);
    }

    #[test]
    fn pairing_codes_say_their_age_and_an_accepted_one_gets_time_to_be_picked_up() {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(
            &crate::fixture::parse(crate::samples::SAMPLE_HOUSEHOLD).unwrap(),
            "test",
        )
        .unwrap();
        assert!(
            s.add_pairing("kitchen-panel", "CODE1", "req-1", 300)
                .unwrap()
        );
        assert!(
            s.add_pairing("kitchen-panel", "CODE2", "req-2", 300)
                .unwrap()
        );
        s.conn()
            .execute(
                "UPDATE display_pairings SET created_at = created_at - 250, expires_at = expires_at - 250 \
                 WHERE request_hash = ?1",
                [sha256_hex("req-1")],
            )
            .unwrap();
        let codes = s.pairing_codes("kitchen-panel").unwrap();
        assert_eq!(codes.len(), 2);
        assert!(codes[0].age_secs >= 250 && !codes[0].accepted);
        // Accepted with 50 s left: it now has CLAIM_SECS for the screen to pick it up.
        assert!(
            s.approve_pairing("kitchen-panel", "CODE1", "admin")
                .unwrap()
        );
        let left: i64 = s
            .conn()
            .query_row(
                "SELECT expires_at - ?1 FROM display_pairings WHERE request_hash = ?2",
                params![now_unix(), sha256_hex("req-1")],
                |r| r.get(0),
            )
            .unwrap();
        assert!(left > CLAIM_SECS - 5, "{left}");
        assert!(s.pairing_codes("kitchen-panel").unwrap()[0].accepted);

        // Dropping a browser's code takes only that one, and says why in the log.
        assert!(s.drop_pairing_request("req-2", "admin").unwrap());
        assert!(!s.drop_pairing_request("req-2", "admin").unwrap());
        assert_eq!(s.pairing_codes("kitchen-panel").unwrap().len(), 1);
        let n: i64 = s
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE action = 'display.pairing_dropped'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }
}
