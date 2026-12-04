//! The MQTT status integration, as a component. The host holds a read-only subscription to the
//! admin's topics on a broker (`connection = { kind = "mqtt" }`) and hands each message here; this
//! component keeps the latest message per topic and answers with a status list. It never reaches
//! the network, files or secrets, and it can't publish: the host sends nothing it answers with.
//!
//! Each topic is one item, in a group named after the topic's first level. A message's payload is
//! either:
//! - a JSON object: `{ "state", "name"?, "detail"?, "group"?, "progress"? }`, all optional;
//! - or plain text: a state word (`ok`, `up`, `failed`, `running`, `offline`, ...), or anything
//!   else, shown as the detail of an item in the `unknown` state.
//!
//! An empty payload (a cleared retained message) removes the topic's item.
//!
//! Input (JSON): { "op": "open" | "message" | "messages" | "closed", "text"?, "texts"?, "now", "state" }
//! Output: { "data": { "status": { "groups", "items" } }, "state" } or { "error": text }.

#[cfg(target_arch = "wasm32")]
mod component;

use serde_json::{Map, Value, json};

/// The most topics kept. The host allows 500 items; a broker's topics past this are left out.
pub const MAX_ITEMS: usize = 200;
/// The most groups; items past them go into one "other" group.
pub const MAX_GROUPS: usize = 40;
const MAX_NAME: usize = 80;
const MAX_DETAIL: usize = 200;

/// Handle one call.
pub fn handle(input: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(input) else {
        return json!({ "error": "the input is not JSON" }).to_string();
    };
    let now = v["now"].as_str().unwrap_or("");
    let mut items: Map<String, Value> =
        v["state"]["items"].as_object().cloned().unwrap_or_default();
    let mut full = false;
    match v["op"].as_str() {
        Some("message") => {
            if let Some(t) = v["text"].as_str() {
                full |= apply(&mut items, t, now);
            }
        }
        Some("messages") => {
            for t in v["texts"].as_array().into_iter().flatten() {
                if let Some(t) = t.as_str() {
                    full |= apply(&mut items, t, now);
                }
            }
        }
        Some("open") => {}
        // Closed: the host keeps the last data, marked stale.
        Some(_) => return json!({}).to_string(),
        None => return json!({ "error": "no op" }).to_string(),
    }
    let mut out = json!({
        "data": { "status": status(&items) },
        "state": { "items": items },
    });
    if full {
        out["error"] = json!(format!(
            "more than {MAX_ITEMS} topics: narrow the topic filters; the rest are not shown"
        ));
    }
    out.to_string()
}

/// Take one message (`{"topic", "payload"}`) into `items`. True when a new topic was left out
/// because the list is full.
fn apply(items: &mut Map<String, Value>, text: &str, now: &str) -> bool {
    let Ok(m) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    let (Some(topic), Some(payload)) = (m["topic"].as_str(), m["payload"].as_str()) else {
        return false;
    };
    let payload = payload.trim();
    if topic.is_empty() {
        return false;
    }
    if payload.is_empty() {
        items.remove(&id_of(topic));
        return false;
    }
    let id = id_of(topic);
    if !items.contains_key(&id) && items.len() >= MAX_ITEMS {
        return true;
    }
    let mut item = read(topic, payload);
    let previous = items.get(&id);
    let since = match previous {
        Some(p) if p["state"] == item["state"] => p["since"].clone(),
        _ if !now.is_empty() => json!(now),
        _ => Value::Null,
    };
    if !since.is_null() {
        item["since"] = since;
    }
    items.insert(id, item);
    false
}

/// One item from a topic and its (non-empty) payload.
fn read(topic: &str, payload: &str) -> Value {
    let levels: Vec<&str> = topic.split('/').filter(|l| !l.is_empty()).collect();
    let mut name = levels.last().copied().unwrap_or(topic).to_string();
    let mut group = levels.first().copied().unwrap_or(topic).to_string();
    let mut detail = None;
    let mut progress = None;
    let state = match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(o)) => {
            // Printable text only; an empty field is as good as none.
            let word = |k: &str| {
                o.get(k)
                    .and_then(Value::as_str)
                    .map(|s| cut(s, MAX_DETAIL).trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            if let Some(n) = word("name") {
                name = n;
            }
            if let Some(g) = word("group") {
                group = g;
            }
            detail = word("detail");
            progress = o
                .get("progress")
                .and_then(Value::as_f64)
                .filter(|p| (0.0..=100.0).contains(p))
                .map(|p| p.round() as u8);
            word("state")
                .or_else(|| word("status"))
                .map_or("unknown", |w| state_of(&w))
        }
        _ => {
            let word = payload.trim_matches('"');
            match state_of(word) {
                "unknown" => {
                    detail = Some(word.to_string());
                    "unknown"
                }
                s => s,
            }
        }
    };
    // A topic level can be all control characters too: never an empty name.
    let or_topic = |s: &str| {
        let c = cut(s, MAX_NAME);
        if c.trim().is_empty() {
            cut(topic, MAX_NAME)
        } else {
            c
        }
    };
    let mut item = json!({
        "name": or_topic(&name),
        "group": or_topic(&group),
        "state": state,
    });
    if let Some(d) = detail
        .map(|d| cut(&d, MAX_DETAIL))
        .filter(|d| !d.trim().is_empty())
    {
        item["detail"] = json!(d.trim());
    }
    if let Some(p) = progress {
        item["progress"] = json!(p);
    }
    item
}

/// A status word from what devices and scripts commonly publish.
fn state_of(word: &str) -> &'static str {
    match word.trim().to_ascii_lowercase().as_str() {
        "ok" | "up" | "online" | "healthy" | "green" | "pass" | "passing" | "passed"
        | "success" | "true" | "on" | "1" => "ok",
        "warning" | "warn" | "degraded" | "yellow" | "amber" => "warning",
        "failing" | "fail" | "failed" | "failure" | "error" | "critical" | "red" | "broken" => {
            "failing"
        }
        "running" | "busy" | "active" | "working" | "in_progress" | "in progress" | "started" => {
            "running"
        }
        "idle" | "waiting" | "ready" | "stopped" | "done" | "finished" => "idle",
        "offline" | "down" | "unreachable" | "lost" | "off" | "false" | "0" => "offline",
        _ => "unknown",
    }
}

/// The status list: items sorted by topic, groups in the order they first appear.
fn status(items: &Map<String, Value>) -> Value {
    let mut groups: Vec<String> = Vec::new();
    let mut out = Vec::with_capacity(items.len());
    for (id, item) in items {
        let mut g = item["group"].as_str().unwrap_or("other").to_string();
        if !groups.contains(&g) {
            if groups.len() < MAX_GROUPS {
                groups.push(g.clone());
            } else {
                g = "other".into();
                if !groups.contains(&g) {
                    groups.push(g.clone());
                }
            }
        }
        let mut i = item.clone();
        i["id"] = json!(id);
        i["group"] = json!(short_id(&g));
        out.push(i);
    }
    json!({
        "groups": groups
            .iter()
            .map(|g| json!({ "id": short_id(g), "name": g }))
            .collect::<Vec<_>>(),
        "items": out,
    })
}

/// The host takes ids of at most 200 bytes.
const MAX_ID_BYTES: usize = 200;

/// An item's id: its topic, or for a topic too long to be an id, the topic cut at a character
/// boundary with a hash of the whole topic after it (stable, so the item keeps its id). The state
/// is keyed by it too, so it stays small whatever topics a broker has.
fn id_of(topic: &str) -> String {
    short_id(topic)
}

/// `text` if it fits as an id, else its first characters and a hash of all of it.
fn short_id(text: &str) -> String {
    if !text.is_empty() && text.len() <= MAX_ID_BYTES {
        return text.to_string();
    }
    let mut end = MAX_ID_BYTES - 17;
    while !text.is_char_boundary(end.min(text.len())) {
        end -= 1;
    }
    let head = &text[..end.min(text.len())];
    format!("{head}~{:016x}", fnv1a(text))
}

/// FNV-1a, 64 bits: stable across builds and platforms, no dependency.
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn cut(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}
