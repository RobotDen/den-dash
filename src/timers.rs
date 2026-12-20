//! Timers Den Dash keeps itself (`store::timers`): `timers.start` with a name and a number of
//! seconds always works, with or without a timers provider bound. Den Dash's timers are shown on
//! the timers capability beside the bound provider's (Home Assistant's timer helpers, say), so a
//! Timers card shows both and chimes when either's timer is done.
//!
//! Where each intent goes:
//! - `timers.start` starts a Den Dash timer, unless the bound provider already has a timer with
//!   that name (in any case) or id: then it starts that one, as before. A provider such as Home
//!   Assistant can only start a timer that already exists there, so "ten minutes" can't go to it.
//! - `timers.pause`, `timers.resume` and `timers.cancel` act on a Den Dash timer when the id is one of its own
//!   ([`ID_PREFIX`]), and go to the bound provider otherwise.

use crate::store::timers::{ID_PREFIX, Timer, TimerState};
use crate::store::{Store, StoreError};
use serde_json::{Map, Value, json};

/// The intent that starts a timer.
pub const START: &str = "timers.start";
const PAUSE: &str = "timers.pause";
const RESUME: &str = "timers.resume";
const CANCEL: &str = "timers.cancel";

/// Whether Den Dash carries this intent out itself rather than the bound provider.
pub fn runs_here(intent: &str, params: &Map<String, Value>) -> bool {
    match intent {
        START => true,
        PAUSE | RESUME | CANCEL => params
            .get("timer")
            .and_then(Value::as_str)
            .is_some_and(|id| id.starts_with(ID_PREFIX)),
        _ => false,
    }
}

/// Carry out a timers intent [`runs_here`] says is Den Dash's. The answer is the timer as the
/// capability shows it (`{"timer": ...}`), or `{"cancelled": id}`.
pub fn execute(
    store: &Store,
    intent: &str,
    params: &Map<String, Value>,
    who: &str,
) -> Result<Value, String> {
    let now = store.now().as_second();
    let text = |k: &str| params.get(k).and_then(Value::as_str).unwrap_or_default();
    let fail = |e: StoreError| e.to_string();
    match intent {
        START => {
            // Whole seconds, rounded up: half a second is still a timer.
            let seconds = params
                .get("seconds")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .ceil()
                .min(u64::MAX as f64) as u64;
            let t = store
                .start_timer(text("name"), seconds, now, who)
                .map_err(fail)?;
            Ok(json!({ "timer": shown(&t, now) }))
        }
        PAUSE => {
            let t = store.pause_timer(text("timer"), now).map_err(fail)?;
            Ok(json!({ "timer": shown(&t, now) }))
        }
        RESUME => {
            let t = store.resume_timer(text("timer"), now).map_err(fail)?;
            Ok(json!({ "timer": shown(&t, now) }))
        }
        CANCEL => {
            let id = text("timer");
            if store.cancel_timer(id).map_err(fail)? {
                Ok(json!({ "cancelled": id }))
            } else {
                Err("no such timer".into())
            }
        }
        _ => Err(format!("{intent} is not a timers intent")),
    }
}

/// A timer in the capability's shape at `now`.
fn shown(t: &Timer, now: i64) -> Value {
    let at = |s: i64| {
        jiff::Timestamp::from_second(s)
            .map(|t| t.to_string())
            .unwrap_or_default()
    };
    let state = t.state(now);
    let mut v = json!({
        "id": t.id,
        "name": t.name,
        "state": match state {
            TimerState::Running => "running",
            TimerState::Paused => "paused",
            TimerState::Done => "done",
        },
        "duration_seconds": t.duration_seconds,
    });
    match (state, t.ends_at, t.remaining_seconds) {
        (TimerState::Paused, _, Some(left)) => v["remaining_seconds"] = json!(left),
        (TimerState::Running, Some(e), _) => {
            v["ends_at"] = json!(at(e));
            v["remaining_seconds"] = json!(e - now);
        }
        (_, Some(e), _) => v["ends_at"] = json!(at(e)),
        _ => {}
    }
    v
}

/// Den Dash's timers at `now`, in the capability's shape.
pub fn shown_all(store: &Store, now: jiff::Timestamp) -> Result<Vec<Value>, StoreError> {
    let now = now.as_second();
    Ok(store.timers(now)?.iter().map(|t| shown(t, now)).collect())
}

/// Add Den Dash's timers to a timers card's data and `source`: after the bound provider's, or on
/// their own with nothing bound. They are always there, so the card counts as connected; a
/// provider's problem still shows.
pub fn merge_into(
    store: &Store,
    now: jiff::Timestamp,
    data: &mut Value,
    source: &mut Value,
) -> Result<(), StoreError> {
    let own = shown_all(store, now)?;
    if !data.is_object() {
        *data = json!({ "timers": [] });
    }
    match data.get_mut("timers").and_then(Value::as_array_mut) {
        Some(list) => list.extend(own),
        None => data["timers"] = Value::Array(own),
    }
    if let Some(s) = source.as_object_mut() {
        s.insert("connected".into(), true.into());
        if !s.contains_key("provider") {
            s.insert("provider".into(), "den-dash/timers".into());
            s.insert("label".into(), "Den Dash timers".into());
        }
    }
    Ok(())
}
