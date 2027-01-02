//! Home Assistant for Den Dash: the integration's logic, run by Den Dash's component host.
//!
//! The host owns the WebSocket to Home Assistant (a component can't hold a connection) and calls
//! this with one JSON object per event. It sends the access token itself as the first message, so
//! the token never reaches this code. Everything here is a pure function of its input:
//!
//! | `op` | Input | Output |
//! |---|---|---|
//! | `open` | the socket is up | `state` (fresh) |
//! | `message` | `text`: one frame from Home Assistant | `state`, `send` (frames to write), `data` |
//! | `closed` | the socket dropped | `state` |
//! | `read` | `capability` | `data` |
//! | `act` | `intent`, `params` | `send`, or `error` |
//!
//! Every input carries `now` (RFC 3339) and `state` (what this returned last time, or null).
//! `data` maps capability ids to their Den Dash shapes; the host checks each before a card sees it.

use serde_json::{Map, Value, json};

#[cfg(target_arch = "wasm32")]
mod component;

/// The capabilities this integration provides.
pub const PROVIDES: [&str; 8] = [
    "weather", "lights", "sensors", "presence", "tasks", "timers", "voice", "calendar",
];

/// How far ahead a calendar's events are read.
const EVENT_DAYS: u64 = 14;
/// The most events kept for one calendar.
const MAX_EVENTS: usize = 100;
/// The most notify services kept (D66: where Den Dash's one line to the operator can go).
const MAX_NOTIFY: usize = 50;
/// The longest line sent to a notify service.
const MAX_NOTIFY_TEXT: usize = 300;
/// The title every notification from Den Dash has.
pub const NOTIFY_TITLE: &str = "Den Dash";

/// Why an event can't be removed through a Home Assistant that doesn't give events' uids.
pub const NEEDS_SUBSCRIBE: &str = "Removing an event from Den Dash needs Home Assistant 2026.5 or later: remove it in the calendar itself";

/// Handle one call. Never panics on bad input: anything unexpected comes back as `error`.
pub fn handle(input: &str) -> String {
    let out = match serde_json::from_str::<Value>(input) {
        Ok(v) => dispatch(&v),
        Err(e) => json!({ "error": format!("input is not JSON: {e}") }),
    };
    out.to_string()
}

fn dispatch(input: &Value) -> Value {
    let mut st = State::load(input.get("state"));
    let now = input.get("now").and_then(Value::as_str).unwrap_or("");
    match input.get("op").and_then(Value::as_str) {
        Some("open") => {
            st = State::default();
            json!({ "state": st.save() })
        }
        Some("closed") => {
            st.authed = false;
            st.pending = Map::new();
            // Subscriptions end with the connection.
            st.cal_subs = Map::new();
            json!({ "state": st.save() })
        }
        // One frame, or several that arrived together: one answer, with the data once.
        Some(op @ ("message" | "messages")) => {
            let texts: Vec<&str> = if op == "message" {
                vec![input.get("text").and_then(Value::as_str).unwrap_or("")]
            } else {
                input
                    .get("texts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect()
            };
            let mut send = Vec::new();
            let mut error = None;
            let mut changed = false;
            let mut refused = false;
            for text in texts {
                match serde_json::from_str::<Value>(text) {
                    Ok(msg) => {
                        refused |= msg.get("type").and_then(Value::as_str) == Some("auth_invalid");
                        changed |= st.on_message(&msg, now, &mut send, &mut error);
                    }
                    Err(_) => {
                        error = Some("Home Assistant sent a frame that is not JSON".into());
                    }
                }
            }
            let mut out = json!({ "state": st.save(), "send": send });
            if changed && st.loaded {
                out["data"] = st.all_data(now);
            }
            if let Some(e) = error {
                out["error"] = e.into();
            }
            // A refused token isn't tried again: each try is a failed login, and Home Assistant
            // can ban the address after a few. The host reconnects when the settings change.
            if refused {
                out["stop"] = true.into();
            }
            out
        }
        Some("read") => {
            let cap = input
                .get("capability")
                .and_then(Value::as_str)
                .unwrap_or("");
            match st.data(cap, now) {
                Some(d) => json!({ "data": { cap: d } }),
                None => json!({ "error": format!("no {cap} data from Home Assistant yet") }),
            }
        }
        Some("act") => {
            let intent = input.get("intent").and_then(Value::as_str).unwrap_or("");
            let empty = Map::new();
            let params = input
                .get("params")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            match st.act(intent, params) {
                Ok(frame) => json!({ "state": st.save(), "send": [frame] }),
                Err(e) => json!({ "error": e }),
            }
        }
        Some(op) => json!({ "error": format!("unknown op {op}") }),
        None => json!({ "error": "no op" }),
    }
}

// --- state ------------------------------------------------------------------------------------

/// What the component remembers between calls. Kept small: only the entities and attributes the
/// capabilities use.
#[derive(Default)]
struct State {
    authed: bool,
    /// All of the first round of answers has arrived.
    loaded: bool,
    next_id: u64,
    /// Request id -> what it was for.
    pending: Map<String, Value>,
    /// entity_id -> { state, name, attrs, changed }
    entities: Map<String, Value>,
    /// area_id -> name
    areas: Map<String, Value>,
    /// entity_id -> { area } or { device }, from the entity registry
    entity_area: Map<String, Value>,
    /// device id -> area id, from the device registry
    devices: Map<String, Value>,
    /// Lights and scenes the entity registry files under `config` or `diagnostic` (a camera's
    /// status LED, say): entity_id -> true. They are settings of a device, not lights of the
    /// house, and the lights capability leaves them out.
    hidden: Map<String, Value>,
    /// todo entity_id -> items
    todo: Map<String, Value>,
    /// weather entity_id -> daily forecast
    forecast: Map<String, Value>,
    /// calendar entity_id -> its events in the next EVENT_DAYS days
    events: Map<String, Value>,
    /// Calendar event subscriptions (Home Assistant 2026.5 and later): subscription id ->
    /// { entity, day }, `day` the date the window starts, so it moves on with the date.
    cal_subs: Map<String, Value>,
    /// Home Assistant doesn't know calendar/event/subscribe (before 2026.5): events are read with
    /// calendar.get_events, which gives no uid, so none can be removed from Den Dash.
    no_subscribe: bool,
    /// Home Assistant's notify services (D66), by name (`mobile_app_…`): what `update.notify` may
    /// call, kept current by its `service_registered` and `service_removed` events.
    notify: Map<String, Value>,
}

/// The attributes kept for an entity of a domain: only what its capability reads.
fn keep(dom: &str) -> &'static [&'static str] {
    match dom {
        "light" => &["friendly_name", "brightness"],
        "sensor" | "binary_sensor" => &["friendly_name", "device_class", "unit_of_measurement"],
        "weather" => &[
            "friendly_name",
            "temperature",
            "apparent_temperature",
            "humidity",
            "temperature_unit",
        ],
        "timer" => &["friendly_name", "duration", "remaining", "finishes_at"],
        _ => &["friendly_name"],
    }
}

/// The entity domains used.
const DOMAINS: &[&str] = &[
    "weather",
    "light",
    "scene",
    "sensor",
    "binary_sensor",
    "person",
    "todo",
    "timer",
    "assist_satellite",
    "calendar",
];

impl State {
    fn load(v: Option<&Value>) -> Self {
        let Some(v) = v.and_then(Value::as_object) else {
            return Self::default();
        };
        let map = |k: &str| {
            v.get(k)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        Self {
            authed: v.get("authed").and_then(Value::as_bool).unwrap_or(false),
            loaded: v.get("loaded").and_then(Value::as_bool).unwrap_or(false),
            next_id: v.get("next_id").and_then(Value::as_u64).unwrap_or(0),
            pending: map("pending"),
            entities: map("entities"),
            areas: map("areas"),
            entity_area: map("entity_area"),
            devices: map("devices"),
            hidden: map("hidden"),
            todo: map("todo"),
            forecast: map("forecast"),
            events: map("events"),
            cal_subs: map("cal_subs"),
            notify: map("notify"),
            no_subscribe: v
                .get("no_subscribe")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn save(&self) -> Value {
        json!({
            "authed": self.authed,
            "loaded": self.loaded,
            "next_id": self.next_id,
            "pending": self.pending,
            "entities": self.entities,
            "areas": self.areas,
            "entity_area": self.entity_area,
            "devices": self.devices,
            "hidden": self.hidden,
            "todo": self.todo,
            "forecast": self.forecast,
            "events": self.events,
            "cal_subs": self.cal_subs,
            "notify": self.notify,
            "no_subscribe": self.no_subscribe,
        })
    }

    /// A new request frame, remembered as `purpose` until its result arrives.
    fn request(&mut self, purpose: Value, mut frame: Value) -> Value {
        self.next_id += 1;
        frame["id"] = self.next_id.into();
        self.pending.insert(self.next_id.to_string(), purpose);
        frame
    }

    /// Handle one message from Home Assistant. Returns whether the data changed.
    fn on_message(
        &mut self,
        msg: &Value,
        now: &str,
        send: &mut Vec<Value>,
        error: &mut Option<String>,
    ) -> bool {
        self.move_windows(now, send);
        match msg.get("type").and_then(Value::as_str) {
            Some("auth_required") => false,
            Some("auth_ok") => {
                self.authed = true;
                self.loaded = false;
                for (purpose, frame) in [
                    ("states", json!({ "type": "get_states" })),
                    ("areas", json!({ "type": "config/area_registry/list" })),
                    (
                        "entity_registry",
                        json!({ "type": "config/entity_registry/list" }),
                    ),
                    (
                        "device_registry",
                        json!({ "type": "config/device_registry/list" }),
                    ),
                    (
                        "subscribe",
                        json!({ "type": "subscribe_events", "event_type": "state_changed" }),
                    ),
                    // Where a line to the operator can go (D66), and its changes.
                    ("services", json!({ "type": "get_services" })),
                    (
                        "subscribe",
                        json!({ "type": "subscribe_events", "event_type": "service_registered" }),
                    ),
                    (
                        "subscribe",
                        json!({ "type": "subscribe_events", "event_type": "service_removed" }),
                    ),
                ] {
                    let f = self.request(json!({ "kind": purpose }), frame);
                    send.push(f);
                }
                false
            }
            Some("auth_invalid") => {
                self.authed = false;
                *error = Some("Home Assistant refused the access token".into());
                false
            }
            Some("result") => self.on_result(msg, now, send, error),
            Some("event") => self.on_event(msg, now, send),
            _ => false,
        }
    }

    fn on_result(
        &mut self,
        msg: &Value,
        now: &str,
        send: &mut Vec<Value>,
        error: &mut Option<String>,
    ) -> bool {
        let id = msg.get("id").map(|i| i.to_string()).unwrap_or_default();
        let Some(purpose) = self.pending.remove(&id) else {
            return false;
        };
        let kind = purpose.get("kind").and_then(Value::as_str).unwrap_or("");
        if msg.get("success").and_then(Value::as_bool) != Some(true) {
            // A Home Assistant before 2026.5: read the calendar with get_events instead.
            if kind == "calsub" {
                self.no_subscribe = true;
                if let Some(entity) = purpose.get("entity").and_then(Value::as_str) {
                    let entity = entity.to_string();
                    send.push(self.events_request(&entity));
                }
                return false;
            }
            if kind == "call" {
                *error = Some(format!(
                    "Home Assistant refused the command: {}",
                    msg.pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("no reason given")
                ));
            }
            return false;
        }
        let result = msg.get("result").cloned().unwrap_or(Value::Null);
        // An event added or removed: without a subscription to bring the change, read that
        // calendar again, so it shows.
        if kind == "call"
            && let Some(entity) = purpose.get("refresh").and_then(Value::as_str)
            && self.entities.contains_key(entity)
        {
            if self.no_subscribe {
                let entity = entity.to_string();
                send.push(self.events_request(&entity));
            }
            return false;
        }
        match kind {
            "states" => {
                self.entities = Map::new();
                for s in result.as_array().into_iter().flatten() {
                    self.put_entity(s);
                }
                for id in self.entity_ids("todo") {
                    send.push(self.items_request(&id));
                }
                for id in self.entity_ids("calendar") {
                    send.push(self.calendar_request(&id, now));
                }
                for id in self.entity_ids("weather") {
                    send.push(self.forecast_request(&id));
                }
                self.update_loaded();
                true
            }
            "areas" => {
                self.areas = Map::new();
                for a in result.as_array().into_iter().flatten() {
                    if let (Some(id), Some(name)) = (a.get("area_id"), a.get("name")) {
                        self.areas
                            .insert(id.as_str().unwrap_or_default().into(), name.clone());
                    }
                }
                self.update_loaded();
                true
            }
            "device_registry" => {
                self.devices = Map::new();
                for d in result.as_array().into_iter().flatten() {
                    if let (Some(id), Some(area)) = (
                        d.get("id").and_then(Value::as_str),
                        d.get("area_id").and_then(Value::as_str),
                    ) {
                        self.devices.insert(id.into(), area.into());
                    }
                }
                self.update_loaded();
                true
            }
            "entity_registry" => {
                self.entity_area = Map::new();
                self.hidden = Map::new();
                for e in result.as_array().into_iter().flatten() {
                    let Some(id) = e.get("entity_id").and_then(Value::as_str) else {
                        continue;
                    };
                    if !DOMAINS.contains(&domain(id)) {
                        continue;
                    }
                    if matches!(domain(id), "light" | "scene")
                        && matches!(
                            e.get("entity_category").and_then(Value::as_str),
                            Some("config" | "diagnostic")
                        )
                    {
                        self.hidden.insert(id.into(), true.into());
                    }
                    if let Some(area) = e.get("area_id").and_then(Value::as_str) {
                        self.entity_area.insert(id.into(), json!({ "area": area }));
                    } else if let Some(dev) = e.get("device_id").and_then(Value::as_str) {
                        self.entity_area.insert(id.into(), json!({ "device": dev }));
                    }
                }
                self.update_loaded();
                true
            }
            "items" => {
                let entity = purpose.get("entity").and_then(Value::as_str).unwrap_or("");
                let items = result
                    .pointer(&format!("/response/{}/items", json_pointer_escape(entity)))
                    .cloned()
                    .unwrap_or(Value::Array(vec![]));
                self.todo.insert(entity.into(), items);
                true
            }
            // Subscribed: its events come as events of that subscription.
            "calsub" => {
                if let Some(entity) = purpose.get("entity").and_then(Value::as_str) {
                    self.cal_subs.insert(
                        id,
                        json!({ "entity": entity, "day": purpose.get("day").cloned() }),
                    );
                }
                false
            }
            "events" => {
                let entity = purpose.get("entity").and_then(Value::as_str).unwrap_or("");
                let mut events = result
                    .pointer(&format!("/response/{}/events", json_pointer_escape(entity)))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                events.truncate(MAX_EVENTS);
                self.events.insert(entity.into(), Value::Array(events));
                true
            }
            "services" => {
                self.notify = Map::new();
                let names = result
                    .get("notify")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flat_map(|m| m.keys());
                for name in names {
                    self.put_notify(name);
                }
                true
            }
            "forecast" => {
                let entity = purpose.get("entity").and_then(Value::as_str).unwrap_or("");
                let days = result
                    .pointer(&format!(
                        "/response/{}/forecast",
                        json_pointer_escape(entity)
                    ))
                    .cloned()
                    .unwrap_or(Value::Array(vec![]));
                self.forecast.insert(entity.into(), days);
                true
            }
            _ => false,
        }
    }

    /// The first round is in once nothing but the event subscription and command results is pending.
    fn update_loaded(&mut self) {
        self.loaded = !self.pending.values().any(|p| {
            matches!(
                p.get("kind").and_then(Value::as_str),
                Some("states" | "areas" | "entity_registry" | "device_registry")
            )
        });
        if self.loaded {
            // Registry entries only for the entities kept, and devices only those they name.
            let entities = &self.entities;
            self.entity_area.retain(|id, _| entities.contains_key(id));
            self.hidden.retain(|id, _| entities.contains_key(id));
            let used: std::collections::HashSet<String> = self
                .entity_area
                .values()
                .filter_map(|e| e.get("device").and_then(Value::as_str))
                .map(str::to_string)
                .collect();
            self.devices.retain(|id, _| used.contains(id));
        }
    }

    fn on_event(&mut self, msg: &Value, now: &str, send: &mut Vec<Value>) -> bool {
        // A calendar subscription's events: all of them in its window, each time any changes.
        let sub = msg.get("id").map(|i| i.to_string()).unwrap_or_default();
        if let Some(entity) = self
            .cal_subs
            .get(&sub)
            .and_then(|s| s.get("entity"))
            .and_then(Value::as_str)
        {
            let entity = entity.to_string();
            let mut events = msg
                .pointer("/event/events")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            events.truncate(MAX_EVENTS);
            self.events.insert(entity, Value::Array(events));
            return true;
        }
        let Some(data) = msg.pointer("/event/data") else {
            return false;
        };
        // A notify service added or removed (D66): the list update.notify may call follows.
        let event_type = msg.pointer("/event/event_type").and_then(Value::as_str);
        if let Some(kind @ ("service_registered" | "service_removed")) = event_type {
            if data.get("domain").and_then(Value::as_str) != Some("notify") {
                return false;
            }
            let Some(name) = data.get("service").and_then(Value::as_str) else {
                return false;
            };
            return if kind == "service_registered" {
                self.put_notify(name)
            } else {
                self.notify.remove(name).is_some()
            };
        }
        let Some(id) = data.get("entity_id").and_then(Value::as_str) else {
            return false;
        };
        if !DOMAINS.contains(&domain(id)) {
            return false;
        }
        match data.get("new_state") {
            Some(s) if s.is_object() => self.put_entity(s),
            _ => {
                self.entities.remove(id);
                self.todo.remove(id);
                self.forecast.remove(id);
                self.events.remove(id);
                self.end_subscriptions(|e| e == id, send);
            }
        }
        // A to-do list's state is its open-item count; a weather entity's forecast moves with it.
        match domain(id) {
            "todo" if self.entities.contains_key(id) => send.push(self.items_request(id)),
            "weather" if self.entities.contains_key(id) => send.push(self.forecast_request(id)),
            // A calendar's state turns on and off as its events start and end: read it again, unless
            // a subscription already brings its changes (or one is being made for a new calendar).
            "calendar" if self.entities.contains_key(id) => {
                let subscribed = self
                    .cal_subs
                    .values()
                    .chain(self.pending.values())
                    .any(|s| {
                        s.get("entity").and_then(Value::as_str) == Some(id)
                            && s.get("kind").and_then(Value::as_str) != Some("events")
                    });
                if !subscribed {
                    send.push(self.calendar_request(id, now));
                }
            }
            _ => {}
        }
        true
    }

    fn put_entity(&mut self, s: &Value) {
        let Some(id) = s.get("entity_id").and_then(Value::as_str) else {
            return;
        };
        let dom = domain(id);
        if !DOMAINS.contains(&dom) {
            return;
        }
        let a = s.get("attributes").and_then(Value::as_object);
        // Sensors no capability shows (signal strength, diagnostics, ...) are most of a large
        // home's entities: they aren't kept at all.
        if matches!(dom, "sensor" | "binary_sensor") {
            let class = a
                .and_then(|a| a.get("device_class"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if sensor_kind(dom, class).is_none() {
                self.entities.remove(id);
                return;
            }
        }
        let mut attrs = Map::new();
        if let Some(a) = a {
            for k in keep(dom) {
                if let Some(v) = a.get(*k) {
                    attrs.insert((*k).into(), v.clone());
                }
            }
        }
        let mut e = json!({
            "state": s.get("state").cloned().unwrap_or(Value::Null),
            "attrs": attrs,
        });
        // Only sensors and people show when they last changed.
        if matches!(dom, "sensor" | "binary_sensor" | "person") {
            e["changed"] = s.get("last_changed").cloned().unwrap_or(Value::Null);
        }
        self.entities.insert(id.into(), e);
    }

    /// Keep a notify service by `name`, if it is one a line can be sent to: a plain name, and not
    /// `send_message` (which needs a notify entity as its target). Whether the list changed.
    fn put_notify(&mut self, name: &str) -> bool {
        if !notify_name(name) || self.notify.contains_key(name) || self.notify.len() >= MAX_NOTIFY {
            return false;
        }
        self.notify.insert(name.into(), true.into());
        true
    }

    fn items_request(&mut self, entity: &str) -> Value {
        self.request(
            json!({ "kind": "items", "entity": entity }),
            json!({
                "type": "call_service", "domain": "todo", "service": "get_items",
                "target": { "entity_id": entity }, "return_response": true,
            }),
        )
    }

    /// Read a calendar's events: subscribed to, so each comes with its uid (Home Assistant 2026.5
    /// and later), or asked for once with get_events.
    fn calendar_request(&mut self, entity: &str, now: &str) -> Value {
        let window =
            date_part(now).and_then(|d| Some((d.clone(), add_days(&d, EVENT_DAYS as i64)?)));
        match window {
            Some((day, end)) if !self.no_subscribe && moment(now) => self.request(
                json!({ "kind": "calsub", "entity": entity, "day": day }),
                json!({
                    "type": "calendar/event/subscribe", "entity_id": entity,
                    "start": now, "end": format!("{end}{}", &now[10..]),
                }),
            ),
            _ => self.events_request(entity),
        }
    }

    /// End the calendar subscriptions whose entity `which` picks.
    fn end_subscriptions(&mut self, which: impl Fn(&str) -> bool, send: &mut Vec<Value>) {
        let ended: Vec<String> = self
            .cal_subs
            .iter()
            .filter(|(_, s)| s.get("entity").and_then(Value::as_str).is_some_and(&which))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ended {
            self.cal_subs.remove(&id);
            if let Ok(n) = id.parse::<u64>() {
                let f = self.request(
                    json!({ "kind": "unsubscribe" }),
                    json!({ "type": "unsubscribe_events", "subscription": n }),
                );
                send.push(f);
            }
        }
    }

    /// A new day: each calendar's window starts again from now.
    fn move_windows(&mut self, now: &str, send: &mut Vec<Value>) {
        let Some(today) = date_part(now) else {
            return;
        };
        let stale: Vec<String> = self
            .cal_subs
            .values()
            .filter(|s| s.get("day").and_then(Value::as_str) != Some(today.as_str()))
            .filter_map(|s| s.get("entity").and_then(Value::as_str).map(str::to_string))
            .collect();
        for entity in stale {
            self.end_subscriptions(|e| e == entity, send);
            send.push(self.calendar_request(&entity, now));
        }
    }

    fn events_request(&mut self, entity: &str) -> Value {
        self.request(
            json!({ "kind": "events", "entity": entity }),
            json!({
                "type": "call_service", "domain": "calendar", "service": "get_events",
                "target": { "entity_id": entity },
                "service_data": { "duration": { "days": EVENT_DAYS } },
                "return_response": true,
            }),
        )
    }

    fn forecast_request(&mut self, entity: &str) -> Value {
        self.request(
            json!({ "kind": "forecast", "entity": entity }),
            json!({
                "type": "call_service", "domain": "weather", "service": "get_forecasts",
                "target": { "entity_id": entity }, "service_data": { "type": "daily" },
                "return_response": true,
            }),
        )
    }

    fn entity_ids(&self, dom: &str) -> Vec<String> {
        self.entities
            .keys()
            .filter(|k| domain(k) == dom)
            .cloned()
            .collect()
    }

    fn entity(&self, id: &str) -> Option<&Value> {
        self.entities.get(id)
    }

    fn name(&self, id: &str) -> String {
        self.entity(id)
            .and_then(|e| e.pointer("/attrs/friendly_name"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                id.split_once('.')
                    .map(|(_, n)| n)
                    .unwrap_or(id)
                    .replace('_', " ")
            })
    }

    /// The entity's own area, else its device's.
    fn area(&self, id: &str) -> Option<String> {
        let e = self.entity_area.get(id)?;
        let area = match e.get("area").and_then(Value::as_str) {
            Some(a) => a,
            None => self.devices.get(e.get("device")?.as_str()?)?.as_str()?,
        };
        self.areas
            .get(area)
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    // --- capability data ---------------------------------------------------------------------

    fn all_data(&self, now: &str) -> Value {
        let mut out = Map::new();
        for cap in PROVIDES {
            if let Some(d) = self.data(cap, now) {
                out.insert(cap.into(), d);
            }
        }
        Value::Object(out)
    }

    fn data(&self, cap: &str, now: &str) -> Option<Value> {
        if !self.loaded {
            return None;
        }
        match cap {
            "weather" => self.weather(),
            "lights" => Some(self.lights()),
            "sensors" => Some(self.sensors()),
            "presence" => Some(self.presence()),
            "tasks" => Some(self.tasks()),
            "timers" => Some(self.timers(now)),
            "voice" => Some(self.voice()),
            "calendar" => Some(self.calendar()),
            _ => None,
        }
    }

    /// Home Assistant's calendars and their events ahead, in the calendar capability's shape: a
    /// timed event with its offset as Home Assistant gives it, an all-day one as dates (the end
    /// the day after, as both have it).
    fn calendar(&self) -> Value {
        let mut ids = self.entity_ids("calendar");
        ids.sort();
        let calendars: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "id": id, "name": self.name(id) }))
            .collect();
        let mut events = Vec::new();
        for id in &ids {
            for (n, e) in self
                .events
                .get(id)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let (Some(start), Some(end)) = (
                    e.get("start").and_then(Value::as_str),
                    e.get("end").and_then(Value::as_str),
                ) else {
                    continue;
                };
                let Some(title) = e
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(|t| t.trim().chars().take(500).collect::<String>())
                    .filter(|t| !t.is_empty())
                else {
                    continue;
                };
                // An event Home Assistant gives a uid (2026.5 and later) is named by it, and can be
                // removed; a repeating one can't (removing it here would take the whole series).
                // Any other is named by its place in the list, which can change.
                let uid = e
                    .get("uid")
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty() && u.len() <= 180 && !u.contains(char::is_control));
                let repeats = ["rrule", "recurrence_id"].iter().any(|k| {
                    e.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|v| !v.is_empty())
                });
                let event_id = match uid {
                    Some(u) if !repeats => format!("{id}/{u}"),
                    _ => format!("{id}#{n}"),
                };
                let mut ev = json!({
                    "id": event_id,
                    "calendar": id,
                    "title": title,
                    "start": start,
                    "end": end,
                    "all_day": start.len() == 10,
                });
                if let Some(l) = e
                    .get("location")
                    .and_then(Value::as_str)
                    .map(|l| l.trim().chars().take(500).collect::<String>())
                    .filter(|l| !l.is_empty())
                {
                    ev["location"] = l.into();
                }
                events.push(ev);
            }
        }
        json!({ "calendars": calendars, "events": events })
    }

    fn weather(&self) -> Option<Value> {
        let mut ids = self.entity_ids("weather");
        ids.sort();
        let id = ids.first()?;
        let e = self.entity(id)?;
        let attr = |k: &str| e.pointer(&format!("/attrs/{k}"));
        let unit = match attr("temperature_unit").and_then(Value::as_str) {
            Some(u) if u.contains('F') => "f",
            _ => "c",
        };
        let mut current = json!({
            "condition": condition(e.get("state").and_then(Value::as_str).unwrap_or("")),
            "temperature": attr("temperature").and_then(Value::as_f64).unwrap_or(0.0),
        });
        if let Some(f) = attr("apparent_temperature").and_then(Value::as_f64) {
            current["feels_like"] = f.into();
        }
        if let Some(h) = attr("humidity").and_then(Value::as_f64) {
            current["humidity"] = (h.round().clamp(0.0, 100.0) as u64).into();
        }
        let mut forecast = Vec::new();
        let mut days = Vec::new();
        for f in self
            .forecast
            .get(id)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(day) = f
                .get("datetime")
                .and_then(Value::as_str)
                .and_then(date_part)
            else {
                continue;
            };
            if days.contains(&day) {
                continue;
            }
            let Some(high) = f.get("temperature").and_then(Value::as_f64) else {
                continue;
            };
            let low = f
                .get("templow")
                .and_then(Value::as_f64)
                .unwrap_or(high)
                .min(high);
            let mut d = json!({
                "day": day,
                "condition": condition(f.get("condition").and_then(Value::as_str).unwrap_or("")),
                "high": high,
                "low": low,
            });
            if let Some(p) = f.get("precipitation_probability").and_then(Value::as_f64) {
                d["precipitation_chance"] = (p.round().clamp(0.0, 100.0) as u64).into();
            }
            days.push(day);
            forecast.push(d);
        }
        Some(
            json!({ "location": self.name(id), "unit": unit, "current": current, "forecast": forecast }),
        )
    }

    fn lights(&self) -> Value {
        let mut lights = Vec::new();
        for id in sorted(self.entity_ids("light")) {
            if self.hidden.contains_key(&id) {
                continue;
            }
            let e = &self.entities[&id];
            let state = e.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "unavailable" {
                continue;
            }
            let on = state == "on";
            let mut l = json!({ "id": id, "name": self.name(&id), "on": on });
            if let Some(b) = e
                .pointer("/attrs/brightness")
                .and_then(Value::as_f64)
                .filter(|_| on)
            {
                // Home Assistant's 0 to 255 as a percentage. A light that is on is at least 1%:
                // its lowest steps (1 of 255) would otherwise round to 0%, a lit light whose
                // slider says it is dark.
                l["brightness"] = ((b * 100.0 / 255.0).round().clamp(1.0, 100.0) as u64).into();
            }
            if let Some(a) = self.area(&id) {
                l["area"] = a.into();
            }
            lights.push(l);
        }
        let mut scenes = Vec::new();
        for id in sorted(self.entity_ids("scene")) {
            if self.hidden.contains_key(&id) {
                continue;
            }
            let mut s = json!({ "id": id, "name": self.name(&id) });
            if let Some(a) = self.area(&id) {
                s["area"] = a.into();
            }
            scenes.push(s);
        }
        json!({ "lights": lights, "scenes": scenes })
    }

    fn sensors(&self) -> Value {
        let mut sensors = Vec::new();
        let mut ids = self.entity_ids("sensor");
        ids.extend(self.entity_ids("binary_sensor"));
        for id in sorted(ids) {
            let e = &self.entities[&id];
            let class = e
                .pointer("/attrs/device_class")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(kind) = sensor_kind(domain(&id), class) else {
                continue;
            };
            let raw = e.get("state").and_then(Value::as_str).unwrap_or("");
            if raw == "unavailable" || raw == "unknown" || raw.is_empty() {
                continue;
            }
            let value = if domain(&id) == "binary_sensor" {
                Value::Bool(raw == "on")
            } else {
                raw.parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .map(Value::from)
                    .unwrap_or_else(|| Value::String(raw.into()))
            };
            let mut s = json!({ "id": id, "name": self.name(&id), "kind": kind, "value": value });
            if let Some(u) = e
                .pointer("/attrs/unit_of_measurement")
                .and_then(Value::as_str)
            {
                s["unit"] = u.into();
            }
            if let Some(a) = self.area(&id) {
                s["area"] = a.into();
            }
            if let Some(t) = e.get("changed").and_then(Value::as_str) {
                s["updated"] = t.into();
            }
            sensors.push(s);
        }
        json!({ "sensors": sensors })
    }

    fn presence(&self) -> Value {
        let mut people = Vec::new();
        for id in sorted(self.entity_ids("person")) {
            let e = &self.entities[&id];
            let raw = e.get("state").and_then(Value::as_str).unwrap_or("unknown");
            let (state, place) = match raw {
                "home" => ("home", None),
                "not_home" => ("away", None),
                "unknown" | "unavailable" | "" => ("unknown", None),
                zone => ("away", Some(zone)),
            };
            let mut p = json!({
                "person": id.split_once('.').map(|(_, n)| n).unwrap_or(&id),
                "name": self.name(&id),
                "state": state,
            });
            if let Some(z) = place {
                p["place"] = z.into();
            }
            if let Some(t) = e.get("changed").and_then(Value::as_str) {
                p["since"] = t.into();
            }
            people.push(p);
        }
        json!({ "people": people })
    }

    fn tasks(&self) -> Value {
        let mut lists = Vec::new();
        for id in sorted(self.entity_ids("todo")) {
            let mut items = Vec::new();
            let mut seen = Vec::new();
            for it in self
                .todo
                .get(&id)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (Some(uid), Some(text)) = (
                    it.get("uid").and_then(Value::as_str),
                    it.get("summary")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty()),
                ) else {
                    continue;
                };
                if seen.contains(&uid) {
                    continue;
                }
                seen.push(uid);
                let mut t = json!({
                    "id": uid,
                    "text": text,
                    "done": it.get("status").and_then(Value::as_str) == Some("completed"),
                });
                // A due time as it is (with its offset); else the day.
                match it.get("due").and_then(Value::as_str) {
                    Some(d) if moment(d) => t["due"] = d.into(),
                    Some(d) => {
                        if let Some(day) = date_part(d) {
                            t["due"] = day.into();
                        }
                    }
                    None => {}
                }
                items.push(t);
            }
            lists.push(json!({ "id": id, "name": self.name(&id), "items": items }));
        }
        json!({ "lists": lists })
    }

    fn timers(&self, now: &str) -> Value {
        let mut timers = Vec::new();
        for id in sorted(self.entity_ids("timer")) {
            let e = &self.entities[&id];
            let attr = |k: &str| e.pointer(&format!("/attrs/{k}")).and_then(Value::as_str);
            let duration = attr("duration").and_then(hms).unwrap_or(0);
            let mut t = json!({ "id": id, "name": self.name(&id), "duration_seconds": duration });
            match e.get("state").and_then(Value::as_str) {
                Some("active") => match attr("finishes_at") {
                    Some(end) => {
                        t["state"] = "running".into();
                        t["ends_at"] = end.into();
                        if let Some(left) = seconds_between(now, end) {
                            t["remaining_seconds"] = left.into();
                        }
                    }
                    // Running, but Home Assistant didn't say until when: show it as paused rather
                    // than invent an end.
                    None => t["state"] = "paused".into(),
                },
                Some("paused") => {
                    t["state"] = "paused".into();
                    if let Some(r) = attr("remaining").and_then(hms) {
                        t["remaining_seconds"] = r.into();
                    }
                }
                _ => t["state"] = "done".into(),
            }
            timers.push(t);
        }
        json!({ "timers": timers })
    }

    /// Voice satellites (`assist_satellite.*`): what each is doing. Home Assistant's own four
    /// states pass through; anything else (unavailable, unknown) is `unavailable`.
    fn voice(&self) -> Value {
        let mut satellites = Vec::new();
        for id in sorted(self.entity_ids("assist_satellite")) {
            let ha = self.entities[&id]
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("");
            let state = if matches!(ha, "idle" | "listening" | "processing" | "responding") {
                ha
            } else {
                "unavailable"
            };
            satellites.push(json!({ "id": id, "name": self.name(&id), "state": state }));
        }
        let mut out = json!({ "satellites": satellites });
        // Where a line to the operator can go (D66): listed once Home Assistant has any.
        if !self.notify.is_empty() {
            let notify: Vec<&String> = self.notify.keys().collect();
            out["notify"] = json!(notify);
        }
        out
    }

    // --- actions -----------------------------------------------------------------------------

    /// The command frame for an intent.
    fn act(&mut self, intent: &str, p: &Map<String, Value>) -> Result<Value, String> {
        if !self.authed {
            return Err("not connected to Home Assistant".into());
        }
        let param = |k: &str| p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
        let need = |k: &str| param(k).ok_or_else(|| format!("{intent} needs {k}"));
        let known = |id: &str, dom: &str| -> Result<String, String> {
            if domain(id) == dom && self.entities.contains_key(id) {
                Ok(id.to_string())
            } else {
                Err(format!("Home Assistant has no {dom} {id}"))
            }
        };
        // One line to the operator (D66), on a notify service Home Assistant lists now, with
        // Den Dash's title: nothing else (no target, no data) rides along.
        if intent == "update.notify" {
            let service = need("service")?;
            if !notify_name(service) || !self.notify.contains_key(service) {
                return Err(format!("Home Assistant has no notify service {service}"));
            }
            let message = need("message")?;
            if message.chars().count() > MAX_NOTIFY_TEXT || message.chars().any(char::is_control) {
                return Err(format!(
                    "a line to the operator is one line of up to {MAX_NOTIFY_TEXT} characters"
                ));
            }
            let frame = json!({
                "type": "call_service", "domain": "notify", "service": service,
                "service_data": { "message": message, "title": NOTIFY_TITLE },
            });
            return Ok(self.request(json!({ "kind": "call" }), frame));
        }
        // An event removed by its uid: only one Home Assistant listed on that calendar, and not a
        // repeating one. Home Assistant before 2026.5 gives no uid, so nothing can be named.
        if intent == "calendar.remove_event" {
            let calendar = known(need("calendar")?, "calendar")?;
            let uid = need("uid")?;
            if self.no_subscribe {
                return Err(NEEDS_SUBSCRIBE.into());
            }
            let event = self
                .events
                .get(&calendar)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|e| e.get("uid").and_then(Value::as_str) == Some(uid))
                .ok_or("that event isn't on the calendar (any more)")?;
            if ["rrule", "recurrence_id"].iter().any(|k| {
                event
                    .get(*k)
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty())
            }) {
                return Err("a repeating event is removed in the calendar itself".into());
            }
            let frame =
                json!({ "type": "calendar/event/delete", "entity_id": calendar, "uid": uid });
            return Ok(self.request(json!({ "kind": "call", "refresh": calendar }), frame));
        }
        let (dom, service, target, data): (&str, &str, String, Value) = match intent {
            "lights.turn_on" => (
                "light",
                "turn_on",
                known(need("light")?, "light")?,
                json!({}),
            ),
            "lights.turn_off" => (
                "light",
                "turn_off",
                known(need("light")?, "light")?,
                json!({}),
            ),
            "lights.set_brightness" => {
                let b = p
                    .get("brightness")
                    .and_then(Value::as_f64)
                    .ok_or("brightness is a number from 0 to 100")?;
                if !(0.0..=100.0).contains(&b) {
                    return Err("brightness is a number from 0 to 100".into());
                }
                (
                    "light",
                    "turn_on",
                    known(need("light")?, "light")?,
                    json!({ "brightness_pct": b.round() as u64 }),
                )
            }
            "lights.activate_scene" => (
                "scene",
                "turn_on",
                known(need("scene")?, "scene")?,
                json!({}),
            ),
            // Said aloud on a satellite. The words are Den Dash's own fixed phrases (D54).
            "voice.announce" => (
                "assist_satellite",
                "announce",
                known(need("satellite")?, "assist_satellite")?,
                json!({ "message": need("message")? }),
            ),
            "tasks.add_item" => {
                let mut data = json!({ "item": need("text")? });
                // A due day, or a due time (Den Dash sends a time with the household's offset).
                match p.get("due").and_then(Value::as_str) {
                    None => {}
                    Some(d) if d.len() == 10 && date_part(d).is_some() => {
                        data["due_date"] = d.into()
                    }
                    Some(d) if moment(d) => data["due_datetime"] = d.into(),
                    Some(_) => return Err("due is a day (YYYY-MM-DD) or a time (RFC 3339)".into()),
                }
                ("todo", "add_item", known(need("list")?, "todo")?, data)
            }
            "tasks.complete_item" => (
                "todo",
                "update_item",
                known(need("list")?, "todo")?,
                json!({ "item": need("item")?, "status": "completed" }),
            ),
            "tasks.reopen_item" => (
                "todo",
                "update_item",
                known(need("list")?, "todo")?,
                json!({ "item": need("item")?, "status": "needs_action" }),
            ),
            "tasks.remove_item" => (
                "todo",
                "remove_item",
                known(need("list")?, "todo")?,
                json!({ "item": need("item")? }),
            ),
            "timers.start" => {
                let name = need("name")?;
                let seconds = p
                    .get("seconds")
                    .and_then(Value::as_u64)
                    .ok_or("seconds is a whole number")?;
                // Home Assistant can't create timers: start the one with this name (or id).
                let id = self
                    .entity_ids("timer")
                    .into_iter()
                    .find(|id| id == name || self.name(id).eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("Home Assistant has no timer named {name}"))?;
                ("timer", "start", id, json!({ "duration": seconds }))
            }
            "timers.pause" => ("timer", "pause", known(need("timer")?, "timer")?, json!({})),
            // Home Assistant's timer.start, on a paused timer, runs it on with what it had left.
            "timers.resume" => {
                let id = known(need("timer")?, "timer")?;
                // timer.start on an idle or running timer starts it afresh: resume only a paused one.
                if self
                    .entity(&id)
                    .and_then(|e| e.get("state"))
                    .and_then(Value::as_str)
                    != Some("paused")
                {
                    return Err(format!("the timer {} isn't paused", self.name(&id)));
                }
                ("timer", "start", id, json!({}))
            }
            "timers.cancel" => (
                "timer",
                "cancel",
                known(need("timer")?, "timer")?,
                json!({}),
            ),
            // An event on the calendar the household picked (Den Dash fills `calendar` and `end`):
            // a day is an all-day event (its end the day after), a time a timed one.
            "calendar.add_event" => {
                let title = need("title")?;
                let (start, end) = (need("start")?, need("end")?);
                let data = match (start.len() == 10, end.len() == 10) {
                    (true, true) => {
                        json!({ "summary": title, "start_date": start, "end_date": end })
                    }
                    (false, false) => json!({
                        "summary": title, "start_date_time": start, "end_date_time": end,
                    }),
                    _ => return Err("start and end are both days or both times".into()),
                };
                (
                    "calendar",
                    "create_event",
                    known(need("calendar")?, "calendar")?,
                    data,
                )
            }
            _ => return Err(format!("Home Assistant doesn't carry out {intent}")),
        };
        let mut frame = json!({
            "type": "call_service", "domain": dom, "service": service,
            "target": { "entity_id": target },
        });
        if data.as_object().is_some_and(|d| !d.is_empty()) {
            frame["service_data"] = data;
        }
        // An added event shows once its calendar is read again.
        let purpose = if dom == "calendar" {
            json!({ "kind": "call", "refresh": frame["target"]["entity_id"] })
        } else {
            json!({ "kind": "call" })
        };
        Ok(self.request(purpose, frame))
    }
}

// --- helpers ------------------------------------------------------------------------------------

/// Whether `name` is a notify service a line may go to: 1 to 64 of a-z, 0-9 and `_`, and not
/// `send_message`, which sends to notify entities and needs one as its target.
pub fn notify_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && name != "send_message"
}

fn domain(entity_id: &str) -> &str {
    entity_id.split_once('.').map(|(d, _)| d).unwrap_or("")
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn json_pointer_escape(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

/// Home Assistant's weather conditions in Den Dash's set.
fn condition(ha: &str) -> &'static str {
    match ha {
        "sunny" | "clear-night" => "clear",
        "partlycloudy" => "partly_cloudy",
        "cloudy" => "cloudy",
        "fog" => "fog",
        "rainy" | "pouring" => "rain",
        "lightning" | "lightning-rainy" => "thunderstorm",
        "snowy" => "snow",
        "snowy-rainy" | "hail" => "sleet",
        "windy" | "windy-variant" => "wind",
        _ => "unknown",
    }
}

/// Which sensors are shown, and as what. Sensors without a known class are left out: a household's
/// Home Assistant has hundreds of diagnostic ones.
fn sensor_kind(dom: &str, class: &str) -> Option<&'static str> {
    Some(match (dom, class) {
        ("sensor", "temperature") => "temperature",
        ("sensor", "humidity") => "humidity",
        ("sensor", "power") => "power",
        ("sensor", "energy") => "energy",
        ("sensor", "battery") => "battery",
        ("sensor", "carbon_dioxide") => "co2",
        ("sensor", "illuminance") => "illuminance",
        ("binary_sensor", "motion") => "motion",
        ("binary_sensor", "occupancy" | "presence") => "occupancy",
        ("binary_sensor", "door" | "window" | "opening" | "garage_door") => "contact",
        _ => return None,
    })
}

/// The date `n` days after `YYYY-MM-DD` `d`.
fn add_days(d: &str, n: i64) -> Option<String> {
    let y: i64 = d.get(..4)?.parse().ok()?;
    let m: i64 = d.get(5..7)?.parse().ok()?;
    let day: i64 = d.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    // Days since 1970-01-01 and back (H. Hinnant's civil-date algorithms).
    let (yy, mm) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let z = era * 146_097 + doe - 719_468 + n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d2 = doy - (153 * mp + 2) / 5 + 1;
    let m2 = if mp < 10 { mp + 3 } else { mp - 9 };
    let y2 = yoe + era * 400 + i64::from(m2 <= 2);
    Some(format!("{y2:04}-{m2:02}-{d2:02}"))
}

/// `YYYY-MM-DD` from a date or an RFC 3339 time.
fn date_part(s: &str) -> Option<String> {
    let d = s.get(..10)?;
    let b = d.as_bytes();
    let ok = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && d.chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    ok.then(|| d.to_string())
}

/// Whether `s` is a moment with its offset, as RFC 3339 writes one: `2026-12-07T21:30:00-07:00`,
/// seconds and their fraction optional, `Z` for UTC. (Den Dash checks it again.)
fn moment(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 17 || date_part(s).is_none() || b[10] != b'T' {
        return false;
    }
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|x| x.iter().all(u8::is_ascii_digit));
    if !(digits(11..13) && b[13] == b':' && digits(14..16)) {
        return false;
    }
    let mut i = 16;
    if b.get(i) == Some(&b':') {
        if !digits(i + 1..i + 3) {
            return false;
        }
        i += 3;
        if b.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while b.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if i == start {
                return false;
            }
        }
    }
    match &b[i..] {
        [b'Z'] => true,
        [s, h1, h2, b':', m1, m2] if (*s == b'+' || *s == b'-') => {
            [h1, h2, m1, m2].iter().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

/// Seconds from `H:MM:SS` (Home Assistant's timer durations).
fn hms(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let n: Vec<u64> = parts
        .iter()
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<_>>()?;
    Some(n[0] * 3600 + n[1] * 60 + n[2])
}

/// Whole seconds from `a` until `b` (both RFC 3339), or 0 if `b` is past.
fn seconds_between(a: &str, b: &str) -> Option<u64> {
    Some((epoch(b)? - epoch(a)?).max(0) as u64)
}

/// Seconds since 1970 for an RFC 3339 time with an offset. Enough for Home Assistant's timestamps.
fn epoch(s: &str) -> Option<i64> {
    let (date, rest) = (s.get(..10)?, s.get(11..)?);
    let y: i64 = date.get(..4)?.parse().ok()?;
    let m: i64 = date.get(5..7)?.parse().ok()?;
    let d: i64 = date.get(8..10)?.parse().ok()?;
    let h: i64 = rest.get(..2)?.parse().ok()?;
    let mi: i64 = rest.get(3..5)?.parse().ok()?;
    let sec: i64 = rest.get(6..8)?.parse().ok()?;
    let tz = &rest[8..];
    let tz = tz.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let offset = if tz == "Z" || tz == "z" {
        0
    } else {
        let sign = match tz.get(..1)? {
            "+" => 1,
            "-" => -1,
            _ => return None,
        };
        let oh: i64 = tz.get(1..3)?.parse().ok()?;
        let om: i64 = tz.get(4..6)?.parse().ok()?;
        sign * (oh * 3600 + om * 60)
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + sec - offset)
}

#[cfg(test)]
mod tests;
