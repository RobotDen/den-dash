//! The embedded database: one SQLite file per install (D7, D21).
//!
//! Layouts, screen profiles and audiences are stored as JSON data, not as code or columns, so a
//! layout can change without a schema change (D12). Every write goes through a transaction and
//! leaves a row in the append-only `events` table, the event log that later rules, engagement and
//! agents read (D22).

use crate::fixture::{self, Fixture, Role};
use crate::pack::Installed;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

const SCHEMA_VERSION: i64 = 2;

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

pub struct Store {
    conn: Mutex<Connection>,
}

#[derive(Debug)]
pub enum StoreError {
    /// First-run setup has already been done; the install can't be set up twice.
    AlreadySetUp,
    Invalid(String),
    Db(rusqlite::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::AlreadySetUp => write!(f, "this install is already set up"),
            StoreError::Invalid(msg) => write!(f, "{msg}"),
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
    pub profile: fixture::Profile,
    pub audience: fixture::Audience,
    pub scenes: Vec<SceneView>,
}

#[derive(Debug, Serialize)]
pub struct SceneView {
    pub id: String,
    pub name: String,
    pub layout: Layout,
}

/// A scene's layout as stored: the grid and the cards placed on it.
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Layout {
    pub grid: fixture::Grid,
    pub cards: Vec<fixture::Card>,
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
        match version {
            0 => {
                conn.execute_batch(&format!(
                    "BEGIN; {SCHEMA_V1} {SCHEMA_V2} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
            }
            1 => {
                conn.execute_batch(&format!(
                    "BEGIN; {SCHEMA_V2} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
            }
            SCHEMA_VERSION => {}
            newer => {
                return Err(StoreError::Invalid(format!(
                    "the database has schema version {newer}, newer than this build understands \
                     ({SCHEMA_VERSION}); use a newer Den Dash"
                )));
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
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
                "INSERT INTO people (id, name, role, kind) VALUES (?1, ?2, ?3, ?4)",
                params![p.id, p.name, p.role.as_str(), p.kind.map(|k| k.as_str())],
            )?;
        }
        for d in &f.displays {
            tx.execute(
                "INSERT INTO displays (id, name, place, purpose, home_scene, safe_mode, profile, audience) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    d.id,
                    d.name,
                    d.place,
                    d.purpose,
                    d.home_scene,
                    d.safe_mode,
                    serde_json::to_string(&d.profile)?,
                    serde_json::to_string(&d.audience)?,
                ],
            )?;
            for (pos, s) in d.scenes.iter().enumerate() {
                let layout = Layout {
                    grid: s.grid,
                    cards: s.cards.clone(),
                };
                tx.execute(
                    "INSERT INTO scenes (display, id, name, position, layout) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![d.id, s.id, s.name, pos as i64, serde_json::to_string(&layout)?],
                )?;
            }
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
                "SELECT id, name, place, purpose, home_scene, safe_mode, profile, audience \
                 FROM displays WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, name, place, purpose, home_scene, safe_mode, profile, audience)) = head
        else {
            return Ok(None);
        };
        let mut stmt = conn
            .prepare("SELECT id, name, layout FROM scenes WHERE display = ?1 ORDER BY position")?;
        let raw: Vec<(String, String, String)> = stmt
            .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let mut scenes = Vec::with_capacity(raw.len());
        for (sid, sname, layout) in raw {
            scenes.push(SceneView {
                id: sid,
                name: sname,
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
            profile: serde_json::from_str(&profile)?,
            audience: serde_json::from_str(&audience)?,
            scenes,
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
    conn.execute(
        "INSERT INTO events (actor, action, subject, detail) VALUES (?1, ?2, ?3, ?4)",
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
        assert!(displays.iter().all(|d| d.scenes.len() == 2));

        let panel = s.display("kitchen-panel").unwrap().unwrap();
        assert_eq!(panel.home_scene, "day-board");
        assert!(panel.safe_mode);
        assert_eq!(panel.scenes[0].layout.grid.columns, 12);
        assert_eq!(panel.scenes[0].layout.cards.len(), 4);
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
}
