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
    // Bring the database to this build's schema first, as serving it would.
    drop(store::Store::open(&db).map_err(|e| e.to_string())?);
    let partial = partial_path(to);
    let _ = fs::remove_file(&partial);
    let result = write_export(data_dir, &db, &partial).and_then(|e| {
        fs::rename(&partial, to).map_err(|e| format!("{}: {e}", to.display()))?;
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
    let tx = out.transaction().map_err(err)?;
    let left_out = scrub(&tx).map_err(err)?;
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

/// Remove from the copy what must not leave the install (see the module's notes).
fn scrub(tx: &rusqlite::Transaction) -> rusqlite::Result<LeftOut> {
    let mut left = LeftOut {
        screens: tx.query_row("SELECT count(*) FROM display_devices", [], |r| r.get(0))?,
        ..Default::default()
    };
    tx.execute_batch(
        "DELETE FROM display_devices; DELETE FROM display_pairings;
         DELETE FROM admin_sessions; DELETE FROM admin_codes;",
    )?;
    {
        let mut q = tx.prepare("SELECT id FROM displays WHERE pin IS NOT NULL ORDER BY id")?;
        left.pins = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    tx.execute("UPDATE displays SET pin = NULL", [])?;
    let rows: Vec<(String, String, String)> = {
        let mut q = tx.prepare("SELECT id, settings, secret_keys FROM bindings ORDER BY id")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, settings, secret_keys) in rows {
        let mut settings: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&settings).unwrap_or_default();
        let keys: Vec<String> = serde_json::from_str(&secret_keys).unwrap_or_default();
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
}

/// Restore the export file `from` into `data_dir`, which must not hold an install.
pub fn restore(from: &Path, data_dir: &Path) -> Result<Restored, String> {
    let db = data_dir.join(DB_FILE);
    // An empty database file is what a first start leaves before any setup: not an install.
    if fs::metadata(&db).is_ok_and(|m| m.len() > 0) {
        return Err(format!(
            "{} already holds an install; restore into an empty data directory (export this one \
             first if you need it)",
            data_dir.display()
        ));
    }
    let packs = data_dir.join("packs");
    if packs.read_dir().is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} already holds packs; restore into an empty data directory",
            packs.display()
        ));
    }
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
        })
        .unwrap_or_default();

    let db =
        store::prepare_data_dir(data_dir).map_err(|e| format!("{}: {e}", data_dir.display()))?;
    let partial = partial_path(&db);
    let result = (|| {
        let _ = fs::remove_file(&partial);
        create_private(&partial)?;
        fs::copy(from, &partial).map_err(|e| format!("{}: {e}", partial.display()))?;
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
        drop(store::Store::open(&db).map_err(|e| e.to_string())?);
        Ok(files.len())
    })();
    match result {
        Ok(pack_files) => Ok(Restored {
            left_out,
            from: from_version,
            pack_files,
        }),
        Err(e) => {
            // Leave the directory as empty as it was found.
            let _ = fs::remove_file(&partial);
            let _ = fs::remove_file(&db);
            let _ = fs::remove_dir_all(&packs);
            Err(e)
        }
    }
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

/// An empty file only this user can read.
fn create_private(p: &Path) -> Result<(), String> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
        .map(drop)
        .map_err(|e| format!("{}: {e}", p.display()))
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
