//! Practice decks (D55, ADR 0008): things to learn by heart, a few a day, each coming back later the
//! better it is known. Fixed boxes (Leitner): "Knew it" moves an item up one, "Again" back to the
//! first, and each box has its number of days. What a deck says never goes in the event log.

use super::{Result, Store, StoreError, log_event};
use crate::fixture::Role;
use crate::pack::deck::{self, Card};
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The days until an item in each box comes back.
pub const DAYS: [i64; 5] = [1, 2, 4, 8, 16];
pub const MAX_DECKS: i64 = 32;
/// How long Undo works after a review.
pub const UNDO_SECS: i64 = 10;
/// How long a review is kept.
pub const KEPT_DAYS: i64 = 400;

/// An item as a deck keeps it. Its number stays its own while it is in the deck, and is never given
/// to another, so what someone knows follows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    #[serde(flatten)]
    pub card: Card,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deck {
    pub id: i64,
    pub name: String,
    /// Who practises it: everyone in the household if None.
    pub people: Option<Vec<String>>,
    pub per_day: i64,
    pub new_per_day: i64,
    pub items: Vec<Item>,
    next_item: i64,
}

impl Deck {
    pub fn is_for(&self, person: &str) -> bool {
        self.people
            .as_ref()
            .is_none_or(|p| p.iter().any(|p| p == person))
    }
}

/// A deck to add or change to.
#[derive(Debug, Clone)]
pub struct NewDeck {
    pub name: String,
    pub people: Option<Vec<String>>,
    pub per_day: i64,
    pub new_per_day: i64,
    pub items: Vec<Card>,
}

/// A row of someone's progress or reviews, as a restore checks it: its rowid, person, deck and item,
/// and the box and day it names, if it does.
type Row = (i64, String, i64, i64, Option<i64>, Option<String>);

/// A person's day on a deck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    /// Reviewed already today.
    pub done: usize,
    /// Still to do today, in order: item ids.
    pub left: Vec<i64>,
}

/// How a person is doing on a deck: how many items are in each box, and reviews in the last 30 days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub boxes: [i64; 5],
    pub reviews: i64,
}

fn invalid(m: impl Into<String>) -> StoreError {
    StoreError::Invalid(m.into())
}

fn no_deck() -> StoreError {
    invalid("that deck isn't there any more")
}

/// A deck written as lines, one item each: `what is asked = the answer | where it is from`, or only
/// a text to learn. Empty lines are left out.
pub fn read_lines(text: &str) -> std::result::Result<Vec<Card>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (rest, source) = match line.rsplit_once(" | ") {
            Some((r, s)) => (r.trim(), Some(s.trim().to_string())),
            None => (line, None),
        };
        let (prompt, text) = match rest.split_once(" = ") {
            Some((p, t)) => (Some(p.trim().to_string()), t.trim().to_string()),
            None => (None, rest.to_string()),
        };
        let c = Card {
            prompt,
            text,
            source,
        };
        c.check().map_err(|e| format!("line {}: {e}", n + 1))?;
        out.push(c);
    }
    deck::check_count(out.len())?;
    Ok(out)
}

/// An item as a line [`read_lines`] reads.
pub fn line(c: &Card) -> String {
    let mut s = match &c.prompt {
        Some(p) => format!("{p} = {}", c.text),
        None => c.text.clone(),
    };
    if let Some(f) = &c.source {
        s.push_str(" | ");
        s.push_str(f);
    }
    s
}

fn check(d: &NewDeck) -> Result<()> {
    let n = d.name.trim();
    if n.is_empty() || n.chars().count() > 80 || n.contains(char::is_control) {
        return Err(invalid("a deck's name is 1 to 80 characters"));
    }
    deck::check_caps(d.per_day, d.new_per_day).map_err(StoreError::Invalid)?;
    deck::check_count(d.items.len()).map_err(StoreError::Invalid)?;
    for c in &d.items {
        c.check().map_err(StoreError::Invalid)?;
    }
    Ok(())
}

fn check_people(conn: &Connection, people: Option<&[String]>) -> Result<()> {
    let Some(people) = people else { return Ok(()) };
    if people.is_empty() {
        return Err(invalid("choose who practises the deck"));
    }
    for p in people {
        if !practises(conn, p)? {
            return Err(invalid("choose who practises the deck"));
        }
    }
    Ok(())
}

fn practises(conn: &Connection, person: &str) -> Result<bool> {
    let role: Option<String> = conn
        .query_row("SELECT role FROM people WHERE id = ?1", [person], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(role.is_some_and(|r| r != Role::Service.as_str()))
}

const DECK: &str = "id, name, people, per_day, new_per_day, items, next_item FROM practice_decks";

fn deck_row(r: &rusqlite::Row) -> rusqlite::Result<Result<Deck>> {
    let people: Option<String> = r.get(2)?;
    let items: String = r.get(5)?;
    let (id, name, per_day, new_per_day, next_item) =
        (r.get(0)?, r.get(1)?, r.get(3)?, r.get(4)?, r.get(6)?);
    Ok((|| {
        Ok(Deck {
            id,
            name,
            people: people.map(|p| serde_json::from_str(&p)).transpose()?,
            per_day,
            new_per_day,
            items: serde_json::from_str(&items)?,
            next_item,
        })
    })())
}

fn deck_in(conn: &Connection, id: i64) -> Result<Option<Deck>> {
    conn.query_row(&format!("SELECT {DECK} WHERE id = ?1"), [id], deck_row)
        .optional()?
        .transpose()
}

/// A person's day on a deck: what is due, the lowest box first, then new items; held to the deck's
/// two caps, whichever screen they practise on.
fn day_in(conn: &Connection, d: &Deck, person: &str, today: Date) -> Result<Day> {
    let today = today.to_string();
    let (done, new_done): (i64, i64) = conn.query_row(
        "SELECT count(*), count(*) FILTER (WHERE box_before IS NULL) FROM practice_reviews \
         WHERE person = ?1 AND deck = ?2 AND day = ?3",
        params![person, d.id, today],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut q =
        conn.prepare("SELECT item, box, due FROM practice_state WHERE person = ?1 AND deck = ?2")?;
    let state: std::collections::HashMap<i64, (i64, String)> = q
        .query_map(params![person, d.id], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })?
        .collect::<std::result::Result<_, _>>()?;
    let room = (d.per_day - done).max(0) as usize;
    // Days are written YYYY-MM-DD, so they sort as text.
    let mut due: Vec<(i64, &str, i64)> = d
        .items
        .iter()
        .filter_map(|i| state.get(&i.id).map(|(b, day)| (*b, day.as_str(), i.id)))
        .filter(|(_, day, _)| *day <= today.as_str())
        .collect();
    due.sort_by_key(|(b, day, _)| (*b, *day));
    let new = d
        .items
        .iter()
        .filter(|i| !state.contains_key(&i.id))
        .take((d.new_per_day - new_done).max(0) as usize)
        .map(|i| i.id);
    let left = due
        .iter()
        .map(|(_, _, i)| *i)
        .chain(new)
        .take(room)
        .collect();
    Ok(Day {
        done: done as usize,
        left,
    })
}

/// What someone who left (or became an agent) had learned goes with them.
pub(super) fn forget_person(tx: &Connection, person: &str) -> Result<()> {
    tx.execute("DELETE FROM practice_state WHERE person = ?1", [person])?;
    tx.execute("DELETE FROM practice_reviews WHERE person = ?1", [person])?;
    let decks: Vec<(i64, String)> = {
        let mut q = tx.prepare("SELECT id, people FROM practice_decks WHERE people IS NOT NULL")?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?
    };
    for (id, people) in decks {
        let mut people: Vec<String> = serde_json::from_str(&people)?;
        // The last one gone leaves nobody, never everyone.
        people.retain(|p| p != person);
        tx.execute(
            "UPDATE practice_decks SET people = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(&people)?],
        )?;
    }
    Ok(())
}

impl Store {
    pub fn decks(&self) -> Result<Vec<Deck>> {
        let conn = self.conn();
        let mut q = conn.prepare(&format!("SELECT {DECK} ORDER BY id"))?;
        q.query_map([], deck_row)?.map(|d| d?).collect()
    }

    pub fn deck(&self, id: i64) -> Result<Option<Deck>> {
        deck_in(&self.conn(), id)
    }

    pub fn add_deck(&self, new: &NewDeck, actor: &str) -> Result<i64> {
        check(new)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        check_people(&tx, new.people.as_deref())?;
        let n: i64 = tx.query_row("SELECT count(*) FROM practice_decks", [], |r| r.get(0))?;
        if n >= MAX_DECKS {
            return Err(invalid(format!("Den Dash keeps {MAX_DECKS} decks")));
        }
        let items: Vec<Item> = (1..)
            .zip(&new.items)
            .map(|(id, c)| Item {
                id,
                card: c.clone(),
            })
            .collect();
        tx.execute(
            "INSERT INTO practice_decks (name, people, per_day, new_per_day, items, next_item) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                new.name.trim(),
                new.people.as_ref().map(serde_json::to_string).transpose()?,
                new.per_day,
                new.new_per_day,
                serde_json::to_string(&items)?,
                items.len() as i64 + 1
            ],
        )?;
        let id = tx.last_insert_rowid();
        log_event(
            &tx,
            actor,
            "practice.deck_added",
            &id.to_string(),
            &json!({ "items": items.len() }),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Change a deck. An item keeps its number, and so what everyone knows of it, while its line is
    /// the same, or else what it asks is, or else its text; the rest are new.
    pub fn change_deck(&self, id: i64, new: &NewDeck, actor: &str) -> Result<()> {
        check(new)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old = deck_in(&tx, id)?.ok_or_else(no_deck)?;
        check_people(&tx, new.people.as_deref())?;
        let mut left = old.items;
        let mut ids: Vec<Option<i64>> = vec![None; new.items.len()];
        let same: [fn(&Card, &Card) -> bool; 3] = [
            |a, b| a.prompt == b.prompt && a.text == b.text,
            |a, b| a.prompt.is_some() && a.prompt == b.prompt,
            |a, b| a.text == b.text,
        ];
        for same in same {
            for (c, id) in new.items.iter().zip(ids.iter_mut()) {
                if id.is_none()
                    && let Some(i) = left.iter().position(|o| same(&o.card, c))
                {
                    *id = Some(left.remove(i).id);
                }
            }
        }
        let mut next = old.next_item;
        let items: Vec<Item> = new
            .items
            .iter()
            .zip(ids)
            .map(|(c, id)| Item {
                id: id.unwrap_or_else(|| {
                    next += 1;
                    next - 1
                }),
                card: c.clone(),
            })
            .collect();
        for gone in &left {
            tx.execute(
                "DELETE FROM practice_state WHERE deck = ?1 AND item = ?2",
                params![id, gone.id],
            )?;
        }
        tx.execute(
            "UPDATE practice_decks SET name = ?2, people = ?3, per_day = ?4, new_per_day = ?5, \
             items = ?6, next_item = ?7 WHERE id = ?1",
            params![
                id,
                new.name.trim(),
                new.people.as_ref().map(serde_json::to_string).transpose()?,
                new.per_day,
                new.new_per_day,
                serde_json::to_string(&items)?,
                next
            ],
        )?;
        log_event(
            &tx,
            actor,
            "practice.deck_changed",
            &id.to_string(),
            &json!({ "items": items.len(), "removed": left.len() }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove a deck, and what everyone had learned of it.
    pub fn remove_deck(&self, id: i64, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM practice_decks WHERE id = ?1", [id])? == 0 {
            return Err(no_deck());
        }
        tx.execute("DELETE FROM practice_state WHERE deck = ?1", [id])?;
        tx.execute("DELETE FROM practice_reviews WHERE deck = ?1", [id])?;
        log_event(
            &tx,
            actor,
            "practice.deck_removed",
            &id.to_string(),
            &json!({}),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Start a person over on a deck: every item is new to them again.
    pub fn reset_practice(&self, deck: i64, person: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for table in ["practice_state", "practice_reviews"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE deck = ?1 AND person = ?2"),
                params![deck, person],
            )?;
        }
        log_event(
            &tx,
            actor,
            "practice.reset",
            &deck.to_string(),
            &json!({ "person": person }),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn practice_day(&self, d: &Deck, person: &str, today: Date) -> Result<Day> {
        day_in(&self.conn(), d, person, today)
    }

    pub fn progress(&self, deck: i64, person: &str, today: Date) -> Result<Progress> {
        let conn = self.conn();
        let mut boxes = [0; 5];
        let mut q = conn.prepare(
            "SELECT box, count(*) FROM practice_state WHERE deck = ?1 AND person = ?2 GROUP BY box",
        )?;
        for r in q.query_map(params![deck, person], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?))
        })? {
            let (b, n) = r?;
            if (1..=5).contains(&b) {
                boxes[b as usize - 1] = n;
            }
        }
        let since = today.saturating_sub(jiff::Span::new().days(30));
        let reviews = conn.query_row(
            "SELECT count(*) FROM practice_reviews WHERE deck = ?1 AND person = ?2 AND day > ?3",
            params![deck, person, since.to_string()],
            |r| r.get(0),
        )?;
        Ok(Progress { boxes, reviews })
    }

    /// `person` knew item `item`, or not, at `display`. Only one of their items for today.
    pub fn review(
        &self,
        deck: i64,
        item: i64,
        knew: bool,
        person: &str,
        display: &str,
        today: Date,
    ) -> Result<()> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let d = deck_in(&tx, deck)?.ok_or_else(no_deck)?;
        if !d.is_for(person) || !practises(&tx, person)? {
            return Err(invalid("that deck isn't yours"));
        }
        if !day_in(&tx, &d, person, today)?.left.contains(&item) {
            return Err(invalid("that isn't one of yours for today"));
        }
        let before: Option<(i64, String)> = tx
            .query_row(
                "SELECT box, due FROM practice_state WHERE person = ?1 AND deck = ?2 AND item = ?3",
                params![person, deck, item],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        // A new item starts in the first box, known already or not.
        let to = match &before {
            Some((b, _)) if knew => (b + 1).clamp(1, DAYS.len() as i64),
            _ => 1,
        };
        let due = today
            .saturating_add(jiff::Span::new().days(DAYS[to as usize - 1]))
            .to_string();
        tx.execute(
            "INSERT INTO practice_state (person, deck, item, box, due) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (person, deck, item) DO UPDATE SET box = ?4, due = ?5",
            params![person, deck, item, to, due],
        )?;
        tx.execute(
            "INSERT INTO practice_reviews \
             (person, deck, item, day, at, display, knew, box_before, due_before) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                person,
                deck,
                item,
                today.to_string(),
                now,
                display,
                knew,
                before.as_ref().map(|b| b.0),
                before.as_ref().map(|b| &b.1)
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Take back the review `person` just made at `display`: the item is as it was.
    pub fn undo_review(&self, deck: i64, item: i64, person: &str, display: &str) -> Result<()> {
        let since = self.now().as_second() - UNDO_SECS;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let last: Option<(i64, Option<i64>, Option<String>)> = tx
            .query_row(
                "SELECT id, box_before, due_before FROM practice_reviews \
                 WHERE person = ?1 AND deck = ?2 AND item = ?3 AND display = ?4 AND at >= ?5 \
                 ORDER BY id DESC LIMIT 1",
                params![person, deck, item, display, since],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((id, before, due)) = last else {
            return Err(invalid("too late to undo that"));
        };
        match (before, due) {
            (Some(b), Some(due)) => tx.execute(
                "UPDATE practice_state SET box = ?4, due = ?5 \
                 WHERE person = ?1 AND deck = ?2 AND item = ?3",
                params![person, deck, item, b, due],
            )?,
            _ => tx.execute(
                "DELETE FROM practice_state WHERE person = ?1 AND deck = ?2 AND item = ?3",
                params![person, deck, item],
            )?,
        };
        tx.execute("DELETE FROM practice_reviews WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Delete reviews past their year.
    pub fn tidy_practice(&self) -> Result<()> {
        let before = self.now().as_second() - KEPT_DAYS * 24 * 60 * 60;
        self.conn()
            .execute("DELETE FROM practice_reviews WHERE at < ?1", [before])?;
        Ok(())
    }

    /// Check what a restored export brought, as a live write is checked: a deck that fails goes with
    /// its progress, and so does progress on nothing or by nobody. How many rows went.
    pub fn check_restored_practice(&self) -> Result<usize> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let ids: Vec<i64> = {
            let mut q = tx.prepare("SELECT id FROM practice_decks ORDER BY id")?;
            q.query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut gone = 0;
        let mut decks = Vec::new();
        for id in ids {
            let ok = deck_in(&tx, id).ok().flatten().filter(|d| {
                let mut seen = std::collections::HashSet::new();
                decks.len() < MAX_DECKS as usize
                    && check(&NewDeck {
                        name: d.name.clone(),
                        people: None,
                        per_day: d.per_day,
                        new_per_day: d.new_per_day,
                        items: d.items.iter().map(|i| i.card.clone()).collect(),
                    })
                    .is_ok()
                    && d.items
                        .iter()
                        .all(|i| i.id > 0 && i.id < d.next_item && seen.insert(i.id))
            });
            match ok {
                Some(d) => decks.push(d),
                None => gone += tx.execute("DELETE FROM practice_decks WHERE id = ?1", [id])?,
            }
        }
        for (table, item_checked) in [("practice_state", true), ("practice_reviews", false)] {
            let rows: Vec<Row> = {
                let (b, due) = if item_checked {
                    ("box", "due")
                } else {
                    ("box_before", "due_before")
                };
                let mut q = tx.prepare(&format!(
                    "SELECT rowid, CAST(person AS TEXT), CAST(deck AS INTEGER), \
                     CAST(item AS INTEGER), CAST({b} AS INTEGER), CAST({due} AS TEXT) FROM {table}"
                ))?;
                q.query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })?
                .collect::<std::result::Result<_, _>>()?
            };
            for (row, person, deck, item, b, due) in rows {
                let known = decks
                    .iter()
                    .find(|d| d.id == deck)
                    // A review of an item since removed stays: it counts for its day.
                    .is_some_and(|d| !item_checked || d.items.iter().any(|i| i.id == item));
                let place = match (b, due) {
                    (Some(b), Some(due)) => {
                        (1..=DAYS.len() as i64).contains(&b)
                            && due.parse::<Date>().is_ok_and(|d| d.to_string() == due)
                    }
                    (None, None) => !item_checked,
                    _ => false,
                };
                if !(known && place && practises(&tx, &person)?) {
                    gone += tx.execute(&format!("DELETE FROM {table} WHERE rowid = ?1"), [row])?;
                }
            }
        }
        tx.commit()?;
        Ok(gone)
    }
}
