//! The notes' intents (D53, ADR 0006): drawing on a sketch card, and short typed notes to one
//! person. Den Dash keeps both itself ([`crate::store::notes`]), so there is nothing to bind.
//!
//! - **Drawing** (`notes.sketch_stroke`, `notes.sketch_clear`, `notes.sketch_undo`) is a paired
//!   screen's alone, on its own display's cards, and an everyday tap: a locked screen draws if its
//!   display lets everyday taps work (D59).
//! - **A typed note** (`notes.write`) needs the screen unlocked, as a person or with the display's
//!   PIN; an agent may only propose one ([`crate::intent::is_sensitive_for`]).
//! - **Dismissing one** (`notes.dismiss`) is its recipient's, its writer's or an adult's.

use crate::store::notes::Stroke;
use crate::store::{DisplayView, Store, StoreError};
use serde_json::{Map, Value};

pub const STROKE: &str = "notes.sketch_stroke";
pub const CLEAR: &str = "notes.sketch_clear";
pub const UNDO_CLEAR: &str = "notes.sketch_undo";
pub const WRITE: &str = "notes.write";
pub const DISMISS: &str = "notes.dismiss";
pub const UNDISMISS: &str = "notes.undismiss";

/// The intents and their parameters. All are everyday; `notes.write` is sensitive for an agent.
pub const INTENTS: &[(&str, &[(&str, &str)])] = &[
    (STROKE, &[("sketch", "id"), ("stroke", "stroke")]),
    (CLEAR, &[("sketch", "id")]),
    (UNDO_CLEAR, &[("sketch", "id")]),
    (
        WRITE,
        &[("to", "id"), ("text", "text"), ("private", "yes or no?")],
    ),
    (DISMISS, &[("note", "id")]),
    (UNDISMISS, &[("note", "id")]),
];

pub fn is_intent(name: &str) -> bool {
    INTENTS.iter().any(|(n, _)| *n == name)
}

/// Whether only a paired screen may ask for it: everything but writing a note.
pub fn screen_only(name: &str) -> bool {
    is_intent(name) && name != WRITE
}

/// Whether a screen in safe mode must be unlocked for it, whatever its display lets everyday taps
/// do: writing says who wrote it, and dismissing depends on who asks.
pub fn needs_unlock(name: &str) -> bool {
    name == WRITE || name == DISMISS
}

/// Whether display `d` shows typed notes (D53): as an adult chose, else not where guests see it.
pub fn shown_on(d: &DisplayView) -> bool {
    d.show_notes
        .unwrap_or_else(|| !d.audience.see.contains(&crate::fixture::Role::Guest))
}

fn text<'a>(params: &'a Map<String, Value>, k: &str) -> &'a str {
    params.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// Check a note before it is written or proposed, so whoever asks hears at once (in fixed words:
/// a denial is logged).
pub fn check(
    store: &Store,
    name: &str,
    params: &Map<String, Value>,
) -> Result<Result<(), String>, StoreError> {
    if name != WRITE {
        return Ok(Ok(()));
    }
    if let Err(e) = crate::store::notes::check_text(text(params, "text")) {
        return Ok(Err(e));
    }
    Ok(match store.person(text(params, "to"))? {
        Some(p) if p.role != "service" => Ok(()),
        _ => Err("choose who the note is for".into()),
    })
}

/// Who a request came from, as a note keeps it: `person:<id>`, `display:<id>` or `admin`, from the
/// log's name for them (`person:<id> (at display:<id>)`, `person:<id> (token <t>)`).
fn writer(who: &str) -> &str {
    who.split_once(" (").map_or(who, |(w, _)| w)
}

/// Carry out a notes intent for `who`: `at` the display and the person it is unlocked as, if so.
/// A refusal is in fixed words, safe for the log.
pub fn run(
    store: &Store,
    name: &str,
    params: &Map<String, Value>,
    who: &str,
    at: Option<(&str, &str)>,
    proposal: Option<&str>,
) -> Result<Result<Value, String>, StoreError> {
    match execute(store, name, params, who, at, proposal) {
        Ok(v) => Ok(Ok(v)),
        Err(StoreError::Invalid(e)) => Ok(Err(e)),
        Err(e) => Err(e),
    }
}

fn execute(
    store: &Store,
    name: &str,
    params: &Map<String, Value>,
    who: &str,
    at: Option<(&str, &str)>,
    proposal: Option<&str>,
) -> Result<Value, StoreError> {
    let refused = |m: &str| StoreError::Invalid(m.into());
    if name == WRITE {
        // A proposed note is from whoever proposed it, not from the adult who said yes.
        let by = match proposal {
            Some(p) => store
                .proposal(p)?
                .map(|p| p.proposed_by)
                .unwrap_or_else(|| who.to_string()),
            None => who.to_string(),
        };
        let private = text(params, "private") == "yes";
        let id = store.write_note(
            text(params, "to"),
            writer(&by),
            text(params, "text"),
            private,
            who,
        )?;
        return Ok(serde_json::json!({ "note": id }));
    }
    let Some(display) = at.map(|(d, _)| d).or_else(|| who.strip_prefix("display:")) else {
        return Err(refused("only a paired screen does that"));
    };
    let sketch = text(params, "sketch");
    let note = || {
        text(params, "note")
            .parse::<i64>()
            .map_err(|_| refused("that note isn't there any more"))
    };
    match name {
        STROKE => {
            let s = Stroke::read(params.get("stroke").unwrap_or(&Value::Null))
                .map_err(StoreError::Invalid)?;
            store.add_stroke(display, sketch, &s)?;
        }
        CLEAR => store.clear_sketch(display, sketch)?,
        UNDO_CLEAR => store.undo_clear(display, sketch)?,
        DISMISS => {
            let id = note()?;
            let gone = || refused("that note isn't there any more");
            let n = store.note(id)?.ok_or_else(gone)?;
            // Only a note this display shows.
            let d = store.display(display)?.ok_or_else(gone)?;
            let to_role = store.person(&n.to)?.map(|p| p.role);
            if !shown_on(&d)
                || !d
                    .audience
                    .see
                    .iter()
                    .any(|r| Some(r.as_str()) == to_role.as_deref())
            {
                return Err(gone());
            }
            // Unlocked with the display's PIN, it is an adult's; as a person, theirs to judge.
            if let Some((_, person)) = at {
                let adult = store.person(person)?.is_some_and(|p| p.role == "adult");
                if !adult && person != n.to && n.from != format!("person:{person}") {
                    return Err(refused(
                        "only who it is for, who wrote it or an adult dismisses a note",
                    ));
                }
            }
            store.dismiss_note(id, Some(display), who)?;
        }
        UNDISMISS => store.undismiss_note(note()?, display)?,
        _ => return Err(refused("no such intent")),
    }
    Ok(Value::Null)
}
