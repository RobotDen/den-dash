//! Chores Den Dash keeps itself (`store::chores`, ADR 0001): a list called **Chores** on the tasks
//! capability, beside any bound provider's lists, the way Den Dash's timers sit on the timers
//! capability ([`crate::timers`]).
//!
//! - **Reading.** Each chore's day is a task: its id is `chore-<chore id>-<YYYY-MM-DD>`, its text
//!   the chore's name, `due` the day (or the day and the chore's time, with the household's
//!   offset), and `assignee` the day's person (for a chore with turns, whoever's turn it is).
//!   Today's done ones show as done. The list is there once
//!   the household keeps a chore, with or without a tasks provider bound.
//! - **Done and Undo.** `tasks.complete_item` and `tasks.reopen_item` on list [`LIST`] with one of
//!   these ids are carried out here ([`runs_here`], [`execute`]), with no binding, through the same
//!   intent checks as any other list's. The event log records them as for any list (list
//!   `chores`, the item's id, no binding), so [`task`] finds the task for the ledger's rules and a
//!   display's assignee rule.
//! - **What only Den Dash's chores have.** Each also says how it `repeats` (`weekly: tue, fri`,
//!   `monthly: 15`), its time (`by`), for a chore with turns its `turns` (the order and whose the
//!   next few due days are), the assignee's `streak` (see [`Store::chore_streak`]), and its
//!   `coins` when it has some. A bound provider's items never have them.
//! - **Coins.** A chore with coins, ticked off, proposes `ledger.post` for the day's person, in
//!   the chore's unit and amount ([`Coins`], a ledger rule source in the core). It waits for an
//!   adult like any posting, and an undo on the wall withdraws it. An unassigned chore earns
//!   nothing. The Chore coins pack's flat rule gives way on these chores. A day's chore ticked
//!   off again proposes nothing more while its coins wait or were approved (the ledger's one
//!   proposal per chore and day, [`crate::ledger::chore_day_key`]).

use crate::capability::model::{Task, TaskCoins, TaskTurn, TaskTurns};
use crate::ledger::{MAX_MEMO, Proposed, RuleFailure, RuleSource};
use crate::pack::Registry;
use crate::store::chores::{
    BAD_MONTH_DAY, Chore, ChoreChange, ChoreDay, Coins as StoreCoins, DEFAULT_UNIT, DONE_BY,
    DayState, MonthDay, NewChore, REPEATS_WORDS, Repeats, Who, parse_task_id, task_id,
};
use crate::store::{Store, StoreError};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

/// The id of Den Dash's chores list on the tasks capability.
pub const LIST: &str = "chores";
/// Its name.
pub const LIST_NAME: &str = "Chores";
/// The task fields only Den Dash's chores have (repeats, by, turns, streak, coins): taken off a
/// bound provider's tasks ([`strip_own`]).
const OWN_FIELDS: &[&str] = &["repeats", "by", "turns", "streak", "coins"];
/// The id of the core's rule that proposes a chore's coins, as postings and proposals name it.
pub const COINS_RULE: &str = "den-dash/chore-coins";
/// Its provider, as a card's `source` names it.
pub const PROVIDER: &str = "den-dash/chores";
const COMPLETE: &str = "tasks.complete_item";
const REOPEN: &str = "tasks.reopen_item";

/// The chore and day `params` name, when they name one of Den Dash's chores (list [`LIST`] and a
/// chore's task id).
pub fn named(params: &Map<String, Value>) -> Option<(String, Date)> {
    if params.get("list").and_then(Value::as_str) != Some(LIST) {
        return None;
    }
    let item = params.get("item").and_then(Value::as_str)?;
    parse_task_id(item).map(|(c, d)| (c.to_string(), d))
}

/// Whether Den Dash carries this intent out itself, rather than a bound tasks provider: Done or
/// Undo on one of its chores.
pub fn runs_here(intent: &str, params: &Map<String, Value>) -> bool {
    matches!(intent, COMPLETE | REOPEN) && named(params).is_some()
}

/// Today in the household's zone (what a chore's day is counted against).
pub fn today_here(store: &Store) -> Result<Date, StoreError> {
    Ok(today(store)?.1)
}

/// Today in the household's zone, and the zone.
fn today(store: &Store) -> Result<(TimeZone, Date, i64), StoreError> {
    let tz = crate::zone::household(store)?.tz;
    let now = store.now();
    Ok((tz.clone(), now.to_zoned(tz).date(), now.as_second()))
}

/// Carry out a tasks intent [`runs_here`] says is Den Dash's. The answer is the task as the
/// capability shows it (`{"item": ...}`).
pub fn execute(
    store: &Store,
    intent: &str,
    params: &Map<String, Value>,
    who: &str,
) -> Result<Value, String> {
    let fail = |e: StoreError| e.to_string();
    let Some((chore, day)) = named(params) else {
        return Err("that is not one of Den Dash's chores".into());
    };
    let (tz, today, now) = today(store).map_err(fail)?;
    let d = match intent {
        COMPLETE => store
            .complete_chore_day(&chore, day, today, who, now)
            .map_err(fail)?,
        REOPEN => store.reopen_chore_day(&chore, day, today).map_err(fail)?,
        _ => return Err(format!("{intent} is not carried out on Den Dash's chores")),
    };
    let c = store.chore(&chore).map_err(fail)?.ok_or("no such chore")?;
    let item = shown(store, &c, &d, &tz, today).map_err(fail)?;
    Ok(json!({ "item": item }))
}

/// A chore's day as a task, on `today`: with the day's person, the chore's repeats, time and
/// turns, and that person's streak.
pub fn shown(
    store: &Store,
    c: &Chore,
    d: &ChoreDay,
    tz: &TimeZone,
    today: Date,
) -> Result<Task, StoreError> {
    let ahead = if c.has_turns() && !c.paused {
        store.chore_ahead(&c.id, today)?
    } else {
        Vec::new()
    };
    let streak = match &d.assignee {
        Some(p) => Some(store.chore_streak(&c.id, p, today)?),
        None => None,
    };
    Ok(task_of(c, d, tz, ahead, streak))
}

/// A chore's day as a task, from its days ahead (for a chore with turns) and the day's person's
/// streak, worked out already.
fn task_of(
    c: &Chore,
    d: &ChoreDay,
    tz: &TimeZone,
    ahead: Vec<(Date, Option<String>)>,
    streak: Option<u32>,
) -> Task {
    let due = match c.by.as_deref().and_then(|by| {
        let t: jiff::civil::Time = format!("{by}:00").parse().ok()?;
        d.day.to_datetime(t).to_zoned(tz.clone()).ok()
    }) {
        Some(z) => z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        None => d.day.to_string(),
    };
    let turns = if c.has_turns() && !c.paused {
        let next = ahead
            .into_iter()
            .filter_map(|(day, person)| {
                Some(TaskTurn {
                    day: day.to_string(),
                    person: person?,
                })
            })
            .collect();
        Some(TaskTurns {
            order: c.turns.clone(),
            next,
        })
    } else {
        None
    };
    let coins = c.coins.as_ref().map(|k| TaskCoins {
        amount: k.amount,
        unit: k.unit.clone(),
    });
    Task {
        id: task_id(&c.id, d.day),
        text: c.name.clone(),
        done: d.state == DayState::Done,
        due: Some(due),
        assignee: d.assignee.clone(),
        repeats: Some(c.repeats_text()),
        by: c.by.clone(),
        turns,
        streak,
        coins,
    }
}

/// Den Dash's chores list on `today` (after the day's rollover), or none while the household keeps
/// no chore.
pub fn list(store: &Store, today: Date) -> Result<Option<Value>, StoreError> {
    if !store.has_chores()? {
        return Ok(None);
    }
    let tz = crate::zone::household(store)?.tz;
    // One transaction for the lot, a few statements a chore (Store::chore_list).
    let items: Vec<Task> = store
        .chore_list(today)?
        .into_iter()
        .map(|s| task_of(&s.chore, &s.day, &tz, s.ahead, s.streak))
        .collect();
    Ok(Some(
        json!({ "id": LIST, "name": LIST_NAME, "items": items }),
    ))
}

/// Add Den Dash's chores list to a tasks card's data and `source`: after the bound provider's
/// lists, or on its own with nothing bound (the card then counts as connected). Nothing changes
/// while the household keeps no chore.
pub fn merge_into(
    store: &Store,
    today: Date,
    data: &mut Value,
    source: &mut Value,
) -> Result<(), StoreError> {
    if let Some(lists) = data.get_mut("lists").and_then(Value::as_array_mut) {
        for items in lists
            .iter_mut()
            .filter_map(|l| l.get_mut("items").and_then(Value::as_array_mut))
        {
            for item in items.iter_mut() {
                strip_own(item);
            }
        }
    }
    let Some(own) = list(store, today)? else {
        return Ok(());
    };
    if !data.is_object() {
        *data = json!({ "lists": [] });
    }
    match data.get_mut("lists").and_then(Value::as_array_mut) {
        Some(lists) => lists.push(own),
        None => data["lists"] = json!([own]),
    }
    if let Some(s) = source.as_object_mut() {
        s.insert("connected".into(), true.into());
        if !s.contains_key("provider") {
            s.insert("provider".into(), PROVIDER.into());
            s.insert("label".into(), "Den Dash chores".into());
        }
    }
    Ok(())
}

/// Take what only Den Dash's chores carry off a bound provider's task. A component could send
/// it, and it would pass the checks, but a streak or turns there would mean nothing, and coins
/// there would let a provider set what a tick earns.
pub fn strip_own(item: &mut Value) {
    if let Some(item) = item.as_object_mut() {
        for k in OWN_FIELDS {
            item.remove(*k);
        }
    }
}

/// The core's ledger rule source for chores' coins ([`COINS_RULE`]): a Den Dash chore with
/// coins, ticked off, proposes its amount of its unit for the day's person (the task's
/// `assignee`), with the memo "Chore: " and its name. A tick that isn't one of Den Dash's chores,
/// a chore without coins and an unassigned one propose nothing. Ticked by a person at a display
/// with their own PIN (D49), it proposes them for that person. When an adult names who did it
/// ([`DONE_BY`], on Settings → Chores), it proposes them for that person instead.
///
/// A Den Dash chore is told by its event (no binding; list [`LIST`] and one of its chores' ids)
/// and by its task, which has `repeats`: a bound list's task never does ([`strip_own`]).
pub struct Coins;

impl RuleSource for Coins {
    /// No expressions to evaluate here, so never a [`RuleFailure`].
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>> {
        let ticked = event["action"] == "intent.executed"
            && event["subject"] == COMPLETE
            && event["detail"]["binding"].is_null()
            && event["detail"]["params"]
                .as_object()
                .is_some_and(|p| named(p).is_some());
        // An adult named who did it on Settings → Chores: theirs, whoever's day it was.
        let named_by_adult = event["action"] == DONE_BY
            && event["detail"]["item"].is_string()
            && event["detail"]["item"] == task["id"];
        let ours =
            (ticked || named_by_adult) && task["list"] == LIST && task["repeats"].is_string();
        if !ours {
            return Vec::new();
        }
        // Ticked by a person at a display, unlocked with their own PIN (D49): theirs, whoever's
        // day it was. The event's structured `person`, never its actor's name.
        let ticked_by = event["detail"]["person"]
            .as_str()
            .filter(|_| ticked && event["detail"]["display"].is_string());
        let person = if named_by_adult {
            event["detail"]["person"].as_str()
        } else {
            ticked_by.or(task["assignee"].as_str())
        };
        let (Some(person), Some(amount), Some(unit)) = (
            person,
            task["coins"]["amount"].as_i64(),
            task["coins"]["unit"].as_str(),
        ) else {
            return Vec::new();
        };
        if !(1..=crate::pack::ledger::MAX_AMOUNT).contains(&amount) {
            return Vec::new();
        }
        let name = task["text"].as_str().unwrap_or_default();
        vec![Ok(Proposed {
            rule: COINS_RULE.into(),
            person: person.into(),
            unit: unit.into(),
            amount,
            memo: format!("Chore: {name}").chars().take(MAX_MEMO).collect(),
            per_sprint: false,
        })]
    }
}

/// The chore task `item` of list `list` names, as Den Dash keeps it now: `{id, text, done, due,
/// assignee, list}` (and what only Den Dash's chores have), or null when it names none (what
/// [`crate::ledger::task`] is for a bound list). Its assignee is the person whose day it is.
pub fn task(store: &Store, list: &str, item: &str) -> Value {
    let mut params = Map::new();
    params.insert("list".into(), list.into());
    params.insert("item".into(), item.into());
    let Some((chore, day)) = named(&params) else {
        return Value::Null;
    };
    let found = (|| -> Result<Option<Value>, StoreError> {
        let Some(c) = store.chore(&chore)? else {
            return Ok(None);
        };
        let d = match store.chore_day(&chore, day)? {
            Some(d) => d,
            None if c.due_on(day) => ChoreDay {
                chore: chore.clone(),
                day,
                state: DayState::Open,
                done_by: None,
                done_at: None,
                assignee: store.chore_person(&chore, day)?,
            },
            None => return Ok(None),
        };
        let (tz, today, _) = today(store)?;
        let mut v = serde_json::to_value(shown(store, &c, &d, &tz, today)?)?;
        v["list"] = json!(LIST);
        Ok(Some(v))
    })();
    found.ok().flatten().unwrap_or(Value::Null)
}

// --- the chores.* intents ----------------------------------------------------------------------

/// Why an added chore's first day is refused: it is before today.
pub const PAST_DAY: &str = "a chore's first day is today or later";

/// Add a chore (sensitive: an agent's request is a proposal an adult confirms).
pub const ADD: &str = "chores.add";
/// Change a chore (sensitive).
pub const CHANGE: &str = "chores.change";
/// Remove a chore (sensitive).
pub const REMOVE: &str = "chores.remove";
/// Swap one day's turn of a chore with turns (sensitive).
pub const SWAP: &str = "chores.swap_turn";

/// The `chores.*` intents and their parameters (crate::intent): carried out by the core, with no
/// binding, and sensitive by default (ADR 0001: they change what a child owes and what earns
/// coins). Free text (`name`, `days`, `by`, `turns`, `clear`, `paused`) is never logged; ids and
/// numbers are.
pub const INTENTS: &[(&str, &[(&str, &str)])] = &[
    (
        ADD,
        &[
            ("name", "text"),
            ("repeats", "id"),
            ("days", "text?"),
            ("day_of_month", "monthday?"),
            ("by", "text?"),
            ("person", "id?"),
            ("turns", "text?"),
            ("coins", "integer?"),
            ("unit", "id?"),
            ("day", "when?"),
        ],
    ),
    (
        CHANGE,
        &[
            ("chore", "id"),
            ("name", "text?"),
            ("repeats", "id?"),
            ("days", "text?"),
            ("day_of_month", "monthday?"),
            ("by", "text?"),
            ("person", "id?"),
            ("turns", "text?"),
            ("coins", "integer?"),
            ("unit", "id?"),
            ("paused", "text?"),
            ("clear", "text?"),
        ],
    ),
    (REMOVE, &[("chore", "id")]),
    (SWAP, &[("chore", "id"), ("day", "when"), ("person", "id")]),
];

/// Whether `name` is one of the `chores.*` intents.
pub fn is_intent(name: &str) -> bool {
    INTENTS.iter().any(|(n, _)| *n == name)
}

/// What a `chores.*` intent's tool says it does, for an agent (crate::mcp).
pub fn intent_about(name: &str) -> Option<&'static str> {
    Some(match name {
        ADD => {
            "Add a chore Den Dash keeps: a name, how it repeats (once, daily, weekdays, weekly \
             with days, or monthly with a day of the month), optionally a time it's due by, one \
             person or turns among two or more, \
             coins, and for a once chore its day."
        }
        CHANGE => {
            "Change a chore Den Dash keeps (its id as read shows it: the task id \
             chore-<id>-<day>): only what you give changes. A new order of turns applies from \
             tomorrow; one person (or clearing who) applies to today's chore too."
        }
        REMOVE => "Remove a chore Den Dash keeps, with its history (its id as read shows it).",
        SWAP => {
            "Give one day's turn of a chore with turns to someone else: that day only, today's \
             (still open) or a day ahead; the order goes on as before."
        }
        _ => return None,
    })
}

/// What a `chores.*` intent's parameter is, for an agent (crate::mcp).
pub fn param_about(intent: &str, p: &str) -> Option<&'static str> {
    if !is_intent(intent) {
        return None;
    }
    Some(match p {
        "chore" => {
            "The chore's id: in a task id chore-<id>-<YYYY-MM-DD> as read shows it, the <id>."
        }
        "name" => "What the chore is called, 1 to 200 characters (\"Feed the cat\").",
        "repeats" => {
            "once, daily, weekdays (Monday to Friday), weekly (give days) or monthly (give day_of_month)."
        }
        "day_of_month" => {
            "For a monthly chore, the day of the month it's due: a whole number from 1 to 31, or \
             \"last\" for each month's last day. A day past a month's end (31 in April, 29 to 31 \
             in February) falls on that month's last day."
        }
        "days" => {
            "For a weekly chore, its days, comma-separated: mon, tue, wed, thu, fri, sat, sun."
        }
        "by" => {
            "The time it's due by, HH:MM in 24 hours (\"18:00\"); without one, by the end of the day."
        }
        "person" if intent == SWAP => {
            "Who does that day instead: a person's id, as read shows assignees."
        }
        "person" => {
            "The one person who does it: a person's id, as read shows assignees. Not with turns."
        }
        "turns" => {
            "Two or more people's ids in order, comma-separated (\"juniper, pip\"). Not with person."
        }
        "coins" => {
            "What it earns when done (proposed for an adult to approve): a whole number from 1."
        }
        "unit" => {
            "The ledger unit of its coins, pack-id/unit-id (\"ledger/coins\"); the household's usual one if left out."
        }
        "day" if intent == SWAP => {
            "The day to swap, as a day (2026-12-18): today or one ahead when the chore is due."
        }
        "day" => {
            "Its first day (a once chore's day), today or later, as a day (2026-12-18); today if left out."
        }
        "paused" => "yes to pause it (its days don't count), no to resume it from today.",
        "clear" => {
            "What to take off, comma-separated: by (its time), coins, person (anyone may do it)."
        }
        _ => return None,
    })
}

/// A `chores.*` request, checked and read.
enum Plan {
    Add {
        name: String,
        repeats: Repeats,
        days: Vec<jiff::civil::Weekday>,
        by: Option<String>,
        who: OwnedWho,
        coins: Option<StoreCoins>,
        day: Option<Date>,
    },
    Change {
        chore: String,
        name: Option<String>,
        schedule: Option<(Repeats, Vec<jiff::civil::Weekday>)>,
        by: Option<Option<String>>,
        who: Option<OwnedWho>,
        coins: Option<Option<StoreCoins>>,
        paused: Option<bool>,
    },
    Remove {
        chore: String,
    },
    Swap {
        chore: String,
        day: Date,
        person: String,
    },
}

enum OwnedWho {
    Anyone,
    Person(String),
    Turns(Vec<String>),
}

/// A monthly chore's day from a request: a whole number from 1 to 31, or the text `last` (or a
/// day in digits). Anything else (a fraction, 0, 32, other words) is none.
pub fn month_day_param(v: &Value) -> Option<MonthDay> {
    match v {
        Value::Number(n) => n.as_i64().and_then(MonthDay::from_number),
        Value::String(s) => MonthDay::parse(s),
        _ => None,
    }
}

/// The days of a weekly chore from text (`tue, fri`), or why not.
pub fn parse_days(s: &str) -> Result<Vec<jiff::civil::Weekday>, String> {
    let days: Option<Vec<_>> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|d| !d.is_empty())
        .map(crate::store::chores::weekday)
        .collect();
    match days {
        Some(d) if !d.is_empty() => Ok(d),
        _ => Err("days are mon, tue, wed, thu, fri, sat or sun, like \"tue, fri\"".into()),
    }
}

/// A chore's coins: `amount` (1 to the most a posting moves) of `unit`, which must be one the
/// packs declare; with no unit, [`DEFAULT_UNIT`] when declared, else the only unit declared.
pub fn coins_in(reg: &Registry, amount: i64, unit: Option<&str>) -> Result<StoreCoins, String> {
    let max = crate::pack::ledger::MAX_AMOUNT;
    if !(1..=max).contains(&amount) {
        return Err(format!(
            "a chore's coins are a whole number from 1 to {max}"
        ));
    }
    let units: Vec<String> = reg.ledger_units().into_iter().map(|(u, _)| u).collect();
    let unit = match unit.map(str::trim) {
        Some(u) => units
            .iter()
            .find(|d| *d == u)
            .ok_or("that unit isn't one the household's ledger declares")?
            .clone(),
        None if units.iter().any(|u| u == DEFAULT_UNIT) => DEFAULT_UNIT.to_string(),
        None if units.len() == 1 => units[0].clone(),
        None if units.is_empty() => {
            return Err("no ledger unit is declared, so a chore can't have coins".into());
        }
        None => return Err("say which unit the coins are in".into()),
    };
    Ok(StoreCoins { amount, unit })
}

/// Read and check a `chores.*` request against the store and the declared units. The answers are
/// fixed words, ids and dates: never the text it was given (a denial and a failure are logged).
fn plan(
    store: &Store,
    reg: &Registry,
    intent: &str,
    params: &Map<String, Value>,
) -> Result<Result<Plan, String>, StoreError> {
    let text = |k: &str| {
        params
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let bad = |e: StoreError| match e {
        StoreError::Invalid(m) => Ok(Err(m)),
        e => Err(e),
    };
    // One of the household's people who do chores (not an agent or a robot).
    let person = |p: &str| -> Result<bool, StoreError> {
        Ok(crate::pack::is_id(p) && store.person(p)?.is_some_and(|p| p.role != "service"))
    };
    let chore = match text("chore") {
        Some(c) if crate::pack::is_id(c) && store.chore(c)?.is_some() => Some(c.to_string()),
        Some(_) => return Ok(Err("no such chore: give its id as read shows it".into())),
        None => None,
    };
    let repeats = match text("repeats") {
        Some(r) if Repeats::is_name(r) => Some(r),
        Some(_) => return Ok(Err(REPEATS_WORDS.into())),
        None => None,
    };
    let month_day = match params.get("day_of_month") {
        None | Some(Value::Null) => None,
        Some(v) => match month_day_param(v) {
            Some(m) => Some(m),
            None => return Ok(Err(BAD_MONTH_DAY.into())),
        },
    };
    let days = match text("days") {
        Some(d) => match parse_days(d) {
            Ok(d) => d,
            Err(e) => return Ok(Err(e)),
        },
        None => Vec::new(),
    };
    let by = match text("by") {
        Some(b) => match crate::store::chores::check_by(b) {
            Ok(b) => Some(b),
            Err(e) => return bad(e),
        },
        None => None,
    };
    if let Some(n) = text("name")
        && let Err(e) = crate::store::chores::check_name(n)
    {
        return bad(e);
    }
    let one = match text("person") {
        Some(p) if person(p)? => Some(p.to_string()),
        Some(_) => return Ok(Err("person isn't one of the household's people".into())),
        None => None,
    };
    let turns = match text("turns") {
        Some(t) => {
            let ids: Vec<String> = t
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect();
            for p in &ids {
                if !person(p)? {
                    return Ok(Err(
                        "turns name someone who isn't one of the household's people".into(),
                    ));
                }
            }
            if ids.len() < 2 || ids.len() > crate::store::chores::MAX_TURNS {
                return Ok(Err(format!(
                    "turns are 2 to {} people",
                    crate::store::chores::MAX_TURNS
                )));
            }
            Some(ids)
        }
        None => None,
    };
    if one.is_some() && turns.is_some() && intent != SWAP {
        return Ok(Err("a chore has one person or turns, not both".into()));
    }
    let unit = text("unit");
    let coins = match params.get("coins").and_then(Value::as_i64) {
        Some(n) => match coins_in(reg, n, unit) {
            Ok(c) => Some(c),
            Err(e) => return Ok(Err(e)),
        },
        None => None,
    };
    let day = match text("day") {
        // Normalized already (crate::intent): a day is YYYY-MM-DD; a time is longer.
        Some(d) => match d.parse::<Date>() {
            Ok(day) if d.len() == 10 => Some(day),
            _ => return Ok(Err("day is a day, like 2026-12-18".into())),
        },
        None => None,
    };
    let need_chore = || Err("give the chore's id".to_string());
    Ok(Ok(match intent {
        ADD => {
            let Some(name) = text("name") else {
                return Ok(Err("a chore needs a name".into()));
            };
            let Some(repeats) = repeats else {
                return Ok(Err(REPEATS_WORDS.into()));
            };
            let repeats = match Repeats::from_parts(repeats, month_day) {
                Ok(r) => r,
                Err(e) => return Ok(Err(e.into())),
            };
            if let Err(e) = crate::store::chores::check_schedule(repeats, &days) {
                return bad(e);
            }
            if unit.is_some() && coins.is_none() {
                return Ok(Err("a unit goes with coins".into()));
            }
            // A first day before today would record every day since as missed (up to a year of
            // them for a repeating chore): a chore added now starts today or later.
            if let Some(d) = day
                && d < today_here(store)?
            {
                return Ok(Err(PAST_DAY.into()));
            }
            Plan::Add {
                name: name.to_string(),
                repeats,
                days,
                by,
                who: match (one, turns) {
                    (Some(p), _) => OwnedWho::Person(p),
                    (None, Some(t)) => OwnedWho::Turns(t),
                    (None, None) => OwnedWho::Anyone,
                },
                coins,
                day,
            }
        }
        CHANGE => {
            let Some(chore) = chore else {
                return Ok(need_chore());
            };
            let current = store.chore(&chore)?;
            let clear: Vec<&str> = text("clear")
                .map(|c| {
                    c.split(',')
                        .map(str::trim)
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if clear
                .iter()
                .any(|c| !matches!(*c, "by" | "coins" | "person"))
            {
                return Ok(Err("clear takes by, coins or person".into()));
            }
            let clears = |k: &str| clear.contains(&k);
            if (clears("by") && by.is_some())
                || (clears("coins") && coins.is_some())
                || (clears("person") && (one.is_some() || turns.is_some()))
            {
                return Ok(Err("don't give and clear the same thing".into()));
            }
            // A day of the month without repeats makes the chore monthly; monthly without a day
            // keeps the day it has, when it is monthly already.
            let had = current.as_ref().and_then(|c| c.repeats.month_day());
            let repeats = match (repeats, month_day) {
                (None, None) => None,
                (None, Some(m)) => Some(Repeats::Monthly(m)),
                (Some(r), m) => {
                    match Repeats::from_parts(r, m.or(had.filter(|_| r == "monthly"))) {
                        Ok(r) => Some(r),
                        Err(e) => return Ok(Err(e.into())),
                    }
                }
            };
            // Days without repeats keep the chore weekly; repeats without days keep its days
            // only for a weekly chore.
            let schedule = match (repeats, days.is_empty()) {
                (None, true) => None,
                (Some(r), true) if r == Repeats::Weekly => Some((
                    r,
                    current.as_ref().map(|c| c.days.clone()).unwrap_or_default(),
                )),
                (Some(r), _) => Some((r, days)),
                (None, false) => Some((Repeats::Weekly, days)),
            };
            if let Some((r, d)) = &schedule
                && let Err(e) = crate::store::chores::check_schedule(*r, d)
            {
                return bad(e);
            }
            // A unit alone changes the unit of the coins it has.
            let coins = match (coins, unit, current.as_ref().and_then(|c| c.coins.clone())) {
                (Some(c), _, _) => Some(Some(c)),
                (None, Some(u), Some(had)) => match coins_in(reg, had.amount, Some(u)) {
                    Ok(c) => Some(Some(c)),
                    Err(e) => return Ok(Err(e)),
                },
                (None, Some(_), None) => return Ok(Err("a unit goes with coins".into())),
                (None, None, _) if clears("coins") => Some(None),
                (None, None, _) => None,
            };
            let paused = match text("paused").map(str::to_ascii_lowercase).as_deref() {
                Some("yes" | "true") => Some(true),
                Some("no" | "false") => Some(false),
                Some(_) => return Ok(Err("paused is yes or no".into())),
                None => None,
            };
            Plan::Change {
                chore,
                name: text("name").map(str::to_string),
                schedule,
                by: if clears("by") {
                    Some(None)
                } else {
                    by.map(Some)
                },
                who: match (one, turns) {
                    (Some(p), _) => Some(OwnedWho::Person(p)),
                    (None, Some(t)) => Some(OwnedWho::Turns(t)),
                    (None, None) if clears("person") => Some(OwnedWho::Anyone),
                    (None, None) => None,
                },
                coins,
                paused,
            }
        }
        REMOVE => match chore {
            Some(chore) => Plan::Remove { chore },
            None => return Ok(need_chore()),
        },
        SWAP => {
            let (Some(chore), Some(day), Some(person)) = (chore, day, one) else {
                return Ok(Err("give the chore's id, the day and the person".into()));
            };
            Plan::Swap { chore, day, person }
        }
        _ => return Ok(Err("that is not a chores intent".into())),
    }))
}

/// Check a `chores.*` request before it is proposed or carried out, so an agent hears at once
/// what is wrong with it. The store checks again when it is carried out.
pub fn check(
    store: &Store,
    reg: &Registry,
    intent: &str,
    params: &Map<String, Value>,
) -> Result<Result<(), String>, StoreError> {
    Ok(plan(store, reg, intent, params)?.map(|_| ()))
}

/// Carry out a `chores.*` intent (an adult confirmed it, or it isn't sensitive here), as `who`.
/// The answer names the chore by id; errors are fixed words, ids and dates.
pub fn run_intent(
    store: &Store,
    reg: &Registry,
    intent: &str,
    params: &Map<String, Value>,
    who: &str,
) -> Result<Value, String> {
    let fail = |e: StoreError| match e {
        StoreError::Invalid(m) => m,
        _ => "Den Dash couldn't save that chore".to_string(),
    };
    let p = plan(store, reg, intent, params).map_err(fail)??;
    let today = today_here(store).map_err(fail)?;
    match p {
        Plan::Add {
            name,
            repeats,
            days,
            by,
            who: w,
            coins,
            day,
        } => {
            let (one, turns) = match &w {
                OwnedWho::Person(p) => (Some(p.as_str()), Vec::new()),
                OwnedWho::Turns(t) => (None, t.iter().map(String::as_str).collect()),
                OwnedWho::Anyone => (None, Vec::new()),
            };
            let c = store
                .add_chore(
                    &NewChore {
                        id: None,
                        name: &name,
                        repeats,
                        days: &days,
                        by: by.as_deref(),
                        assignee: one,
                        turns: &turns,
                        coins,
                        paused: false,
                        since: day.unwrap_or(today),
                    },
                    who,
                )
                .map_err(fail)?;
            Ok(json!({ "chore": c.id }))
        }
        Plan::Change {
            chore,
            name,
            schedule,
            by,
            who: w,
            coins,
            paused,
        } => {
            let turns: Vec<&str> = match &w {
                Some(OwnedWho::Turns(t)) => t.iter().map(String::as_str).collect(),
                _ => Vec::new(),
            };
            let who_change = match &w {
                Some(OwnedWho::Turns(_)) => Some(Who::Turns(&turns)),
                Some(OwnedWho::Person(p)) => Some(Who::Person(p)),
                Some(OwnedWho::Anyone) => Some(Who::Anyone),
                None => None,
            };
            store
                .change_chore(
                    &chore,
                    &ChoreChange {
                        name: name.as_deref(),
                        schedule: schedule.as_ref().map(|(r, d)| (*r, d.as_slice())),
                        by: by.as_ref().map(|b| b.as_deref()),
                        who: who_change,
                        coins,
                    },
                    today,
                    who,
                )
                .map_err(fail)?;
            if let Some(p) = paused {
                store
                    .set_chore_paused(&chore, p, today, who)
                    .map_err(fail)?;
            }
            Ok(json!({ "chore": chore }))
        }
        Plan::Remove { chore } => {
            store.remove_chore(&chore, who).map_err(fail)?;
            Ok(json!({ "removed": chore }))
        }
        Plan::Swap { chore, day, person } => {
            store
                .swap_chore_turn(&chore, day, &person, today, who)
                .map_err(fail)?;
            Ok(json!({ "chore": chore, "day": day.to_string(), "person": person }))
        }
    }
}

// --- bringing chores in from a list -----------------------------------------------------------

/// The household's person `given` names: one whose id it is, else the one whose name it is in any
/// case (none when two share it). `people` is (id, name).
pub fn match_person(people: &[(String, String)], given: &str) -> Option<String> {
    let given = given.trim();
    if given.is_empty() {
        return None;
    }
    if let Some((id, _)) = people.iter().find(|(id, _)| id == given) {
        return Some(id.clone());
    }
    let lower = given.to_lowercase();
    let mut named = people
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == lower);
    match (named.next(), named.next()) {
        (Some((id, _)), None) => Some(id.clone()),
        _ => None,
    }
}

/// An open item of a bound list, as a chore that happens once.
#[derive(Debug, Clone, PartialEq)]
pub struct BringIn {
    /// The item's text, as a chore's name (control characters made spaces, at most
    /// [`crate::store::chores::MAX_NAME`] characters).
    pub name: String,
    /// Its due day, or today.
    pub day: Date,
    /// Its due time (`HH:MM`, in the household's zone), if it had one.
    pub by: Option<String>,
    /// The household's person its assignee names, if it names one.
    pub person: Option<String>,
}

/// A due as a day and a time of day in zone `tz`: a day (`2026-12-18`), a moment (RFC 3339), or a
/// time with no offset (the household's). None for anything else.
fn due_parts(due: &str, tz: &TimeZone) -> Option<(Date, Option<String>)> {
    let due = due.trim();
    if due.len() == 10 {
        return due.parse::<Date>().ok().map(|d| (d, None));
    }
    if let Ok(t) = due.parse::<jiff::Timestamp>() {
        let z = t.to_zoned(tz.clone());
        return Some((z.date(), Some(z.strftime("%H:%M").to_string())));
    }
    let dt = due.parse::<jiff::civil::DateTime>().ok()?;
    Some((dt.date(), Some(dt.strftime("%H:%M").to_string())))
}

/// What bringing in `items` (one bound list's) adds: each open item, as a chore that happens once,
/// in the list's order. Done items, and Den Dash's own chores, are left out, and so is an item with
/// no text left once tidied.
pub fn bring_in(
    items: &[Task],
    people: &[(String, String)],
    tz: &TimeZone,
    today: Date,
) -> Vec<BringIn> {
    items
        .iter()
        .filter(|i| !i.done && i.repeats.is_none())
        .filter_map(|i| {
            let name: String = i
                .text
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .chars()
                .take(crate::store::chores::MAX_NAME)
                .collect();
            let name = name.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let (day, by) = i
                .due
                .as_deref()
                .and_then(|d| due_parts(d, tz))
                .unwrap_or((today, None));
            Some(BringIn {
                name,
                day,
                by,
                person: i.assignee.as_deref().and_then(|a| match_person(people, a)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_provider_s_tasks_never_carry_what_only_den_dash_chores_have() {
        let store = Store::open_in_memory().unwrap();
        let mut data = json!({ "lists": [{ "id": "todo", "name": "To do", "items": [
            { "id": "1", "text": "Dishes", "assignee": "kit", "streak": 40, "repeats": "daily",
              "by": "07:00", "turns": { "order": ["kit", "sam"], "next": [] },
              "coins": { "amount": 1000, "unit": "ledger/coins" } }] }] });
        let mut source = json!({ "provider": "some/provider" });
        let today = jiff::civil::date(2026, 12, 14);
        merge_into(&store, today, &mut data, &mut source).unwrap();
        assert_eq!(
            data["lists"][0]["items"][0],
            json!({ "id": "1", "text": "Dishes", "assignee": "kit" })
        );
    }
    use crate::store::chores::{NewChore, Repeats};
    use jiff::civil::date;

    #[test]
    fn a_chore_day_is_a_task_with_its_day_or_time() {
        let s = Store::open_in_memory().unwrap();
        s.set_time_zone(Some("Pacific/Auckland"), "t").unwrap();
        let d = date(2026, 12, 14);
        for (name, by) in [("Feed the cat", None), ("Bins out", Some("18:30"))] {
            s.add_chore(
                &NewChore {
                    id: None,
                    name,
                    repeats: Repeats::Daily,
                    days: &[],
                    by,
                    assignee: None,
                    turns: &[],
                    coins: None,
                    paused: false,
                    since: d,
                },
                "t",
            )
            .unwrap();
        }
        let l = list(&s, d).unwrap().unwrap();
        assert_eq!(l["id"], "chores");
        assert_eq!(l["name"], "Chores");
        assert_eq!(l["items"][0]["id"], "chore-feed-the-cat-2026-12-14");
        assert_eq!(l["items"][0]["text"], "Feed the cat");
        assert_eq!(l["items"][0]["due"], "2026-12-14");
        assert_eq!(l["items"][1]["due"], "2026-12-14T18:30:00+13:00");
        // Valid for the capability's shape.
        let _: crate::capability::model::TaskList = serde_json::from_value(l).unwrap();
        assert_eq!(
            task(&s, "chores", "chore-bins-out-2026-12-14")["text"],
            "Bins out"
        );
        assert_eq!(
            task(&s, "chores", "chore-bins-out-2026-12-14")["list"],
            "chores"
        );
        assert!(task(&s, "other", "chore-bins-out-2026-12-14").is_null());
        assert!(task(&s, "chores", "chore-nope-2026-12-14").is_null());
    }

    #[test]
    fn only_done_and_undo_on_a_chore_id_run_here() {
        let p = |list: &str, item: &str| {
            json!({ "list": list, "item": item })
                .as_object()
                .unwrap()
                .clone()
        };
        let mine = p("chores", "chore-feed-the-cat-2026-12-14");
        assert!(runs_here("tasks.complete_item", &mine));
        assert!(runs_here("tasks.reopen_item", &mine));
        assert!(!runs_here("tasks.remove_item", &mine));
        assert!(!runs_here("tasks.complete_item", &p("chores", "c1")));
        assert!(!runs_here(
            "tasks.complete_item",
            &p("todo.chores", "chore-feed-the-cat-2026-12-14")
        ));
        // Any text a display or agent sends: never a panic, just not one of ours.
        for item in ["chore-éééééééééééé", "chore-日本語日本語"] {
            assert!(
                !runs_here("tasks.complete_item", &p("chores", item)),
                "{item}"
            );
        }
    }

    #[test]
    fn a_person_is_matched_by_id_or_by_name_in_any_case() {
        let people = vec![
            ("juniper".to_string(), "Juniper".to_string()),
            ("elodie".to_string(), "Élodie".to_string()),
            ("sam".to_string(), "Sam".to_string()),
            ("sam-2".to_string(), "Sam".to_string()),
        ];
        assert_eq!(match_person(&people, "juniper").as_deref(), Some("juniper"));
        assert_eq!(
            match_person(&people, " JUNIPER ").as_deref(),
            Some("juniper")
        );
        assert_eq!(match_person(&people, "élodie").as_deref(), Some("elodie"));
        // Two share the name: neither. Nobody by that name: none.
        assert_eq!(match_person(&people, "SAM"), None);
        assert_eq!(match_person(&people, "sam-2").as_deref(), Some("sam-2"));
        for nobody in ["", "Kit", "日本語"] {
            assert_eq!(match_person(&people, nobody), None, "{nobody}");
        }
    }

    #[test]
    fn a_list_s_open_items_come_in_as_once_chores() {
        let tz = TimeZone::get("Pacific/Auckland").unwrap();
        let today = date(2026, 12, 14);
        let people = vec![("juniper".to_string(), "Juniper".to_string())];
        let item = |id: &str, text: &str, done: bool, due: Option<&str>, who: Option<&str>| Task {
            id: id.into(),
            text: text.into(),
            done,
            due: due.map(str::to_string),
            assignee: who.map(str::to_string),
            repeats: None,
            by: None,
            turns: None,
            streak: None,
            coins: None,
        };
        let mut ours = item("chore-x-2026-12-14", "Ours", false, None, None);
        ours.repeats = Some("daily".into());
        let items = vec![
            item(
                "1",
                "Feed the cat",
                false,
                Some("2026-12-03"),
                Some("Juniper"),
            ),
            item("2", "Done already", true, None, None),
            item(
                "3",
                "Bins\tout",
                false,
                Some("2026-12-15T05:30:00Z"),
                Some("Kit"),
            ),
            item("4", " \n ", false, None, None),
            item("5", &"é".repeat(300), false, Some("not a date"), None),
            item("6", "Call", false, Some("2026-12-16T09:15"), None),
            ours,
        ];
        let got = bring_in(&items, &people, &tz, today);
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(
            got[0],
            BringIn {
                name: "Feed the cat".into(),
                day: date(2026, 12, 3),
                by: None,
                person: Some("juniper".into()),
            }
        );
        // A moment is the household's day and time; a name not among the people is nobody.
        assert_eq!(got[1].name, "Bins out");
        assert_eq!(got[1].day, date(2026, 12, 15));
        assert_eq!(got[1].by.as_deref(), Some("18:30"));
        assert_eq!(got[1].person, None);
        // A long name is cut on a character boundary; a due that isn't one is today.
        assert_eq!(got[2].name.chars().count(), crate::store::chores::MAX_NAME);
        assert_eq!(got[2].day, today);
        assert_eq!(
            (got[3].day, got[3].by.as_deref()),
            (date(2026, 12, 16), Some("09:15"))
        );
    }

    #[test]
    fn nothing_is_added_without_chores() {
        let s = Store::open_in_memory().unwrap();
        let mut data = Value::Null;
        let mut source = json!({ "connected": false });
        merge_into(&s, date(2026, 12, 14), &mut data, &mut source).unwrap();
        assert!(data.is_null());
        assert_eq!(source["connected"], false);
    }
}
