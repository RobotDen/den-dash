//! A whole Home Assistant session with invented data: authentication, the first round of answers,
//! live events, reads and actions.

use super::*;

const NOW: &str = "2026-12-04T08:00:00+00:00";

/// Calls the component the way the host does, carrying its state from call to call.
struct Session {
    now: String,
    state: Value,
    sent: Vec<Value>,
    data: Value,
    error: Option<String>,
}

impl Session {
    fn new() -> Self {
        let mut s = Session {
            now: NOW.into(),
            state: Value::Null,
            sent: vec![],
            data: Value::Null,
            error: None,
        };
        s.call(json!({ "op": "open" }));
        s
    }

    fn call(&mut self, mut input: Value) -> Value {
        input["now"] = self.now.clone().into();
        input["state"] = self.state.clone();
        let out: Value = serde_json::from_str(&handle(&input.to_string())).unwrap();
        if let Some(st) = out.get("state") {
            self.state = st.clone();
        }
        if let Some(send) = out.get("send").and_then(Value::as_array) {
            self.sent.extend(send.iter().cloned());
        }
        if let Some(d) = out.get("data") {
            self.data = d.clone();
        }
        self.error = out.get("error").and_then(Value::as_str).map(str::to_string);
        out
    }

    fn message(&mut self, msg: Value) -> Value {
        self.call(json!({ "op": "message", "text": msg.to_string() }))
    }

    /// Answer the last request of this type with `result`.
    fn answer(&mut self, ty: &str, result: Value) {
        let id = self
            .sent
            .iter()
            .rev()
            .find(|f| f["type"] == ty)
            .and_then(|f| f["id"].as_u64())
            .unwrap_or_else(|| panic!("no {ty} request sent: {:?}", self.sent));
        self.message(json!({ "id": id, "type": "result", "success": true, "result": result }));
    }

    fn answer_service(&mut self, service: &str, entity: &str, response: Value) {
        let id = self
            .sent
            .iter()
            .rev()
            .find(|f| f["service"] == service && f["target"]["entity_id"] == entity)
            .and_then(|f| f["id"].as_u64())
            .unwrap_or_else(|| panic!("no {service} for {entity} sent"));
        self.message(json!({
            "id": id, "type": "result", "success": true,
            "result": { "response": { entity: response } },
        }));
    }
}

fn state(id: &str, st: &str, attrs: Value) -> Value {
    json!({
        "entity_id": id, "state": st, "attributes": attrs,
        "last_changed": "2026-12-04T07:30:00.123456+00:00",
    })
}

/// The invented sample household's Home Assistant.
fn states() -> Value {
    json!([
        state(
            "weather.forecast_home",
            "partlycloudy",
            json!({
                "friendly_name": "Home", "temperature": 7.5, "apparent_temperature": 5.0,
                "humidity": 81, "temperature_unit": "°C", "attribution": "ignored",
            })
        ),
        state(
            "light.kitchen",
            "on",
            json!({ "friendly_name": "Kitchen", "brightness": 128 })
        ),
        state("light.hall", "off", json!({ "friendly_name": "Hall" })),
        state(
            "light.garage",
            "unavailable",
            json!({ "friendly_name": "Garage" })
        ),
        state(
            "scene.movie_night",
            "2026-12-01T20:00:00+00:00",
            json!({ "friendly_name": "Movie night" })
        ),
        state(
            "sensor.living_room_temperature",
            "21.4",
            json!({
                "friendly_name": "Living room", "device_class": "temperature", "unit_of_measurement": "°C",
            })
        ),
        state(
            "sensor.router_uptime",
            "1234",
            json!({ "friendly_name": "Router uptime" })
        ),
        state(
            "sensor.broken",
            "unavailable",
            json!({ "device_class": "temperature" })
        ),
        state(
            "binary_sensor.front_door",
            "off",
            json!({ "friendly_name": "Front door", "device_class": "door" })
        ),
        state("person.sam", "home", json!({ "friendly_name": "Sam" })),
        state("person.robin", "Work", json!({ "friendly_name": "Robin" })),
        state("person.kit", "not_home", json!({ "friendly_name": "Kit" })),
        state("todo.shopping", "2", json!({ "friendly_name": "Shopping" })),
        state(
            "timer.pasta",
            "active",
            json!({
                "friendly_name": "Pasta", "duration": "0:10:00", "finishes_at": "2026-12-04T08:04:00+00:00",
            })
        ),
        state(
            "timer.laundry",
            "paused",
            json!({
                "friendly_name": "Laundry", "duration": "1:00:00", "remaining": "0:20:30",
            })
        ),
        state(
            "timer.tea",
            "idle",
            json!({ "friendly_name": "Tea", "duration": "0:04:00" })
        ),
        state(
            "climate.lounge",
            "heat",
            json!({ "friendly_name": "Lounge" })
        ),
        state(
            "assist_satellite.kitchen",
            "idle",
            json!({ "friendly_name": "Kitchen voice" })
        ),
        state("assist_satellite.porch", "unavailable", json!({})),
    ])
}

/// Authenticated, with the first round answered.
fn loaded() -> Session {
    let mut s = Session::new();
    s.message(json!({ "type": "auth_required", "ha_version": "2026.12.0" }));
    s.message(json!({ "type": "auth_ok", "ha_version": "2026.12.0" }));
    s.answer("get_states", states());
    s.answer(
        "config/area_registry/list",
        json!([
            { "area_id": "kitchen", "name": "Kitchen" },
            { "area_id": "lounge", "name": "Lounge" },
        ]),
    );
    s.answer("config/entity_registry/list", json!([
        { "entity_id": "light.kitchen", "area_id": "kitchen", "device_id": null },
        { "entity_id": "sensor.living_room_temperature", "area_id": null, "device_id": "dev-1" },
        { "entity_id": "switch.ignored", "area_id": "kitchen" },
    ]));
    s.answer(
        "config/device_registry/list",
        json!([{ "id": "dev-1", "area_id": "lounge" }]),
    );
    s.answer_service(
        "get_items",
        "todo.shopping",
        json!({ "items": [
            { "uid": "a1", "summary": "Oat milk", "status": "needs_action", "due": "2026-12-05" },
            { "uid": "a4", "summary": "Call", "status": "needs_action", "due": "2026-12-05T18:30:00+00:00" },
            { "uid": "a2", "summary": "Apples", "status": "completed" },
            { "uid": "a3", "summary": "  ", "status": "needs_action" },
        ]}),
    );
    s.answer_service("get_forecasts", "weather.forecast_home", json!({ "forecast": [
        { "datetime": "2026-12-04T12:00:00+00:00", "condition": "rainy", "temperature": 9, "templow": 4, "precipitation_probability": 70 },
        { "datetime": "2026-12-05T12:00:00+00:00", "condition": "sunny", "temperature": 6, "templow": 8 },
    ]}));
    s
}

#[test]
fn authenticates_then_asks_for_everything_once() {
    let mut s = Session::new();
    assert!(
        s.sent.is_empty(),
        "the host sends the token; the component waits"
    );
    s.message(json!({ "type": "auth_required" }));
    assert!(s.sent.is_empty());
    s.message(json!({ "type": "auth_ok" }));
    let types: Vec<&str> = s.sent.iter().map(|f| f["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        [
            "get_states",
            "config/area_registry/list",
            "config/entity_registry/list",
            "config/device_registry/list",
            "subscribe_events",
            "get_services",
            "subscribe_events",
            "subscribe_events"
        ]
    );
    let ids: Vec<u64> = s.sent.iter().map(|f| f["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8], "ids increase");
    assert_eq!(s.sent[4]["event_type"], "state_changed");
    assert_eq!(s.sent[6]["event_type"], "service_registered");
    assert_eq!(s.sent[7]["event_type"], "service_removed");
    assert!(s.data.is_null(), "no data before the first round is in");
}

#[test]
fn a_refused_token_is_reported() {
    let mut s = Session::new();
    let out = s.message(json!({ "type": "auth_invalid", "message": "Invalid access token" }));
    assert_eq!(
        s.error.as_deref(),
        Some("Home Assistant refused the access token")
    );
    assert_eq!(
        out["stop"], true,
        "the host must not dial again with this token"
    );
    s.call(
        json!({ "op": "act", "intent": "lights.turn_on", "params": { "light": "light.kitchen" } }),
    );
    assert_eq!(s.error.as_deref(), Some("not connected to Home Assistant"));
}

#[test]
fn the_first_round_becomes_every_capability() {
    let s = loaded();
    let d = &s.data;
    assert_eq!(
        d["weather"],
        json!({
            "location": "Home", "unit": "c",
            "current": { "condition": "partly_cloudy", "temperature": 7.5, "feels_like": 5.0, "humidity": 81 },
            "forecast": [
                { "day": "2026-12-04", "condition": "rain", "high": 9.0, "low": 4.0, "precipitation_chance": 70 },
                { "day": "2026-12-05", "condition": "clear", "high": 6.0, "low": 6.0 },
            ],
        })
    );
    assert_eq!(
        d["lights"],
        json!({
            "lights": [
                { "id": "light.hall", "name": "Hall", "on": false },
                { "id": "light.kitchen", "name": "Kitchen", "on": true, "brightness": 50, "area": "Kitchen" },
            ],
            "scenes": [{ "id": "scene.movie_night", "name": "Movie night" }],
        })
    );
    assert_eq!(
        d["sensors"],
        json!({ "sensors": [
            { "id": "binary_sensor.front_door", "name": "Front door", "kind": "contact", "value": false,
              "updated": "2026-12-04T07:30:00.123456+00:00" },
            { "id": "sensor.living_room_temperature", "name": "Living room", "kind": "temperature",
              "value": 21.4, "unit": "°C", "area": "Lounge", "updated": "2026-12-04T07:30:00.123456+00:00" },
        ]})
    );
    assert_eq!(
        d["presence"]["people"],
        json!([
            { "person": "kit", "name": "Kit", "state": "away", "since": "2026-12-04T07:30:00.123456+00:00" },
            { "person": "robin", "name": "Robin", "state": "away", "place": "Work", "since": "2026-12-04T07:30:00.123456+00:00" },
            { "person": "sam", "name": "Sam", "state": "home", "since": "2026-12-04T07:30:00.123456+00:00" },
        ])
    );
    assert_eq!(
        d["tasks"],
        json!({ "lists": [{ "id": "todo.shopping", "name": "Shopping", "items": [
            { "id": "a1", "text": "Oat milk", "done": false, "due": "2026-12-05" },
            { "id": "a4", "text": "Call", "done": false, "due": "2026-12-05T18:30:00+00:00" },
            { "id": "a2", "text": "Apples", "done": true },
        ]}]})
    );
    assert_eq!(
        d["timers"],
        json!({ "timers": [
            { "id": "timer.laundry", "name": "Laundry", "duration_seconds": 3600, "state": "paused", "remaining_seconds": 1230 },
            { "id": "timer.pasta", "name": "Pasta", "duration_seconds": 600, "state": "running",
              "ends_at": "2026-12-04T08:04:00+00:00", "remaining_seconds": 240 },
            { "id": "timer.tea", "name": "Tea", "duration_seconds": 240, "state": "done" },
        ]})
    );
}

#[test]
fn live_changes_update_the_data_and_refresh_lists() {
    let mut s = loaded();
    s.sent.clear();
    s.message(json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "light.hall",
        "new_state": state("light.hall", "on", json!({ "friendly_name": "Hall", "brightness": 255 })),
    }}}));
    assert_eq!(
        s.data["lights"]["lights"][0],
        json!({ "id": "light.hall", "name": "Hall", "on": true, "brightness": 100 })
    );

    // A list's count changed: its items are fetched again.
    s.message(json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "todo.shopping", "new_state": state("todo.shopping", "3", json!({ "friendly_name": "Shopping" })),
    }}}));
    assert!(s.sent.iter().any(|f| f["service"] == "get_items"));

    // A removed entity disappears.
    s.message(
        json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "person.kit", "new_state": null,
        }}}),
    );
    assert_eq!(s.data["presence"]["people"].as_array().unwrap().len(), 2);

    // Entities outside the capabilities are ignored.
    let before = s.data.clone();
    let out = s.message(
        json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "climate.lounge", "new_state": state("climate.lounge", "off", json!({})),
        }}}),
    );
    assert!(out.get("data").is_none());
    assert_eq!(s.data, before);
}

#[test]
fn a_reconnect_starts_over() {
    let mut s = loaded();
    s.call(json!({ "op": "closed", "reason": "server went away" }));
    s.sent.clear();
    s.call(json!({ "op": "open" }));
    s.message(json!({ "type": "auth_ok" }));
    assert_eq!(s.sent.len(), 8, "everything is asked for again");
    let out = s.call(json!({ "op": "read", "capability": "lights" }));
    assert!(
        out.get("error").is_some(),
        "no data until the new first round is in"
    );
}

#[test]
fn reads_answer_from_the_state() {
    let mut s = loaded();
    let out = s.call(json!({ "op": "read", "capability": "timers" }));
    assert_eq!(out["data"]["timers"]["timers"].as_array().unwrap().len(), 3);
    let out = s.call(json!({ "op": "read", "capability": "status" }));
    assert!(out["error"].as_str().unwrap().contains("status"));
}

#[test]
fn intents_become_service_calls() {
    let mut s = loaded();
    let mut act = |intent: &str, params: Value| {
        s.sent.clear();
        let out = s.call(json!({ "op": "act", "intent": intent, "params": params }));
        (out, s.sent.first().cloned())
    };
    let (_, f) = act(
        "lights.set_brightness",
        json!({ "light": "light.kitchen", "brightness": 40 }),
    );
    let f = f.unwrap();
    assert_eq!(
        (f["domain"].as_str(), f["service"].as_str()),
        (Some("light"), Some("turn_on"))
    );
    assert_eq!(f["target"]["entity_id"], "light.kitchen");
    assert_eq!(f["service_data"]["brightness_pct"], 40);

    let (_, f) = act(
        "lights.activate_scene",
        json!({ "scene": "scene.movie_night" }),
    );
    assert_eq!(f.unwrap()["domain"], "scene");

    let (_, f) = act(
        "voice.announce",
        json!({ "satellite": "assist_satellite.kitchen", "message": "One minute left." }),
    );
    let f = f.unwrap();
    assert_eq!(
        (f["domain"].as_str(), f["service"].as_str()),
        (Some("assist_satellite"), Some("announce"))
    );
    assert_eq!(f["target"]["entity_id"], "assist_satellite.kitchen");
    assert_eq!(f["service_data"], json!({ "message": "One minute left." }));
    // Only a satellite Home Assistant has.
    for bad in ["assist_satellite.attic", "light.kitchen"] {
        let (out, f) = act(
            "voice.announce",
            json!({ "satellite": bad, "message": "Hello." }),
        );
        assert!(out["error"].is_string() && f.is_none(), "{bad}: {out}");
    }

    let (_, f) = act(
        "tasks.add_item",
        json!({ "list": "todo.shopping", "text": "Rice" }),
    );
    let f = f.unwrap();
    assert_eq!(f["service_data"]["item"], "Rice");
    assert!(
        f["service_data"].get("due_date").is_none()
            && f["service_data"].get("due_datetime").is_none()
    );
    // A reminder: due a day, or at a time (Den Dash sends the household's offset).
    let (_, f) = act(
        "tasks.add_item",
        json!({ "list": "todo.shopping", "text": "Bins", "due": "2026-12-08" }),
    );
    assert_eq!(f.unwrap()["service_data"]["due_date"], "2026-12-08");
    let (_, f) = act(
        "tasks.add_item",
        json!({ "list": "todo.shopping", "text": "Call", "due": "2026-12-07T21:30:00-07:00" }),
    );
    assert_eq!(
        f.unwrap()["service_data"]["due_datetime"],
        "2026-12-07T21:30:00-07:00"
    );
    let (out, f) = act(
        "tasks.add_item",
        json!({ "list": "todo.shopping", "text": "Call", "due": "soon" }),
    );
    assert!(f.is_none(), "{out}");

    let (_, f) = act(
        "tasks.complete_item",
        json!({ "list": "todo.shopping", "item": "a1" }),
    );
    let f = f.unwrap();
    assert_eq!(
        (f["service"].as_str(), f["service_data"]["status"].as_str()),
        (Some("update_item"), Some("completed"))
    );

    // Its undo: the same item, open again.
    let (_, f) = act(
        "tasks.reopen_item",
        json!({ "list": "todo.shopping", "item": "a1" }),
    );
    let f = f.unwrap();
    assert_eq!(
        (
            f["service"].as_str(),
            f["service_data"]["item"].as_str(),
            f["service_data"]["status"].as_str()
        ),
        (Some("update_item"), Some("a1"), Some("needs_action"))
    );

    let (_, f) = act("timers.start", json!({ "name": "pasta", "seconds": 300 }));
    let f = f.unwrap();
    assert_eq!(
        (
            f["target"]["entity_id"].as_str(),
            f["service_data"]["duration"].as_u64()
        ),
        (Some("timer.pasta"), Some(300))
    );

    // A paused timer resumes with timer.start and no duration: it runs on with what it had left.
    let (_, f) = act("timers.resume", json!({ "timer": "timer.laundry" }));
    let f = f.unwrap();
    assert_eq!(
        (
            f["service"].as_str(),
            f["target"]["entity_id"].as_str(),
            f["service_data"].get("duration")
        ),
        (Some("start"), Some("timer.laundry"), None)
    );
}

#[test]
fn bad_intents_are_refused_without_sending() {
    let mut s = loaded();
    for (intent, params, why) in [
        (
            "lights.turn_on",
            json!({ "light": "light.nowhere" }),
            "no light light.nowhere",
        ),
        (
            "lights.turn_on",
            json!({ "light": "switch.kitchen" }),
            "no light switch.kitchen",
        ),
        ("lights.turn_on", json!({}), "needs light"),
        (
            "lights.set_brightness",
            json!({ "light": "light.kitchen", "brightness": 140 }),
            "0 to 100",
        ),
        (
            "timers.start",
            json!({ "name": "boiled eggs", "seconds": 300 }),
            "no timer named",
        ),
        // Only a paused timer resumes: timer.start would start a running or idle one afresh.
        (
            "timers.resume",
            json!({ "timer": "timer.pasta" }),
            "isn't paused",
        ),
        (
            "timers.resume",
            json!({ "timer": "timer.tea" }),
            "isn't paused",
        ),
        (
            "media_player.play",
            json!({ "player": "x" }),
            "doesn't carry out",
        ),
    ] {
        s.sent.clear();
        s.call(json!({ "op": "act", "intent": intent, "params": params }));
        assert!(
            s.error.as_deref().unwrap_or("").contains(why),
            "{intent}: {:?}",
            s.error
        );
        assert!(s.sent.is_empty(), "{intent} sent nothing");
    }
}

#[test]
fn a_failed_command_is_reported() {
    let mut s = loaded();
    s.sent.clear();
    s.call(
        json!({ "op": "act", "intent": "lights.turn_off", "params": { "light": "light.kitchen" } }),
    );
    let id = s.sent[0]["id"].as_u64().unwrap();
    s.message(json!({ "id": id, "type": "result", "success": false, "error": { "code": "home_assistant_error", "message": "Device offline" } }));
    assert_eq!(
        s.error.as_deref(),
        Some("Home Assistant refused the command: Device offline")
    );
}

#[test]
fn bad_input_never_panics() {
    for input in [
        "",
        "null",
        "[]",
        "{}",
        r#"{"op":"message","text":"not json"}"#,
        r#"{"op":"message","text":"{\"type\":\"result\",\"id\":99}"}"#,
        r#"{"op":"act"}"#,
    ] {
        let out: Value = serde_json::from_str(&handle(input)).unwrap();
        assert!(out.is_object(), "{input}");
    }
}

#[test]
fn time_helpers() {
    assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        epoch("2026-12-04T08:00:00+01:00"),
        epoch("2026-12-04T07:00:00Z")
    );
    assert_eq!(
        epoch("2026-12-04T08:00:00.5-00:30"),
        epoch("2026-12-04T08:30:00Z")
    );
    assert_eq!(
        seconds_between("2026-12-04T08:00:00+00:00", "2026-12-04T07:00:00+00:00"),
        Some(0)
    );
    assert_eq!(hms("1:02:03"), Some(3723));
    assert_eq!(hms("90"), None);
    assert_eq!(
        date_part("2026-12-05T10:00:00+00:00").as_deref(),
        Some("2026-12-05")
    );
    assert_eq!(date_part("tomorrow"), None);
}

#[test]
fn a_successful_sign_in_never_asks_to_stop() {
    let mut s = Session::new();
    let out = s.message(json!({ "type": "auth_ok" }));
    assert!(out.get("stop").is_none());
}

/// A large home: 3,000 entities, most of them sensors no capability shows.
fn large_home() -> Value {
    let mut states = Vec::new();
    for i in 0..1200 {
        states.push(state(
            &format!("sensor.signal_{i}"),
            "-61",
            json!({ "friendly_name": format!("Plug {i} signal"), "device_class": "signal_strength",
                    "unit_of_measurement": "dBm", "state_class": "measurement" }),
        ));
        states.push(state(
            &format!("sensor.misc_{i}"),
            "ok",
            json!({ "friendly_name": format!("Thing {i}"), "icon": "mdi:information" }),
        ));
    }
    for i in 0..300 {
        states.push(state(
            &format!("sensor.room_{i}_temperature"),
            "20.5",
            json!({ "friendly_name": format!("Room {i} temperature"), "device_class": "temperature",
                    "unit_of_measurement": "°C", "state_class": "measurement" }),
        ));
        states.push(state(
            &format!("light.lamp_{i}"),
            "off",
            json!({ "friendly_name": format!("Lamp {i}"), "supported_color_modes": ["brightness"],
                    "color_mode": null, "brightness": null }),
        ));
    }
    Value::Array(states)
}

#[test]
fn a_large_home_fits_and_tracks_changes() {
    let mut s = Session::new();
    s.message(json!({ "type": "auth_ok" }));
    let home = large_home();
    assert_eq!(home.as_array().unwrap().len(), 3000);
    let registry: Vec<Value> = home
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json!({ "entity_id": e["entity_id"], "area_id": null, "device_id": format!("dev-{}", e["entity_id"]) }))
        .collect();
    let devices: Vec<Value> = registry
        .iter()
        .map(|r| json!({ "id": r["device_id"], "area_id": "lounge" }))
        .collect();
    s.answer("get_states", home);
    s.answer(
        "config/area_registry/list",
        json!([{ "area_id": "lounge", "name": "Lounge" }]),
    );
    s.answer("config/entity_registry/list", Value::Array(registry));
    s.answer("config/device_registry/list", Value::Array(devices));

    let size = s.state.to_string().len();
    assert!(size < 256 * 1024, "state is {size} bytes");
    assert_eq!(s.data["sensors"]["sensors"].as_array().unwrap().len(), 300);
    assert_eq!(s.data["lights"]["lights"].as_array().unwrap().len(), 300);
    assert_eq!(s.data["sensors"]["sensors"][0]["area"], "Lounge");

    // A change to one of them still comes through.
    s.message(json!({ "id": 5, "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "light.lamp_7",
        "new_state": state("light.lamp_7", "on", json!({ "friendly_name": "Lamp 7", "brightness": 255 })),
    } } }));
    let lamp = s.data["lights"]["lights"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "light.lamp_7")
        .unwrap()
        .clone();
    assert_eq!(lamp["on"], true);
    assert_eq!(lamp["brightness"], 100);
}

#[test]
fn frames_that_arrive_together_are_handled_in_order_in_one_call() {
    let mut s = loaded();
    let ev = |st: &str| {
        json!({ "id": 5, "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "light.kitchen",
            "new_state": state("light.kitchen", st, json!({ "friendly_name": "Kitchen" })),
        } } })
        .to_string()
    };
    let out =
        s.call(json!({ "op": "messages", "texts": [ev("on"), ev("off"), "not json", ev("on")] }));
    let kitchen = out["data"]["lights"]["lights"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["id"] == "light.kitchen")
        .unwrap()
        .clone();
    assert_eq!(kitchen["on"], true, "the last frame wins");
    assert!(out["error"].as_str().unwrap().contains("not JSON"));
}

#[test]
fn a_voice_satellite_s_state_follows_home_assistant() {
    let mut s = loaded();
    assert_eq!(
        s.data["voice"],
        json!({ "satellites": [
            { "id": "assist_satellite.kitchen", "name": "Kitchen voice", "state": "idle" },
            { "id": "assist_satellite.porch", "name": "porch", "state": "unavailable" },
        ]})
    );
    for st in ["listening", "processing", "responding", "idle", "unknown"] {
        s.message(json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "assist_satellite.kitchen",
            "new_state": state("assist_satellite.kitchen", st, json!({ "friendly_name": "Kitchen voice" })),
        }}}));
        let want = if st == "unknown" { "unavailable" } else { st };
        assert_eq!(s.data["voice"]["satellites"][0]["state"], want, "{st}");
    }
}

#[test]
fn a_calendar_lists_its_events_and_takes_new_ones() {
    let mut s = loaded();
    s.sent.clear();
    // A calendar appears: Den Dash subscribes to its events. This Home Assistant is older than
    // 2026.5 and doesn't know the command, so they are read with get_events instead.
    s.message(
        json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "calendar.family",
            "new_state": state("calendar.family", "off", json!({ "friendly_name": "Family" })),
        }}}),
    );
    let sub = s
        .sent
        .iter()
        .find(|f| f["type"] == "calendar/event/subscribe")
        .cloned()
        .unwrap();
    s.message(json!({ "id": sub["id"], "type": "result", "success": false,
        "error": { "code": "unknown_command", "message": "Unknown command." } }));
    let ask = s
        .sent
        .iter()
        .find(|f| f["service"] == "get_events")
        .cloned()
        .unwrap();
    assert_eq!(ask["target"]["entity_id"], "calendar.family");
    assert_eq!(ask["return_response"], true);
    s.answer_service("get_events", "calendar.family", json!({ "events": [
        { "start": "2026-12-05", "end": "2026-12-06", "summary": "Bake sale" },
        { "start": "2026-12-04T17:00:00+00:00", "end": "2026-12-04T18:00:00+00:00", "summary": "Swim", "location": "Pool" },
        { "start": "2026-12-06", "end": "2026-12-07", "summary": "   " },
    ]}));
    let cal = &s.data["calendar"];
    assert_eq!(
        cal["calendars"],
        json!([{ "id": "calendar.family", "name": "Family" }])
    );
    let ev = cal["events"].as_array().unwrap();
    assert_eq!(ev.len(), 2, "an event with no title is left out: {cal}");
    assert_eq!(ev[0]["all_day"], true);
    assert_eq!(ev[0]["calendar"], "calendar.family");
    assert_eq!(ev[1]["all_day"], false);
    assert_eq!(ev[1]["location"], "Pool");
    // Without uids, events are named by their place and can't be removed.
    assert_eq!(ev[0]["id"], "calendar.family#0");
    let out = s.call(json!({ "op": "act", "intent": "calendar.remove_event",
        "params": { "calendar": "calendar.family", "uid": "anything" } }));
    assert_eq!(out["error"], NEEDS_SUBSCRIBE, "{out}");

    // An all-day event, and a timed one.
    let mut act = |params: Value| {
        s.sent.clear();
        let out = s.call(json!({ "op": "act", "intent": "calendar.add_event", "params": params }));
        (out, s.sent.first().cloned())
    };
    let (_, f) = act(
        json!({ "calendar": "calendar.family", "title": "Dentist", "start": "2026-12-08", "end": "2026-12-09" }),
    );
    let f = f.unwrap();
    assert_eq!(
        (f["domain"].as_str(), f["service"].as_str()),
        (Some("calendar"), Some("create_event"))
    );
    assert_eq!(f["target"]["entity_id"], "calendar.family");
    assert_eq!(
        f["service_data"],
        json!({ "summary": "Dentist", "start_date": "2026-12-08", "end_date": "2026-12-09" })
    );
    let (_, f) = act(
        json!({ "calendar": "calendar.family", "title": "Call", "start": "2026-12-08T09:00:00-07:00", "end": "2026-12-08T10:00:00-07:00" }),
    );
    assert_eq!(
        f.unwrap()["service_data"],
        json!({ "summary": "Call", "start_date_time": "2026-12-08T09:00:00-07:00", "end_date_time": "2026-12-08T10:00:00-07:00" })
    );
    // A day and a time mixed, or a calendar Home Assistant doesn't have: refused, nothing sent.
    let (out, f) = act(
        json!({ "calendar": "calendar.family", "title": "X", "start": "2026-12-08", "end": "2026-12-08T10:00:00-07:00" }),
    );
    assert!(out["error"].is_string() && f.is_none(), "{out}");
    let (out, f) = act(
        json!({ "calendar": "calendar.work", "title": "X", "start": "2026-12-08", "end": "2026-12-09" }),
    );
    assert!(out["error"].is_string() && f.is_none(), "{out}");

    // Once Home Assistant has added it, the calendar is read again, so the new event shows.
    s.sent.clear();
    s.call(json!({ "op": "act", "intent": "calendar.add_event", "params": { "calendar": "calendar.family", "title": "Dentist", "start": "2026-12-08", "end": "2026-12-09" } }));
    let id = s.sent[0]["id"].as_u64().unwrap();
    s.sent.clear();
    s.message(json!({ "id": id, "type": "result", "success": true, "result": null }));
    assert!(
        s.sent
            .iter()
            .any(|f| f["service"] == "get_events" && f["target"]["entity_id"] == "calendar.family"),
        "{:?}",
        s.sent
    );
}

#[test]
fn a_subscribed_calendar_names_events_by_uid_and_removes_one() {
    let mut s = loaded();
    s.sent.clear();
    s.message(
        json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "calendar.family",
            "new_state": state("calendar.family", "off", json!({ "friendly_name": "Family" })),
        }}}),
    );
    // Subscribed for the next 14 days from now; no get_events.
    let sub = s
        .sent
        .iter()
        .find(|f| f["type"] == "calendar/event/subscribe")
        .cloned()
        .unwrap();
    assert_eq!(sub["entity_id"], "calendar.family");
    assert_eq!(sub["start"], NOW);
    assert_eq!(sub["end"], "2026-12-18T08:00:00+00:00");
    assert!(!s.sent.iter().any(|f| f["service"] == "get_events"));
    s.message(json!({ "id": sub["id"], "type": "result", "success": true, "result": null }));
    let push = |s: &mut Session, events: Value| {
        s.message(json!({ "id": sub["id"], "type": "event", "event": { "events": events } }));
    };
    push(
        &mut s,
        json!([
            { "start": "2026-12-05", "end": "2026-12-06", "summary": "Bake sale", "uid": "bake@family", "all_day": true },
            { "start": "2026-12-07T09:00:00+00:00", "end": "2026-12-07T10:00:00+00:00", "summary": "Swim",
              "uid": "swim@family", "rrule": "FREQ=WEEKLY", "all_day": false },
        ]),
    );
    let ev = s.data["calendar"]["events"].as_array().unwrap().clone();
    assert_eq!(ev[0]["id"], "calendar.family/bake@family");
    // A repeating event is named by its place: removing it here would take the whole series.
    assert_eq!(ev[1]["id"], "calendar.family#1");

    // Removed by uid, on that calendar only.
    let act = |s: &mut Session, params: Value| {
        s.sent.clear();
        let out =
            s.call(json!({ "op": "act", "intent": "calendar.remove_event", "params": params }));
        (out, s.sent.first().cloned())
    };
    let (_, f) = act(
        &mut s,
        json!({ "calendar": "calendar.family", "uid": "bake@family" }),
    );
    let f = f.unwrap();
    assert_eq!(f["type"], "calendar/event/delete");
    assert_eq!(f["entity_id"], "calendar.family");
    assert_eq!(f["uid"], "bake@family");
    assert_eq!(
        f.as_object().unwrap().len(),
        4,
        "type, id, entity_id and uid only: {f}"
    );
    for (params, why) in [
        (
            json!({ "calendar": "calendar.family", "uid": "swim@family" }),
            "repeating",
        ),
        (
            json!({ "calendar": "calendar.family", "uid": "gone@family" }),
            "isn't on the calendar",
        ),
        (
            json!({ "calendar": "calendar.work", "uid": "bake@family" }),
            "has no calendar",
        ),
    ] {
        let (out, f) = act(&mut s, params.clone());
        assert!(
            out["error"].as_str().is_some_and(|e| e.contains(why)) && f.is_none(),
            "{params}: {out}"
        );
    }
    // The answer doesn't ask for the calendar again: the subscription brings the change.
    s.sent.clear();
    s.call(json!({ "op": "act", "intent": "calendar.remove_event",
        "params": { "calendar": "calendar.family", "uid": "bake@family" } }));
    let id = s.sent[0]["id"].clone();
    s.sent.clear();
    s.message(json!({ "id": id, "type": "result", "success": true, "result": null }));
    assert!(s.sent.is_empty(), "{:?}", s.sent);
    push(&mut s, json!([]));
    assert_eq!(s.data["calendar"]["events"], json!([]));

    // The next day, the window moves on: unsubscribed and subscribed again from the new now.
    s.now = "2026-12-05T00:00:01+00:00".into();
    s.sent.clear();
    s.message(json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "light.reading_lamp", "new_state": state("light.reading_lamp", "on", json!({})) }}}));
    let unsub = s
        .sent
        .iter()
        .find(|f| f["type"] == "unsubscribe_events")
        .cloned()
        .unwrap();
    assert_eq!(unsub["subscription"], sub["id"]);
    let again = s
        .sent
        .iter()
        .find(|f| f["type"] == "calendar/event/subscribe")
        .cloned()
        .unwrap();
    assert_eq!(again["end"], "2026-12-19T00:00:01+00:00");
    // Its old subscription's events no longer count; the new one's do.
    push(
        &mut s,
        json!([{ "start": "2026-12-09", "end": "2026-12-10", "summary": "Old", "uid": "old" }]),
    );
    assert_eq!(s.data["calendar"]["events"], json!([]));

    // The calendar goes: unsubscribed.
    s.message(json!({ "id": again["id"], "type": "result", "success": true, "result": null }));
    s.sent.clear();
    s.message(
        json!({ "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "calendar.family", "new_state": null }}}),
    );
    assert!(
        s.sent
            .iter()
            .any(|f| f["type"] == "unsubscribe_events" && f["subscription"] == again["id"])
    );
}

#[test]
fn days_are_added_across_months_and_years() {
    assert_eq!(add_days("2026-12-04", 14).as_deref(), Some("2026-12-18"));
    assert_eq!(add_days("2026-12-25", 14).as_deref(), Some("2027-01-08"));
    assert_eq!(add_days("2028-02-20", 14).as_deref(), Some("2028-03-05"));
    assert_eq!(add_days("2027-02-20", 14).as_deref(), Some("2027-03-06"));
    assert_eq!(add_days("2026-13-01", 1), None);
}

#[test]
fn a_camera_s_config_and_diagnostic_lights_are_left_out() {
    let mut s = Session::new();
    s.message(json!({ "type": "auth_ok", "ha_version": "2026.12.0" }));
    s.answer(
        "get_states",
        json!([
            state(
                "light.porch_cam_floodlight",
                "on",
                json!({ "friendly_name": "Porch camera floodlight", "brightness": 255 })
            ),
            state(
                "light.porch_cam_status_led",
                "on",
                json!({ "friendly_name": "Porch camera status LED", "brightness": 128 })
            ),
            state(
                "light.porch_cam_ir",
                "off",
                json!({ "friendly_name": "Porch camera infrared" })
            ),
            state(
                "light.kitchen",
                "off",
                json!({ "friendly_name": "Kitchen" })
            ),
            state(
                "scene.cam_night",
                "unknown",
                json!({ "friendly_name": "Camera night mode" })
            ),
        ]),
    );
    s.answer("config/area_registry/list", json!([]));
    s.answer(
        "config/entity_registry/list",
        json!([
            { "entity_id": "light.porch_cam_floodlight", "entity_category": null, "device_id": "cam" },
            { "entity_id": "light.porch_cam_status_led", "entity_category": "config", "device_id": "cam" },
            { "entity_id": "light.porch_cam_ir", "entity_category": "diagnostic", "device_id": "cam" },
            { "entity_id": "light.kitchen" },
            { "entity_id": "scene.cam_night", "entity_category": "config" },
        ]),
    );
    s.answer("config/device_registry/list", json!([]));
    let ids: Vec<&str> = s.data["lights"]["lights"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    // The floodlight lights the porch: it stays. The status LED and the infrared are the camera's
    // settings: they don't.
    assert_eq!(ids, ["light.kitchen", "light.porch_cam_floodlight"]);
    assert_eq!(s.data["lights"]["scenes"], json!([]));
    // Kept across calls (the state round-trips), and a later change doesn't bring them back.
    s.message(json!({ "id": 5, "type": "event", "event": { "event_type": "state_changed", "data": {
        "entity_id": "light.porch_cam_status_led",
        "new_state": state("light.porch_cam_status_led", "off", json!({ "friendly_name": "Porch camera status LED" })),
    } } }));
    assert_eq!(s.data["lights"]["lights"].as_array().unwrap().len(), 2);
}

#[test]
fn a_light_that_is_on_is_never_at_0_percent() {
    let mut s = loaded();
    for (raw, pct) in [(1, 1), (2, 1), (3, 1), (128, 50), (254, 100), (255, 100)] {
        s.message(json!({ "id": 5, "type": "event", "event": { "event_type": "state_changed", "data": {
            "entity_id": "light.kitchen",
            "new_state": state("light.kitchen", "on", json!({ "friendly_name": "Kitchen", "brightness": raw })),
        } } }));
        let kitchen = s.data["lights"]["lights"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == "light.kitchen")
            .unwrap()
            .clone();
        assert_eq!(kitchen["brightness"], pct, "brightness {raw} of 255");
    }
}

/// D66: Home Assistant's notify services are where Den Dash's one line to the operator can go.
/// The list follows Home Assistant, and `update.notify` calls only a service on it, in the notify
/// domain, with the line and Den Dash's title and nothing else.
#[test]
fn notify_services_are_listed_kept_current_and_the_only_ones_a_line_goes_to() {
    let mut s = loaded();
    assert!(
        s.data["voice"].get("notify").is_none(),
        "none until Home Assistant lists them"
    );
    s.answer(
        "get_services",
        json!({
            "notify": {
                "mobile_app_pixel": {}, "notify": {}, "send_message": {},
                "Bad Name": {}, "persistent_notification": {},
            },
            "light": { "turn_on": {} },
        }),
    );
    assert_eq!(
        s.data["voice"]["notify"],
        json!(["mobile_app_pixel", "notify", "persistent_notification"]),
        "send_message needs a target, and a name that isn't plain is left out"
    );
    // Added and removed as Home Assistant says.
    s.message(
        json!({ "type": "event", "event": { "event_type": "service_registered",
        "data": { "domain": "notify", "service": "mobile_app_tablet" } } }),
    );
    s.message(
        json!({ "type": "event", "event": { "event_type": "service_removed",
        "data": { "domain": "notify", "service": "notify" } } }),
    );
    s.message(
        json!({ "type": "event", "event": { "event_type": "service_registered",
        "data": { "domain": "light", "service": "flash_all" } } }),
    );
    assert_eq!(
        s.data["voice"]["notify"],
        json!([
            "mobile_app_pixel",
            "mobile_app_tablet",
            "persistent_notification"
        ])
    );

    let mut act = |params: Value| {
        s.sent.clear();
        let out = s.call(json!({ "op": "act", "intent": "update.notify", "params": params }));
        (
            out["error"].as_str().map(str::to_string),
            s.sent.first().cloned(),
        )
    };
    let line = "Den Dash updated to v0.1.0-beta.34 (from v0.1.0-beta.33)";
    let (e, f) = act(json!({ "service": "mobile_app_pixel", "message": line }));
    assert_eq!(e, None);
    let mut f = f.unwrap();
    assert!(f["id"].is_u64());
    f.as_object_mut().unwrap().remove("id");
    assert_eq!(
        f,
        json!({ "type": "call_service", "domain": "notify", "service": "mobile_app_pixel",
                "service_data": { "message": line, "title": "Den Dash" } })
    );
    for (params, why) in [
        (
            json!({ "service": "notify", "message": line }),
            "removed from Home Assistant",
        ),
        (
            json!({ "service": "send_message", "message": line }),
            "needs a target",
        ),
        (
            json!({ "service": "light.turn_on", "message": line }),
            "another domain",
        ),
        (json!({ "service": "mobile_app_pixel" }), "no line"),
        (
            json!({ "service": "mobile_app_pixel", "message": "two\nlines" }),
            "more than a line",
        ),
        (
            json!({ "service": "mobile_app_pixel", "message": "x".repeat(301) }),
            "too long",
        ),
    ] {
        let (e, f) = act(params);
        assert!(e.is_some() && f.is_none(), "{why}");
    }
}
