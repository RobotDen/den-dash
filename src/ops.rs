//! Export and restore (D21): an install's data in one file, and back.
//!
//! An export is one SQLite file: a copy of the database, made with `VACUUM INTO`, with the
//! files of installed packs inside it and a small `export_info` table saying what it is. What
//! would let someone in, or that is a secret, is **left out**, not encrypted:
//!
//! - secret settings (API keys, tokens, push secrets): removed from each binding, which keeps its
//!   other settings, so the admin enters them again on `/settings`;
//! - display PINs: removed, so a display in safe mode stays locked until the admin sets a PIN;
//! - paired screens, waiting pairing codes, admin codes and sessions: removed, so screens pair
//!   again and the admin signs in again.
//!
//! The copy is written with `secure_delete` and vacuumed, so what was removed isn't left in its
//! free pages either. Restoring reads the file into an empty data directory, writes the pack files
//! back and opens the database, which applies any newer migrations. An export from a newer Den
//! Dash than this one is refused.

use crate::store::{self, DB_FILE};
use rusqlite::{Connection, OpenFlags, params};
use std::fs;
use std::path::{Component, Path, PathBuf};

/// What an export file says it is.
pub const EXPORT_FORMAT: &str = "den-dash/export@0";
/// The largest pack file exported, and the most bytes of pack files in all.
const MAX_PACK_FILE: u64 = 16 * 1024 * 1024;
const MAX_PACK_BYTES: u64 = 256 * 1024 * 1024;

/// What an export or a restore left out: what the admin enters or does again.
#[derive(Debug, Default, PartialEq)]
pub struct LeftOut {
    /// Bindings, and the keys of the secret settings removed from them.
    pub secrets: Vec<(String, Vec<String>)>,
    /// Displays whose safe-mode PIN was removed.
    pub pins: Vec<String>,
    /// Paired screens, which pair again.
    pub screens: i64,
    /// Live tokens of agents and robots (D17), which an admin issues again.
    pub agent_tokens: i64,
    /// People's own PINs for the wall (D49), which an adult sets again: a short PIN's hash could
    /// be guessed offline from the file.
    pub person_pins: i64,
    /// Live kiosk keys (ADR 0003): each is bound to a user id on the machine it was made on, and
    /// `kiosk-setup.sh` makes a new one.
    pub kiosk_keys: i64,
}

impl LeftOut {
    /// What to do after a restore, one line each; empty when nothing was left out.
    pub fn to_do(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .secrets
            .iter()
            .map(|(b, keys)| format!("binding {b}: enter {} again on /settings", keys.join(", ")))
            .collect();
        out.extend(
            self.pins
                .iter()
                .map(|d| format!("display {d}: set its safe-mode PIN again")),
        );
        if self.screens > 0 {
            out.push(format!(
                "{} paired screen{} must pair again",
                self.screens,
                if self.screens == 1 { "" } else { "s" }
            ));
        }
        if self.agent_tokens > 0 {
            out.push(format!(
                "{} agent token{}: issue again on /settings/agents",
                self.agent_tokens,
                if self.agent_tokens == 1 { "" } else { "s" }
            ));
        }
        if self.person_pins > 0 {
            out.push(format!(
                "{} {} PINs: set them again on Settings → Household",
                self.person_pins,
                if self.person_pins == 1 {
                    "person's"
                } else {
                    "people's"
                }
            ));
        }
        if self.kiosk_keys > 0 {
            out.push(format!(
                "{} kiosk key{}: run kiosk-setup.sh again on the kiosk",
                self.kiosk_keys,
                if self.kiosk_keys == 1 { "" } else { "s" }
            ));
        }
        out
    }
}

/// An export that was written.
#[derive(Debug)]
pub struct Exported {
    pub left_out: LeftOut,
    pub pack_files: usize,
    pub schema: i64,
}

/// Write the install in `data_dir` to the export file `to`, which must not exist yet.
pub fn export(data_dir: &Path, to: &Path) -> Result<Exported, String> {
    let db = data_dir.join(DB_FILE);
    if !db.is_file() {
        return Err(format!(
            "no install in {}: nothing to export",
            data_dir.display()
        ));
    }
    if to.exists() {
        return Err(format!(
            "{} already exists; choose another name",
            to.display()
        ));
    }
    // Exported at the database's own schema version: never migrated here, since a server (perhaps
    // an older one) may be running on it. A restore applies the newer migrations.
    let partial = partial_path(to);
    let _ = fs::remove_file(&partial);
    let result = write_export(data_dir, &db, &partial).and_then(|e| {
        // A link, not a rename: if something made `to` meanwhile, this fails instead of replacing
        // it. FAT and exFAT (a USB stick) and some network mounts have no links: there, check again
        // and rename.
        match fs::hard_link(&partial, to) {
            Ok(()) => {
                let _ = fs::remove_file(&partial);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists || to.exists() => {
                return Err(format!("{}: {e}", to.display()));
            }
            Err(_) => fs::rename(&partial, to).map_err(|e| format!("{}: {e}", to.display()))?,
        }
        Ok(e)
    });
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn write_export(data_dir: &Path, db: &Path, partial: &Path) -> Result<Exported, String> {
    let err = |e: rusqlite::Error| format!("exporting: {e}");
    create_private(partial)?;
    {
        let src = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
        src.busy_timeout(std::time::Duration::from_secs(10))
            .map_err(err)?;
        src.execute("VACUUM INTO ?1", [partial.to_string_lossy()])
            .map_err(err)?;
    }
    let mut out = Connection::open(partial).map_err(err)?;
    out.pragma_update(None, "journal_mode", "DELETE")
        .map_err(err)?;
    out.pragma_update(None, "secure_delete", true)
        .map_err(err)?;
    let schema: i64 = out
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(err)?;
    if schema > store::schema_version() {
        return Err(format!(
            "this install's data is newer than this build understands (schema {schema}, this \
             build {}); export it with the Den Dash that runs it",
            store::schema_version()
        ));
    }
    let tx = out.transaction().map_err(err)?;
    let left_out = scrub(&tx, &data_dir.join("packs")).map_err(err)?;
    tx.execute_batch(
        "CREATE TABLE export_info (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE export_files (path TEXT PRIMARY KEY, data BLOB NOT NULL);",
    )
    .map_err(err)?;
    let created = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    for (k, v) in [
        ("format", EXPORT_FORMAT.to_string()),
        ("den_dash", env!("CARGO_PKG_VERSION").to_string()),
        ("schema", schema.to_string()),
        ("created", created),
        (
            "left_out",
            serde_json::json!({
                "secrets": left_out.secrets,
                "pins": left_out.pins,
                "screens": left_out.screens,
                "agent_tokens": left_out.agent_tokens,
                "person_pins": left_out.person_pins,
                "kiosk_keys": left_out.kiosk_keys,
            })
            .to_string(),
        ),
    ] {
        tx.execute(
            "INSERT INTO export_info (key, value) VALUES (?1, ?2)",
            params![k, v],
        )
        .map_err(err)?;
    }
    let files = pack_files(&data_dir.join("packs"))?;
    for (path, data) in &files {
        tx.execute(
            "INSERT INTO export_files (path, data) VALUES (?1, ?2)",
            params![path, data],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)?;
    out.execute_batch("VACUUM;").map_err(err)?;
    drop(out);
    fs::File::open(partial)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", partial.display()))?;
    Ok(Exported {
        left_out,
        pack_files: files.len(),
        schema,
    })
}

/// Remove from the copy what must not leave the install (see the module's notes). The copy is at
/// the database's own schema version, so only the tables and columns it has are touched.
fn scrub(tx: &rusqlite::Transaction, packs_dir: &Path) -> rusqlite::Result<LeftOut> {
    let has_table = |t: &str| -> rusqlite::Result<bool> {
        tx.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [t],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
    };
    let has_column = |t: &str, c: &str| -> rusqlite::Result<bool> {
        tx.query_row(
            "SELECT count(*) FROM pragma_table_info(?1) WHERE name = ?2",
            [t, c],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
    };
    let mut left = LeftOut::default();
    if has_table("display_devices")? {
        left.screens = tx.query_row("SELECT count(*) FROM display_devices", [], |r| r.get(0))?;
    }
    if has_table("agent_tokens")? {
        left.agent_tokens = tx.query_row(
            "SELECT count(*) FROM agent_tokens WHERE revoked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
    }
    if has_table("kiosk_keys")? {
        left.kiosk_keys = tx.query_row(
            "SELECT count(*) FROM kiosk_keys WHERE revoked_at IS NULL",
            [],
            |r| r.get(0),
        )?;
    }
    for t in [
        "kiosk_keys",
        "display_devices",
        "display_pairings",
        "admin_sessions",
        "admin_codes",
        "agent_tokens",
    ] {
        if has_table(t)? {
            tx.execute(&format!("DELETE FROM {t}"), [])?;
        }
    }
    if has_column("displays", "pin")? {
        let mut q = tx.prepare("SELECT id FROM displays WHERE pin IS NOT NULL ORDER BY id")?;
        left.pins = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(q);
        tx.execute("UPDATE displays SET pin = NULL", [])?;
    }
    // People's own PINs (D49): left out, as a display's are.
    if has_table("person_pins")? {
        left.person_pins = tx.query_row("SELECT count(*) FROM person_pins", [], |r| r.get(0))?;
        tx.execute("DELETE FROM person_pins", [])?;
    }
    // Notes (D53): only what is current. Not what a Clear took, nor notes already dismissed.
    if has_table("sketches")? {
        tx.execute("UPDATE sketches SET cleared = NULL, cleared_at = NULL", [])?;
        tx.execute("DELETE FROM sketches WHERE strokes = '[]'", [])?;
        tx.execute("DELETE FROM notes WHERE dismissed_at IS NOT NULL", [])?;
    }
    if !has_table("bindings")? {
        return Ok(left);
    }
    // A binding's secrets: the keys saved as secret with it, and the ones its provider's manifest
    // declares secret now (as the settings page hides them).
    let installed: Vec<crate::pack::Installed> = if has_table("packs")? {
        let mut q = tx.prepare(
            "SELECT id, name, version, source_url, commit_id, installed_at FROM packs ORDER BY id",
        )?;
        q.query_map([], |r| {
            Ok(crate::pack::Installed {
                id: r.get(0)?,
                name: r.get(1)?,
                version: r.get(2)?,
                source_url: r.get(3)?,
                commit: r.get(4)?,
                installed_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?
    } else {
        Vec::new()
    };
    let reg = crate::pack::Registry::load(&installed, packs_dir, None);
    let saved_keys = has_column("bindings", "secret_keys")?;
    let rows: Vec<(String, String, String, String)> = {
        let mut q = tx.prepare(if saved_keys {
            "SELECT id, provider, settings, secret_keys FROM bindings ORDER BY id"
        } else {
            "SELECT id, provider, settings, '[]' FROM bindings ORDER BY id"
        })?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, provider, settings, secret_keys) in rows {
        let mut settings: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&settings).unwrap_or_default();
        let mut keys: Vec<String> = serde_json::from_str(&secret_keys).unwrap_or_default();
        if let Some(i) = reg.integration(&provider) {
            keys.extend(i.entry.secret_keys().map(str::to_string));
        }
        keys.sort();
        keys.dedup();
        let removed: Vec<String> = keys
            .into_iter()
            .filter(|k| settings.remove(k).is_some())
            .collect();
        if !removed.is_empty() {
            tx.execute(
                "UPDATE bindings SET settings = ?1 WHERE id = ?2",
                params![serde_json::Value::Object(settings).to_string(), id],
            )?;
            left.secrets.push((id, removed));
        }
    }
    Ok(left)
}

/// Every regular file under `dir`, by its path relative to it (with `/`). Links are skipped.
fn pack_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut total = 0u64;
    if !dir.is_dir() {
        return Ok(out);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&d)
            .map_err(|e| format!("{}: {e}", d.display()))?
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{}: {e}", d.display()))?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let path = e.path();
            let meta =
                fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                if meta.len() > MAX_PACK_FILE {
                    return Err(format!("{} is larger than an export takes", path.display()));
                }
                total += meta.len();
                if total > MAX_PACK_BYTES {
                    return Err("the installed packs are larger than an export takes".into());
                }
                let rel = path
                    .strip_prefix(dir)
                    .map_err(|_| format!("{}: outside the packs", path.display()))?;
                let rel = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                out.push((rel, data));
            }
        }
    }
    Ok(out)
}

/// A restore that was done.
#[derive(Debug)]
pub struct Restored {
    pub left_out: LeftOut,
    /// The Den Dash version that wrote the export.
    pub from: String,
    pub pack_files: usize,
    /// Sketches and notes in the export that failed the checks a live write gets, left out.
    pub dropped_sketches: usize,
    pub dropped_notes: usize,
    /// Practice decks, places and reviews left out the same way.
    pub dropped_practice: usize,
}

/// Restore the export file `from` into `data_dir`, which must not hold an install.
pub fn restore(from: &Path, data_dir: &Path) -> Result<Restored, String> {
    let packs = data_dir.join("packs");
    empty_data_dir(data_dir)?;
    let err = |e: rusqlite::Error| format!("{}: not a Den Dash export ({e})", from.display());
    let (info, schema) = {
        let c = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(err)?;
        let schema: i64 = c
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(err)?;
        let info: std::collections::HashMap<String, String> = c
            .prepare("SELECT key, value FROM export_info")
            .and_then(|mut q| {
                q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(err)?;
        (info, schema)
    };
    if info.get("format").map(String::as_str) != Some(EXPORT_FORMAT) {
        return Err(format!(
            "{}: not a Den Dash export this build reads",
            from.display()
        ));
    }
    let from_version = info.get("den_dash").cloned().unwrap_or_default();
    if schema > store::schema_version() {
        return Err(format!(
            "{} was exported by Den Dash {from_version}, whose data is newer than this build \
             understands (schema {schema}, this build {}); restore it with that version or newer",
            from.display(),
            store::schema_version()
        ));
    }
    let left_out = info
        .get("left_out")
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .map(|v| LeftOut {
            secrets: serde_json::from_value(v["secrets"].clone()).unwrap_or_default(),
            pins: serde_json::from_value(v["pins"].clone()).unwrap_or_default(),
            screens: v["screens"].as_i64().unwrap_or(0),
            agent_tokens: v["agent_tokens"].as_i64().unwrap_or(0),
            person_pins: v["person_pins"].as_i64().unwrap_or(0),
            kiosk_keys: v["kiosk_keys"].as_i64().unwrap_or(0),
        })
        .unwrap_or_default();

    let db =
        store::prepare_data_dir(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let partial = partial_path(&db);
    let result = (|| {
        let _ = fs::remove_file(&partial);
        // Copied into a file made private, not with fs::copy, which would carry the export
        // file's own permissions over to the database.
        let mut out = create_private(&partial)?;
        let mut src = fs::File::open(from).map_err(|e| format!("{}: {e}", from.display()))?;
        std::io::copy(&mut src, &mut out)
            .and_then(|_| out.sync_all())
            .map_err(|e| format!("{}: {e}", partial.display()))?;
        drop(out);
        let c = Connection::open(&partial).map_err(err)?;
        let files: Vec<(String, Vec<u8>)> = c
            .prepare("SELECT path, data FROM export_files ORDER BY path")
            .and_then(|mut q| {
                q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(err)?;
        for (path, data) in &files {
            let rel = safe_relative(path)
                .ok_or_else(|| format!("{}: a pack file has a bad path", from.display()))?;
            let target = packs.join(rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            fs::write(&target, data).map_err(|e| format!("{}: {e}", target.display()))?;
        }
        c.execute_batch("DROP TABLE export_info; DROP TABLE export_files; VACUUM;")
            .map_err(err)?;
        drop(c);
        fs::rename(&partial, &db).map_err(|e| format!("{}: {e}", db.display()))?;
        // Opening applies the migrations newer than the export, in one transaction.
        let s = store::Store::open(&db).map_err(|e| e.to_string())?;
        let dropped = s.check_restored_notes().map_err(|e| e.to_string())?;
        let practice = s.check_restored_practice().map_err(|e| e.to_string())?;
        s.end_restored_sprint().map_err(|e| e.to_string())?;
        drop(s);
        Ok((files.len(), dropped, practice))
    })();
    match result {
        Ok((pack_files, (dropped_sketches, dropped_notes), dropped_practice)) => Ok(Restored {
            left_out,
            from: from_version,
            pack_files,
            dropped_sketches,
            dropped_notes,
            dropped_practice,
        }),
        Err(e) => {
            // Leave the directory as empty as it was found.
            let _ = fs::remove_file(&partial);
            for suffix in ["", "-wal", "-shm"] {
                let _ = fs::remove_file(data_dir.join(format!("{DB_FILE}{suffix}")));
            }
            let _ = fs::remove_dir_all(&packs);
            Err(e)
        }
    }
}

/// Refuse a data directory that holds anything but what a first start leaves (an empty database
/// file and an empty `packs` directory). A leftover `-wal` in particular: SQLite would apply it
/// to the restored database and bring the old install back, secrets and all.
fn empty_data_dir(data_dir: &Path) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(data_dir) else {
        return Ok(());
    };
    for e in entries {
        let e = e.map_err(|e| format!("{}: {e}", data_dir.display()))?;
        let name = e.file_name();
        let meta = fs::symlink_metadata(e.path())
            .map_err(|err| format!("{}: {err}", e.path().display()))?;
        let empty_db = name == DB_FILE && meta.is_file() && meta.len() == 0;
        let empty_packs = name == "packs"
            && meta.is_dir()
            && fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_none());
        if !(empty_db || empty_packs) {
            return Err(format!(
                "{} is not empty (it holds {}); restore into an empty data directory, and export \
                 the install there first if you need it",
                data_dir.display(),
                name.to_string_lossy()
            ));
        }
    }
    Ok(())
}

/// A pack file's stored path as a relative path of plain names, or None.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    (!path.is_empty()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && p.components().all(|c| matches!(c, Component::Normal(_))))
    .then(|| p.to_path_buf())
}

fn partial_path(p: &Path) -> PathBuf {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    p.with_file_name(format!(".{name}.partial"))
}

/// A new, empty file only this user can read.
fn create_private(p: &Path) -> Result<fs::File, String> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p).map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_file_paths_stay_inside_the_packs_directory() {
        assert!(safe_relative("ical/den-pack.toml").is_some());
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a/./b", "a\\b"] {
            assert!(safe_relative(bad).is_none(), "{bad}");
        }
    }
}
