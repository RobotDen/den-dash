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
//! - **What only Den Dash's chores have.** Each also says how it `repeats` (`weekly: tue, fri`),
//!   its time (`by`), for a chore with turns its `turns` (the order and whose the next few due
//!   days are), the assignee's `streak` (see [`Store::chore_streak`]), and its `coins` when it
//!   has some. A bound provider's items never have them.
//! - **Coins.** A chore with coins, ticked off, proposes `ledger.post` for the day's person, in
//!   the chore's unit and amount ([`Coins`], a ledger rule source in the core). It waits for an
//!   adult like any posting, and an undo on the wall withdraws it. An unassigned chore earns
//!   nothing. The Chore coins pack's flat rule gives way on these chores.

use crate::capability::model::{Task, TaskCoins, TaskTurn, TaskTurns};
use crate::ledger::{MAX_MEMO, Proposed, RuleSource};
use crate::store::chores::{Chore, ChoreDay, DayState, parse_task_id, task_id};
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

/// Today in the household's zone, and the zone.
fn today(store: &Store) -> Result<(TimeZone, Date, i64), StoreError> {
    let tz = crate::zone::household(store)?.tz;
    let now = jiff::Timestamp::now();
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
    let due = match c.by.as_deref().and_then(|by| {
        let t: jiff::civil::Time = format!("{by}:00").parse().ok()?;
        d.day.to_datetime(t).to_zoned(tz.clone()).ok()
    }) {
        Some(z) => z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        None => d.day.to_string(),
    };
    let turns = if c.has_turns() && !c.paused {
        let next = store
            .chore_ahead(&c.id, today)?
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
    let streak = match &d.assignee {
        Some(p) => Some(store.chore_streak(&c.id, p, today)?),
        None => None,
    };
    let coins = c.coins.as_ref().map(|k| TaskCoins {
        amount: k.amount,
        unit: k.unit.clone(),
    });
    Ok(Task {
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
    })
}

/// Den Dash's chores list on `today` (after the day's rollover), or none while the household keeps
/// no chore.
pub fn list(store: &Store, today: Date) -> Result<Option<Value>, StoreError> {
    if !store.has_chores()? {
        return Ok(None);
    }
    let tz = crate::zone::household(store)?.tz;
    let items: Vec<Task> = store
        .chore_days(today)?
        .iter()
        .map(|(c, d)| shown(store, c, d, &tz, today))
        .collect::<Result<_, _>>()?;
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
/// a chore without coins and an unassigned one propose nothing.
///
/// A Den Dash chore is told by its event (no binding; list [`LIST`] and one of its chores' ids)
/// and by its task, which has `repeats`: a bound list's task never does ([`strip_own`]).
pub struct Coins;

impl RuleSource for Coins {
    fn postings(&self, event: &Value, task: &Value) -> Vec<Proposed> {
        let ours = event["action"] == "intent.executed"
            && event["subject"] == COMPLETE
            && event["detail"]["binding"].is_null()
            && event["detail"]["params"]
                .as_object()
                .is_some_and(|p| named(p).is_some())
            && task["list"] == LIST
            && task["repeats"].is_string();
        if !ours {
            return Vec::new();
        }
        let (Some(person), Some(amount), Some(unit)) = (
            task["assignee"].as_str(),
            task["coins"]["amount"].as_i64(),
            task["coins"]["unit"].as_str(),
        ) else {
            return Vec::new();
        };
        if !(1..=crate::pack::ledger::MAX_AMOUNT).contains(&amount) {
            return Vec::new();
        }
        let name = task["text"].as_str().unwrap_or_default();
        vec![Proposed {
            rule: COINS_RULE.into(),
            person: person.into(),
            unit: unit.into(),
            amount,
            memo: format!("Chore: {name}").chars().take(MAX_MEMO).collect(),
        }]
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
    fn nothing_is_added_without_chores() {
        let s = Store::open_in_memory().unwrap();
        let mut data = Value::Null;
        let mut source = json!({ "connected": false });
        merge_into(&s, date(2026, 12, 14), &mut data, &mut source).unwrap();
        assert!(data.is_null());
        assert_eq!(source["connected"], false);
    }
}
