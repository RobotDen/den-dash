//! Notes Den Dash keeps itself (D53, ADR 0006): a sketch for each sketch card, as small vector
//! strokes, and short typed notes to one person. What a sketch or a note holds never goes in the
//! event log: only ids.

use super::{Layout, Result, Store, StoreError, log_event};
use crate::fixture::Role;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// The most strokes one sketch holds.
pub const MAX_STROKES: usize = 300;
/// The most bytes one sketch's strokes take as JSON.
pub const MAX_SKETCH_BYTES: usize = 128 * 1024;
/// The most points in one stroke.
pub const MAX_POINTS: usize = 400;
/// Coordinates run from 0 to this on the card's box, both ways.
pub const BOX: u16 = 1000;
/// How many colours and widths there are to draw with; a stroke names one by its index.
pub const COLOURS: u8 = 6;
pub const WIDTHS: u8 = 3;
/// The most sketches with anything on them, over the whole install.
pub const MAX_SKETCHES: i64 = 64;
/// The most characters in a note.
pub const MAX_NOTE: usize = 280;
/// The most open notes the household keeps at once.
pub const MAX_OPEN_NOTES: i64 = 100;
/// How long Undo works after a Clear or a Dismiss.
pub const UNDO_SECS: i64 = 10;
/// An open note goes by itself after this long.
pub const NOTE_KEPT_SECS: i64 = 14 * 24 * 60 * 60;
/// A dismissed note is deleted this long after.
pub const DISMISSED_KEPT_SECS: i64 = 24 * 60 * 60;

/// What a full sketch says.
pub const SKETCH_FULL: &str = "This sketch is full: clear it to draw again.";
/// Who a note from someone no longer here is from.
const SOMEONE: &str = "someone who left";

/// One line drawn with a finger: its colour and width by index, and its points `x0, y0, x1, y1, …`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub c: u8,
    pub w: u8,
    pub p: Vec<u16>,
}

impl Stroke {
    /// A stroke from a request or an export, checked: anything else is refused in fixed words.
    pub fn read(v: &serde_json::Value) -> std::result::Result<Self, String> {
        let s: Stroke =
            serde_json::from_value(v.clone()).map_err(|_| "that isn't a stroke".to_string())?;
        s.check()?;
        Ok(s)
    }

    fn check(&self) -> std::result::Result<(), String> {
        let points = self.p.len() / 2;
        if self.c >= COLOURS || self.w >= WIDTHS {
            return Err("a stroke uses one of the pad's colours and widths".into());
        }
        if !self.p.len().is_multiple_of(2) || points == 0 || points > MAX_POINTS {
            return Err(format!("a stroke has 1 to {MAX_POINTS} points"));
        }
        if self.p.iter().any(|n| *n > BOX) {
            return Err("a stroke stays on the card".into());
        }
        Ok(())
    }
}

/// A note, as kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub id: i64,
    /// The person it is for.
    pub to: String,
    /// Who wrote it: `person:<id>`, `display:<id>` or `admin`.
    pub from: String,
    pub text: String,
    pub written_at: i64,
    pub is_private: bool,
}

fn note_row(r: &rusqlite::Row) -> rusqlite::Result<Note> {
    Ok(Note {
        id: r.get(0)?,
        to: r.get(1)?,
        from: r.get(2)?,
        text: r.get(3)?,
        written_at: r.get(4)?,
        is_private: r.get(5)?,
    })
}

const NOTE: &str = "id, person, written_by, text, written_at, private";

/// A note's text, trimmed and checked.
pub fn check_text(text: &str) -> std::result::Result<String, String> {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > MAX_NOTE || t.contains(char::is_control) {
        return Err(format!("a note is 1 to {MAX_NOTE} characters, on one line"));
    }
    Ok(t.to_string())
}

/// Whether a card of this kind is a sketch card.
pub fn is_sketch_card(kind: &str) -> bool {
    kind.strip_prefix("basic-cards/").unwrap_or(kind) == "sketch"
}

fn strokes_of(raw: &str) -> Vec<Stroke> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Whether these strokes fit on one sketch.
fn fits(strokes: &[Stroke], json: &str) -> bool {
    strokes.len() <= MAX_STROKES && json.len() <= MAX_SKETCH_BYTES
}

/// The sketch cards on a display now, in all its scenes.
fn sketch_cards(tx: &Connection, display: &str) -> Result<Vec<String>> {
    let mut q = tx.prepare("SELECT layout FROM scenes WHERE display = ?1")?;
    let raw: Vec<String> = q
        .query_map([display], |r| r.get(0))?
        .collect::<std::result::Result<_, _>>()?;
    let mut out = Vec::new();
    for l in raw {
        let l: Layout = serde_json::from_str(&l)?;
        out.extend(
            l.cards
                .into_iter()
                .filter(|c| is_sketch_card(&c.kind))
                .map(|c| c.id),
        );
    }
    Ok(out)
}

/// Remove the sketches of cards `display` no longer has: called wherever its scenes change, in the
/// same transaction.
pub(super) fn prune_sketches(tx: &Connection, display: &str) -> Result<usize> {
    let cards = sketch_cards(tx, display)?;
    let have: Vec<String> = {
        let mut q = tx.prepare("SELECT card FROM sketches WHERE display = ?1")?;
        q.query_map([display], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?
    };
    let mut gone = 0;
    for c in have.iter().filter(|c| !cards.contains(c)) {
        gone += tx.execute(
            "DELETE FROM sketches WHERE display = ?1 AND card = ?2",
            params![display, c],
        )?;
    }
    Ok(gone)
}

/// The notes to someone who left the household (or became an agent) go with them.
pub(super) fn forget_person(tx: &Connection, person: &str) -> Result<()> {
    tx.execute("DELETE FROM notes WHERE person = ?1", [person])?;
    Ok(())
}

fn known_recipient(conn: &Connection, person: &str) -> Result<bool> {
    let role: Option<String> = conn
        .query_row("SELECT role FROM people WHERE id = ?1", [person], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(role.is_some_and(|r| r != Role::Service.as_str()))
}

fn no_note() -> StoreError {
    StoreError::Invalid("that note isn't there any more".into())
}

impl Store {
    // --- sketches ---------------------------------------------------------------------------------

    /// What is drawn on display `display`'s sketch card `card`.
    pub fn sketch(&self, display: &str, card: &str) -> Result<Vec<Stroke>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT strokes FROM sketches WHERE display = ?1 AND card = ?2",
                params![display, card],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(|s| strokes_of(&s))
            .unwrap_or_default())
    }

    /// Add a stroke to a sketch. Refused when the card isn't a sketch card on that display, or at
    /// a cap. Not logged: a drawing would fill the log and say nothing.
    pub fn add_stroke(&self, display: &str, card: &str, stroke: &Stroke) -> Result<()> {
        stroke.check().map_err(StoreError::Invalid)?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if !sketch_cards(&tx, display)?.iter().any(|c| c == card) {
            return Err(StoreError::Invalid("there is no such sketch here".into()));
        }
        let was: Option<String> = tx
            .query_row(
                "SELECT strokes FROM sketches WHERE display = ?1 AND card = ?2",
                params![display, card],
                |r| r.get(0),
            )
            .optional()?;
        if was.is_none() {
            // A sketch with nothing on it, and nothing left to undo, holds no place.
            tx.execute(
                "DELETE FROM sketches WHERE strokes = '[]' \
                 AND (cleared_at IS NULL OR cleared_at < ?1)",
                [now - UNDO_SECS],
            )?;
            let n: i64 = tx.query_row("SELECT count(*) FROM sketches", [], |r| r.get(0))?;
            if n >= MAX_SKETCHES {
                return Err(StoreError::Invalid(format!(
                    "Den Dash keeps {MAX_SKETCHES} sketches: clear another one first."
                )));
            }
        }
        let mut strokes = was.map(|s| strokes_of(&s)).unwrap_or_default();
        strokes.push(stroke.clone());
        let json = serde_json::to_string(&strokes)?;
        if !fits(&strokes, &json) {
            return Err(StoreError::Invalid(SKETCH_FULL.into()));
        }
        tx.execute(
            "INSERT INTO sketches (display, card, strokes, updated_at) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (display, card) DO UPDATE SET strokes = ?3, updated_at = ?4",
            params![display, card, json, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Clear a sketch, keeping what was on it for [`UNDO_SECS`].
    pub fn clear_sketch(&self, display: &str, card: &str) -> Result<()> {
        let now = self.now().as_second();
        let n = self.conn().execute(
            "UPDATE sketches SET cleared = strokes, cleared_at = ?3, strokes = '[]', updated_at = ?3 \
             WHERE display = ?1 AND card = ?2 AND strokes != '[]'",
            params![display, card, now],
        )?;
        if n == 0 {
            return Err(StoreError::Invalid("there is nothing to clear".into()));
        }
        Ok(())
    }

    /// Put back what a Clear took, under anything drawn since.
    pub fn undo_clear(&self, display: &str, card: &str) -> Result<()> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row: Option<(String, String)> = tx
            .query_row(
                "SELECT cleared, strokes FROM sketches \
                 WHERE display = ?1 AND card = ?2 AND cleared IS NOT NULL AND cleared_at >= ?3",
                params![display, card, now - UNDO_SECS],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((cleared, since)) = row else {
            return Err(StoreError::Invalid("too late to undo that".into()));
        };
        let mut strokes = strokes_of(&cleared);
        strokes.extend(strokes_of(&since));
        let json = serde_json::to_string(&strokes)?;
        if !fits(&strokes, &json) {
            return Err(StoreError::Invalid(SKETCH_FULL.into()));
        }
        tx.execute(
            "UPDATE sketches SET strokes = ?3, cleared = NULL, cleared_at = NULL, updated_at = ?4 \
             WHERE display = ?1 AND card = ?2",
            params![display, card, json, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    // --- typed notes ------------------------------------------------------------------------------

    /// Write a note to `to` from `from` (`person:<id>`, `display:<id>` or `admin`), as `actor`.
    pub fn write_note(
        &self,
        to: &str,
        from: &str,
        text: &str,
        private: bool,
        actor: &str,
    ) -> Result<i64> {
        let text = check_text(text).map_err(StoreError::Invalid)?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if !known_recipient(&tx, to)? {
            return Err(StoreError::Invalid("choose who the note is for".into()));
        }
        let open: i64 = tx.query_row(
            "SELECT count(*) FROM notes WHERE dismissed_at IS NULL",
            [],
            |r| r.get(0),
        )?;
        if open >= MAX_OPEN_NOTES {
            return Err(StoreError::Invalid(format!(
                "there are already {MAX_OPEN_NOTES} notes: dismiss some first"
            )));
        }
        tx.execute(
            "INSERT INTO notes (person, written_by, text, written_at, private) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![to, from, text, now, private],
        )?;
        let id = tx.last_insert_rowid();
        log_event(
            &tx,
            actor,
            "note.written",
            &id.to_string(),
            &serde_json::json!({ "to": to, "from": from }),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// The open notes, newest first.
    pub fn open_notes(&self) -> Result<Vec<Note>> {
        let since = self.now().as_second() - NOTE_KEPT_SECS;
        let conn = self.conn();
        let mut q = conn.prepare(&format!(
            "SELECT {NOTE} FROM notes WHERE dismissed_at IS NULL AND written_at > ?1 \
             ORDER BY written_at DESC, id DESC"
        ))?;
        let out = q
            .query_map([since], note_row)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(out)
    }

    /// Note `id`, open or dismissed, while it is kept.
    pub fn note(&self, id: i64) -> Result<Option<Note>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {NOTE} FROM notes WHERE id = ?1"),
                [id],
                note_row,
            )
            .optional()?)
    }

    /// Dismiss note `id`, on `display` when it was at one (whose Undo it then is).
    pub fn dismiss_note(&self, id: i64, display: Option<&str>, actor: &str) -> Result<()> {
        let n = self.note(id)?.ok_or_else(no_note)?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE notes SET dismissed_at = ?2, dismissed_on = ?3 \
             WHERE id = ?1 AND dismissed_at IS NULL",
            params![id, now, display],
        )?;
        if changed == 0 {
            return Err(no_note());
        }
        log_event(
            &tx,
            actor,
            "note.dismissed",
            &id.to_string(),
            &serde_json::json!({ "to": n.to, "from": n.from }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Bring back a note dismissed on `display` within [`UNDO_SECS`].
    pub fn undismiss_note(&self, id: i64, display: &str) -> Result<()> {
        let since = self.now().as_second() - UNDO_SECS;
        let n = self.conn().execute(
            "UPDATE notes SET dismissed_at = NULL, dismissed_on = NULL \
             WHERE id = ?1 AND dismissed_on = ?2 AND dismissed_at >= ?3",
            params![id, display, since],
        )?;
        if n == 0 {
            return Err(StoreError::Invalid("too late to undo that".into()));
        }
        Ok(())
    }

    /// The regular pass: open notes past their two weeks are dismissed, dismissed ones past their
    /// day are deleted, and what a Clear kept goes once its Undo has ended.
    pub fn tidy_notes(&self) -> Result<()> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old: Vec<Note> = {
            let mut q = tx.prepare(&format!(
                "SELECT {NOTE} FROM notes WHERE dismissed_at IS NULL AND written_at <= ?1"
            ))?;
            q.query_map([now - NOTE_KEPT_SECS], note_row)?
                .collect::<std::result::Result<_, _>>()?
        };
        for n in &old {
            tx.execute(
                "UPDATE notes SET dismissed_at = ?2 WHERE id = ?1",
                params![n.id, now],
            )?;
            log_event(
                &tx,
                "den-dash",
                "note.expired",
                &n.id.to_string(),
                &serde_json::json!({ "to": n.to, "from": n.from }),
            )?;
        }
        tx.execute(
            "DELETE FROM notes WHERE dismissed_at <= ?1",
            [now - DISMISSED_KEPT_SECS],
        )?;
        tx.execute(
            "UPDATE sketches SET cleared = NULL, cleared_at = NULL WHERE cleared_at < ?1",
            [now - UNDO_SECS],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The notes card's data for display `d` (which shows notes): the open notes to people its
    /// audience sees, and who a note can be written to. A private note's text is only there for the
    /// person it is for, `viewer`, the one this screen is unlocked as.
    pub fn notes_board(
        &self,
        see: Option<&[Role]>,
        viewer: Option<&str>,
    ) -> Result<serde_json::Value> {
        let people = self.people()?;
        let name = |id: &str| people.iter().find(|p| p.id == id).map(|p| p.name.clone());
        let adult = viewer.is_some_and(|v| people.iter().any(|p| p.id == v && p.role == "adult"));
        let mut notes = Vec::new();
        for n in self.open_notes()? {
            let Some(to) = people.iter().find(|p| p.id == n.to) else {
                continue;
            };
            if see.is_some_and(|see| !see.iter().any(|r| r.as_str() == to.role)) {
                continue;
            }
            let hidden = n.is_private && viewer != Some(n.to.as_str());
            let mut v = serde_json::json!({
                "id": n.id,
                "to": n.to,
                "to_name": to.name,
                "from_name": self.note_from(&n.from, &name)?,
                "written": jiff::Timestamp::from_second(n.written_at)
                    .map(|t| t.to_string())
                    .unwrap_or_default(),
                "private": n.is_private,
                "hidden": hidden,
                // Nobody unlocked: the tap itself asks for the PIN, and says who may.
                "can_dismiss": viewer.is_none_or(|v| {
                    adult || v == n.to || n.from == format!("person:{v}")
                }),
            });
            if !hidden {
                v["text"] = n.text.into();
            }
            notes.push(v);
        }
        let to: Vec<_> = people
            .iter()
            .filter(|p| p.role != "service")
            .map(|p| serde_json::json!({ "id": p.id, "name": p.name }))
            .collect();
        Ok(serde_json::json!({ "notes": notes, "people": to }))
    }

    /// Who a note is from, in words.
    pub fn note_from(&self, from: &str, name: &dyn Fn(&str) -> Option<String>) -> Result<String> {
        Ok(match from.split_once(':') {
            Some(("person", id)) => name(id).unwrap_or_else(|| SOMEONE.into()),
            Some(("display", id)) => self
                .displays()?
                .into_iter()
                .find(|d| d.id == id)
                .map(|d| d.name)
                .unwrap_or_else(|| "a display".into()),
            _ => "Settings".into(),
        })
    }

    /// Check the sketches and notes a restored export brought, as a live write is checked: a row
    /// that fails is removed. How many sketches and how many notes went.
    pub fn check_restored_notes(&self) -> Result<(usize, usize)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let sketches: Vec<(String, String, String)> = {
            let mut q = tx.prepare(
                "SELECT display, card, CAST(strokes AS TEXT) FROM sketches ORDER BY updated_at, display, card",
            )?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<std::result::Result<_, _>>()?
        };
        let (mut kept, mut bad_sketches) = (0, 0);
        for (display, card, raw) in sketches {
            let ok = serde_json::from_str::<Vec<Stroke>>(&raw)
                .is_ok_and(|s| s.iter().all(|s| s.check().is_ok()) && fits(&s, &raw))
                && sketch_cards(&tx, &display)?.contains(&card)
                && kept < MAX_SKETCHES;
            if ok {
                kept += 1;
            } else {
                bad_sketches += tx.execute(
                    "DELETE FROM sketches WHERE display = ?1 AND card = ?2",
                    params![display, card],
                )?;
            }
        }
        let notes: Vec<Note> = {
            let mut q = tx.prepare(
                "SELECT id, person, written_by, CAST(text AS TEXT), CAST(written_at AS INTEGER), \
                 private != 0 FROM notes ORDER BY id DESC",
            )?;
            q.query_map([], note_row)?
                .collect::<std::result::Result<_, _>>()?
        };
        let (mut kept, mut bad_notes) = (0, 0);
        for n in notes {
            let ok = check_text(&n.text).is_ok_and(|t| t == n.text)
                && known_recipient(&tx, &n.to)?
                && kept < MAX_OPEN_NOTES;
            if ok {
                kept += 1;
            } else {
                bad_notes += tx.execute("DELETE FROM notes WHERE id = ?1", [n.id])?;
            }
        }
        tx.commit()?;
        Ok((bad_sketches, bad_notes))
    }
}

/// A sketch as an SVG picture, for the readable export: its strokes in fixed colours.
pub fn svg(strokes: &str) -> Option<String> {
    use std::fmt::Write as _;
    const INK: [&str; COLOURS as usize] = [
        "#222222", "#c0392b", "#d68910", "#1e8449", "#2471a3", "#7d3c98",
    ];
    const WIDTH: [u8; WIDTHS as usize] = [4, 9, 18];
    let strokes: Vec<Stroke> = serde_json::from_str(strokes).ok()?;
    let mut out = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1000 1000\" fill=\"none\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\">\n",
    );
    for s in strokes.iter().filter(|s| s.check().is_ok()) {
        let mut at: Vec<String> =
            s.p.chunks(2)
                .map(|p| format!("{},{}", p[0], p[1]))
                .collect();
        // A tap is a dot: a line to where it started.
        if at.len() == 1 {
            at.push(at[0].clone());
        }
        let _ = writeln!(
            out,
            "<polyline stroke=\"{}\" stroke-width=\"{}\" points=\"{}\"/>",
            INK[s.c as usize],
            WIDTH[s.w as usize],
            at.join(" ")
        );
    }
    out.push_str("</svg>\n");
    Some(out)
}
