//! Den Dash's iCal integration, as a component: the host fetches the feeds an admin bound and hands
//! their text to this component, which turns them into the calendar capability's data. It never
//! reaches the network, files or secrets, and everything it reads is treated as hostile: see the
//! limits in [ics], [expand] and [calendar].
//!
//! Input (JSON):
//!   { "op": "fetched", "now": RFC 3339,
//!     "settings": { "time_zone": IANA name (default UTC), "days": 1..=366 (default 30) },
//!     "responses": [ { "setting", "index", "status", "body" } | { "setting", "index", "error" } ] }
//! Output: { "data": { "calendar": { "calendars", "events" } } } or { "error": text }.
//! Any other op answers {} (nothing to add): this integration only polls.

pub mod calendar;
pub mod expand;
pub mod ics;
pub mod zone;

use serde_json::{Value, json};

/// Handle one call.
pub fn handle(input: &str) -> String {
    let out = match serde_json::from_str::<Value>(input) {
        Ok(v) => match v["op"].as_str() {
            Some("fetched") => fetched(&v).unwrap_or_else(|e| json!({ "error": cut(&e) })),
            Some(_) => json!({}),
            None => json!({ "error": "no op" }),
        },
        Err(_) => json!({ "error": "the input is not JSON" }),
    };
    out.to_string()
}

fn cut(s: &str) -> String {
    s.chars().take(300).collect()
}

fn fetched(v: &Value) -> Result<Value, String> {
    let now: jiff::Timestamp = v["now"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or("now is not an RFC 3339 time")?;
    let s = &v["settings"];
    let zone_name = s["time_zone"]
        .as_str()
        .map(str::trim)
        .filter(|z| !z.is_empty())
        .unwrap_or("UTC");
    let zone = zone::Zone::named(zone_name)
        .ok_or_else(|| format!("{zone_name} is not a time zone name (like Europe/Berlin)"))?;
    let days = s["days"].as_f64().unwrap_or(30.0).clamp(1.0, 366.0) as u32;
    let window = calendar::Window::new(zone, now, days);

    let mut responses: Vec<&Value> = v["responses"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    responses.sort_by_key(|r| {
        (
            r["setting"].as_str().unwrap_or("").to_string(),
            r["index"].as_u64().unwrap_or(0),
        )
    });
    if responses.is_empty() {
        return Err("no feed address is set".into());
    }
    let mut calendars = Vec::new();
    let mut events = calendar::Collector::default();
    let mut failed = Vec::new();
    let mut partial = Vec::new();
    // The call's budget, shared equally by its feeds, so one feed can't starve the others.
    let share = expand::CALL_STEPS / responses.len().max(1) as u32;
    for (n, r) in responses.iter().enumerate() {
        let n = n + 1;
        let id = format!("feed-{n}");
        let body = match (r["status"].as_u64(), r["body"].as_str()) {
            (Some(200), Some(b)) => b,
            (Some(status), _) => {
                failed.push(format!("feed {n}: HTTP {status}"));
                continue;
            }
            _ => {
                failed.push(format!(
                    "feed {n}: {}",
                    r["error"].as_str().unwrap_or("not fetched")
                ));
                continue;
            }
        };
        expand::set_budget(share);
        match calendar::feed(body, &id, &format!("Calendar {n}"), &window, &mut events) {
            Ok(name) => calendars.push(json!({ "id": id, "name": name })),
            Err(e) => failed.push(format!("feed {n}: {e}")),
        }
        if expand::take_cut_short() {
            partial.push(n.to_string());
        }
    }
    // All or nothing: a feed that fails this time must not make its events vanish from the board.
    // The host keeps the last good data, marked stale, and shows this error.
    if !failed.is_empty() {
        return Err(failed.join("; "));
    }
    let events = events.into_sorted();
    let mut out = json!({ "data": { "calendar": { "calendars": calendars, "events": events } } });
    // Data that a limit cut short is still shown, with a note: the card marks it stale rather
    // than show a calendar that silently lacks events.
    if !partial.is_empty() {
        out["error"] = json!(format!(
            "feed {}: some repeating events were too complex to show in full",
            partial.join(", ")
        ));
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
mod guest {
    wit_bindgen::generate!({ world: "integration", path: "wit" });

    struct Ical;

    impl Guest for Ical {
        fn render(input: String) -> String {
            super::handle(&input)
        }
    }

    export!(Ical);
}
