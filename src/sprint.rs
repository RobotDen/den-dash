//! A clean-up sprint (D54, ADR 0007): everyone at Den Dash's chores at once, for some minutes. The
//! screens go to a sprint scene (a scene rule reads `sprint`), each chore ticked carries the sprint's
//! id in the log, and a ledger rule with `per = "sprint"` may propose a bonus for it.

//!
//! The house joins in where an adult chose so on Settings → Sprint: fixed phrases on the speakers
//! picked, music, and light scenes ([`run_house`]). Each is held to what whoever started the sprint
//! may do at that moment.

use crate::intent::{self, Actor, Executor, Outcome, Request};
use crate::pack::Registry;
use crate::store::sprints::{RESULT_SECS, Sprint, Target};
use crate::store::{Store, StoreError};
use serde::{Deserialize, Serialize};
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

/// Carry one out, as `who`; `actor` is who that is, for what the house does later in the sprint.
pub fn run(
    store: &Store,
    intent: &str,
    params: &Map<String, Value>,
    who: &str,
    actor: Option<&Actor>,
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
    let by = actor
        .map(|a| serde_json::to_string(&Starter::from(a)))
        .transpose()
        .map_err(|e| e.to_string())?;
    let s = store
        .start_sprint(minutes, open, by.as_deref(), who)
        .map_err(fail)?;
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

/// Who started a sprint, as kept with it (never read back from a log name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Starter {
    Admin,
    Person {
        person: String,
    },
    Display {
        display: String,
    },
    AtDisplay {
        display: String,
        person: String,
    },
    Service {
        person: String,
        token: String,
        #[serde(rename = "for")]
        for_person: Option<String>,
    },
}

impl From<&Actor> for Starter {
    fn from(a: &Actor) -> Self {
        match a.clone() {
            Actor::Admin => Self::Admin,
            Actor::Person(person) => Self::Person { person },
            Actor::Display(display) => Self::Display { display },
            Actor::AtDisplay { display, person } => Self::AtDisplay { display, person },
            Actor::Service {
                person,
                token,
                for_person,
            } => Self::Service {
                person,
                token,
                for_person,
            },
        }
    }
}

impl From<Starter> for Actor {
    fn from(s: Starter) -> Self {
        match s {
            Starter::Admin => Self::Admin,
            Starter::Person { person } => Self::Person(person),
            Starter::Display { display } => Self::Display(display),
            Starter::AtDisplay { display, person } => Self::AtDisplay { display, person },
            Starter::Service {
                person,
                token,
                for_person,
            } => Self::Service {
                person,
                token,
                for_person,
            },
        }
    }
}

/// A moment of a sprint the house marks, by its bit in `sprints.marked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moment {
    Start = 1,
    FiveLeft = 2,
    OneLeft = 4,
    End = 8,
}

/// The moment sprint `s` is in at `now`, if the house marks one. Each has a window, so a server that
/// was down then stays quiet instead of saying it late: a minute after the start and after the end,
/// and half a minute for the time left. A 5-minute sprint's start says its five minutes already.
fn moment(s: &Sprint, now: i64) -> Option<Moment> {
    if let Some(ended) = s.ended_at {
        return (s.end_reason.as_deref() != Some("restored") && now - ended < RESULT_SECS)
            .then_some(Moment::End);
    }
    let left = s.ends_at - now;
    match left {
        31..=60 => Some(Moment::OneLeft),
        271..=300 if s.ends_at - s.started_at > 300 => Some(Moment::FiveLeft),
        1.. if now - s.started_at < 60 => Some(Moment::Start),
        _ => None,
    }
}

/// What is said at a moment: Den Dash's own words, with only the minutes filled in.
fn phrase(s: &Sprint, m: Moment) -> String {
    match m {
        Moment::Start => format!(
            "A {} minute clean-up sprint starts now.",
            (s.ends_at - s.started_at) / 60
        ),
        Moment::FiveLeft => "Five minutes left in the clean-up sprint.".into(),
        Moment::OneLeft => "One minute left in the clean-up sprint.".into(),
        Moment::End if s.end_reason.as_deref() == Some("stopped") => {
            "The clean-up sprint has stopped.".into()
        }
        Moment::End => "Time's up. The clean-up sprint is done. Well done, everyone.".into(),
    }
}

/// What Settings → Sprint says to try the speakers.
pub const TRY: &str = "This is where clean-up sprints are announced.";

/// End a sprint whose time is up, and have the house mark the moment it is in, once: called every
/// second by the server's loop. A failure is logged and never tried again, and the sprint goes on.
pub fn run_house(store: &Store, reg: &Registry, exec: &dyn Executor) -> Result<(), StoreError> {
    store.end_due_sprint()?;
    let now = store.now().as_second();
    let Some(s) = store.last_sprint()? else {
        return Ok(());
    };
    let Some(m) = moment(&s, now).filter(|m| s.marked & *m as i64 == 0) else {
        return Ok(());
    };
    if !store.mark_sprint(s.id, m as i64)? {
        return Ok(());
    }
    let house = store.sprint_house()?;
    let Some(actor) = s
        .started_by
        .as_deref()
        .and_then(|j| serde_json::from_str::<Starter>(j).ok())
        .map(Actor::from)
    else {
        return Ok(());
    };
    // Whoever started it may still start one: else (their grant, their token or they themselves are
    // gone) the house stays as it is.
    let still = intent::allowed(store, &actor, START)? && live(store, &actor)?;
    let note = |effect: &str, action: &str, reason: &str| {
        store.log(
            "den-dash",
            action,
            effect,
            &json!({ "sprint": s.id, "reason": reason }),
        )
    };
    let act = |effect: &str, name: &str, t: &Target, params: Value| -> Result<(), StoreError> {
        let Some(i) = intent::find(name) else {
            return Ok(());
        };
        if !still || !intent::allowed(store, &actor, name)? {
            return note(effect, "sprint.effect_skipped", "not granted");
        }
        // Never a proposal: an adult's yes would come after the moment has passed.
        if intent::is_sensitive_for(store, &i, &actor)? {
            return note(effect, "sprint.effect_skipped", "needs an adult");
        }
        let r = Request {
            actor: &actor,
            intent: name,
            binding: Some(&t.binding),
            params: params.as_object().cloned().unwrap_or_default(),
        };
        match intent::request(store, reg, exec, r)? {
            Outcome::Executed { .. } => Ok(()),
            // The intent's own event says why.
            _ => note(effect, "sprint.effect_failed", "not carried out"),
        }
    };
    let scene = match m {
        Moment::Start => house.start_scene.as_ref().map(|t| ("start-scene", t)),
        Moment::End => house.end_scene.as_ref().map(|t| ("end-scene", t)),
        _ => None,
    };
    // At the end the music stops first, so the words are heard.
    if let (Moment::End, Some(p), Some(_)) = (m, &house.player, &house.item) {
        act(
            "music-off",
            "media_player.pause",
            p,
            json!({ "player": p.id }),
        )?;
    }
    if let Some((effect, t)) = scene {
        act(effect, "lights.activate_scene", t, json!({ "scene": t.id }))?;
    }
    if !house.speakers.is_empty() && !still {
        note("announce", "sprint.effect_skipped", "not granted")?;
    } else {
        let words = phrase(&s, m);
        for t in &house.speakers {
            if let Err(why) = say(store, reg, exec, t, &words)? {
                tracing::warn!("sprint: {}: {why}", t.binding);
                note("announce", "sprint.effect_failed", "not carried out")?;
            }
        }
    }
    if let (Moment::Start, Some(p), Some(item)) = (m, &house.player, &house.item) {
        act(
            "music-on",
            "media_player.play_item",
            p,
            json!({ "player": p.id, "item": item.id }),
        )?;
    }
    Ok(())
}

/// Whether an agent's token is still live; anyone else has none.
fn live(store: &Store, actor: &Actor) -> Result<bool, StoreError> {
    let Actor::Service { token, .. } = actor else {
        return Ok(true);
    };
    Ok(store
        .agent_tokens()?
        .iter()
        .any(|t| t.id == *token && t.revoked_at.is_none()))
}

/// Say `words` on one speaker.
pub fn say(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    to: &Target,
    words: &str,
) -> Result<Result<(), String>, StoreError> {
    let bound = store
        .binding(&to.binding)?
        .filter(|b| b.capability == crate::capability::Capability::Voice);
    Ok(match bound {
        Some(b) => intent::announce(reg, exec, &b, &to.id, words),
        None => Err("its voice satellites aren't bound any more".into()),
    })
}
