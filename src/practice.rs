//! Practice at the wall (D55, ADR 0008): today's items for the person a screen is unlocked as, with
//! their own PIN (D49). Den Dash keeps the decks itself ([`crate::store::practice`]). Only that person,
//! at that screen, says whether they knew one: never an agent, whatever it was granted.

use crate::store::{Store, StoreError};
use serde_json::{Map, Value, json};

pub const REVIEW: &str = "practice.review";
pub const UNDO: &str = "practice.undo";

pub const INTENTS: &[(&str, &[(&str, &str)])] = &[
    (
        REVIEW,
        &[("deck", "id"), ("item", "id"), ("knew", "yes or no")],
    ),
    (UNDO, &[("deck", "id"), ("item", "id")]),
];

pub fn is_intent(name: &str) -> bool {
    name == REVIEW || name == UNDO
}

/// Carry one out for the person unlocked `at` a display. A refusal is in fixed words.
pub fn run(
    store: &Store,
    name: &str,
    params: &Map<String, Value>,
    at: Option<(&str, &str)>,
) -> Result<Result<Value, String>, StoreError> {
    let Some((display, person)) = at else {
        return Ok(Err("unlock this screen as yourself to practise".into()));
    };
    let text = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default();
    let (Ok(deck), Ok(item)) = (text("deck").parse(), text("item").parse()) else {
        return Ok(Err("that isn't one of yours for today".into()));
    };
    let r = if name == REVIEW {
        let today = crate::chores::today_here(store)?;
        store.review(deck, item, text("knew") == "yes", person, display, today)
    } else {
        store.undo_review(deck, item, person, display)
    };
    match r {
        Ok(()) => Ok(Ok(Value::Null)),
        Err(StoreError::Invalid(e)) => Ok(Err(e)),
        Err(e) => Err(e),
    }
}

/// The practice card's data for `viewer`, the person this screen is unlocked as: their next item, on
/// the card's deck, or on any deck of theirs. For anyone else only that it is locked: no deck's name,
/// no words and no counts.
pub fn shown(store: &Store, only: Option<i64>, viewer: Option<&str>) -> Result<Value, StoreError> {
    let Some(person) = viewer else {
        return Ok(json!({ "state": "locked" }));
    };
    let decks = store.decks()?;
    let mine = decks
        .iter()
        .filter(|d| only.is_none_or(|o| o == d.id) && d.is_for(person));
    let today = crate::chores::today_here(store)?;
    let (mut done, mut left, mut next, mut any) = (0, 0, None, false);
    for d in mine {
        any = true;
        let day = store.practice_day(d, person, today)?;
        done += day.done;
        left += day.left.len();
        if next.is_none()
            && let Some(i) = day
                .left
                .first()
                .and_then(|id| d.items.iter().find(|i| i.id == *id))
        {
            next = Some((d, i));
        }
    }
    let state = match (&next, any) {
        (Some(_), _) => "ask",
        (None, true) => "done",
        (None, false) => "none",
    };
    let mut v = json!({ "state": state, "done": done, "of": done + left });
    if let Some((d, i)) = next {
        v["deck"] = json!({ "id": d.id, "name": d.name });
        v["item"] = json!({ "id": i.id, "text": i.card.text });
        for (k, s) in [("prompt", &i.card.prompt), ("source", &i.card.source)] {
            if let Some(s) = s {
                v["item"][k] = s.as_str().into();
            }
        }
    }
    Ok(v)
}
