//! A clean-up sprint (D54, ADR 0007): everyone at Den Dash's chores at once, for some minutes. The
//! screens go to a sprint scene (a scene rule reads `sprint`), each chore ticked carries the sprint's
//! id in the log, and a ledger rule with `per = "sprint"` may propose a bonus for it.

use crate::store::sprints::Sprint;
use crate::store::{Store, StoreError};
use serde_json::{Map, Value, json};

pub const START: &str = "chores.start_sprint";
pub const STOP: &str = "chores.stop_sprint";

/// The sprint's intents: everyday, since a sprint changes nothing lasting (a clock and a scene).
pub const INTENTS: &[(&str, &[(&str, &str)])] = &[(START, &[("minutes", "number")]), (STOP, &[])];

pub fn is_intent(name: &str) -> bool {
    name == START || name == STOP
}

/// What each does, for an agent (crate::mcp).
pub fn intent_about(name: &str) -> Option<&'static str> {
    match name {
        START => Some(
            "Start a clean-up sprint of 5 to 60 minutes: the displays show everyone's open chores \
             and the time left. One at a time.",
        ),
        STOP => Some("Stop the clean-up sprint that is running."),
        _ => None,
    }
}

/// Carry one out, as `who`.
pub fn run(
    store: &Store,
    intent: &str,
    params: &Map<String, Value>,
    who: &str,
) -> Result<Value, String> {
    let fail = |e: StoreError| e.to_string();
    if intent == STOP {
        return if store.stop_sprint(who).map_err(fail)? {
            Ok(json!({ "stopped": true }))
        } else {
            Err("no sprint is running".into())
        };
    }
    let minutes = params
        .get("minutes")
        .and_then(Value::as_f64)
        .filter(|m| m.fract() == 0.0 && (0.0..=1000.0).contains(m))
        .ok_or("a sprint is a whole number of minutes")? as i64;
    let open = chores(store).map_err(fail)?;
    let open = open.iter().filter(|c| c["done"] != true).count();
    if open == 0 {
        return Err("there are no open chores for a sprint".into());
    }
    let s = store.start_sprint(minutes, open, who).map_err(fail)?;
    Ok(json!({ "sprint": s.id, "minutes": minutes }))
}

/// Den Dash's chores for today, as tasks.
fn chores(store: &Store) -> Result<Vec<Value>, StoreError> {
    let today = crate::chores::today_here(store)?;
    Ok(match crate::chores::list(store, today)? {
        Some(mut l) => match l["items"].take() {
            Value::Array(items) => items,
            _ => Vec::new(),
        },
        None => Vec::new(),
    })
}

/// What scene rules read: `sprint` (one runs, or ended in the last minute) and
/// `sprint_seconds_left` (0 when none runs).
pub fn for_rules(store: &Store) -> Result<(bool, i64), StoreError> {
    let now = store.now().as_second();
    Ok(match store.last_sprint()? {
        Some(s) if s.running(now) => (true, s.ends_at - now),
        Some(s) => (s.on_show(now), 0),
        None => (false, 0),
    })
}

/// The sprint card's data: whether one runs, when it ends, and each person's open chores and what
/// was done in it. Between sprints, the open chores.
pub fn shown(store: &Store) -> Result<Value, StoreError> {
    let now = store.now().as_second();
    let items = chores(store)?;
    let open = items.iter().filter(|c| c["done"] != true).count();
    let Some(s) = store.last_sprint()?.filter(|s| s.on_show(now)) else {
        // Between sprints: who has what to do.
        let people = columns(store, None, &items)?;
        return Ok(json!({ "state": "idle", "open": open, "done": 0, "people": people }));
    };
    let running = s.running(now);
    let people = columns(store, Some(&s), &items)?;
    let at = |t: i64| {
        jiff::Timestamp::from_second(t)
            .map(|t| t.to_string())
            .unwrap_or_default()
    };
    Ok(json!({
        "state": if running { "running" } else { "ended" },
        "id": s.id,
        "ends_at": at(s.ends_at),
        "stopped": s.end_reason.as_deref() == Some("stopped"),
        "open": open,
        "done": people.iter().filter_map(|p| p["count"].as_u64()).sum::<u64>(),
        "people": people,
    }))
}

/// A column a person: their open chores, and what they did in the sprint. Once it has ended, only
/// those who did something. Chores nobody is down for come last, under Anyone.
fn columns(store: &Store, s: Option<&Sprint>, items: &[Value]) -> Result<Vec<Value>, StoreError> {
    let now = store.now().as_second();
    let over = s.is_some_and(|s| !s.running(now));
    let ticks = match s {
        Some(s) => store.sprint_ticks(s)?,
        None => Vec::new(),
    };
    // Whose each tick is: who ticked it as themselves, else who the chore was down for.
    let done: Vec<(Option<String>, String)> = ticks
        .iter()
        .map(|(item, who)| {
            let t = crate::chores::task(store, crate::chores::LIST, item);
            let person = who
                .clone()
                .or_else(|| t["assignee"].as_str().map(str::to_string));
            (person, t["text"].as_str().unwrap_or("A chore").to_string())
        })
        .collect();
    let mut who: Vec<(Option<String>, String)> = store
        .people()?
        .into_iter()
        .map(|p| (Some(p.id), p.name))
        .collect();
    who.push((None, "Anyone".into()));
    Ok(who
        .into_iter()
        .filter_map(|(id, name)| {
            let open: Vec<Value> = items
                .iter()
                .filter(|c| !over && c["done"] != true && c["assignee"].as_str() == id.as_deref())
                .map(|c| json!({ "id": c["id"], "text": c["text"], "list": crate::chores::LIST }))
                .collect();
            let did: Vec<&str> = done
                .iter()
                .filter(|(p, _)| *p == id)
                .map(|(_, t)| t.as_str())
                .collect();
            (!open.is_empty() || !did.is_empty()).then(
                || json!({ "id": id, "name": name, "open": open, "count": did.len(), "did": did }),
            )
        })
        .collect())
}
