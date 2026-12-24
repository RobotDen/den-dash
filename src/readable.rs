//! A readable export (D56): an export's data as files a person can open, for keeping or reading
//! elsewhere: Markdown for the household's people, places and lists, Den Dash's chores, the
//! ledger's postings (with rewards and their requests) and the proposals, and the event log as
//! CSV. Not something to restore from.
//!
//! It is made from an export file ([`crate::ops::export`]), never from the live
//! database, so it leaves out exactly what an export leaves out: secrets, PINs and their hashes,
//! paired screens, tokens and keys. Bindings and displays, which hold settings rather than the
//! household's own things, aren't in it at all. Each file is written at the export's own schema
//! version: a column a version has is shown, one it doesn't isn't.

use crate::ops::EXPORT_FORMAT;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// One file of a readable export, and how many rows (people, events, ...) it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub name: String,
    pub rows: usize,
}

/// A readable export that was written.
#[derive(Debug)]
pub struct Written {
    pub files: Vec<File>,
    /// What the export left out, as its to-do lines.
    pub left_out: Vec<String>,
}

/// Write export file `export` as a readable export into directory `dir`, which must not exist
/// yet. The directory and its files are private to the user who runs it. On a failure, nothing is
/// left at `dir`.
pub fn write(export: &Path, dir: &Path) -> Result<Written, String> {
    if dir.exists() || fs::symlink_metadata(dir).is_ok() {
        return Err(format!(
            "{} already exists; choose another name",
            dir.display()
        ));
    }
    let db = Connection::open_with_flags(export, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("{}: {e}", export.display()))?;
    let format: Option<String> = db
        .query_row(
            "SELECT value FROM export_info WHERE key = 'format'",
            [],
            |r| r.get(0),
        )
        .ok();
    if format.as_deref() != Some(EXPORT_FORMAT) {
        return Err(format!("{} is not a Den Dash export", export.display()));
    }
    let mut b = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = write_all(&db, dir);
    if result.is_err() {
        // Only what this made: the files it wrote, then the directory itself.
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
        let _ = fs::remove_dir(dir);
    }
    result
}

fn write_all(db: &Connection, dir: &Path) -> Result<Written, String> {
    let info = |k: &str| -> String {
        db.query_row("SELECT value FROM export_info WHERE key = ?1", [k], |r| {
            r.get(0)
        })
        .unwrap_or_default()
    };
    let mut files = Vec::new();
    let put =
        |files: &mut Vec<File>, name: &str, text: String, rows: usize| -> Result<(), String> {
            let path = dir.join(name);
            let mut o = fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            use std::io::Write as _;
            o.open(&path)
                .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|_| f.sync_all()))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            files.push(File {
                name: name.to_string(),
                rows,
            });
            Ok(())
        };
    let q = Reader(db);

    let (t, n) = q.table_md("People", "people", "rowid")?;
    put(&mut files, "people.md", t, n)?;
    let (t, n) = q.table_md("Places", "places", "rowid")?;
    put(&mut files, "places.md", t, n)?;
    let (t, n) = q.lists_md()?;
    put(&mut files, "lists.md", t, n)?;
    let (mut t, n) = q.table_md("Chores Den Dash keeps", "chores", "rowid")?;
    for (title, table, order) in [
        ("Each day of a chore", "chore_days", "chore, day"),
        ("Turns swapped for a day", "chore_swaps", "chore, day"),
    ] {
        if q.has(table)? {
            let (more, _) = q.table_md(title, table, order)?;
            t.push('\n');
            t.push_str(&more.replacen("# ", "## ", 1));
        }
    }
    put(&mut files, "chores.md", t, n)?;
    let (mut t, n) = q.table_md("Ledger postings", "ledger_entries", "seq")?;
    for (title, table, order) in [
        ("The household's names for units", "unit_names", "unit"),
        ("Rewards", "rewards", "id"),
        ("Requests for rewards", "reward_requests", "id"),
    ] {
        if q.has(table)? {
            let (more, _) = q.table_md(title, table, order)?;
            t.push('\n');
            t.push_str(&more.replacen("# ", "## ", 1));
        }
    }
    put(&mut files, "ledger.md", t, n)?;
    let (t, n) = q.table_md("Proposals", "proposals", "created_at, id")?;
    put(&mut files, "proposals.md", t, n)?;
    let (t, n) = q.table_csv("events", "seq")?;
    put(&mut files, "events.csv", t, n)?;
    if q.has("notes")? {
        let (t, n) = q.table_md("Notes", "notes", "id")?;
        put(&mut files, "notes.md", t, n)?;
        if q.has("practice_decks")? {
            let (mut t, n) = q.table_md("Practice decks", "practice_decks", "id")?;
            for (title, table, order) in [
                ("Where everyone is", "practice_state", "deck, person, item"),
                ("Reviews", "practice_reviews", "id"),
            ] {
                let (more, _) = q.table_md(title, table, order)?;
                t.push('\n');
                t.push_str(&more.replacen("# ", "## ", 1));
            }
            put(&mut files, "practice.md", t, n)?;
        }
        let (cols, rows) = q.rows("sketches", "display, card")?;
        let at = |name: &str| cols.iter().position(|c| c == name);
        if let (Some(d), Some(c), Some(s)) = (at("display"), at("card"), at("strokes")) {
            for (i, r) in rows.iter().enumerate() {
                let Some(svg) = crate::store::notes::svg(&r[s].text) else {
                    continue;
                };
                // The ids made safe for a file name, and numbered so no two are the same.
                let safe = |t: &str| -> String {
                    t.chars()
                        .take(40)
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || c == '-' {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect()
                };
                let name = format!(
                    "sketch-{}-{}-{}.svg",
                    i + 1,
                    safe(&r[d].text),
                    safe(&r[c].text)
                );
                put(&mut files, &name, svg, 1)?;
            }
        }
    }

    let left: serde_json::Value = serde_json::from_str(&info("left_out")).unwrap_or_default();
    #[allow(clippy::needless_update)]
    let left_out = crate::ops::LeftOut {
        secrets: serde_json::from_value(left["secrets"].clone()).unwrap_or_default(),
        pins: serde_json::from_value(left["pins"].clone()).unwrap_or_default(),
        screens: left["screens"].as_i64().unwrap_or(0),
        agent_tokens: left["agent_tokens"].as_i64().unwrap_or(0),
        kiosk_keys: left["kiosk_keys"].as_i64().unwrap_or(0),
        person_pins: left["person_pins"].as_i64().unwrap_or(0),
        // What a later version leaves out too (unknown here) reads as nothing.
        ..Default::default()
    }
    .to_do();
    let mut readme = format!(
        "# A readable export of Den Dash\n\nExported by Den Dash {} on {} (data version {}). \
         These files are for reading: restore from the export file (`den-dash restore`), not from \
         them.\n\n| File | What | Rows |\n|---|---|---|\n",
        cell(&info("den_dash")),
        cell(&info("created")),
        cell(&info("schema")),
    );
    for (f, what) in files.iter().zip(
        [
            "the household's people: adults, children, guests, agents and robots",
            "the household's places",
            "the household's own lists and their items",
            "the chores Den Dash keeps, each day of them, and swapped turns",
            "the ledger's postings (coins, stars and other units), rewards and requests for them",
            "proposals waiting for an adult, and decided ones",
            "the event log: who did what, when (CSV)",
            "the notes people have left each other",
        ]
        .into_iter()
        .chain(std::iter::repeat("a sketch, by its display and card")),
    ) {
        let what = match f.name.as_str() {
            "practice.md" => "practice decks, where everyone is in them, and their reviews",
            _ => what,
        };
        let _ = writeln!(readme, "| {} | {what} | {} |", f.name, f.rows);
    }
    readme.push_str(
        "\nIn events.csv, text that a spreadsheet would take for a formula (it starts with =, +, -, @ \
         or a tab) has a ' before it, so it opens as the text it is.\n",
    );
    readme.push_str(
        "\nLeft out, as from every export: secrets (tokens, keys), PINs and their hashes, paired \
         screens, agents' tokens and kiosk keys. Bindings and displays aren't in these files.\n",
    );
    put(&mut files, "README.md", readme, 0)?;
    Ok(Written { files, left_out })
}

/// Reads an export's tables as they are at its schema version.
struct Reader<'a>(&'a Connection);

impl Reader<'_> {
    fn has(&self, table: &str) -> Result<bool, String> {
        self.0
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .map_err(|e| format!("reading the export: {e}"))
    }

    /// A table's columns and rows, each value as text (a time in seconds as a UTC time).
    fn rows(&self, table: &str, order: &str) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
        let err = |e: rusqlite::Error| format!("reading {table}: {e}");
        if !self.has(table)? {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut q = self
            .0
            .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
            .map_err(err)?;
        let cols: Vec<String> = q.column_names().map(str::to_string).collect();
        let n = cols.len();
        let seconds: Vec<bool> = cols
            .iter()
            .map(|c| c.ends_with("_at") || c == "unlocked_until")
            .collect();
        let rows = q
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            ValueRef::Null => Value::other(String::new()),
                            ValueRef::Integer(v) if seconds[i] => Value::other(utc(v)),
                            ValueRef::Integer(v) => Value::other(v.to_string()),
                            ValueRef::Real(v) => Value::other(v.to_string()),
                            ValueRef::Text(t) => Value {
                                text: String::from_utf8_lossy(t).into_owned(),
                                from_text: true,
                            },
                            ValueRef::Blob(b) => Value::other(format!("({} bytes)", b.len())),
                        })
                    })
                    .collect::<rusqlite::Result<Vec<Value>>>()
            })
            .map_err(err)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(err)?;
        Ok((cols, rows))
    }

    /// A table as a Markdown table under a title, and its row count.
    fn table_md(&self, title: &str, table: &str, order: &str) -> Result<(String, usize), String> {
        let (cols, rows) = self.rows(table, order)?;
        let mut out = format!("# {title}\n\n");
        if rows.is_empty() {
            out.push_str("None.\n");
            return Ok((out, 0));
        }
        let _ = writeln!(
            out,
            "| {} |",
            cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
        );
        let _ = writeln!(out, "|{}", "---|".repeat(cols.len()));
        for r in &rows {
            let _ = writeln!(
                out,
                "| {} |",
                r.iter()
                    .map(|v| cell(&v.text))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
        Ok((out, rows.len()))
    }

    /// A table as CSV (RFC 4180), with a header row, and its row count.
    fn table_csv(&self, table: &str, order: &str) -> Result<(String, usize), String> {
        let (cols, rows) = self.rows(table, order)?;
        let mut out = String::new();
        let line = |vals: &mut dyn Iterator<Item = String>| {
            vals.map(|v| {
                if v.contains([',', '"', '\n', '\r']) {
                    format!("\"{}\"", v.replace('"', "\"\""))
                } else {
                    v
                }
            })
            .collect::<Vec<_>>()
            .join(",")
                + "\r\n"
        };
        out.push_str(&line(&mut cols.iter().cloned()));
        for r in &rows {
            out.push_str(&line(&mut r.iter().map(csv_text)));
        }
        Ok((out, rows.len()))
    }

    /// The household's lists: each a heading with its items, ticked when done.
    fn lists_md(&self) -> Result<(String, usize), String> {
        let (cols, rows) = self.rows("lists", "rowid")?;
        let at = |name: &str| cols.iter().position(|c| c == name);
        let mut out = String::from("# Lists\n\n");
        if rows.is_empty() {
            out.push_str("None.\n");
            return Ok((out, 0));
        }
        let (Some(id), Some(name), Some(items)) = (at("id"), at("name"), at("items")) else {
            return Err("reading lists: its columns aren't id, name and items".into());
        };
        for r in &rows {
            let _ = writeln!(
                out,
                "## {} (`{}`)\n",
                one_line(&r[name].text),
                code(&r[id].text)
            );
            let items: Vec<serde_json::Value> =
                serde_json::from_str(&r[items].text).unwrap_or_default();
            if items.is_empty() {
                out.push_str("Nothing on it.\n\n");
                continue;
            }
            for it in &items {
                let done = it["done"] == true;
                let text = it["text"].as_str().unwrap_or_default();
                let mut line = format!("- [{}] {}", if done { "x" } else { " " }, inline(text));
                if let Some(o) = it.as_object() {
                    for (k, v) in o {
                        if matches!(k.as_str(), "text" | "done") {
                            continue;
                        }
                        let v = v
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string());
                        let _ = write!(line, " · {}: {}", inline(k), inline(&v));
                    }
                }
                let _ = writeln!(out, "{line}");
            }
            out.push('\n');
        }
        Ok((out, rows.len()))
    }
}

/// A value read from the export, as text, and whether it was text there (not a number or a time).
#[derive(Debug, Clone)]
struct Value {
    text: String,
    from_text: bool,
}

impl Value {
    fn other(text: String) -> Self {
        Value {
            text,
            from_text: false,
        }
    }
}

/// A value for a CSV cell. Text that a spreadsheet would read as a formula (it starts with =, +,
/// -, @, a tab or a carriage return, as an intent's name an agent made up can) gets a ' before it,
/// so it stays text when someone opens the file; numbers stay numbers.
fn csv_text(v: &Value) -> String {
    if v.from_text && v.text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{}", v.text)
    } else {
        v.text.clone()
    }
}

/// Seconds since 1970 as a UTC time, or the number when it isn't one.
fn utc(secs: i64) -> String {
    jiff::Timestamp::from_second(secs)
        .map(|t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_else(|_| secs.to_string())
}

/// Text on one line.
fn one_line(s: &str) -> String {
    s.replace(['\r', '\n'], " ")
}

/// Text in Markdown's running text: on one line, with HTML shown as text, never as markup (a name
/// with an image tag would otherwise load it in a viewer).
fn inline(s: &str) -> String {
    one_line(s)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Text in a Markdown table's cell: as [`inline`], with its backslashes and bars escaped.
fn cell(s: &str) -> String {
    inline(s).replace('\\', "\\\\").replace('|', "\\|")
}

/// An id in a code span: on one line, without backticks.
fn code(s: &str) -> String {
    one_line(s).replace('`', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_stay_in_their_column() {
        assert_eq!(cell("a|b\nc"), "a\\|b c");
        assert_eq!(cell("<img src=x>"), "&lt;img src=x&gt;");
        assert_eq!(code("a`b"), "ab");
        let text = |t: &str| Value {
            text: t.into(),
            from_text: true,
        };
        assert_eq!(csv_text(&text("=1+1")), "'=1+1");
        for f in ["+1", "-2", "@SUM(A1)", "\tx", "\rx"] {
            assert!(csv_text(&text(f)).starts_with('\''), "{f:?}");
        }
        assert_eq!(csv_text(&Value::other("-5".into())), "-5");
        assert_eq!(csv_text(&text("plain")), "plain");
        assert_eq!(cell("back\\slash"), "back\\\\slash");
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
    }
}
