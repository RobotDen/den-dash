//! Chores Den Dash keeps itself (ADR 0001, D48): a chore that repeats, and each day's chore.
//!
//! A chore repeats **once**, **daily**, on **weekdays** (Monday to Friday) or **weekly** on chosen
//! days. On a day it is due it has one occurrence, *that day's chore*, which is `open`, `done` or
//! `missed`. Days are `YYYY-MM-DD` in the household's time zone; the caller says which day today
//! is, so nothing here reads a clock.
//!
//! The day's rollover is lazy: every read or tick first brings each chore up to today
//! ([`Store::chore_days`]). An open occurrence of an earlier day becomes `missed`, and so does
//! every due day since the last occurrence (Den Dash may have been down over several midnights):
//! each one is recorded once, never before the chore's first day, and at most
//! [`MAX_CATCH_UP_DAYS`] back. Today's, when due, is the one open occurrence, so missed days never
//! pile up on the board. Doing it again changes nothing.
//!
//! A chore that happens **once** has a single occurrence, on its first day (the day it was added,
//! or a day given). It stays open until done, even after that day: it has no later day to give
//! way to, so it is never missed (it shows as late instead).
//!
//! A paused chore gets no occurrences, and an open one it had goes when it is paused: a paused
//! chore's days don't count either way. Resuming starts it again from that day, so the days it
//! was paused are not recorded missed.

use super::{Result, Store, StoreError, log_event};
use jiff::civil::{Date, Weekday};
use rusqlite::{Connection, OptionalExtension, params};

/// The longest chore name, in characters (like any task's text).
pub const MAX_NAME: usize = 200;
/// How far back a read records missed days, after Den Dash was down a long while.
pub const MAX_CATCH_UP_DAYS: i64 = 366;
/// The most chores an install keeps.
pub const MAX_CHORES: i64 = 500;

/// How a chore repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeats {
    /// One occurrence, on its first day.
    Once,
    Daily,
    /// Monday to Friday.
    Weekdays,
    /// On the chore's chosen days.
    Weekly,
}

impl Repeats {
    /// Its name in a household file and in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Repeats::Once => "once",
            Repeats::Daily => "daily",
            Repeats::Weekdays => "weekdays",
            Repeats::Weekly => "weekly",
        }
    }

    /// From its name.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "once" => Repeats::Once,
            "daily" => Repeats::Daily,
            "weekdays" => Repeats::Weekdays,
            "weekly" => Repeats::Weekly,
            _ => return None,
        })
    }
}

/// The days of the week as a household file names them, Monday first.
const DAY_NAMES: [(&str, Weekday); 7] = [
    ("mon", Weekday::Monday),
    ("tue", Weekday::Tuesday),
    ("wed", Weekday::Wednesday),
    ("thu", Weekday::Thursday),
    ("fri", Weekday::Friday),
    ("sat", Weekday::Saturday),
    ("sun", Weekday::Sunday),
];

/// A weekday from its short name (`"tue"`).
pub fn weekday(name: &str) -> Option<Weekday> {
    DAY_NAMES
        .iter()
        .find(|(n, _)| *n == name.trim().to_ascii_lowercase())
        .map(|(_, d)| *d)
}

/// A weekday's short name (`"tue"`).
pub fn weekday_name(d: Weekday) -> &'static str {
    DAY_NAMES
        .iter()
        .find(|(_, w)| *w == d)
        .map(|(n, _)| *n)
        .unwrap_or("mon")
}

/// A stored chore.
#[derive(Debug, Clone, PartialEq)]
pub struct Chore {
    pub id: String,
    pub name: String,
    pub repeats: Repeats,
    /// For a weekly chore, its days, Monday first; empty otherwise.
    pub days: Vec<Weekday>,
    /// The time of day it is due by (`HH:MM`); without one, by the end of the day.
    pub by: Option<String>,
    /// The person who does it; nobody means anyone may.
    pub assignee: Option<String>,
    pub paused: bool,
    /// The first day it can be due: the day it was added (or resumed), or the day given. A chore
    /// that happens once happens on this day.
    pub since: Date,
    /// When it was added (Unix seconds).
    pub created_at: i64,
}

impl Chore {
    /// Whether it is due on `day` (paused or not).
    pub fn due_on(&self, day: Date) -> bool {
        if day < self.since {
            return false;
        }
        match self.repeats {
            Repeats::Once => day == self.since,
            Repeats::Daily => true,
            Repeats::Weekdays => !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday),
            Repeats::Weekly => self.days.contains(&day.weekday()),
        }
    }
}

/// Where one day's chore stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayState {
    Open,
    Done,
    Missed,
}

impl DayState {
    fn as_str(self) -> &'static str {
        match self {
            DayState::Open => "open",
            DayState::Done => "done",
            DayState::Missed => "missed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "done" => DayState::Done,
            "missed" => DayState::Missed,
            _ => DayState::Open,
        }
    }
}

/// One day's chore.
#[derive(Debug, Clone, PartialEq)]
pub struct ChoreDay {
    pub chore: String,
    pub day: Date,
    pub state: DayState,
    /// Who ticked it off, as the event log names actors.
    pub done_by: Option<String>,
    /// When (Unix seconds).
    pub done_at: Option<i64>,
}

/// What a new chore needs.
#[derive(Debug, Clone, PartialEq)]
pub struct NewChore<'a> {
    /// Its id (lower-case letters, digits and dashes); made from the name when not given.
    pub id: Option<&'a str>,
    pub name: &'a str,
    pub repeats: Repeats,
    /// For a weekly chore, at least one day; none otherwise.
    pub days: &'a [Weekday],
    pub by: Option<&'a str>,
    pub assignee: Option<&'a str>,
    pub paused: bool,
    /// Its first day: today, or the day given.
    pub since: Date,
}

/// A chore's id inside a task's id: `chore-<id>-<YYYY-MM-DD>`.
pub fn task_id(chore: &str, day: Date) -> String {
    format!("chore-{chore}-{day}")
}

/// The chore and the day a task id names, if it is one of Den Dash's chores' ids.
pub fn parse_task_id(item: &str) -> Option<(&str, Date)> {
    let rest = item.strip_prefix("chore-")?;
    // The last 11 bytes are "-YYYY-MM-DD". An item is any text a display or agent sends, so
    // split only on a character boundary (`get` is None inside a character), never panic.
    let split = rest.len().checked_sub(11)?;
    let (id, day) = (rest.get(..split)?, rest.get(split..)?);
    let day = day.strip_prefix('-')?;
    if !crate::pack::is_id(id) || day.len() != 10 {
        return None;
    }
    Some((id, day.parse().ok()?))
}

/// A time of day, `HH:MM` in 24 hours.
fn check_by(by: &str) -> Result<String> {
    let ok = by.len() == 5
        && by.as_bytes()[2] == b':'
        && by[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && by[3..].parse::<u8>().is_ok_and(|m| m < 60)
        && by.chars().filter(char::is_ascii_digit).count() == 4;
    if ok {
        Ok(by.to_string())
    } else {
        Err(StoreError::Invalid(format!(
            "a chore's time is HH:MM, like 18:00, not {by:?}"
        )))
    }
}

/// Check a new chore and give it an id, unused in `conn`.
fn checked(conn: &Connection, c: &NewChore<'_>) -> Result<Chore> {
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "a chore's name is 1 to {MAX_NAME} characters"
        )));
    }
    let mut days: Vec<Weekday> = DAY_NAMES
        .iter()
        .map(|(_, d)| *d)
        .filter(|d| c.days.contains(d))
        .collect();
    days.dedup();
    match (c.repeats, days.is_empty()) {
        (Repeats::Weekly, true) => {
            return Err(StoreError::Invalid(format!(
                "chore {name}: a weekly chore needs its days"
            )));
        }
        (Repeats::Weekly, false) => {}
        (_, false) => {
            return Err(StoreError::Invalid(format!(
                "chore {name}: only a weekly chore has days"
            )));
        }
        _ => {}
    }
    let by = c.by.map(str::trim).map(check_by).transpose()?;
    if let Some(p) = c.assignee {
        let known = conn
            .query_row("SELECT 1 FROM people WHERE id = ?1", [p], |_| Ok(()))
            .optional()?
            .is_some();
        if !known {
            return Err(StoreError::Invalid(format!(
                "chore {name}: there is no person {p}"
            )));
        }
    }
    let taken = |id: &str| -> Result<bool> {
        Ok(conn
            .query_row("SELECT 1 FROM chores WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    };
    let id = match c.id {
        Some(id) => {
            if !crate::pack::is_id(id) {
                return Err(StoreError::Invalid(format!(
                    "chore {id:?}: an id is lower-case letters, digits and dashes"
                )));
            }
            if taken(id)? {
                return Err(StoreError::Invalid(format!(
                    "there is a chore {id} already"
                )));
            }
            id.to_string()
        }
        None => {
            let mut base: String = name
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            while base.contains("--") {
                base = base.replace("--", "-");
            }
            let base: String = base.trim_matches('-').chars().take(48).collect();
            let base = if base.is_empty() {
                "chore".to_string()
            } else {
                base.trim_end_matches('-').to_string()
            };
            let mut id = base.clone();
            let mut n = 2;
            while taken(&id)? {
                id = format!("{base}-{n}");
                n += 1;
            }
            id
        }
    };
    Ok(Chore {
        id,
        name: name.to_string(),
        repeats: c.repeats,
        days,
        by,
        assignee: c.assignee.map(str::to_string),
        paused: c.paused,
        since: c.since,
        created_at: super::now_unix(),
    })
}

/// Add a chore in `conn` (part of a caller's transaction), and log it with its id only.
pub(crate) fn insert(conn: &Connection, c: &NewChore<'_>, actor: &str) -> Result<Chore> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM chores", [], |r| r.get(0))?;
    if count >= MAX_CHORES {
        return Err(StoreError::Invalid(format!(
            "{MAX_CHORES} chores are kept already; remove one first"
        )));
    }
    let chore = checked(conn, c)?;
    let days: Vec<&str> = chore.days.iter().map(|d| weekday_name(*d)).collect();
    conn.execute(
        "INSERT INTO chores (id, name, repeats, days, by_time, assignee, paused, since, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            chore.id,
            chore.name,
            chore.repeats.as_str(),
            days.join(","),
            chore.by,
            chore.assignee,
            chore.paused,
            chore.since.to_string(),
            chore.created_at
        ],
    )?;
    log_event(
        conn,
        actor,
        "chores.added",
        &chore.id,
        &serde_json::json!({}),
    )?;
    Ok(chore)
}

const COLUMNS: &str = "id, name, repeats, days, by_time, assignee, paused, since, created_at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Chore> {
    let repeats: String = r.get(2)?;
    let days: String = r.get(3)?;
    let since: String = r.get(7)?;
    Ok(Chore {
        id: r.get(0)?,
        name: r.get(1)?,
        repeats: Repeats::parse(&repeats).unwrap_or(Repeats::Once),
        days: days.split(',').filter_map(weekday).collect(),
        by: r.get(4)?,
        assignee: r.get(5)?,
        paused: r.get(6)?,
        since: since.parse().unwrap_or(Date::MIN),
        created_at: r.get(8)?,
    })
}

fn day_row(r: &rusqlite::Row) -> rusqlite::Result<ChoreDay> {
    let day: String = r.get(1)?;
    let state: String = r.get(2)?;
    Ok(ChoreDay {
        chore: r.get(0)?,
        day: day.parse().unwrap_or(Date::MIN),
        state: DayState::parse(&state),
        done_by: r.get(3)?,
        done_at: r.get(4)?,
    })
}

const DAY_COLUMNS: &str = "chore, day, state, done_by, done_at";

fn all(conn: &Connection) -> Result<Vec<Chore>> {
    let mut q = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM chores ORDER BY created_at, rowid"
    ))?;
    let out = q.query_map([], row)?.collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

fn one(conn: &Connection, id: &str) -> Result<Option<Chore>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM chores WHERE id = ?1"),
            [id],
            row,
        )
        .optional()?)
}

fn one_day(conn: &Connection, chore: &str, day: Date) -> Result<Option<ChoreDay>> {
    Ok(conn
        .query_row(
            &format!("SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 AND day = ?2"),
            params![chore, day.to_string()],
            day_row,
        )
        .optional()?)
}

/// Bring one chore up to `today` (see the module's notes). Idempotent.
fn roll(conn: &Connection, c: &Chore, today: Date) -> Result<()> {
    if c.paused || c.since > today {
        return Ok(());
    }
    let insert = |day: Date, state: DayState| -> Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO chore_days (chore, day, state) VALUES (?1, ?2, ?3)",
            params![c.id, day.to_string(), state.as_str()],
        )?;
        Ok(())
    };
    if c.repeats == Repeats::Once {
        return insert(c.since, DayState::Open);
    }
    conn.execute(
        "UPDATE chore_days SET state = 'missed' WHERE chore = ?1 AND state = 'open' AND day < ?2",
        params![c.id, today.to_string()],
    )?;
    let last: Option<String> = conn.query_row(
        "SELECT MAX(day) FROM chore_days WHERE chore = ?1",
        [&c.id],
        |r| r.get(0),
    )?;
    let after_last = last
        .and_then(|d| d.parse::<Date>().ok())
        .and_then(|d| d.tomorrow().ok());
    let floor = today
        .checked_sub(jiff::Span::new().days(MAX_CATCH_UP_DAYS))
        .unwrap_or(c.since);
    let mut day = [Some(c.since), after_last, Some(floor)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(today);
    while day < today {
        if c.due_on(day) {
            insert(day, DayState::Missed)?;
        }
        day = match day.tomorrow() {
            Ok(d) => d,
            Err(_) => break,
        };
    }
    if c.due_on(today) {
        insert(today, DayState::Open)?;
    }
    Ok(())
}

impl Store {
    /// Add a chore (refused when it doesn't check out). Logged as `chores.added`, with its id.
    pub fn add_chore(&self, c: &NewChore<'_>, actor: &str) -> Result<Chore> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let chore = insert(&tx, c, actor)?;
        tx.commit()?;
        Ok(chore)
    }

    /// One chore, if Den Dash keeps it.
    pub fn chore(&self, id: &str) -> Result<Option<Chore>> {
        one(&self.conn(), id)
    }

    /// Every chore, oldest first.
    pub fn chores(&self) -> Result<Vec<Chore>> {
        all(&self.conn())
    }

    /// Whether Den Dash keeps any chore (paused or not).
    pub fn has_chores(&self) -> Result<bool> {
        Ok(self
            .conn()
            .query_row("SELECT 1 FROM chores LIMIT 1", [], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Pause a chore, or resume it, on `today`. Paused, its open occurrence goes; resumed, it
    /// starts again from `today`, so the paused days are not recorded missed. Whether it changed.
    pub fn set_chore_paused(
        &self,
        id: &str,
        paused: bool,
        today: Date,
        actor: &str,
    ) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, id)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        if c.paused == paused {
            return Ok(false);
        }
        if paused {
            // Brought up to today first, so the days before it was paused are recorded.
            roll(&tx, &c, today)?;
            tx.execute(
                "DELETE FROM chore_days WHERE chore = ?1 AND state = 'open'",
                [id],
            )?;
            tx.execute("UPDATE chores SET paused = 1 WHERE id = ?1", [id])?;
        } else {
            let since = c.since.max(today);
            tx.execute(
                "UPDATE chores SET paused = 0, since = ?2 WHERE id = ?1",
                params![id, since.to_string()],
            )?;
        }
        log_event(
            &tx,
            actor,
            "chores.changed",
            id,
            &serde_json::json!({ "paused": paused }),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Each chore's day as it stands on `today`, after the rollover: every chore not paused with
    /// its open occurrence (today's, or a once chore's), or the one it has done today. By chore,
    /// oldest first.
    pub fn chore_days(&self, today: Date) -> Result<Vec<(Chore, ChoreDay)>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let chores = all(&tx)?;
        let mut out = Vec::new();
        for c in chores.into_iter().filter(|c| !c.paused) {
            roll(&tx, &c, today)?;
            let shown: Option<ChoreDay> = tx
                .query_row(
                    &format!(
                        "SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 AND \
                         ((state = 'open' AND day <= ?2) OR (state = 'done' AND day = ?2)) \
                         ORDER BY day DESC LIMIT 1"
                    ),
                    params![c.id, today.to_string()],
                    day_row,
                )
                .optional()?;
            if let Some(d) = shown {
                out.push((c, d));
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// One day's chore, as recorded (no rollover).
    pub fn chore_day(&self, chore: &str, day: Date) -> Result<Option<ChoreDay>> {
        one_day(&self.conn(), chore, day)
    }

    /// A chore's days on record, oldest first, after the rollover to `today`.
    pub fn chore_history(&self, chore: &str, today: Date) -> Result<Vec<ChoreDay>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if let Some(c) = one(&tx, chore)? {
            roll(&tx, &c, today)?;
        }
        let mut q = tx.prepare(&format!(
            "SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 ORDER BY day"
        ))?;
        let out = q
            .query_map([chore], day_row)?
            .collect::<rusqlite::Result<_>>()?;
        drop(q);
        tx.commit()?;
        Ok(out)
    }

    /// Tick off `chore`'s chore of `day`, on `today`, by `who` at `now`. Only an open one: a day
    /// gone by was missed. Ticking off one already done changes nothing.
    pub fn complete_chore_day(
        &self,
        chore: &str,
        day: Date,
        today: Date,
        who: &str,
        now: i64,
    ) -> Result<ChoreDay> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        roll(&tx, &c, today)?;
        let d = match one_day(&tx, chore, day)? {
            Some(d) if c.paused && d.state != DayState::Done => {
                return Err(StoreError::Invalid("that chore is paused".into()));
            }
            Some(d) => d,
            None => {
                return Err(StoreError::Invalid(format!(
                    "that chore isn't due on {day}"
                )));
            }
        };
        let d = match d.state {
            DayState::Done => d,
            DayState::Missed => {
                return Err(StoreError::Invalid(format!(
                    "that chore on {day} was missed; that day is over"
                )));
            }
            DayState::Open => {
                tx.execute(
                    "UPDATE chore_days SET state = 'done', done_by = ?3, done_at = ?4 \
                     WHERE chore = ?1 AND day = ?2",
                    params![chore, day.to_string(), who, now],
                )?;
                ChoreDay {
                    state: DayState::Done,
                    done_by: Some(who.to_string()),
                    done_at: Some(now),
                    ..d
                }
            }
        };
        tx.commit()?;
        Ok(d)
    }

    /// Open `chore`'s chore of `day` again (an undo), on `today`. Only today's: a day gone by
    /// stays as it was. A once chore has only its one day, so it may be opened again whenever.
    /// Opening one that is open changes nothing.
    pub fn reopen_chore_day(&self, chore: &str, day: Date, today: Date) -> Result<ChoreDay> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        if c.repeats != Repeats::Once && day != today {
            return Err(StoreError::Invalid(
                "only today's chore can be opened again".into(),
            ));
        }
        roll(&tx, &c, today)?;
        let Some(d) = one_day(&tx, chore, day)? else {
            return Err(StoreError::Invalid(format!(
                "that chore isn't due on {day}"
            )));
        };
        let d = match d.state {
            DayState::Open => d,
            DayState::Missed => {
                return Err(StoreError::Invalid(format!(
                    "that chore on {day} was missed"
                )));
            }
            DayState::Done => {
                tx.execute(
                    "UPDATE chore_days SET state = 'open', done_by = NULL, done_at = NULL \
                     WHERE chore = ?1 AND day = ?2",
                    params![chore, day.to_string()],
                )?;
                ChoreDay {
                    state: DayState::Open,
                    done_by: None,
                    done_at: None,
                    ..d
                }
            }
        };
        tx.commit()?;
        Ok(d)
    }
}

/// Chores whose person is gone do without one: anyone may do them.
pub(crate) fn unassign_missing(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE chores SET assignee = NULL \
         WHERE assignee IS NOT NULL AND assignee NOT IN (SELECT id FROM people)",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.conn()
            .execute(
                "INSERT INTO people (id, name, role) VALUES ('kit', 'Kit', 'child')",
                [],
            )
            .unwrap();
        s
    }

    fn new<'a>(name: &'a str, repeats: Repeats, days: &'a [Weekday], since: Date) -> NewChore<'a> {
        NewChore {
            id: None,
            name,
            repeats,
            days,
            by: None,
            assignee: None,
            paused: false,
            since,
        }
    }

    fn states(s: &Store, id: &str, today: Date) -> Vec<(String, DayState)> {
        s.chore_history(id, today)
            .unwrap()
            .into_iter()
            .map(|d| (d.day.to_string(), d.state))
            .collect()
    }

    #[test]
    fn task_ids_name_the_chore_and_the_day() {
        let d = date(2026, 12, 14);
        assert_eq!(task_id("feed-the-cat", d), "chore-feed-the-cat-2026-12-14");
        assert_eq!(
            parse_task_id("chore-feed-the-cat-2026-12-14"),
            Some(("feed-the-cat", d))
        );
        for bad in [
            "c1",
            "chore-2026-12-14",
            "chore-x-2026-13-01",
            "chore-X-2026-12-14",
            "chore-x2026-12-14",
            "todo-x-2026-12-14",
            // Text that isn't ASCII, where the split would land inside a character.
            "chore-éééééééééééé",
            "chore-日本語日本語",
            "chore-x-2026-12-1é",
            "chore-é-2026-12-14",
        ] {
            assert_eq!(parse_task_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_chore_is_checked() {
        let s = store();
        let d = date(2026, 12, 14);
        let tue = [Weekday::Tuesday];
        assert!(s.add_chore(&new(" ", Repeats::Daily, &[], d), "t").is_err());
        assert!(
            s.add_chore(&new(&"x".repeat(201), Repeats::Daily, &[], d), "t")
                .is_err()
        );
        assert!(
            s.add_chore(&new("Bins", Repeats::Weekly, &[], d), "t")
                .is_err()
        );
        assert!(
            s.add_chore(&new("Bins", Repeats::Daily, &tue, d), "t")
                .is_err()
        );
        for by in ["24:00", "7:00", "07:60", "ab:cd"] {
            let mut c = new("Bins", Repeats::Daily, &[], d);
            c.by = Some(by);
            assert!(s.add_chore(&c, "t").is_err(), "{by}");
        }
        let mut c = new("Bins", Repeats::Daily, &[], d);
        c.assignee = Some("nobody");
        assert!(s.add_chore(&c, "t").is_err());
        c.assignee = Some("kit");
        c.by = Some("18:00");
        let a = s.add_chore(&c, "t").unwrap();
        assert_eq!(a.id, "bins");
        assert_eq!(s.chore("bins").unwrap().unwrap(), a);
        // Ids are made unique; a given one must be free.
        assert_eq!(s.add_chore(&c, "t").unwrap().id, "bins-2");
        c.id = Some("bins");
        assert!(s.add_chore(&c, "t").is_err());
    }

    #[test]
    fn a_daily_chore_has_one_open_day_and_misses_the_rest_once() {
        let s = store();
        let d = date(2026, 12, 14);
        let c = s
            .add_chore(&new("Feed the cat", Repeats::Daily, &[], d), "t")
            .unwrap();
        let shown = s.chore_days(d).unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].1.day, d);
        assert_eq!(shown[0].1.state, DayState::Open);
        // Down over three midnights: each due day in between is missed, once.
        let later = date(2026, 12, 17);
        let want = vec![
            ("2026-12-14".to_string(), DayState::Missed),
            ("2026-12-15".to_string(), DayState::Missed),
            ("2026-12-16".to_string(), DayState::Missed),
            ("2026-12-17".to_string(), DayState::Open),
        ];
        assert_eq!(states(&s, &c.id, later), want);
        let shown = s.chore_days(later).unwrap();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].1.day, later);
        assert_eq!(
            states(&s, &c.id, later),
            want,
            "reading again changes nothing"
        );
    }

    #[test]
    fn missed_days_go_back_to_the_first_day_only() {
        let s = store();
        let d = date(2026, 12, 14);
        let c = s
            .add_chore(&new("Feed the cat", Repeats::Daily, &[], d), "t")
            .unwrap();
        // Never read until two days later: the first day and the next are missed.
        assert_eq!(
            states(&s, &c.id, date(2026, 12, 16)),
            vec![
                ("2026-12-14".to_string(), DayState::Missed),
                ("2026-12-15".to_string(), DayState::Missed),
                ("2026-12-16".to_string(), DayState::Open),
            ]
        );
    }

    #[test]
    fn weekdays_and_weekly_chores_land_on_their_days() {
        let s = store();
        // Friday 2026-12-11.
        let fri = date(2026, 12, 11);
        let wd = s
            .add_chore(&new("Lunches", Repeats::Weekdays, &[], fri), "t")
            .unwrap();
        let days = [Weekday::Tuesday, Weekday::Friday];
        let wk = s
            .add_chore(&new("Bins", Repeats::Weekly, &days, fri), "t")
            .unwrap();
        // Down over the weekend: no Saturday or Sunday is recorded; Monday is open.
        let mon = date(2026, 12, 14);
        assert_eq!(
            states(&s, &wd.id, mon),
            vec![
                ("2026-12-11".to_string(), DayState::Missed),
                ("2026-12-14".to_string(), DayState::Open),
            ]
        );
        // Bins: Friday was its day (missed); nothing on Monday.
        assert_eq!(
            states(&s, &wk.id, mon),
            vec![("2026-12-11".to_string(), DayState::Missed)]
        );
        let shown: Vec<String> = s
            .chore_days(mon)
            .unwrap()
            .into_iter()
            .map(|(c, _)| c.id)
            .collect();
        assert_eq!(shown, vec![wd.id.clone()]);
        let tue = date(2026, 12, 15);
        let shown: Vec<String> = s
            .chore_days(tue)
            .unwrap()
            .into_iter()
            .map(|(c, _)| c.id)
            .collect();
        assert_eq!(shown, vec![wd.id, wk.id]);
    }

    #[test]
    fn a_once_chore_stays_open_until_done() {
        let s = store();
        let d = date(2026, 12, 14);
        let c = s
            .add_chore(&new("Fix the gate", Repeats::Once, &[], d), "t")
            .unwrap();
        let later = date(2026, 12, 20);
        assert_eq!(
            states(&s, &c.id, later),
            vec![("2026-12-14".to_string(), DayState::Open)]
        );
        s.complete_chore_day(&c.id, d, later, "person:kit", 1)
            .unwrap();
        // Done today: shown done today, gone tomorrow.
        assert_eq!(s.chore_days(later).unwrap().len(), 0);
        assert_eq!(
            s.reopen_chore_day(&c.id, d, later).unwrap().state,
            DayState::Open
        );
    }

    #[test]
    fn done_and_undo_are_for_the_open_day_and_today() {
        let s = store();
        let d = date(2026, 12, 14);
        let c = s
            .add_chore(&new("Feed the cat", Repeats::Daily, &[], d), "t")
            .unwrap();
        let done = s.complete_chore_day(&c.id, d, d, "person:kit", 7).unwrap();
        assert_eq!(done.state, DayState::Done);
        assert_eq!(done.done_by.as_deref(), Some("person:kit"));
        // Again: no change.
        assert_eq!(
            s.complete_chore_day(&c.id, d, d, "person:ada", 8).unwrap(),
            done
        );
        // Shown done today.
        let shown = s.chore_days(d).unwrap();
        assert_eq!(shown[0].1.state, DayState::Done);
        assert_eq!(
            s.reopen_chore_day(&c.id, d, d).unwrap().state,
            DayState::Open
        );
        // A day gone by: missed, and neither ticked off nor opened again.
        let next = date(2026, 12, 15);
        assert!(
            s.complete_chore_day(&c.id, d, next, "person:kit", 9)
                .is_err()
        );
        assert!(s.reopen_chore_day(&c.id, d, next).is_err());
        // A day it isn't due (tomorrow, not yet).
        assert!(
            s.complete_chore_day(&c.id, date(2026, 12, 16), next, "person:kit", 9)
                .is_err()
        );
        // A done day stays done after the day.
        s.complete_chore_day(&c.id, next, next, "person:kit", 9)
            .unwrap();
        let after = date(2026, 12, 16);
        assert_eq!(
            states(&s, &c.id, after),
            vec![
                ("2026-12-14".to_string(), DayState::Missed),
                ("2026-12-15".to_string(), DayState::Done),
                ("2026-12-16".to_string(), DayState::Open),
            ]
        );
    }

    #[test]
    fn a_paused_chore_has_no_days_and_resumes_without_missing_them() {
        let s = store();
        let d = date(2026, 12, 14);
        let c = s
            .add_chore(&new("Feed the cat", Repeats::Daily, &[], d), "t")
            .unwrap();
        assert_eq!(s.chore_days(d).unwrap().len(), 1);
        assert!(s.set_chore_paused(&c.id, true, d, "t").unwrap());
        assert!(s.chore_days(d).unwrap().is_empty());
        assert!(s.complete_chore_day(&c.id, d, d, "person:kit", 1).is_err());
        let back = date(2026, 12, 20);
        assert!(s.chore_days(date(2026, 12, 18)).unwrap().is_empty());
        assert!(s.set_chore_paused(&c.id, false, back, "t").unwrap());
        assert_eq!(
            states(&s, &c.id, back),
            vec![("2026-12-20".to_string(), DayState::Open)]
        );
        // A chore added paused shows nothing.
        let mut p = new("Water plants", Repeats::Daily, &[], d);
        p.paused = true;
        s.add_chore(&p, "t").unwrap();
        assert_eq!(s.chore_days(back).unwrap().len(), 1);
    }

    #[test]
    fn a_removed_person_leaves_their_chores_to_anyone() {
        let s = store();
        let d = date(2026, 12, 14);
        let mut c = new("Feed the cat", Repeats::Daily, &[], d);
        c.assignee = Some("kit");
        let c = s.add_chore(&c, "t").unwrap();
        let conn = s.conn();
        conn.execute("DELETE FROM people WHERE id = 'kit'", [])
            .unwrap();
        unassign_missing(&conn).unwrap();
        drop(conn);
        assert_eq!(s.chore(&c.id).unwrap().unwrap().assignee, None);
    }
}
