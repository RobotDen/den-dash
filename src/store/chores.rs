//! Chores Den Dash keeps itself (ADR 0001, D48): a chore that repeats, and each day's chore.
//!
//! A chore repeats **once**, **daily**, on **weekdays** (Monday to Friday), **weekly** on chosen
//! days, or **monthly** on a day of the month (1 to 31: a day past a shorter month's end falls on
//! that month's last day, so the 31st is the 30th in April and the 28th or 29th in February) or
//! on each month's last day ([`MonthDay`]). On a day it is due it has one occurrence, *that day's chore*, which is `open`, `done` or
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
//!
//! **Turns.** A chore may have turns: an order of two or more people instead of one assignee.
//! The schedule decides whose day it is, not who did it last, so "whose turn is it on Friday"
//! has one answer ahead of time: the k-th due day of the chore goes to `turns[k mod n]`, where k
//! counts the chore's days on record (one for every due day it wasn't paused) and then the due
//! days still ahead, from the day its order took effect ([`Chore::turns_from`]). Each day's
//! chore records its person when it is recorded, so changing the order (from the next day) or
//! removing a person never rewrites a day gone by. An adult can swap one day's turn to someone
//! else; that day only, and the order goes on as before.
//!
//! **Streaks.** A person's streak on a chore is worked out from the days on record
//! ([`Store::chore_streak`]), never stored apart: their days in a row done, counting back from
//! the latest day that is over, at most [`MAX_STREAK_DAYS`] back.

use super::{Result, Store, StoreError, log_event};
use jiff::civil::{Date, Weekday};
use rusqlite::{Connection, OptionalExtension, params};

/// The longest chore name, in characters (like any task's text).
pub const MAX_NAME: usize = 200;
/// How far back a read records missed days, after Den Dash was down a long while.
pub const MAX_CATCH_UP_DAYS: i64 = 366;
/// The most chores an install keeps.
pub const MAX_CHORES: i64 = 500;
/// The most people in a chore's turns.
pub const MAX_TURNS: usize = 20;
/// How many due days ahead a chore's turns show, today's included.
pub const TURNS_AHEAD: usize = 7;
/// How far back a streak looks, in days: a streak is at most a year of a chore's days.
pub const MAX_STREAK_DAYS: i64 = 366;

/// The unit a chore's coins are in when a household file gives none.
pub const DEFAULT_UNIT: &str = "ledger/coins";

/// What a chore earns its day's person when done (ADR 0001, step 3): a whole amount of a ledger
/// unit. Proposed for an adult to approve, as every posting is ([`crate::chores::Coins`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coins {
    /// 1 to [`crate::pack::ledger::MAX_AMOUNT`].
    pub amount: i64,
    /// The ledger unit, `pack-id/unit-id` (such as `ledger/coins`).
    pub unit: String,
}

/// Check a chore's coins: a whole amount from 1 to the most a posting moves, and a unit's shape.
/// The messages name no chore, since the text may have come from a display or an agent.
pub fn check_coins(c: &Coins) -> Result<Coins> {
    use crate::pack::ledger::{MAX_AMOUNT, unit_shape_ok};
    if !(1..=MAX_AMOUNT).contains(&c.amount) {
        return Err(StoreError::Invalid(format!(
            "a chore's coins are a whole number from 1 to {MAX_AMOUNT}"
        )));
    }
    let unit = c.unit.trim();
    if !unit_shape_ok(unit) {
        return Err(StoreError::Invalid(
            "a chore's unit is pack-id/unit-id, like ledger/coins".into(),
        ));
    }
    Ok(Coins {
        amount: c.amount,
        unit: unit.to_string(),
    })
}

/// The day of the month a monthly chore is due: a day from 1 to 31, or the month's last day. A day
/// past a month's end (31 in April, 29 to 31 in February) falls on that month's last day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonthDay {
    /// 1 to 31.
    Day(i8),
    /// The month's last day.
    Last,
}

impl MonthDay {
    /// A day of the month from a number, 1 to 31.
    pub fn from_number(n: i64) -> Option<Self> {
        (1..=31).contains(&n).then_some(MonthDay::Day(n as i8))
    }

    /// From its text: `last`, or a day from 1 to 31 in digits (`15`). Any text: never panics.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("last") {
            return Some(MonthDay::Last);
        }
        if s.is_empty() || s.len() > 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Self::from_number(s.parse().ok()?)
    }

    /// As the database keeps it: the day, or 0 for the last day.
    pub fn as_number(self) -> i64 {
        match self {
            MonthDay::Day(n) => i64::from(n),
            MonthDay::Last => 0,
        }
    }

    /// From the database's number (0 for the last day).
    fn from_db(n: i64) -> Option<Self> {
        if n == 0 {
            Some(MonthDay::Last)
        } else {
            Self::from_number(n)
        }
    }

    /// Its text in a read and a household file: `15`, or `last`.
    pub fn text(self) -> String {
        match self {
            MonthDay::Day(n) => n.to_string(),
            MonthDay::Last => "last".into(),
        }
    }

    /// In words for a page: `15th`, or `last day`.
    pub fn words(self) -> String {
        match self {
            MonthDay::Day(n) => {
                let suffix = match (n % 10, n % 100) {
                    (_, 11..=13) => "th",
                    (1, _) => "st",
                    (2, _) => "nd",
                    (3, _) => "rd",
                    _ => "th",
                };
                format!("{n}{suffix}")
            }
            MonthDay::Last => "last day".into(),
        }
    }

    /// The day it falls on in the month of `day`: that day of the month, or the month's last day
    /// when the month is shorter (or for [`MonthDay::Last`]).
    pub fn in_month_of(self, day: Date) -> Date {
        let last = day.days_in_month();
        let n = match self {
            MonthDay::Day(n) => n.min(last),
            MonthDay::Last => last,
        };
        // A day 1 to the month's length, in a month that exists: always a date.
        Date::new(day.year(), day.month(), n).unwrap_or_else(|_| day.last_of_month())
    }

    /// The first day after `day` it falls on: this month's, or next month's. None past the
    /// calendar's end.
    pub fn next_after(self, day: Date) -> Option<Date> {
        let this = self.in_month_of(day);
        if this > day {
            return Some(this);
        }
        let next_month = day.last_of_month().tomorrow().ok()?;
        Some(self.in_month_of(next_month))
    }
}

/// Why a chore's repeats are refused, in fixed words.
pub const REPEATS_WORDS: &str = "repeats is once, daily, weekdays, weekly or monthly";
/// Why a monthly chore without its day is refused.
pub const NEEDS_MONTH_DAY: &str = "a monthly chore needs its day of the month: 1 to 31, or last";
/// Why a day of the month on another chore is refused.
pub const ONLY_MONTHLY_HAS_A_DAY: &str = "only a monthly chore has a day of the month";
/// Why a day of the month that isn't one is refused.
pub const BAD_MONTH_DAY: &str = "a day of the month is 1 to 31, or last";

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
    /// On one day of each month (clamped to a shorter month's last day), or each month's last.
    Monthly(MonthDay),
}

impl Repeats {
    /// Its name in a household file and in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Repeats::Once => "once",
            Repeats::Daily => "daily",
            Repeats::Weekdays => "weekdays",
            Repeats::Weekly => "weekly",
            Repeats::Monthly(_) => "monthly",
        }
    }

    /// From its name, and for a monthly chore its day of the month; why not, in fixed words. Only
    /// a monthly chore has a day of the month, and it needs one.
    pub fn from_parts(
        name: &str,
        month_day: Option<MonthDay>,
    ) -> std::result::Result<Self, &'static str> {
        let r = match name {
            "once" => Repeats::Once,
            "daily" => Repeats::Daily,
            "weekdays" => Repeats::Weekdays,
            "weekly" => Repeats::Weekly,
            "monthly" => {
                return month_day.map(Repeats::Monthly).ok_or(NEEDS_MONTH_DAY);
            }
            _ => return Err(REPEATS_WORDS),
        };
        match month_day {
            Some(_) => Err(ONLY_MONTHLY_HAS_A_DAY),
            None => Ok(r),
        }
    }

    /// Whether `name` is one of the names ([`Repeats::as_str`]).
    pub fn is_name(name: &str) -> bool {
        matches!(name, "once" | "daily" | "weekdays" | "weekly" | "monthly")
    }

    /// A monthly chore's day of the month.
    pub fn month_day(self) -> Option<MonthDay> {
        match self {
            Repeats::Monthly(m) => Some(m),
            _ => None,
        }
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
    /// The person who does it; nobody means anyone may (or, with turns, whoever's turn it is).
    pub assignee: Option<String>,
    /// Its turns: two or more people in order, or none. A chore has turns or an assignee, never
    /// both.
    pub turns: Vec<String>,
    /// The first day its order counts from: the day after the order was last changed, or none
    /// (from its first day).
    pub turns_from: Option<Date>,
    /// What it earns its day's person when done, or nothing.
    pub coins: Option<Coins>,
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
            Repeats::Monthly(m) => day == m.in_month_of(day),
        }
    }

    /// The next day after `day` a walk over its days need look at: the day after, or for a
    /// monthly chore its next due day, worked out directly (so a walk over a year of a monthly
    /// chore's days takes twelve steps, not 366). None past the calendar's end.
    pub fn step(&self, day: Date) -> Option<Date> {
        let next = match self.repeats {
            Repeats::Monthly(m) => m.next_after(day),
            _ => day.tomorrow().ok(),
        };
        // Every walk over a chore's days ends because each step moves forward: never return a day
        // that isn't later, whatever the rule computed (a day that doesn't move ends the walk).
        next.filter(|n| *n > day)
    }

    /// Whether it has turns.
    pub fn has_turns(&self) -> bool {
        self.turns.len() >= 2
    }

    /// How it repeats, in words a card or an agent reads: `once`, `daily`, `weekdays`,
    /// `weekly: tue, fri`, or `monthly: 15` (`monthly: last` on the month's last day).
    pub fn repeats_text(&self) -> String {
        match self.repeats {
            Repeats::Weekly => {
                let days: Vec<&str> = self.days.iter().map(|d| weekday_name(*d)).collect();
                format!("weekly: {}", days.join(", "))
            }
            Repeats::Monthly(m) => format!("monthly: {}", m.text()),
            r => r.as_str().to_string(),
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
    /// Whose day it was, as recorded when the day was: the chore's assignee, or whoever's turn
    /// it was (a swap included). Nobody for a chore anyone may do.
    pub assignee: Option<String>,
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
    /// Its turns, two or more people in order; empty for none. Not with an assignee.
    pub turns: &'a [&'a str],
    /// What it earns when done, or nothing.
    pub coins: Option<Coins>,
    pub paused: bool,
    /// Its first day: today, or the day given.
    pub since: Date,
}

/// Who does a chore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who<'a> {
    /// Nobody in particular: anyone may.
    Anyone,
    /// One person, by id.
    Person(&'a str),
    /// Turns: two or more people, by id, in order.
    Turns(&'a [&'a str]),
}

/// A change to a chore: each field given is set, each left `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChoreChange<'a> {
    pub name: Option<&'a str>,
    /// How it repeats, and for a weekly chore its days. Changed, it applies from today: the days
    /// on record stay, and an open day the new schedule doesn't have goes.
    pub schedule: Option<(Repeats, &'a [Weekday])>,
    /// Its time (`HH:MM`), or none (by the end of the day).
    pub by: Option<Option<&'a str>>,
    /// One person or anyone (applies to the day still open too), or turns (from tomorrow, as
    /// [`Store::set_chore_turns`]).
    pub who: Option<Who<'a>>,
    /// What it earns, or nothing.
    pub coins: Option<Option<Coins>>,
}

/// The event an adult's "done by" logs ([`Store::chore_done_by`]): subject the chore's id; detail
/// the day, the day's task id and the person's id. The core's chore coins read it.
pub const DONE_BY: &str = "chores.done_by";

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

/// A time of day, `HH:MM` in 24 hours. The message doesn't repeat the text.
pub fn check_by(by: &str) -> Result<String> {
    // Any text: split only where `get` finds a character boundary, never panic.
    let ok = by.len() == 5
        && by.as_bytes().get(2) == Some(&b':')
        && by
            .get(..2)
            .and_then(|h| h.parse::<u8>().ok())
            .is_some_and(|h| h < 24)
        && by
            .get(3..)
            .and_then(|m| m.parse::<u8>().ok())
            .is_some_and(|m| m < 60)
        && by.chars().filter(char::is_ascii_digit).count() == 4;
    if ok {
        Ok(by.to_string())
    } else {
        Err(StoreError::Invalid(
            "a chore's time is HH:MM, like 18:00".into(),
        ))
    }
}

/// Whether `id` is one of the household's people.
fn is_person(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM people WHERE id = ?1", [id], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Check a chore's turns: two to [`MAX_TURNS`] different people of the household. The messages
/// name no one, since the text may have come from a display or an agent.
fn check_turns(conn: &Connection, turns: &[&str]) -> Result<Vec<String>> {
    if turns.len() < 2 || turns.len() > MAX_TURNS {
        return Err(StoreError::Invalid(format!(
            "a chore's turns are 2 to {MAX_TURNS} people"
        )));
    }
    let mut out: Vec<String> = Vec::with_capacity(turns.len());
    for p in turns {
        if !crate::pack::is_id(p) || !is_person(conn, p)? {
            return Err(StoreError::Invalid(
                "a chore's turns name someone who isn't one of the household's people".into(),
            ));
        }
        if out.iter().any(|o| o == p) {
            return Err(StoreError::Invalid(
                "a chore's turns name each person once".into(),
            ));
        }
        out.push(p.to_string());
    }
    Ok(out)
}

/// Check a chore's name: 1 to [`MAX_NAME`] characters, no control characters. Trimmed. The
/// message doesn't repeat it (any error may be logged).
pub fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "a chore's name is 1 to {MAX_NAME} characters"
        )));
    }
    Ok(name.to_string())
}

/// Check how a chore repeats and on which days: a weekly chore needs at least one day, and only a
/// weekly chore has days; a monthly chore's day is 1 to 31 (or the last). The days come back
/// Monday first, each once.
pub fn check_schedule(repeats: Repeats, days: &[Weekday]) -> Result<Vec<Weekday>> {
    if let Repeats::Monthly(MonthDay::Day(n)) = repeats
        && !(1..=31).contains(&n)
    {
        return Err(StoreError::Invalid(BAD_MONTH_DAY.into()));
    }
    let days: Vec<Weekday> = DAY_NAMES
        .iter()
        .map(|(_, d)| *d)
        .filter(|d| days.contains(d))
        .collect();
    match (repeats, days.is_empty()) {
        (Repeats::Weekly, true) => Err(StoreError::Invalid("a weekly chore needs its days".into())),
        (Repeats::Weekly, false) => Ok(days),
        (_, false) => Err(StoreError::Invalid("only a weekly chore has days".into())),
        _ => Ok(days),
    }
}

/// Check that `p` is one of the household's people. The message names no one.
fn check_person(conn: &Connection, p: &str) -> Result<()> {
    if crate::pack::is_id(p) && is_person(conn, p)? {
        Ok(())
    } else {
        Err(StoreError::Invalid(
            "a chore's person isn't one of the household's people".into(),
        ))
    }
}

/// Check a new chore and give it an id, unused in `conn`.
fn checked(conn: &Connection, c: &NewChore<'_>) -> Result<Chore> {
    let name = check_name(c.name)?;
    let name = name.as_str();
    let days = check_schedule(c.repeats, c.days)?;
    let by = c.by.map(str::trim).map(check_by).transpose()?;
    if let Some(p) = c.assignee {
        check_person(conn, p)?;
    }
    let turns = if c.turns.is_empty() {
        Vec::new()
    } else {
        if c.assignee.is_some() {
            return Err(StoreError::Invalid(
                "a chore has one person or turns, not both".into(),
            ));
        }
        check_turns(conn, c.turns)?
    };
    let coins = c.coins.as_ref().map(check_coins).transpose()?;
    let taken = |id: &str| -> Result<bool> {
        Ok(conn
            .query_row("SELECT 1 FROM chores WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    };
    let id = match c.id {
        Some(id) => {
            if !crate::pack::is_id(id) {
                return Err(StoreError::Invalid(
                    "a chore's id is lower-case letters, digits and dashes".into(),
                ));
            }
            if taken(id)? {
                return Err(StoreError::Invalid(
                    "there is a chore with that id already".into(),
                ));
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
        turns,
        turns_from: None,
        coins,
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
        "INSERT INTO chores \
         (id, name, repeats, days, by_time, assignee, paused, since, created_at, turns, coins, \
          coins_unit, month_day) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            chore.id,
            chore.name,
            chore.repeats.as_str(),
            days.join(","),
            chore.by,
            chore.assignee,
            chore.paused,
            chore.since.to_string(),
            chore.created_at,
            chore.turns.join(","),
            chore.coins.as_ref().map(|c| c.amount),
            chore.coins.as_ref().map(|c| c.unit.as_str()),
            chore.repeats.month_day().map(MonthDay::as_number)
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

const COLUMNS: &str = "id, name, repeats, days, by_time, assignee, paused, since, created_at, \
     turns, turns_from, coins, coins_unit, month_day";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Chore> {
    let repeats: String = r.get(2)?;
    let days: String = r.get(3)?;
    let since: String = r.get(7)?;
    let turns: String = r.get(9)?;
    let turns_from: Option<String> = r.get(10)?;
    let coins: Option<i64> = r.get(11)?;
    let coins_unit: Option<String> = r.get(12)?;
    let month_day: Option<i64> = r.get(13)?;
    Ok(Chore {
        id: r.get(0)?,
        name: r.get(1)?,
        // The schema's checks keep these together; anything else reads as once (never due again).
        repeats: Repeats::from_parts(&repeats, month_day.and_then(MonthDay::from_db))
            .unwrap_or(Repeats::Once),
        days: days.split(',').filter_map(weekday).collect(),
        by: r.get(4)?,
        assignee: r.get(5)?,
        paused: r.get(6)?,
        since: since.parse().unwrap_or(Date::MIN),
        created_at: r.get(8)?,
        turns: turns
            .split(',')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
        turns_from: turns_from.and_then(|d| d.parse().ok()),
        coins: coins
            .zip(coins_unit)
            .map(|(amount, unit)| Coins { amount, unit }),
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
        assignee: r.get(5)?,
    })
}

const DAY_COLUMNS: &str = "chore, day, state, done_by, done_at, assignee";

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
        .prepare_cached(&format!(
            "SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 AND day = ?2"
        ))?
        .query_row(params![chore, day.to_string()], day_row)
        .optional()?)
}

/// The day after `day` (none past the calendar's end).
fn next_day(day: Date) -> Option<Date> {
    day.tomorrow().ok()
}

/// `day` plus `n` days, or the calendar's end.
fn plus_days(day: Date, n: i64) -> Date {
    day.checked_add(jiff::Span::new().days(n))
        .unwrap_or(Date::MAX)
}

/// The swap an adult made of `chore`'s turn on `day`, if any.
fn swap(conn: &Connection, chore: &str, day: Date) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT person FROM chore_swaps WHERE chore = ?1 AND day = ?2")?
        .query_row(params![chore, day.to_string()], |r| r.get(0))
        .optional()?)
}

/// Where `day` falls in a turn chore's order: the number of its due days before `day`, from the
/// day its order counts from. Days on record count as they are (a paused chore has none); after
/// the last one, the due days from its first day (or the day it was resumed) count.
fn turn_index(conn: &Connection, c: &Chore, day: Date) -> Result<i64> {
    let from = c.turns_from.unwrap_or(Date::MIN);
    if day <= from {
        return Ok(0);
    }
    let (recorded, last): (i64, Option<String>) = conn
        .prepare_cached(
            "SELECT COUNT(*), MAX(day) FROM chore_days WHERE chore = ?1 AND day >= ?2 AND day < ?3",
        )?
        .query_row(params![c.id, from.to_string(), day.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let after_last = last.and_then(|d| d.parse::<Date>().ok()).and_then(next_day);
    let mut d = [Some(from), Some(c.since), after_last]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(day);
    // Bounded: a chore's days ahead are never asked for much more than a year out.
    d = d.max(plus_days(day, -2 * MAX_CATCH_UP_DAYS));
    let mut ahead = 0;
    while d < day {
        if c.due_on(d) {
            ahead += 1;
        }
        d = match c.step(d) {
            Some(n) => n,
            None => break,
        };
    }
    Ok(recorded + ahead)
}

/// Whose day `day` is by the chore's schedule alone, a swap aside: for a chore with turns,
/// `turns[k mod n]` for its k-th due day ([`turn_index`]); otherwise its assignee.
fn scheduled(conn: &Connection, c: &Chore, day: Date) -> Result<Option<String>> {
    if !c.has_turns() {
        return Ok(c.assignee.clone());
    }
    let k = turn_index(conn, c, day)?;
    let n = c.turns.len() as i64;
    Ok(c.turns.get(k.rem_euclid(n) as usize).cloned())
}

/// Whose day `day` is: as recorded, once it is; else a swap, else the schedule.
fn person_on(conn: &Connection, c: &Chore, day: Date) -> Result<Option<String>> {
    if let Some(d) = one_day(conn, &c.id, day)? {
        return Ok(d.assignee);
    }
    match swap(conn, &c.id, day)? {
        Some(p) => Ok(Some(p)),
        None => scheduled(conn, c, day),
    }
}

/// The chore's next [`TURNS_AHEAD`] due days from `today` on (today's when due) and whose each
/// is. None for a paused chore; a once chore has at most its one day.
fn ahead(conn: &Connection, c: &Chore, today: Date) -> Result<Vec<(Date, Option<String>)>> {
    let mut out = Vec::new();
    if c.paused {
        return Ok(out);
    }
    // A once chore has its one day, past or not.
    let mut d = if c.repeats == Repeats::Once {
        c.since
    } else {
        today.max(c.since)
    };
    let end = plus_days(d, MAX_CATCH_UP_DAYS);
    // The index of the first day, then one more for each due day counted after it.
    let from = c.turns_from.unwrap_or(Date::MIN);
    let mut k = turn_index(conn, c, d)?;
    // The window's recorded days and swaps, in one query (not two a day).
    let mut recorded = std::collections::HashMap::new();
    let mut swaps = std::collections::HashMap::new();
    {
        let mut q = conn.prepare_cached(
            "SELECT 0, day, assignee FROM chore_days WHERE chore = ?1 AND day >= ?2 AND day <= ?3 \
             UNION ALL \
             SELECT 1, day, person FROM chore_swaps WHERE chore = ?1 AND day >= ?2 AND day <= ?3",
        )?;
        let mut rows = q.query(params![c.id, d.to_string(), end.to_string()])?;
        while let Some(r) = rows.next()? {
            let (swap, day): (i64, String) = (r.get(0)?, r.get(1)?);
            let person: Option<String> = r.get(2)?;
            if swap == 1 {
                swaps.insert(day, person);
            } else {
                recorded.insert(day, person);
            }
        }
    }
    while out.len() < TURNS_AHEAD && d <= end {
        if c.due_on(d) {
            let key = d.to_string();
            let who = match (recorded.get(&key), swaps.get(&key).cloned().flatten()) {
                (Some(r), _) => r.clone(),
                (None, Some(p)) => Some(p),
                (None, None) if c.has_turns() => c
                    .turns
                    .get(k.rem_euclid(c.turns.len() as i64) as usize)
                    .cloned(),
                (None, None) => c.assignee.clone(),
            };
            out.push((d, who));
            if d >= from {
                k += 1;
            }
            if c.repeats == Repeats::Once {
                break;
            }
        }
        d = match c.step(d) {
            Some(n) => n,
            None => break,
        };
    }
    Ok(out)
}

/// `person`'s streak on `chore` as recorded, on `today` (see [`Store::chore_streak`]).
fn streak(conn: &Connection, chore: &str, person: &str, today: Date) -> Result<u32> {
    // Read back from today only as far as the run goes: a streak costs its length, not the
    // chore's history.
    let mut q = conn.prepare_cached(
        "SELECT day, state FROM chore_days \
         WHERE chore = ?1 AND assignee = ?2 AND day <= ?3 AND day >= ?4 ORDER BY day DESC",
    )?;
    let floor = plus_days(today, -MAX_STREAK_DAYS);
    let today_text = today.to_string();
    let mut rows = q.query(params![chore, person, today_text, floor.to_string()])?;
    let mut n = 0;
    while let Some(r) = rows.next()? {
        let state: String = r.get(1)?;
        match DayState::parse(&state) {
            DayState::Done => n += 1,
            // Today, still open: not over yet, so it neither counts nor ends the run.
            DayState::Open if r.get::<_, String>(0)? == today_text => {}
            _ => break,
        }
    }
    Ok(n)
}

/// Bring one chore up to `today` (see the module's notes). Idempotent.
fn roll(conn: &Connection, c: &Chore, today: Date) -> Result<()> {
    if c.paused || c.since > today {
        return Ok(());
    }
    // Each day records its person as it is recorded, in day order, so a turn chore's index
    // counts the days before it.
    let insert = |day: Date, state: DayState| -> Result<()> {
        if one_day(conn, &c.id, day)?.is_some() {
            return Ok(());
        }
        let who = person_on(conn, c, day)?;
        conn.execute(
            "INSERT INTO chore_days (chore, day, state, assignee) VALUES (?1, ?2, ?3, ?4)",
            params![c.id, day.to_string(), state.as_str(), who],
        )?;
        Ok(())
    };
    if c.repeats == Repeats::Once {
        return insert(c.since, DayState::Open);
    }
    // One statement when there is nothing to do (the usual read, after today's first): the last
    // day on record and its state. Only the last day can still be open (each rollover marks the
    // days before the one it records), so an open last day before today means days to mark.
    let (last, last_open): (Option<String>, bool) = conn
        .prepare_cached(
            "SELECT day, state = 'open' FROM chore_days WHERE chore = ?1 ORDER BY day DESC LIMIT 1",
        )?
        .query_row([&c.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .map_or((None, false), |(d, o)| (Some(d), o));
    if last_open
        && last
            .as_deref()
            .is_some_and(|d| d < today.to_string().as_str())
    {
        conn.prepare_cached(
            "UPDATE chore_days SET state = 'missed' \
             WHERE chore = ?1 AND state = 'open' AND day < ?2",
        )?
        .execute(params![c.id, today.to_string()])?;
    }
    let last = last.and_then(|d| d.parse::<Date>().ok());
    let after_last = last.and_then(|d| d.tomorrow().ok());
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
        day = match c.step(day) {
            Some(d) => d,
            None => break,
        };
    }
    if c.due_on(today) && last != Some(today) {
        insert(today, DayState::Open)?;
    }
    Ok(())
}

/// The day of `c` a read shows on `today` (rolled over already): its open one, or today's done.
fn shown_day(conn: &Connection, c: &Chore, today: Date) -> Result<Option<ChoreDay>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 AND \
             ((state = 'open' AND day <= ?2) OR (state = 'done' AND day = ?2)) \
             ORDER BY day DESC LIMIT 1"
        ))?
        .query_row(params![c.id, today.to_string()], day_row)
        .optional()?)
}

/// A chore's day as a read shows it ([`Store::chore_list`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ChoreShown {
    pub chore: Chore,
    pub day: ChoreDay,
    /// For a chore with turns, its next due days and whose each is; empty otherwise.
    pub ahead: Vec<(Date, Option<String>)>,
    /// The day's person's streak, when the day has a person.
    pub streak: Option<u32>,
}

/// Whether [`roll`] has anything to do for `c` on `today`, given its last day on record: a day
/// to record (missed, or today's), or a day still open to mark missed.
fn roll_needed(c: &Chore, today: Date, last: Option<&ChoreDay>) -> bool {
    if c.paused || c.since > today {
        return false;
    }
    if c.repeats == Repeats::Once {
        // Its one day is recorded first, so it is on record once anything is.
        return last.is_none();
    }
    let Some(last) = last else {
        return true;
    };
    if last.state == DayState::Open && last.day < today {
        return true;
    }
    let floor = plus_days(today, -MAX_CATCH_UP_DAYS);
    let mut day = [Some(c.since), next_day(last.day), Some(floor)]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(today);
    while day <= today {
        if c.due_on(day) {
            return true;
        }
        day = match c.step(day) {
            Some(d) => d,
            None => break,
        };
    }
    false
}

/// [`Store::chore_list`] in `conn`.
fn list_in(conn: &Connection, today: Date) -> Result<Vec<ChoreShown>> {
    let mut out = Vec::new();
    for c in all(conn)?.into_iter().filter(|c| !c.paused) {
        // The usual read (rolled over today already) asks once for the last day, which is the
        // one shown: only the last day can still be open, and today's is the last.
        let last = conn
            .prepare_cached(&format!(
                "SELECT {DAY_COLUMNS} FROM chore_days WHERE chore = ?1 ORDER BY day DESC LIMIT 1"
            ))?
            .query_row([&c.id], day_row)
            .optional()?;
        let shown = if roll_needed(&c, today, last.as_ref()) {
            roll(conn, &c, today)?;
            shown_day(conn, &c, today)?
        } else {
            last.filter(|d| {
                d.day <= today
                    && (d.state == DayState::Open || (d.state == DayState::Done && d.day == today))
            })
        };
        let Some(day) = shown else {
            continue;
        };
        let ahead = if c.has_turns() {
            ahead(conn, &c, today)?
        } else {
            Vec::new()
        };
        let streak = match &day.assignee {
            Some(p) => Some(streak(conn, &c.id, p, today)?),
            None => None,
        };
        out.push(ChoreShown {
            chore: c,
            day,
            ahead,
            streak,
        });
    }
    Ok(out)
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
            if let Some(d) = shown_day(&tx, &c, today)? {
                out.push((c, d));
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// What a read of the Chores list shows ([`crate::chores::list`]), in one transaction: each
    /// chore's day on `today` as [`Store::chore_days`] gives it, with, for a chore with turns, its
    /// days ahead ([`Store::chore_ahead`]), and the day's person's streak
    /// ([`Store::chore_streak`]). Each chore costs a few statements, whatever its history: its
    /// days ahead are read as one window, and each is rolled over once.
    pub fn chore_list(&self, today: Date) -> Result<Vec<ChoreShown>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let out = list_in(&tx, today)?;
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

    /// Whose day `day` of `chore` is: as recorded, once the day is; ahead of it, an adult's swap
    /// or the schedule (for a chore with turns), else its assignee. None for no such chore.
    pub fn chore_person(&self, chore: &str, day: Date) -> Result<Option<String>> {
        let conn = self.conn();
        match one(&conn, chore)? {
            Some(c) => person_on(&conn, &c, day),
            None => Ok(None),
        }
    }

    /// A chore's next [`TURNS_AHEAD`] due days from `today` on (today's when due) and whose each
    /// is, after the rollover. None for a paused chore.
    pub fn chore_ahead(&self, chore: &str, today: Date) -> Result<Vec<(Date, Option<String>)>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Ok(Vec::new());
        };
        roll(&tx, &c, today)?;
        let out = ahead(&tx, &c, today)?;
        tx.commit()?;
        Ok(out)
    }

    /// `person`'s streak on `chore` on `today`: how many of their days of it in a row were done,
    /// counting back from the latest day that is over. Today counts once it's done; today still
    /// open doesn't end it. A missed day ends it (an undone day was not done); for a chore with
    /// turns only the person's own days count, and a paused chore's days count neither way (it
    /// has none). Worked out from the days on record, at most [`MAX_STREAK_DAYS`] back.
    pub fn chore_streak(&self, chore: &str, person: &str, today: Date) -> Result<u32> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if let Some(c) = one(&tx, chore)? {
            roll(&tx, &c, today)?;
        }
        let n = streak(&tx, chore, person, today)?;
        tx.commit()?;
        Ok(n)
    }

    /// Swap `chore`'s turn on `day` to `person`, that day only: today's while still open, or a
    /// due day ahead (at most a year). The order goes on as before. Only a chore with turns, not
    /// paused. Logged as `chores.turn_swapped` with the day and the person's id.
    pub fn swap_chore_turn(
        &self,
        chore: &str,
        day: Date,
        person: &str,
        today: Date,
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        if !c.has_turns() {
            return Err(StoreError::Invalid(
                "only a chore with turns has a turn to swap".into(),
            ));
        }
        if c.paused {
            return Err(StoreError::Invalid("that chore is paused".into()));
        }
        if day < today {
            return Err(StoreError::Invalid(format!("{day} is over")));
        }
        if day > plus_days(today, MAX_CATCH_UP_DAYS) || !c.due_on(day) {
            return Err(StoreError::Invalid(format!(
                "that chore isn't due on {day}, or not within a year"
            )));
        }
        if !crate::pack::is_id(person) || !is_person(&tx, person)? {
            return Err(StoreError::Invalid(
                "that isn't one of the household's people".into(),
            ));
        }
        roll(&tx, &c, today)?;
        if let Some(d) = one_day(&tx, chore, day)? {
            if d.state != DayState::Open {
                return Err(StoreError::Invalid(format!(
                    "that chore on {day} is done already"
                )));
            }
            tx.execute(
                "UPDATE chore_days SET assignee = ?3 WHERE chore = ?1 AND day = ?2",
                params![chore, day.to_string(), person],
            )?;
        }
        tx.execute(
            "INSERT INTO chore_swaps (chore, day, person) VALUES (?1, ?2, ?3) \
             ON CONFLICT (chore, day) DO UPDATE SET person = excluded.person",
            params![chore, day.to_string(), person],
        )?;
        log_event(
            &tx,
            actor,
            "chores.turn_swapped",
            chore,
            &serde_json::json!({ "day": day.to_string(), "person": person }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Change `chore`'s turns to `turns` (two or more people, in order), on `today`. The new
    /// order applies from tomorrow, starting with its first person on the next due day; today's
    /// and earlier days keep who they had. A chore with one person gets turns the same way.
    /// Swaps already made stay. Logged as `chores.changed` with the people's ids.
    pub fn set_chore_turns(
        &self,
        chore: &str,
        turns: &[&str],
        today: Date,
        actor: &str,
    ) -> Result<Chore> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        let turns = check_turns(&tx, turns)?;
        // Today is recorded first, with the person it had.
        roll(&tx, &c, today)?;
        let from = next_day(today).unwrap_or(today);
        tx.execute(
            "UPDATE chores SET turns = ?2, turns_from = ?3, assignee = NULL WHERE id = ?1",
            params![chore, turns.join(","), from.to_string()],
        )?;
        log_event(
            &tx,
            actor,
            "chores.changed",
            chore,
            &serde_json::json!({ "turns": turns }),
        )?;
        let c = one(&tx, chore)?.ok_or_else(|| StoreError::Invalid("no such chore".into()))?;
        tx.commit()?;
        Ok(c)
    }

    /// Open `chore`'s chore of `day` again (an undo), on `today`. Only today's: a day gone by
    /// stays as it was, and so does today's when a later day is on record already (today moved
    /// back, with the household's zone). A once chore has only its one day, so it may be opened
    /// again whenever. Opening one that is open changes nothing.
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
        // Only the latest day on record may be open (the read relies on it, see list_in): a later
        // day is there when today moved back (the household's zone changed over midnight), and
        // then this day is over as far as the chore goes.
        let later = tx
            .prepare_cached("SELECT 1 FROM chore_days WHERE chore = ?1 AND day > ?2 LIMIT 1")?
            .query_row(params![chore, day.to_string()], |_| Ok(()))
            .optional()?
            .is_some();
        if later && d.state == DayState::Done {
            return Err(StoreError::Invalid(
                "only today's chore can be opened again".into(),
            ));
        }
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

impl Store {
    /// Add several chores at once (bringing them in from a list): all or none. Each is logged as
    /// `chores.added`, with its id.
    pub fn add_chores(&self, new: &[NewChore<'_>], actor: &str) -> Result<Vec<Chore>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut out = Vec::with_capacity(new.len());
        for c in new {
            out.push(insert(&tx, c, actor)?);
        }
        tx.commit()?;
        Ok(out)
    }

    /// Change a chore, on `today` (see [`ChoreChange`]). The days so far are recorded first, as
    /// they were. Logged as `chores.changed` with what changed, ids and numbers only (a changed
    /// name is noted, never written). Nothing that is the same is changed or logged.
    pub fn change_chore(
        &self,
        id: &str,
        ch: &ChoreChange<'_>,
        today: Date,
        actor: &str,
    ) -> Result<Chore> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, id)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        // Everything is checked before anything is written.
        let name = ch.name.map(check_name).transpose()?;
        let schedule = match ch.schedule {
            Some((r, days)) => Some((r, check_schedule(r, days)?)),
            None => None,
        };
        let by = match ch.by {
            Some(b) => Some(b.map(str::trim).map(check_by).transpose()?),
            None => None,
        };
        let coins = match &ch.coins {
            Some(k) => Some(k.as_ref().map(check_coins).transpose()?),
            None => None,
        };
        let turns = match &ch.who {
            Some(Who::Turns(t)) => Some(check_turns(&tx, t)?),
            Some(Who::Person(p)) => {
                check_person(&tx, p)?;
                None
            }
            _ => None,
        };
        roll(&tx, &c, today)?;
        let mut detail = serde_json::Map::new();
        if let Some(n) = name
            && n != c.name
        {
            tx.execute("UPDATE chores SET name = ?2 WHERE id = ?1", params![id, n])?;
            detail.insert("name".into(), true.into());
        }
        if let Some((r, days)) = schedule
            && (r != c.repeats || days != c.days)
        {
            let since = c.since.max(today);
            let names: Vec<&str> = days.iter().map(|d| weekday_name(*d)).collect();
            tx.execute(
                "UPDATE chores SET repeats = ?2, days = ?3, since = ?4, month_day = ?5 WHERE id = ?1",
                params![
                    id,
                    r.as_str(),
                    names.join(","),
                    since.to_string(),
                    r.month_day().map(MonthDay::as_number)
                ],
            )?;
            // An open day the new schedule doesn't have goes: a once chore's day gone by, or
            // today's when the chore isn't due today any more. The days on record stay.
            let new = Chore {
                repeats: r,
                days: days.clone(),
                since,
                ..c.clone()
            };
            tx.execute(
                "DELETE FROM chore_days WHERE chore = ?1 AND state = 'open' AND day < ?2",
                params![id, today.to_string()],
            )?;
            if !new.due_on(today) {
                tx.execute(
                    "DELETE FROM chore_days WHERE chore = ?1 AND state = 'open' AND day = ?2",
                    params![id, today.to_string()],
                )?;
            }
            detail.insert("repeats".into(), r.as_str().into());
            detail.insert("days".into(), serde_json::json!(names));
            if let Some(m) = r.month_day() {
                // A number, or the fixed word "last": never text that was given.
                detail.insert("day_of_month".into(), m.text().into());
            }
        }
        if let Some(b) = by
            && b != c.by
        {
            tx.execute(
                "UPDATE chores SET by_time = ?2 WHERE id = ?1",
                params![id, b],
            )?;
            detail.insert("by".into(), serde_json::json!(b));
        }
        if let Some(k) = coins
            && k != c.coins
        {
            tx.execute(
                "UPDATE chores SET coins = ?2, coins_unit = ?3 WHERE id = ?1",
                params![
                    id,
                    k.as_ref().map(|k| k.amount),
                    k.as_ref().map(|k| k.unit.as_str())
                ],
            )?;
            detail.insert(
                "coins".into(),
                serde_json::json!(k.as_ref().map(|k| k.amount)),
            );
            detail.insert(
                "unit".into(),
                serde_json::json!(k.as_ref().map(|k| k.unit.as_str())),
            );
        }
        match (&ch.who, turns) {
            (Some(Who::Turns(_)), Some(t)) if t != c.turns => {
                // From tomorrow; today's and earlier days keep who they had.
                let from = next_day(today).unwrap_or(today);
                tx.execute(
                    "UPDATE chores SET turns = ?2, turns_from = ?3, assignee = NULL WHERE id = ?1",
                    params![id, t.join(","), from.to_string()],
                )?;
                detail.insert("turns".into(), serde_json::json!(t));
            }
            (Some(Who::Person(p)), _) if c.has_turns() || c.assignee.as_deref() != Some(*p) => {
                set_one_person(&tx, id, Some(p))?;
                detail.insert("person".into(), (*p).into());
            }
            (Some(Who::Anyone), _) if c.has_turns() || c.assignee.is_some() => {
                set_one_person(&tx, id, None)?;
                detail.insert("person".into(), serde_json::Value::Null);
            }
            _ => {}
        }
        if !detail.is_empty() {
            log_event(
                &tx,
                actor,
                "chores.changed",
                id,
                &serde_json::Value::Object(detail),
            )?;
        }
        let c = one(&tx, id)?.ok_or_else(|| StoreError::Invalid("no such chore".into()))?;
        tx.commit()?;
        Ok(c)
    }

    /// Remove a chore, with its days and swaps. Logged as `chores.removed`, with its id. Coins it
    /// proposed that still wait stay for an adult to decide.
    pub fn remove_chore(&self, id: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM chores WHERE id = ?1", [id])? == 0 {
            return Err(StoreError::Invalid("no such chore".into()));
        }
        log_event(&tx, actor, "chores.removed", id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(())
    }

    /// The day an adult may name who did `chore` on, on `today`: a once chore's one day, else
    /// today. None for no such chore.
    pub fn chore_named_day(&self, chore: &str, today: Date) -> Result<Option<Date>> {
        Ok(one(&self.conn(), chore)?.map(|c| named_day(&c, today)))
    }

    /// An adult names who did `chore` on its day (today's, or a once chore's one day), open or
    /// done, by `actor` at `now`: the day is done by `person` (`done_by` is `person:<id>`), and
    /// [`DONE_BY`] is logged with the day, the task id and the person's id, so the chore's coins go
    /// to that person ([`crate::chores::Coins`]). A tick or a naming of that day before it earns
    /// nothing more: its coins still waiting are withdrawn (as an undo does). Refused when an adult
    /// has approved its coins already (correct that on the ledger), and for a missed day, a paused
    /// chore, or someone who isn't one of the household's people (not a service actor). Returns
    /// the day, and how many waiting postings were withdrawn.
    pub fn chore_done_by(
        &self,
        chore: &str,
        person: &str,
        today: Date,
        actor: &str,
        now: i64,
    ) -> Result<(ChoreDay, usize)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(c) = one(&tx, chore)? else {
            return Err(StoreError::Invalid("no such chore".into()));
        };
        if c.paused {
            return Err(StoreError::Invalid("that chore is paused".into()));
        }
        let role: Option<String> = if crate::pack::is_id(person) {
            tx.query_row("SELECT role FROM people WHERE id = ?1", [person], |r| {
                r.get(0)
            })
            .optional()?
        } else {
            None
        };
        if role.is_none_or(|r| r == "service") {
            return Err(StoreError::Invalid(
                "that isn't one of the household's people".into(),
            ));
        }
        roll(&tx, &c, today)?;
        let day = named_day(&c, today);
        let Some(d) = one_day(&tx, chore, day)? else {
            return Err(StoreError::Invalid("that chore isn't due today".into()));
        };
        if d.state == DayState::Missed {
            return Err(StoreError::Invalid(format!(
                "that chore on {day} was missed; that day is over"
            )));
        }
        let item = task_id(chore, day);
        // The completions of that day so far (a tick, an earlier naming) not undone yet.
        let earlier: Vec<i64> = {
            let mut q = tx.prepare(
                "SELECT seq FROM events WHERE \
                 (action = 'intent.executed' AND subject = 'tasks.complete_item' \
                  AND json_extract(detail, '$.binding') IS NULL \
                  AND json_extract(detail, '$.params.list') = ?1 \
                  AND json_extract(detail, '$.params.item') = ?2) \
                 OR (action = ?3 AND json_extract(detail, '$.item') = ?2) \
                 ORDER BY seq",
            )?;
            q.query_map(params![crate::chores::LIST, item, DONE_BY], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for e in &earlier {
            if super::ledger::posted_for(&tx, *e)? {
                return Err(StoreError::Invalid(
                    "that day's coins were approved already: correct them on the ledger".into(),
                ));
            }
        }
        let mut withdrawn = 0;
        for e in earlier {
            withdrawn += super::ledger::withdraw_completion(&tx, e, actor, DONE_BY, now)?;
        }
        let done_by = format!("person:{person}");
        tx.execute(
            "UPDATE chore_days SET state = 'done', done_by = ?3, done_at = ?4 \
             WHERE chore = ?1 AND day = ?2",
            params![chore, day.to_string(), done_by, now],
        )?;
        log_event(
            &tx,
            actor,
            DONE_BY,
            chore,
            &serde_json::json!({ "day": day.to_string(), "item": item, "person": person }),
        )?;
        tx.commit()?;
        Ok((
            ChoreDay {
                state: DayState::Done,
                done_by: Some(done_by),
                done_at: Some(now),
                ..d
            },
            withdrawn,
        ))
    }
}

/// The day an adult names who did a chore on: a once chore's one day, else today.
fn named_day(c: &Chore, today: Date) -> Date {
    if c.repeats == Repeats::Once {
        c.since
    } else {
        today
    }
}

/// Make a chore one person's (or, with none, anyone's), instead of turns or another person: its
/// day still open goes to them too, and its swaps go.
fn set_one_person(conn: &Connection, id: &str, person: Option<&str>) -> Result<()> {
    conn.execute(
        "UPDATE chores SET assignee = ?2, turns = '', turns_from = NULL WHERE id = ?1",
        params![id, person],
    )?;
    conn.execute("DELETE FROM chore_swaps WHERE chore = ?1", [id])?;
    conn.execute(
        "UPDATE chore_days SET assignee = ?2 WHERE chore = ?1 AND state = 'open'",
        params![id, person],
    )?;
    Ok(())
}

/// Chores whose person is gone do without one: anyone may do them. A person who is gone leaves
/// every chore's turns too: the order goes on without them from where it was (kept from whoever
/// is next, so the stored order may start elsewhere in the same cycle), and a chore left with one person
/// becomes that person's alone (with nobody, anyone's). Their swaps go, and a day of theirs
/// still open goes to whoever's day it is now. Days gone by keep who they had.
pub(crate) fn unassign_missing(conn: &Connection) -> Result<()> {
    conn.execute(
        "UPDATE chores SET assignee = NULL \
         WHERE assignee IS NOT NULL AND assignee NOT IN (SELECT id FROM people)",
        [],
    )?;
    conn.execute(
        "DELETE FROM chore_swaps WHERE person NOT IN (SELECT id FROM people)",
        [],
    )?;
    for c in all(conn)?.into_iter().filter(|c| !c.turns.is_empty()) {
        let mut left = Vec::new();
        for p in &c.turns {
            if is_person(conn, p)? {
                left.push(p.clone());
            }
        }
        if left.len() == c.turns.len() {
            continue;
        }
        if left.len() >= 2 {
            // The order goes on without them, from where it was: re-based (as set_chore_turns
            // does) at the latest day still open, else the day after the last one on record,
            // with whoever the old order gives that day first, skipping anyone gone. Without
            // this, a shorter order counted from the start could give someone two days in a row.
            let last: Option<(String, String)> = conn
                .query_row(
                    "SELECT day, state FROM chore_days WHERE chore = ?1 ORDER BY day DESC LIMIT 1",
                    params![c.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let from = match last.and_then(|(d, st)| Some((d.parse::<Date>().ok()?, st))) {
                Some((d, st)) if st == "open" => d,
                Some((d, _)) => next_day(d).unwrap_or(d),
                None => c.since,
            };
            let first = scheduled(conn, &c, from)?;
            let n = c.turns.len();
            let start = first
                .and_then(|p| c.turns.iter().position(|x| *x == p))
                .unwrap_or(0);
            if let Some(next) = (0..n)
                .map(|i| &c.turns[(start + i) % n])
                .find(|p| left.contains(p))
                && let Some(at) = left.iter().position(|p| p == next)
            {
                left.rotate_left(at);
            }
            conn.execute(
                "UPDATE chores SET turns = ?2, assignee = NULL, turns_from = ?3 WHERE id = ?1",
                params![c.id, left.join(","), from.to_string()],
            )?;
            continue;
        }
        conn.execute(
            "UPDATE chores SET turns = '', assignee = ?2 WHERE id = ?1",
            params![c.id, left.pop()],
        )?;
    }
    let gone: Vec<(String, String)> = {
        let mut q = conn.prepare(
            "SELECT chore, day FROM chore_days WHERE state = 'open' \
             AND assignee IS NOT NULL AND assignee NOT IN (SELECT id FROM people)",
        )?;
        q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (chore, day) in gone {
        let (Some(c), Ok(d)) = (one(conn, &chore)?, day.parse::<Date>()) else {
            continue;
        };
        let who = match swap(conn, &c.id, d)? {
            Some(p) => Some(p),
            None => scheduled(conn, &c, d)?,
        };
        conn.execute(
            "UPDATE chore_days SET assignee = ?3 WHERE chore = ?1 AND day = ?2",
            params![chore, day, who],
        )?;
    }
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
            turns: &[],
            coins: None,
            paused: false,
            since,
        }
    }

    /// A store with `n` daily chores (half with turns between Kit and Sam, half Kit's), each
    /// started `history` days before `today`, every day before today done.
    fn many(n: usize, history: i64, today: Date) -> Store {
        many_with(n, history, today, Repeats::Daily)
    }

    /// [`many`], with chores that repeat as `repeats`.
    fn many_with(n: usize, history: i64, today: Date, repeats: Repeats) -> Store {
        let s = store();
        s.conn()
            .execute(
                "INSERT INTO people (id, name, role) VALUES ('sam', 'Sam', 'child')",
                [],
            )
            .unwrap();
        let since = plus_days(today, -history);
        for i in 0..n {
            let name = format!("Chore {i}");
            let mut c = new(&name, repeats, &[], since);
            let turns = ["kit", "sam"];
            if i % 2 == 0 {
                c.turns = &turns;
            } else {
                c.assignee = Some("kit");
            }
            s.add_chore(&c, "t").unwrap();
        }
        s.chore_days(today).unwrap();
        s.conn()
            .execute(
                "UPDATE chore_days SET state = 'done' WHERE day < ?1",
                [today.to_string()],
            )
            .unwrap();
        s
    }

    /// The statements SQLite runs for one read of the chores list on `today`.
    fn statements_per_read(s: &Store, today: Date) -> usize {
        use rusqlite::trace::{TraceEvent, TraceEventCodes};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let n = Arc::new(AtomicUsize::new(0));
        let counter = n.clone();
        s.conn()
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                Some(move |e: TraceEvent<'_>| {
                    if let TraceEvent::Stmt(_, sql) = e
                        && !sql.starts_with("BEGIN")
                        && !sql.starts_with("COMMIT")
                    {
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                }),
            )
            .unwrap();
        let shown = s.chore_list(today).unwrap();
        s.conn()
            .trace_v2(
                TraceEventCodes::SQLITE_TRACE_STMT,
                None::<fn(TraceEvent<'_>)>,
            )
            .unwrap();
        assert!(!shown.is_empty());
        n.load(Ordering::Relaxed)
    }

    /// A read of the chores list asks the database a few things per chore, however long each
    /// chore's history and however far ahead its turns are shown (#201 n3): no query per day.
    #[test]
    fn a_chores_read_is_a_few_statements_per_chore_whatever_the_history() {
        let today = date(2026, 12, 14);
        let short = many(10, 3, today);
        let long = many(10, 300, today);
        let wide = many(40, 3, today);
        // Rolled over once already (today's days are recorded): the steady read.
        let (a, b, c) = (
            statements_per_read(&short, today),
            statements_per_read(&long, today),
            statements_per_read(&wide, today),
        );
        assert_eq!(a, b, "a longer history asks no more");
        // Per chore: its last day (the one shown, once rolled over today), the streak, and for a
        // chore with turns its place in the order and its days ahead. Half have turns: 3 each.
        assert_eq!(c - a, 30 * 3, "({a}, {c})");
        assert_eq!(a, 1 + 10 * 3, "the chores, then 3 per chore");
        // The shown days ahead still say whose turn each is, and the streaks count the history.
        let list = long.chore_list(today).unwrap();
        let turn = list.iter().find(|s| s.chore.has_turns()).unwrap();
        assert_eq!(turn.ahead.len(), TURNS_AHEAD);
        assert!(turn.ahead.iter().all(|(_, p)| p.is_some()));
        let kit = list.iter().find(|s| !s.chore.has_turns()).unwrap();
        assert_eq!(kit.streak, Some(300));

        // Monthly chores cost the same: no statement per day walked, however far apart their
        // days are, nor for the months ahead their turns show.
        let monthly = Repeats::Monthly(MonthDay::Day(14));
        let m_short = many_with(10, 3, today, monthly);
        let m_long = many_with(10, 300, today, monthly);
        assert_eq!(statements_per_read(&m_short, today), a);
        assert_eq!(statements_per_read(&m_long, today), a);
        let list = m_long.chore_list(today).unwrap();
        let turn = list.iter().find(|s| s.chore.has_turns()).unwrap();
        assert_eq!(turn.ahead.len(), TURNS_AHEAD);
        assert_eq!(turn.ahead[6].0, date(2027, 6, 14));
        let kit = list.iter().find(|s| !s.chore.has_turns()).unwrap();
        // Its days in the 300 before today: the 14th of each month from March.
        assert_eq!(kit.streak, Some(9));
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
        // Coins: a whole amount from 1, and a unit's shape; never a chore's name in the message.
        c.id = None;
        c.name = "Mop the floor";
        let coins = |amount: i64, unit: &str| {
            Some(Coins {
                amount,
                unit: unit.into(),
            })
        };
        for (amount, unit) in [
            (0, "ledger/coins"),
            (-1, "ledger/coins"),
            (1_000_001, "ledger/coins"),
            (5, "coins"),
            (5, "ledger/"),
            (5, "lédger/coins"),
        ] {
            c.coins = coins(amount, unit);
            let e = s.add_chore(&c, "t").unwrap_err().to_string();
            assert!(!e.contains("Mop"), "{e}");
        }
        c.coins = coins(7, " ledger/coins ");
        let m = s.add_chore(&c, "t").unwrap();
        assert_eq!(m.coins, coins(7, "ledger/coins"));
        assert_eq!(s.chore(&m.id).unwrap().unwrap(), m);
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

    fn person(s: &Store, id: &str) {
        s.conn()
            .execute(
                "INSERT INTO people (id, name, role) VALUES (?1, ?1, 'child')",
                [id],
            )
            .unwrap();
    }

    #[test]
    fn turns_are_checked() {
        let s = store();
        person(&s, "sam");
        let d = date(2026, 12, 14);
        let refused = |turns: &[&str], assignee: Option<&str>| {
            let mut c = new("Dishes", Repeats::Daily, &[], d);
            c.turns = turns;
            c.assignee = assignee;
            match s.add_chore(&c, "t") {
                Err(StoreError::Invalid(e)) => e,
                other => panic!("{turns:?}: {other:?}"),
            }
        };
        assert!(refused(&["kit"], None).contains("2 to"));
        assert!(refused(&["kit", "kit"], None).contains("once"));
        // Text from anywhere: no panic, and the message doesn't repeat it.
        let e = refused(&["kit", "日本語"], None);
        assert!(!e.contains("日本語"), "{e}");
        assert!(refused(&["kit", "sam"], Some("kit")).contains("not both"));
        let mut c = new("Dishes", Repeats::Daily, &[], d);
        let turns = ["sam", "kit"];
        c.turns = &turns;
        let c = s.add_chore(&c, "t").unwrap();
        assert_eq!(c.turns, ["sam", "kit"]);
        assert!(c.has_turns());
        assert_eq!(s.chore(&c.id).unwrap().unwrap(), c);
    }

    #[test]
    fn repeats_read_as_words() {
        let d = date(2026, 12, 14);
        let s = store();
        let days = [Weekday::Friday, Weekday::Tuesday];
        let c = s
            .add_chore(&new("Bins", Repeats::Weekly, &days, d), "t")
            .unwrap();
        assert_eq!(c.repeats_text(), "weekly: tue, fri");
        let c = s
            .add_chore(&new("Lunches", Repeats::Weekdays, &[], d), "t")
            .unwrap();
        assert_eq!(c.repeats_text(), "weekdays");
    }

    #[test]
    fn a_once_chore_with_turns_is_the_first_person_s() {
        let s = store();
        person(&s, "sam");
        let d = date(2026, 12, 14);
        let mut c = new("Fix the gate", Repeats::Once, &[], d);
        let turns = ["sam", "kit"];
        c.turns = &turns;
        let c = s.add_chore(&c, "t").unwrap();
        // Long after its day, it still has just its one day, quickly.
        let later = date(2027, 6, 1);
        assert_eq!(
            s.chore_ahead(&c.id, later).unwrap(),
            vec![(d, Some("sam".to_string()))]
        );
    }

    #[test]
    fn version_16_days_get_their_chore_s_assignee() {
        let conn = Connection::open_in_memory().unwrap();
        let v16: String = super::super::MIGRATIONS[..16].concat();
        conn.execute_batch(&format!("BEGIN; {v16} PRAGMA user_version = 16; COMMIT;"))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO people (id, name, role) VALUES ('kit', 'Kit', 'child');
             INSERT INTO chores (id, name, repeats, assignee, since, created_at)
               VALUES ('feed', 'Feed the cat', 'daily', 'kit', '2026-12-14', 1),
                      ('sweep', 'Sweep', 'daily', NULL, '2026-12-14', 2);
             INSERT INTO chore_days (chore, day, state) VALUES
               ('feed', '2026-12-14', 'done'), ('sweep', '2026-12-14', 'missed');",
        )
        .unwrap();
        let s = Store::init(conn).unwrap();
        let day = |c: &str| s.chore_day(c, date(2026, 12, 14)).unwrap().unwrap();
        assert_eq!(day("feed").assignee.as_deref(), Some("kit"));
        assert_eq!(day("sweep").assignee, None);
        let c = s.chore("feed").unwrap().unwrap();
        assert!(c.turns.is_empty() && c.turns_from.is_none());
    }

    #[test]
    fn a_changed_schedule_applies_from_today_and_never_back_fills() {
        let s = store();
        let mon = date(2026, 12, 14);
        let tue = [Weekday::Tuesday];
        let c = s
            .add_chore(&new("Bins", Repeats::Weekly, &tue, mon), "t")
            .unwrap();
        let thu = date(2026, 12, 17);
        let daily = ChoreChange {
            schedule: Some((Repeats::Daily, &[])),
            ..Default::default()
        };
        s.change_chore(&c.id, &daily, thu, "t").unwrap();
        // Tuesday was missed under the old schedule; Wednesday wasn't its day then, so it isn't
        // recorded now; today is open.
        assert_eq!(
            states(&s, &c.id, thu),
            vec![
                ("2026-12-15".to_string(), DayState::Missed),
                ("2026-12-17".to_string(), DayState::Open),
            ]
        );
        // Back to Tuesdays only: today's open day goes, the days on record stay.
        let weekly = ChoreChange {
            schedule: Some((Repeats::Weekly, &tue)),
            ..Default::default()
        };
        s.change_chore(&c.id, &weekly, thu, "t").unwrap();
        assert_eq!(
            states(&s, &c.id, thu),
            vec![("2026-12-15".to_string(), DayState::Missed)]
        );
        // The same again changes nothing, and nothing is logged.
        let n = |s: &Store| {
            s.ledger_events(1000)
                .unwrap()
                .iter()
                .filter(|e| e.action == "chores.changed")
                .count()
        };
        let before = n(&s);
        s.change_chore(&c.id, &weekly, thu, "t").unwrap();
        assert_eq!(n(&s), before);
        // One person, then anyone: today's open day follows.
        let today = date(2026, 12, 22);
        let kit = ChoreChange {
            who: Some(Who::Person("kit")),
            ..Default::default()
        };
        s.change_chore(&c.id, &kit, today, "t").unwrap();
        assert_eq!(
            s.chore_day(&c.id, today)
                .unwrap()
                .unwrap()
                .assignee
                .as_deref(),
            Some("kit")
        );
        let anyone = ChoreChange {
            who: Some(Who::Anyone),
            ..Default::default()
        };
        s.change_chore(&c.id, &anyone, today, "t").unwrap();
        assert_eq!(s.chore_day(&c.id, today).unwrap().unwrap().assignee, None);
        // Removed, with its days.
        s.remove_chore(&c.id, "t").unwrap();
        assert!(s.chore(&c.id).unwrap().is_none());
        assert!(s.chore_day(&c.id, today).unwrap().is_none());
        assert!(s.remove_chore(&c.id, "t").is_err());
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

    /// What the read's fast path relies on ([`list_in`]): each chore has at most one open day, and
    /// it is the latest day on record. Checked in the database, for every chore.
    fn one_open_day_and_it_is_the_latest(s: &Store, step: &str) {
        let conn = s.conn();
        let mut q = conn
            .prepare("SELECT chore, day, state FROM chore_days ORDER BY chore, day")
            .unwrap();
        let rows: Vec<(String, String, String)> = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let mut chores: std::collections::BTreeMap<&str, Vec<(&str, &str)>> = Default::default();
        for (c, d, st) in &rows {
            chores.entry(c).or_default().push((d, st));
        }
        for (c, days) in chores {
            let open: Vec<&str> = days
                .iter()
                .filter(|(_, st)| *st == "open")
                .map(|(d, _)| *d)
                .collect();
            assert!(open.len() <= 1, "{step}: {c} has open days {open:?}");
            if let Some(o) = open.first() {
                let latest = days.last().unwrap().0;
                assert_eq!(
                    *o, latest,
                    "{step}: {c}'s open day isn't its latest: {days:?}"
                );
            }
        }
    }

    #[test]
    fn only_a_chore_s_latest_day_is_ever_open_whatever_writes_it() {
        let s = store();
        person(&s, "sam");
        person(&s, "ida");
        let d0 = date(2026, 12, 14); // a Monday
        let day = |n: i64| plus_days(d0, n);
        let check = |step: &str| one_open_day_and_it_is_the_latest(&s, step);
        static TURNS: [&str; 2] = ["kit", "sam"];
        let turns = TURNS;
        let bins_days = [Weekday::Tuesday, Weekday::Friday];
        // Brought in together (add_chores), and one by one (add_chore).
        let mut dishes = new("Dishes", Repeats::Daily, &[], d0);
        dishes.turns = &turns;
        let mut bins = new("Bins", Repeats::Weekly, &bins_days, d0);
        bins.assignee = Some("kit");
        s.add_chores(&[dishes, bins], "t").unwrap();
        let mut homework = new("Homework", Repeats::Weekdays, &[], d0);
        homework.assignee = Some("kit");
        s.add_chore(&homework, "t").unwrap();
        s.add_chore(&new("Garage", Repeats::Once, &[], d0), "t")
            .unwrap();
        s.add_chore(&new("Tent", Repeats::Once, &[], day(3)), "t")
            .unwrap();
        // Monthly, on the 15th (day 1), with turns.
        let mut plants = new("Plants", Repeats::Monthly(MonthDay::Day(15)), &[], d0);
        plants.turns = &turns;
        s.add_chore(&plants, "t").unwrap();
        check("added");
        let plants = "plants";
        let (dishes, homework, garage, tent) = ("dishes", "homework", "garage", "tent");

        // Day 0: read, tick, undo, tick, name who did it, swap a day ahead.
        s.chore_list(d0).unwrap();
        check("read d0");
        s.complete_chore_day(dishes, d0, d0, "t", 1).unwrap();
        check("complete");
        s.reopen_chore_day(dishes, d0, d0).unwrap();
        check("reopen");
        s.complete_chore_day(dishes, d0, d0, "t", 2).unwrap();
        s.complete_chore_day(dishes, d0, d0, "t", 3).unwrap();
        check("complete twice");
        s.chore_done_by(homework, "sam", d0, "t", 4).unwrap();
        check("done by");
        s.swap_chore_turn(dishes, day(1), "ida", d0, "t").unwrap();
        check("swap ahead");

        // Day 1: the rollover; a swap of today's open day; turns and a person changed; a schedule
        // changed so today isn't due.
        s.chore_list(day(1)).unwrap();
        check("read d1");
        s.complete_chore_day(plants, day(1), day(1), "t", 1)
            .unwrap();
        s.reopen_chore_day(plants, day(1), day(1)).unwrap();
        check("monthly reopened");
        s.swap_chore_turn(dishes, day(1), "kit", day(1), "t")
            .unwrap();
        check("swap today");
        s.set_chore_turns(dishes, &["sam", "kit", "ida"], day(1), "t")
            .unwrap();
        check("set turns");
        let ch = |who: Option<Who<'static>>, schedule: Option<(Repeats, &'static [Weekday])>| {
            ChoreChange {
                name: None,
                schedule,
                by: None,
                who,
                coins: None,
            }
        };
        s.change_chore(homework, &ch(Some(Who::Person("sam")), None), day(1), "t")
            .unwrap();
        check("change person");
        s.change_chore(
            "bins",
            &ch(None, Some((Repeats::Weekly, &[Weekday::Wednesday]))),
            day(1),
            "t",
        )
        .unwrap();
        check("change schedule, today not due");
        s.change_chore(dishes, &ch(Some(Who::Anyone), None), day(1), "t")
            .unwrap();
        check("change to anyone");
        s.change_chore(dishes, &ch(Some(Who::Turns(&TURNS)), None), day(1), "t")
            .unwrap();
        check("change turns");

        // Day 2: pause and resume the same day; the once chore done late, undone, done.
        s.chore_days(day(2)).unwrap();
        check("rollover d2");
        s.set_chore_paused(dishes, true, day(2), "t").unwrap();
        check("pause");
        s.chore_list(day(2)).unwrap();
        s.set_chore_paused(dishes, false, day(2), "t").unwrap();
        check("resume");
        s.chore_list(day(2)).unwrap();
        check("read after resume");
        s.complete_chore_day(garage, d0, day(2), "t", 5).unwrap();
        s.reopen_chore_day(garage, d0, day(2)).unwrap();
        check("once reopened late");
        s.chore_done_by(garage, "kit", day(2), "t", 6).unwrap();
        check("once done by");

        // Days 3 and 4 go by unread (Den Dash was down); paused over day 5 and resumed on day 6.
        s.chore_list(day(5)).unwrap();
        check("missed days");
        s.set_chore_paused(homework, true, day(5), "t").unwrap();
        s.chore_history(homework, day(6)).unwrap();
        s.set_chore_paused(homework, false, day(6), "t").unwrap();
        s.chore_list(day(6)).unwrap();
        check("paused across days");
        s.complete_chore_day(tent, day(3), day(6), "t", 7).unwrap();
        check("future once chore done");

        // Day 7: someone leaves; schedules change between once and repeating, and a monthly
        // chore's day moves to today (the 21st), then on to the month's last.
        s.chore_list(day(7)).unwrap();
        s.change_chore(
            plants,
            &ch(None, Some((Repeats::Monthly(MonthDay::Day(21)), &[]))),
            day(7),
            "t",
        )
        .unwrap();
        s.chore_list(day(7)).unwrap();
        check("monthly moved to today");
        s.chore_list(day(8)).unwrap();
        check("monthly missed");
        s.change_chore(
            plants,
            &ch(None, Some((Repeats::Monthly(MonthDay::Last), &[]))),
            day(8),
            "t",
        )
        .unwrap();
        check("monthly to the last day");
        s.remove_person("ida", "t").unwrap();
        check("remove person");
        s.change_chore(dishes, &ch(None, Some((Repeats::Once, &[]))), day(7), "t")
            .unwrap();
        check("daily to once");
        s.chore_list(day(8)).unwrap();
        check("once, a day on");
        s.change_chore(dishes, &ch(None, Some((Repeats::Daily, &[]))), day(8), "t")
            .unwrap();
        s.chore_list(day(8)).unwrap();
        check("once to daily");
        s.change_chore(
            homework,
            &ch(None, Some((Repeats::Weekly, &[Weekday::Saturday]))),
            day(8),
            "t",
        )
        .unwrap();
        s.chore_list(day(12)).unwrap();
        check("weekly, days on");
        s.complete_chore_day(dishes, day(12), day(12), "t", 8)
            .unwrap();
        s.chore_list(day(13)).unwrap();
        check("done, then the next day");
        s.remove_chore("bins", "t").unwrap();
        check("remove chore");

        // The household's zone moved back over midnight: today is a day earlier than the latest
        // day on record. Ticking off and undoing that "today" must not open a second day.
        s.complete_chore_day(dishes, day(13), day(13), "t", 9)
            .unwrap();
        s.chore_list(day(14)).unwrap();
        check("rollover d14");
        // On to the month's last day (the 31st) and the next month's.
        s.chore_list(day(17)).unwrap();
        check("monthly on the last day");
        s.chore_list(day(48)).unwrap();
        check("monthly a month on");
        assert_eq!(
            states(&s, plants, day(48))
                .iter()
                .filter(|(_, st)| *st == DayState::Open)
                .count(),
            1
        );
        assert!(s.reopen_chore_day(dishes, day(13), day(13)).is_err());
        check("reopen after the zone moved back");
        let _ = s.complete_chore_day(dishes, day(13), day(13), "t", 10);
        let _ = s.chore_done_by(dishes, "kit", day(13), "t", 11);
        check("done after the zone moved back");

        // The check itself catches an open day that isn't the latest.
        s.conn()
            .execute(
                "UPDATE chore_days SET state = 'open' WHERE chore = 'dishes' AND day = ?1",
                [d0.to_string()],
            )
            .unwrap();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check("control")));
        assert!(caught.is_err());
    }

    // --- monthly chores (D57) -------------------------------------------------------------------

    fn monthly(m: MonthDay) -> Chore {
        Chore {
            id: "m".into(),
            name: "M".into(),
            repeats: Repeats::Monthly(m),
            days: Vec::new(),
            by: None,
            assignee: None,
            turns: Vec::new(),
            turns_from: None,
            coins: None,
            paused: false,
            since: date(2000, 1, 1),
            created_at: 0,
        }
    }

    /// The days of `year` a chore is due, walked one day at a time.
    fn due_days(c: &Chore, from: Date, to: Date) -> Vec<Date> {
        let mut out = Vec::new();
        let mut d = from;
        while d <= to {
            if c.due_on(d) {
                out.push(d);
            }
            d = d.tomorrow().unwrap();
        }
        out
    }

    #[test]
    fn a_monthly_chore_is_due_on_its_day_or_the_month_s_last() {
        use MonthDay::{Day, Last};
        // (day of the month, a day it is due, a day it isn't)
        let table: &[(MonthDay, Date, Date)] = &[
            // The 15th across months.
            (Day(15), date(2027, 1, 15), date(2027, 1, 14)),
            (Day(15), date(2027, 2, 15), date(2027, 2, 16)),
            (Day(15), date(2028, 2, 15), date(2028, 2, 28)),
            (Day(15), date(2027, 4, 15), date(2027, 4, 30)),
            // The 31st in the 30-day months falls on the 30th.
            (Day(31), date(2027, 4, 30), date(2027, 4, 29)),
            (Day(31), date(2027, 6, 30), date(2027, 6, 29)),
            (Day(31), date(2027, 9, 30), date(2027, 9, 29)),
            (Day(31), date(2027, 11, 30), date(2027, 11, 29)),
            (Day(31), date(2027, 1, 31), date(2027, 1, 30)),
            (Day(31), date(2027, 3, 31), date(2027, 3, 30)),
            // February in a common year: the 31st, 30th and 29th fall on the 28th.
            (Day(31), date(2027, 2, 28), date(2027, 2, 27)),
            (Day(30), date(2027, 2, 28), date(2027, 2, 27)),
            (Day(29), date(2027, 2, 28), date(2027, 2, 27)),
            (Day(28), date(2027, 2, 28), date(2027, 2, 27)),
            // February in a leap year: the 31st, 30th and 29th fall on the 29th; the 28th stays.
            (Day(31), date(2028, 2, 29), date(2028, 2, 28)),
            (Day(30), date(2028, 2, 29), date(2028, 2, 28)),
            (Day(29), date(2028, 2, 29), date(2028, 2, 28)),
            (Day(28), date(2028, 2, 28), date(2028, 2, 29)),
            // The 1st, and the turn of the year.
            (Day(1), date(2027, 1, 1), date(2027, 1, 2)),
            (Day(1), date(2028, 1, 1), date(2027, 12, 31)),
            (Day(31), date(2027, 12, 31), date(2028, 1, 1)),
            (Last, date(2027, 12, 31), date(2028, 1, 1)),
        ];
        for (m, due, not) in table {
            let c = monthly(*m);
            assert!(c.due_on(*due), "{m:?} on {due}");
            assert!(!c.due_on(*not), "{m:?} not on {not}");
        }
        // The last day, every month of a common year and of a leap year: once a month.
        for (year, lengths) in [
            (2027, [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]),
            (2028, [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]),
        ] {
            let c = monthly(Last);
            let days = due_days(&c, date(year, 1, 1), date(year, 12, 31));
            let want: Vec<Date> = lengths
                .iter()
                .enumerate()
                .map(|(i, n)| date(year, i as i8 + 1, *n))
                .collect();
            assert_eq!(days, want, "{year}");
        }
        // Any day of the month is due exactly once a month, never before the chore's first day.
        for n in 1..=31 {
            let c = monthly(Day(n));
            let days = due_days(&c, date(2027, 1, 1), date(2028, 12, 31));
            assert_eq!(days.len(), 24, "day {n}");
            assert!(days.iter().all(|d| d.day() == n.min(d.days_in_month())));
        }
        let mut late = monthly(Day(15));
        late.since = date(2027, 3, 16);
        assert!(!late.due_on(date(2027, 3, 15)));
        assert!(late.due_on(date(2027, 4, 15)));
    }

    #[test]
    fn a_monthly_chore_s_walk_steps_straight_to_its_next_day() {
        use MonthDay::{Day, Last};
        let step = |m, d| monthly(m).step(d);
        assert_eq!(step(Day(31), date(2027, 1, 31)), Some(date(2027, 2, 28)));
        assert_eq!(step(Day(31), date(2028, 1, 31)), Some(date(2028, 2, 29)));
        assert_eq!(step(Day(30), date(2027, 2, 28)), Some(date(2027, 3, 30)));
        assert_eq!(step(Day(15), date(2027, 3, 1)), Some(date(2027, 3, 15)));
        assert_eq!(step(Day(31), date(2027, 12, 31)), Some(date(2028, 1, 31)));
        assert_eq!(step(Last, date(2027, 12, 31)), Some(date(2028, 1, 31)));
        assert_eq!(step(Day(1), date(2027, 12, 31)), Some(date(2028, 1, 1)));
        assert_eq!(step(Day(1), Date::MAX), None);
        // Stepping visits exactly the days a day-by-day walk finds due.
        for m in (1..=31).map(Day).chain([Last]) {
            let c = monthly(m);
            let mut stepped = Vec::new();
            let mut d = date(2026, 12, 31);
            while let Some(n) = c.step(d).filter(|n| *n <= date(2029, 1, 1)) {
                assert!(c.due_on(n), "{m:?}: {n}");
                stepped.push(n);
                d = n;
            }
            assert_eq!(
                stepped,
                due_days(&c, date(2027, 1, 1), date(2029, 1, 1)),
                "{m:?}"
            );
        }
        // Other repeats step a day at a time.
        let mut daily = monthly(Last);
        daily.repeats = Repeats::Weekly;
        assert_eq!(daily.step(date(2027, 1, 1)), Some(date(2027, 1, 2)));
    }

    #[test]
    fn a_month_day_reads_from_text_and_says_itself() {
        use MonthDay::{Day, Last};
        for (text, want) in [
            ("last", Some(Last)),
            ("LAST", Some(Last)),
            (" Last ", Some(Last)),
            (" 15 ", Some(Day(15))),
            ("1", Some(Day(1))),
            ("31", Some(Day(31))),
            ("0", None),
            ("32", None),
            ("first", None),
            ("15.0", None),
            ("-1", None),
            ("+5", None),
            ("", None),
            ("\u{ff11}\u{ff15}", None),
            ("l\u{e1}st", None),
            ("\u{1f600}", None),
        ] {
            assert_eq!(MonthDay::parse(text), want, "{text:?}");
        }
        assert_eq!(MonthDay::from_number(0), None);
        assert_eq!(MonthDay::from_number(32), None);
        assert_eq!(MonthDay::from_number(-1), None);
        let words: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 31]
            .into_iter()
            .map(|n| Day(n).words())
            .collect();
        assert_eq!(
            words,
            [
                "1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "23rd", "31st"
            ]
        );
        assert_eq!(Last.words(), "last day");
        assert_eq!(monthly(Day(15)).repeats_text(), "monthly: 15");
        assert_eq!(monthly(Last).repeats_text(), "monthly: last");
        // From a name and a day: only monthly has one, and it needs one.
        assert_eq!(
            Repeats::from_parts("monthly", Some(Last)),
            Ok(Repeats::Monthly(Last))
        );
        assert_eq!(Repeats::from_parts("monthly", None), Err(NEEDS_MONTH_DAY));
        assert_eq!(
            Repeats::from_parts("daily", Some(Day(3))),
            Err(ONLY_MONTHLY_HAS_A_DAY)
        );
        assert_eq!(Repeats::from_parts("fortnightly", None), Err(REPEATS_WORDS));
    }

    #[test]
    fn a_monthly_chore_is_kept_and_checked_by_the_store() {
        let s = store();
        let d = date(2027, 1, 10);
        let c = s
            .add_chore(
                &new("Rent", Repeats::Monthly(MonthDay::Day(31)), &[], d),
                "t",
            )
            .unwrap();
        assert_eq!(
            s.chore(&c.id).unwrap().unwrap().repeats,
            Repeats::Monthly(MonthDay::Day(31))
        );
        let last = s
            .add_chore(
                &new("Filter", Repeats::Monthly(MonthDay::Last), &[], d),
                "t",
            )
            .unwrap();
        assert_eq!(last.repeats.month_day(), Some(MonthDay::Last));
        assert_eq!(
            s.chore(&last.id).unwrap().unwrap().repeats,
            Repeats::Monthly(MonthDay::Last)
        );
        for bad in [0, 32, -3] {
            let e = s
                .add_chore(
                    &new("Bad", Repeats::Monthly(MonthDay::Day(bad)), &[], d),
                    "t",
                )
                .unwrap_err();
            assert_eq!(e.to_string(), BAD_MONTH_DAY);
        }
        let tue = [Weekday::Tuesday];
        assert!(
            s.add_chore(&new("Bad", Repeats::Monthly(MonthDay::Last), &tue, d), "t")
                .is_err()
        );
        // The database refuses a monthly chore without its day, and a day on another chore.
        let conn = s.conn();
        assert!(
            conn.execute("UPDATE chores SET month_day = NULL WHERE id = 'rent'", [])
                .is_err()
        );
        assert!(
            conn.execute("UPDATE chores SET repeats = 'daily' WHERE id = 'rent'", [])
                .is_err()
        );
        assert!(
            conn.execute("UPDATE chores SET month_day = 32 WHERE id = 'rent'", [])
                .is_err()
        );
        drop(conn);

        // Changed: to another day (from today, its open day going when today isn't due), to
        // daily (the day goes), and back.
        let today = date(2027, 1, 20);
        s.chore_list(today).unwrap();
        let ch = |r: Repeats| ChoreChange {
            schedule: Some((r, &[])),
            ..ChoreChange::default()
        };
        let c = s
            .change_chore("rent", &ch(Repeats::Monthly(MonthDay::Day(20))), today, "t")
            .unwrap();
        assert_eq!(c.repeats, Repeats::Monthly(MonthDay::Day(20)));
        assert_eq!(
            states(&s, "rent", today),
            [("2027-01-20".into(), DayState::Open)]
        );
        s.change_chore("rent", &ch(Repeats::Monthly(MonthDay::Day(21))), today, "t")
            .unwrap();
        assert!(states(&s, "rent", today).is_empty());
        let c = s
            .change_chore("rent", &ch(Repeats::Daily), today, "t")
            .unwrap();
        assert_eq!(c.repeats, Repeats::Daily);
        assert!(
            s.change_chore("rent", &ch(Repeats::Monthly(MonthDay::Day(0))), today, "t")
                .is_err()
        );
        // The log says what changed in ids and numbers: the day, or "last".
        s.change_chore("rent", &ch(Repeats::Monthly(MonthDay::Last)), today, "t")
            .unwrap();
        let detail: String = s
            .conn()
            .query_row(
                "SELECT detail FROM events WHERE action = 'chores.changed' ORDER BY seq DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let detail: serde_json::Value = serde_json::from_str(&detail).unwrap();
        assert_eq!(detail["repeats"], "monthly");
        assert_eq!(detail["day_of_month"], "last");
    }

    #[test]
    fn a_monthly_chore_is_open_on_its_day_missed_after_and_caught_up_once() {
        let s = store();
        let mut c = new(
            "Rent",
            Repeats::Monthly(MonthDay::Day(31)),
            &[],
            date(2027, 1, 1),
        );
        c.assignee = Some("kit");
        s.add_chore(&c, "t").unwrap();
        let open = |today: Date| -> Vec<String> {
            states(&s, "rent", today)
                .into_iter()
                .filter(|(_, st)| *st == DayState::Open)
                .map(|(d, _)| d)
                .collect()
        };
        // Not due on the 1st: nothing shows, nothing is recorded.
        assert!(s.chore_list(date(2027, 1, 1)).unwrap().is_empty());
        assert!(states(&s, "rent", date(2027, 1, 1)).is_empty());
        // Open on its day.
        let l = s.chore_list(date(2027, 1, 31)).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].day.day, date(2027, 1, 31));
        assert_eq!(l[0].day.state, DayState::Open);
        // Missed the day after, and nothing shows until February's (the 28th).
        assert!(s.chore_list(date(2027, 2, 1)).unwrap().is_empty());
        assert!(open(date(2027, 2, 1)).is_empty());
        assert!(s.chore_list(date(2027, 2, 27)).unwrap().is_empty());
        let l = s.chore_list(date(2027, 2, 28)).unwrap();
        assert_eq!(l[0].day.day, date(2027, 2, 28));
        s.complete_chore_day("rent", date(2027, 2, 28), date(2027, 2, 28), "t", 1)
            .unwrap();
        // Down from March to mid-July: each due day meanwhile is recorded missed, once.
        s.chore_list(date(2027, 7, 15)).unwrap();
        s.chore_list(date(2027, 7, 15)).unwrap();
        let want: Vec<(String, DayState)> = [
            ("2027-01-31", DayState::Missed),
            ("2027-02-28", DayState::Done),
            ("2027-03-31", DayState::Missed),
            ("2027-04-30", DayState::Missed),
            ("2027-05-31", DayState::Missed),
            ("2027-06-30", DayState::Missed),
        ]
        .into_iter()
        .map(|(d, st)| (d.to_string(), st))
        .collect();
        assert_eq!(states(&s, "rent", date(2027, 7, 15)), want);
        // Down across a leap February: its 29th, once; and never two open.
        s.chore_list(date(2027, 7, 31)).unwrap();
        assert_eq!(open(date(2027, 7, 31)), ["2027-07-31"]);
        s.chore_list(date(2028, 3, 1)).unwrap();
        let h = states(&s, "rent", date(2028, 3, 1));
        let days: Vec<&str> = h.iter().map(|(d, _)| d.as_str()).collect();
        assert_eq!(
            days[6..],
            [
                "2027-07-31",
                "2027-08-31",
                "2027-09-30",
                "2027-10-31",
                "2027-11-30",
                "2027-12-31",
                "2028-01-31",
                "2028-02-29"
            ]
        );
        assert!(h.iter().all(|(_, st)| *st != DayState::Open));
        assert_eq!(open(date(2028, 3, 31)), ["2028-03-31"]);
        // The last day of each month, too.
        let mut c = new(
            "Filter",
            Repeats::Monthly(MonthDay::Last),
            &[],
            date(2027, 1, 1),
        );
        c.assignee = Some("kit");
        s.add_chore(&c, "t").unwrap();
        s.chore_list(date(2027, 4, 1)).unwrap();
        let days: Vec<String> = states(&s, "filter", date(2027, 4, 1))
            .into_iter()
            .map(|(d, _)| d)
            .collect();
        assert_eq!(days, ["2027-01-31", "2027-02-28", "2027-03-31"]);
    }

    #[test]
    fn a_monthly_chore_s_turns_rotate_by_its_days_across_months() {
        let s = store();
        person(&s, "sam");
        let turns = ["kit", "sam"];
        let mut c = new(
            "Rent",
            Repeats::Monthly(MonthDay::Day(31)),
            &[],
            date(2027, 11, 1),
        );
        c.turns = &turns;
        s.add_chore(&c, "t").unwrap();
        let who = |p: &str| Some(p.to_string());
        // The next seven due days, months ahead, across a leap February.
        let ahead = s.chore_ahead("rent", date(2027, 11, 1)).unwrap();
        assert_eq!(
            ahead,
            [
                (date(2027, 11, 30), who("kit")),
                (date(2027, 12, 31), who("sam")),
                (date(2028, 1, 31), who("kit")),
                (date(2028, 2, 29), who("sam")),
                (date(2028, 3, 31), who("kit")),
                (date(2028, 4, 30), who("sam")),
                (date(2028, 5, 31), who("kit")),
            ]
        );
        assert_eq!(
            s.chore_person("rent", date(2028, 3, 31)).unwrap(),
            who("kit")
        );
        // Read on February's day (two months unread before it): each day records its turn.
        let l = s.chore_list(date(2028, 2, 29)).unwrap();
        assert_eq!(l[0].day.assignee, who("sam"));
        assert_eq!(l[0].ahead.len(), TURNS_AHEAD);
        assert_eq!(l[0].ahead[1], (date(2028, 3, 31), who("kit")));
        let h: Vec<(Date, Option<String>)> = s
            .chore_history("rent", date(2028, 2, 29))
            .unwrap()
            .into_iter()
            .map(|d| (d.day, d.assignee))
            .collect();
        assert_eq!(h, ahead[..4]);
        // A swap of a day ahead: that day only.
        s.swap_chore_turn("rent", date(2028, 4, 30), "kit", date(2028, 2, 29), "t")
            .unwrap();
        assert!(
            s.swap_chore_turn("rent", date(2028, 4, 29), "kit", date(2028, 2, 29), "t")
                .is_err()
        );
        let ahead = s.chore_ahead("rent", date(2028, 2, 29)).unwrap();
        assert_eq!(ahead[2], (date(2028, 4, 30), who("kit")));
        assert_eq!(ahead[3], (date(2028, 5, 31), who("kit")));
        assert_eq!(ahead[4], (date(2028, 6, 30), who("sam")));
    }

    #[test]
    fn a_monthly_chore_s_streak_counts_its_months_in_a_row() {
        let s = store();
        let mut c = new(
            "Filter",
            Repeats::Monthly(MonthDay::Last),
            &[],
            date(2027, 1, 1),
        );
        c.assignee = Some("kit");
        s.add_chore(&c, "t").unwrap();
        for d in [
            date(2027, 1, 31),
            date(2027, 2, 28),
            date(2027, 3, 31),
            date(2027, 4, 30),
        ] {
            s.chore_list(d).unwrap();
            s.complete_chore_day("filter", d, d, "t", 1).unwrap();
        }
        // Between its days the streak stands: the days in between aren't the chore's.
        assert_eq!(
            s.chore_streak("filter", "kit", date(2027, 4, 15)).unwrap(),
            3
        );
        assert_eq!(
            s.chore_streak("filter", "kit", date(2027, 5, 15)).unwrap(),
            4
        );
        // May's day still open on the day doesn't end it; missed, it does.
        assert_eq!(
            s.chore_streak("filter", "kit", date(2027, 5, 31)).unwrap(),
            4
        );
        assert_eq!(
            s.chore_streak("filter", "kit", date(2027, 6, 1)).unwrap(),
            0
        );
        s.chore_list(date(2027, 6, 30)).unwrap();
        s.complete_chore_day("filter", date(2027, 6, 30), date(2027, 6, 30), "t", 2)
            .unwrap();
        assert_eq!(
            s.chore_streak("filter", "kit", date(2027, 7, 1)).unwrap(),
            1
        );
    }
}
