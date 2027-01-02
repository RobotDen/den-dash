//! The first-party Home Assistant component (packs/home-assistant) loads in the component host and
//! speaks its protocol. Its logic is tested in its own crate; this proves the built `.wasm` that
//! ships in the pack is one the host can run.

use den_dash::component::{Host, Limits};
use serde_json::{Value, json};
use std::path::Path;

const WASM: &[u8] = include_bytes!("../packs/home-assistant/home-assistant.wasm");

fn call(h: &Host, c: &den_dash::component::Loaded, input: Value) -> Value {
    serde_json::from_str(&h.render(c, &input.to_string()).expect("the call succeeds"))
        .expect("the component answers JSON")
}

#[test]
fn the_shipped_component_loads_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    let h = Host::new(
        &dir.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        Limits::default(),
    )
    .unwrap();
    let installed = h.install(WASM).expect("the component installs");
    let c = h.load(&installed.key).expect("and loads");

    let now = "2026-12-04T08:00:00+00:00";
    let out = call(&h, &c, json!({ "op": "open", "now": now, "state": null }));
    let state = out["state"].clone();
    let out = call(
        &h,
        &c,
        json!({
            "op": "message", "now": now, "state": state,
            "text": json!({ "type": "auth_ok" }).to_string(),
        }),
    );
    let sent: Vec<&str> = out["send"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["type"].as_str().unwrap())
        .collect();
    assert_eq!(sent[0], "get_states");
    assert!(sent.contains(&"subscribe_events"));
}

// --- End to end: the built-in pack against a local fake Home Assistant ---------------------------

use den_dash::capability::{Binding, Capability};
use den_dash::egress::Resolve;
use den_dash::integration_host::Integrations;
use den_dash::integration_socket::Timing;
use den_dash::pack::Registry;
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "invented-token";

/// Points every name at the fake server on loopback.
struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

/// What the fake Home Assistant saw and can be told to do.
struct Fake {
    port: u16,
    connections: Arc<AtomicUsize>,
    /// Every frame after sign-in, and every sign-in token presented.
    frames: mpsc::UnboundedReceiver<Value>,
    /// Drops the current connection.
    drop_now: Arc<Notify>,
}

/// A local server that speaks enough of Home Assistant's WebSocket API, with invented data: a
/// reading lamp that is off, turned on by an event once the client subscribes.
async fn fake_home_assistant() -> Fake {
    fake_home_assistant_with(Cal::None).await
}

/// The fake's family calendar: none, one on a Home Assistant before 2026.5 (get_events only, no
/// uids), or one on a later one (events subscribed to, with uids, and removable).
#[derive(Clone, Copy, PartialEq)]
enum Cal {
    None,
    Old,
    New,
}

/// The fake, with a family calendar too when `calendar` is set: one event on it, and every event
/// added to it kept, so its next list shows it.
async fn fake_home_assistant_with(cal: Cal) -> Fake {
    let calendar = cal != Cal::None;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let drop_now = Arc::new(Notify::new());
    let (tx, frames) = mpsc::unbounded_channel();
    let (count, dropper) = (connections.clone(), drop_now.clone());
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let tx = tx.clone();
            let dropper = dropper.clone();
            let send = |v: Value| Message::text(v.to_string());
            ws.send(send(json!({ "type": "auth_required" })))
                .await
                .unwrap();
            let Some(Ok(Message::Text(auth))) = ws.next().await else {
                continue;
            };
            let auth: Value = serde_json::from_str(&auth).unwrap();
            tx.send(auth.clone()).ok();
            if auth["access_token"] != TOKEN {
                ws.send(send(
                    json!({ "type": "auth_invalid", "message": "Invalid access token" }),
                ))
                .await
                .ok();
                continue;
            }
            ws.send(send(json!({ "type": "auth_ok" }))).await.unwrap();
            let mut events = vec![json!({
                "start": "2026-12-08", "end": "2026-12-09", "summary": "Bins out",
            })];
            if cal == Cal::New {
                events[0]["uid"] = "bins".into();
            }
            // The calendar subscription's id, once there is one, and the uids handed out.
            let mut sub: Option<Value> = None;
            let mut made = 0;
            loop {
                let frame = tokio::select! {
                    f = ws.next() => f,
                    _ = dropper.notified() => break,
                };
                let Some(Ok(Message::Text(text))) = frame else {
                    break;
                };
                let f: Value = serde_json::from_str(&text).unwrap();
                tx.send(f.clone()).ok();
                let id = f["id"].clone();
                let result = |r: Value| {
                    send(json!({ "id": id, "type": "result", "success": true, "result": r }))
                };
                match f["type"].as_str().unwrap_or("") {
                    "get_states" => {
                        let mut states = vec![json!({
                            "entity_id": "light.reading_lamp", "state": "off",
                            "attributes": { "friendly_name": "Reading lamp" },
                            "last_changed": "2026-12-04T07:30:00+00:00",
                        })];
                        if calendar {
                            states.push(json!({
                                "entity_id": "calendar.family", "state": "off",
                                "attributes": { "friendly_name": "Family" },
                                "last_changed": "2026-12-04T07:30:00+00:00",
                            }));
                        }
                        ws.send(result(Value::Array(states))).await.unwrap()
                    }
                    "call_service" if calendar && f["domain"] == "calendar" => {
                        if f["service"] == "create_event" {
                            let d = &f["service_data"];
                            let mut e = json!({
                                "start": d.get("start_date").or(d.get("start_date_time")),
                                "end": d.get("end_date").or(d.get("end_date_time")),
                                "summary": d["summary"],
                            });
                            if cal == Cal::New {
                                made += 1;
                                e["uid"] = format!("made-{made}").into();
                            }
                            events.push(e);
                            ws.send(result(Value::Null)).await.unwrap();
                            // A real Home Assistant takes a moment to list it: a display that
                            // reads its cards at once would miss it.
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            if let Some(s) = &sub {
                                ws.send(send(json!({ "id": s, "type": "event",
                                    "event": { "events": events.clone() } })))
                                    .await
                                    .unwrap();
                            }
                        } else {
                            if events.len() > 1 {
                                tokio::time::sleep(Duration::from_millis(300)).await;
                            }
                            ws.send(result(json!({ "response": {
                                "calendar.family": { "events": events.clone() },
                            } })))
                            .await
                            .unwrap()
                        }
                    }
                    "calendar/event/subscribe" if cal == Cal::New => {
                        sub = Some(id.clone());
                        ws.send(result(Value::Null)).await.unwrap();
                        ws.send(send(json!({ "id": id, "type": "event",
                            "event": { "events": events.clone() } })))
                            .await
                            .unwrap();
                    }
                    "calendar/event/subscribe" => ws
                        .send(send(json!({ "id": id, "type": "result", "success": false,
                            "error": { "code": "unknown_command", "message": "Unknown command." } })))
                        .await
                        .unwrap(),
                    "calendar/event/delete" if cal == Cal::New => {
                        events.retain(|e| e["uid"] != f["uid"]);
                        ws.send(result(Value::Null)).await.unwrap();
                        if let Some(s) = &sub {
                            ws.send(send(json!({ "id": s, "type": "event",
                                "event": { "events": events.clone() } })))
                                .await
                                .unwrap();
                        }
                    }
                    "subscribe_events" => {
                        ws.send(result(Value::Null)).await.unwrap();
                        ws.send(send(json!({
                            "id": id, "type": "event",
                            "event": { "event_type": "state_changed", "data": {
                                "entity_id": "light.reading_lamp",
                                "new_state": {
                                    "entity_id": "light.reading_lamp", "state": "on",
                                    "attributes": { "friendly_name": "Reading lamp", "brightness": 128 },
                                    "last_changed": "2026-12-04T07:31:00+00:00",
                                },
                            } },
                        })))
                        .await
                        .unwrap();
                    }
                    // Where a line to the operator can go (D66).
                    "get_services" => ws
                        .send(result(json!({
                            "notify": { "mobile_app_pixel": {}, "send_message": {} },
                            "light": { "turn_on": {} },
                        })))
                        .await
                        .unwrap(),
                    _ => ws.send(result(json!([]))).await.unwrap(),
                }
            }
        }
    });
    Fake {
        port,
        connections,
        frames,
        drop_now,
    }
}

fn hub_binding(port: u16, token: &str) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://hub.example:{port}").into(),
    );
    settings.insert("token".into(), token.into());
    Binding {
        id: "house-lights".into(),
        capability: Capability::Lights,
        provider: "home-assistant/hub".into(),
        label: "House".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    }
}

fn hub_host(dir: &Path) -> Integrations {
    Integrations::new(
        &dir.join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        Arc::new(den_dash::integration_host::Egress {
            resolver: Arc::new(Loopback),
        }),
    )
    .unwrap()
    .with_resolver(Arc::new(Loopback))
    .with_socket_timing(Timing {
        backoff_start: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        ..Timing::default()
    })
}

/// Wait until `check` holds for the binding's lights, or fail after a few seconds.
async fn until(
    ints: &Integrations,
    b: &Binding,
    what: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    for _ in 0..200 {
        if let Some(d) = ints.read(b).and_then(|r| r.data)
            && let Ok(v) = serde_json::to_value(d)
            && check(&v)
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}: {:?}", ints.read(b));
}

#[tokio::test(flavor = "multi_thread")]
async fn home_assistant_signs_in_updates_live_acts_and_reconnects() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_home_assistant().await;
    let ints = hub_host(tmp.path());
    let reg = Registry::builtin_only();
    let b = hub_binding(fake.port, TOKEN);
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    // The host signs in with the token, then the component asks for everything it shows.
    let auth = fake.frames.recv().await.unwrap();
    assert_eq!(auth, json!({ "type": "auth", "access_token": TOKEN }));
    assert_eq!(fake.frames.recv().await.unwrap()["type"], "get_states");

    // The lamp was off; the event after subscribing turned it on at half brightness.
    let lights = until(&ints, &b, "the event's update", |v| {
        v["lights"][0]["on"] == true
    })
    .await;
    assert_eq!(lights["lights"][0]["id"], "light.reading_lamp");
    assert_eq!(lights["lights"][0]["brightness"], 50);
    assert!(ints.read(&b).unwrap().error.is_none());

    // A card's action becomes a service call on the same socket.
    let mut params = serde_json::Map::new();
    params.insert("light".into(), "light.reading_lamp".into());
    params.insert("brightness".into(), 30.into());
    ints.act(&b, "lights.set_brightness", &params).unwrap();
    let call = loop {
        let f = fake.frames.recv().await.unwrap();
        if f["type"] == "call_service" {
            break f;
        }
    };
    assert_eq!(call["domain"], "light");
    assert_eq!(call["service"], "turn_on");
    assert_eq!(call["target"]["entity_id"], "light.reading_lamp");
    assert_eq!(call["service_data"]["brightness_pct"], 30);
    // An entity Home Assistant never reported is refused, and nothing is sent.
    params.insert("light".into(), "light.not_there".into());
    assert!(ints.act(&b, "lights.turn_on", &params).is_err());

    // The link drops: the last data stays, marked as not connected, until the host dials again.
    fake.drop_now.notify_one();
    for _ in 0..200 {
        if fake.connections.load(Ordering::SeqCst) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        fake.connections.load(Ordering::SeqCst),
        2,
        "the host reconnects"
    );
    let again = loop {
        let f = fake.frames.recv().await.unwrap();
        if f["type"] == "auth" {
            break f;
        }
    };
    assert_eq!(again["access_token"], TOKEN);
    until(&ints, &b, "data after reconnecting", |v| {
        v["lights"][0]["on"] == true
    })
    .await;
    for _ in 0..200 {
        if ints.read(&b).unwrap().error.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        ints.read(&b).unwrap().error.is_none(),
        "{:?}",
        ints.read(&b)
    );

    // Unbinding closes the connection.
    ints.hold_connections(&reg, &[]);
    assert!(ints.read(&b).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_reported_without_showing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_home_assistant().await;
    let ints = hub_host(tmp.path());
    let reg = Registry::builtin_only();
    let b = hub_binding(fake.port, "invented-wrong-token");
    ints.hold_connections(&reg, std::slice::from_ref(&b));
    assert_eq!(
        fake.frames.recv().await.unwrap()["access_token"],
        "invented-wrong-token"
    );
    for _ in 0..200 {
        if ints
            .read(&b)
            .and_then(|r| r.error)
            .is_some_and(|e| e.contains("token"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let read = ints.read(&b).unwrap();
    let error = read.error.unwrap();
    assert_eq!(error, "Home Assistant refused the access token");
    assert!(read.data.is_none());
    // Not retried: each try is a failed login, and Home Assistant can ban the address.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(
        fake.connections.load(Ordering::SeqCst),
        1,
        "dialled once only"
    );
    // New settings (a new token) start a new connection.
    let fixed = hub_binding(fake.port, TOKEN);
    ints.hold_connections(&reg, std::slice::from_ref(&fixed));
    until(&ints, &fixed, "data with the new token", |v| {
        v["lights"][0]["on"] == true
    })
    .await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 2);
    assert!(!error.contains("invented"), "{error}");
}

/// The Home Assistant pack with a manifest that lets its component send only `get_states` on
/// events: everything else it sends then is what a hostile component would try.
fn strict_registry() -> Registry {
    const MANIFEST: &str = include_str!("../packs/home-assistant/den-pack.toml");
    let start = MANIFEST.find("on_events = [").unwrap();
    let end = start + MANIFEST[start..].find("]\n").unwrap() + 2;
    let strict = format!(
        "{}on_events = [{{ type = \"get_states\" }}]\n{}",
        &MANIFEST[..start],
        &MANIFEST[end..]
    );
    let pack = den_dash::pack::Pack::load(den_dash::pack::Source::Builtin, &|p| {
        (p == "den-pack.toml").then(|| strict.clone().into_bytes())
    })
    .unwrap();
    Registry::from_packs(vec![pack])
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_a_manifest_doesnt_allow_on_events_are_refused_and_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_home_assistant().await;
    let ints = hub_host(tmp.path());
    let b = hub_binding(fake.port, TOKEN);
    ints.hold_connections(&strict_registry(), std::slice::from_ref(&b));

    assert_eq!(fake.frames.recv().await.unwrap()["type"], "auth");
    // After auth_ok the component asks for five things; only get_states is allowed through.
    let mut got = Vec::new();
    while let Ok(Some(f)) =
        tokio::time::timeout(Duration::from_millis(1500), fake.frames.recv()).await
    {
        got.push(f["type"].as_str().unwrap_or("").to_string());
    }
    assert_eq!(got, ["get_states"], "nothing else reached the service");
    let error = ints.read(&b).unwrap().error.unwrap();
    assert!(error.contains("isn't allowed"), "{error}");
}

/// The Home Assistant pack with a manifest under which `lights.set_brightness` may only turn a
/// light off: the component's real frame (`light.turn_on`) is then what a hostile component would
/// send in place of the call its action names.
fn mismatched_registry() -> Registry {
    const MANIFEST: &str = include_str!("../packs/home-assistant/den-pack.toml");
    let line = r#""lights.set_brightness" = [{ type = "call_service", domain = "light", service = "turn_on", "target.entity_id" = "{params.light}", "service_data.brightness_pct" = "{params.brightness}" }]"#;
    assert!(MANIFEST.contains(line));
    let changed = MANIFEST.replacen(
        line,
        r#""lights.set_brightness" = [{ type = "call_service", domain = "light", service = "turn_off", "target.entity_id" = "{params.light}", "service_data.brightness_pct" = "{params.brightness}" }]"#,
        1,
    );
    let pack = den_dash::pack::Pack::load(den_dash::pack::Source::Builtin, &|p| {
        (p == "den-pack.toml").then(|| changed.clone().into_bytes())
    })
    .unwrap();
    Registry::from_packs(vec![pack])
}

#[tokio::test(flavor = "multi_thread")]
async fn an_action_that_sends_another_call_than_its_manifest_allows_is_refused_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_home_assistant().await;
    let ints = hub_host(tmp.path());
    let b = hub_binding(fake.port, TOKEN);
    ints.hold_connections(&mismatched_registry(), std::slice::from_ref(&b));
    until(&ints, &b, "the lamp", |v| v["lights"][0]["on"] == true).await;
    // Drain what the start-up sent.
    while let Ok(Some(_)) =
        tokio::time::timeout(Duration::from_millis(300), fake.frames.recv()).await
    {}

    let mut params = serde_json::Map::new();
    params.insert("light".into(), "light.reading_lamp".into());
    params.insert("brightness".into(), 30.into());
    let err = ints.act(&b, "lights.set_brightness", &params).unwrap_err();
    assert!(err.contains("doesn't allow"), "{err}");
    // Nothing reached Home Assistant.
    assert!(
        tokio::time::timeout(Duration::from_millis(500), fake.frames.recv())
            .await
            .is_err(),
        "no frame was sent"
    );
    // An intent the manifest lists nothing for sends nothing either; one it allows still works.
    params.remove("brightness");
    ints.act(&b, "lights.turn_off", &params).unwrap();
    let f = fake.frames.recv().await.unwrap();
    assert_eq!(f["service"], "turn_off");
    let error = ints.read(&b).unwrap().error.unwrap();
    assert!(error.contains("doesn't allow"), "{error}");
}

#[test]
fn every_light_scene_list_and_timer_action_is_pinned_to_what_it_names() {
    // The shipped manifest ties each targeted action to its own parameter (gate part 3).
    const MANIFEST: &str = include_str!("../packs/home-assistant/den-pack.toml");
    for (intent, param) in [
        ("lights.turn_on", "light"),
        ("lights.turn_off", "light"),
        ("lights.set_brightness", "light"),
        ("lights.activate_scene", "scene"),
        ("voice.announce", "satellite"),
        ("tasks.add_item", "list"),
        ("tasks.complete_item", "list"),
        ("tasks.remove_item", "list"),
        ("timers.pause", "timer"),
        ("timers.resume", "timer"),
        ("timers.cancel", "timer"),
    ] {
        let line = MANIFEST
            .lines()
            .find(|l| l.starts_with(&format!("\"{intent}\"")))
            .unwrap_or_else(|| panic!("{intent} is listed"));
        assert!(
            line.contains(&format!("\"target.entity_id\" = \"{{params.{param}}}\"")),
            "{line}"
        );
    }
}

#[test]
fn a_reminder_s_due_passes_the_manifest_and_nothing_else_does() {
    // The frames the component sends for tasks.add_item, checked as the host checks them against
    // the shipped manifest's closed patterns.
    let reg = Registry::builtin_only();
    let entry = &reg.integration("home-assistant/hub").unwrap().entry;
    let patterns = &entry.connection.as_ref().unwrap().on_act["tasks.add_item"];
    let params = |due: Option<&str>| {
        let mut p = serde_json::Map::new();
        p.insert("list".into(), "todo.shopping".into());
        p.insert("text".into(), "Call".into());
        if let Some(d) = due {
            p.insert("due".into(), d.into());
        }
        p
    };
    let frame = |data: Value| {
        json!({ "type": "call_service", "domain": "todo", "service": "add_item",
            "target": { "entity_id": "todo.shopping" }, "service_data": data })
        .to_string()
    };
    let ok = |f: String, p| {
        den_dash::pack::integration::allowed_action_frame(&f, patterns, &p).is_some()
    };
    assert!(ok(frame(json!({ "item": "Call" })), params(None)));
    assert!(ok(
        frame(json!({ "item": "Call", "due_date": "2026-12-08" })),
        params(Some("2026-12-08"))
    ));
    let at = "2026-12-07T21:30:00-07:00";
    assert!(ok(
        frame(json!({ "item": "Call", "due_datetime": at })),
        params(Some(at))
    ));
    // Not the due the intent named, or both at once, or another field: refused.
    assert!(!ok(
        frame(json!({ "item": "Call", "due_datetime": at })),
        params(Some("2026-12-09T08:00:00-07:00"))
    ));
    assert!(!ok(
        frame(json!({ "item": "Call", "due_date": "2026-12-08", "due_datetime": at })),
        params(Some(at))
    ));
    assert!(!ok(
        frame(json!({ "item": "Call", "description": "x" })),
        params(None)
    ));
    assert!(!ok(
        frame(json!({ "item": "Call", "due_datetime": at })),
        params(None)
    ));
}

#[test]
fn a_new_event_passes_the_manifest_only_on_the_picked_calendar_and_as_named() {
    // The frames the component sends for calendar.add_event, checked as the host checks them
    // against the shipped manifest's closed patterns.
    let reg = Registry::builtin_only();
    let entry = &reg.integration("home-assistant/hub").unwrap().entry;
    let patterns = &entry.connection.as_ref().unwrap().on_act["calendar.add_event"];
    let params = |start: &str, end: &str| {
        let mut p = serde_json::Map::new();
        p.insert("calendar".into(), "calendar.family".into());
        p.insert("title".into(), "Dentist".into());
        p.insert("start".into(), start.into());
        p.insert("end".into(), end.into());
        p
    };
    let frame = |entity: &str, data: Value| {
        json!({ "type": "call_service", "domain": "calendar", "service": "create_event",
            "target": { "entity_id": entity }, "service_data": data })
        .to_string()
    };
    let ok = |f: String, p| {
        den_dash::pack::integration::allowed_action_frame(&f, patterns, &p).is_some()
    };
    let (s, e) = ("2026-12-07T19:30:00-07:00", "2026-12-07T20:30:00-07:00");
    // All day, and timed.
    assert!(ok(
        frame(
            "calendar.family",
            json!({ "summary": "Dentist", "start_date": "2026-12-07", "end_date": "2026-12-08" })
        ),
        params("2026-12-07", "2026-12-08")
    ));
    assert!(ok(
        frame(
            "calendar.family",
            json!({ "summary": "Dentist", "start_date_time": s, "end_date_time": e })
        ),
        params(s, e)
    ));
    // Another calendar, another title or time, a day and a time mixed, or another field: refused.
    assert!(!ok(
        frame(
            "calendar.work",
            json!({ "summary": "Dentist", "start_date_time": s, "end_date_time": e })
        ),
        params(s, e)
    ));
    assert!(!ok(
        frame(
            "calendar.family",
            json!({ "summary": "Other", "start_date_time": s, "end_date_time": e })
        ),
        params(s, e)
    ));
    assert!(!ok(
        frame(
            "calendar.family",
            json!({ "summary": "Dentist", "start_date_time": s, "end_date_time": "2026-12-09T08:00:00-07:00" })
        ),
        params(s, e)
    ));
    assert!(!ok(
        frame(
            "calendar.family",
            json!({ "summary": "Dentist", "start_date": "2026-12-07", "end_date_time": e })
        ),
        params("2026-12-07", e)
    ));
    assert!(!ok(
        frame(
            "calendar.family",
            json!({ "summary": "Dentist", "start_date_time": s, "end_date_time": e, "location": "x" })
        ),
        params(s, e)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_on_home_assistant_lists_its_events_and_takes_a_new_one() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = fake_home_assistant_with(Cal::Old).await;
    let ints = hub_host(tmp.path());
    let reg = Registry::builtin_only();
    let mut b = hub_binding(fake.port, TOKEN);
    b.id = "house-calendar".into();
    b.capability = Capability::Calendar;
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    // The calendar and its event, read through the manifest's get_events.
    let cal = until(&ints, &b, "the calendar's events", |v| {
        v["events"].as_array().is_some_and(|e| !e.is_empty())
    })
    .await;
    assert_eq!(cal["calendars"][0]["id"], "calendar.family", "{cal}");
    assert_eq!(cal["events"][0]["title"], "Bins out", "{cal}");
    assert_eq!(cal["events"][0]["all_day"], true, "{cal}");
    assert!(
        ints.read(&b).unwrap().error.is_none(),
        "{:?}",
        ints.read(&b)
    );

    // A new event goes out through the closed pattern, and the next list shows it.
    let mut params = serde_json::Map::new();
    params.insert("calendar".into(), "calendar.family".into());
    params.insert("title".into(), "Recital".into());
    params.insert("start".into(), "2026-12-07T19:30:00-07:00".into());
    params.insert("end".into(), "2026-12-07T20:30:00-07:00".into());
    ints.act(&b, "calendar.add_event", &params).unwrap();
    let cal = until(&ints, &b, "the new event", |v| {
        v["events"].as_array().is_some_and(|e| e.len() == 2)
    })
    .await;
    let recital = cal["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Recital")
        .unwrap();
    assert_eq!(recital["all_day"], false, "{cal}");
    // A calendar Home Assistant never reported is refused, and nothing is sent.
    params.insert("calendar".into(), "calendar.not_there".into());
    assert!(ints.act(&b, "calendar.add_event", &params).is_err());
    assert!(
        ints.read(&b).unwrap().error.is_none(),
        "{:?}",
        ints.read(&b)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_calendar_on_a_newer_home_assistant_names_events_by_uid_and_removes_one() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = fake_home_assistant_with(Cal::New).await;
    let ints = hub_host(tmp.path());
    let reg = Registry::builtin_only();
    let mut b = hub_binding(fake.port, TOKEN);
    b.id = "house-calendar".into();
    b.capability = Capability::Calendar;
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    // Subscribed through the manifest's on_events: the event comes with its uid.
    let cal = until(&ints, &b, "the calendar's events", |v| {
        v["events"].as_array().is_some_and(|e| !e.is_empty())
    })
    .await;
    assert_eq!(cal["events"][0]["id"], "calendar.family/bins", "{cal}");
    assert!(
        ints.read(&b).unwrap().error.is_none(),
        "{:?}",
        ints.read(&b)
    );

    // Added, then removed by its uid through the closed delete pattern.
    let mut params = serde_json::Map::new();
    params.insert("calendar".into(), "calendar.family".into());
    params.insert("title".into(), "Recital".into());
    params.insert("start".into(), "2026-12-07T19:30:00-07:00".into());
    params.insert("end".into(), "2026-12-07T20:30:00-07:00".into());
    ints.act(&b, "calendar.add_event", &params).unwrap();
    let cal = until(&ints, &b, "the new event", |v| {
        v["events"].as_array().is_some_and(|e| e.len() == 2)
    })
    .await;
    assert_eq!(cal["events"][1]["id"], "calendar.family/made-1", "{cal}");
    let mut remove = serde_json::Map::new();
    remove.insert("calendar".into(), "calendar.family".into());
    remove.insert("uid".into(), "made-1".into());
    ints.act(&b, "calendar.remove_event", &remove).unwrap();
    until(&ints, &b, "the event gone", |v| {
        v["events"].as_array().is_some_and(|e| e.len() == 1)
    })
    .await;
    // An event that isn't there is refused, and nothing is sent.
    assert!(ints.act(&b, "calendar.remove_event", &remove).is_err());
    assert!(
        ints.read(&b).unwrap().error.is_none(),
        "{:?}",
        ints.read(&b)
    );
}

#[test]
fn removing_an_event_passes_the_manifest_only_for_the_named_calendar_and_uid() {
    let reg = Registry::builtin_only();
    let entry = &reg.integration("home-assistant/hub").unwrap().entry;
    let patterns = &entry.connection.as_ref().unwrap().on_act["calendar.remove_event"];
    let mut p = serde_json::Map::new();
    p.insert("event".into(), "calendar.family/abc".into());
    p.insert("calendar".into(), "calendar.family".into());
    p.insert("uid".into(), "abc".into());
    let ok = |f: Value| {
        den_dash::pack::integration::allowed_action_frame(&f.to_string(), patterns, &p).is_some()
    };
    assert!(ok(
        json!({ "id": 7, "type": "calendar/event/delete", "entity_id": "calendar.family", "uid": "abc" })
    ));
    for bad in [
        json!({ "id": 7, "type": "calendar/event/delete", "entity_id": "calendar.work", "uid": "abc" }),
        json!({ "id": 7, "type": "calendar/event/delete", "entity_id": "calendar.family", "uid": "other" }),
        // A whole series, or every instance after one: not through Den Dash.
        json!({ "id": 7, "type": "calendar/event/delete", "entity_id": "calendar.family", "uid": "abc", "recurrence_id": "20261207" }),
        json!({ "id": 7, "type": "calendar/event/delete", "entity_id": "calendar.family", "uid": "abc", "recurrence_range": "THISANDFUTURE" }),
        json!({ "id": 7, "type": "calendar/event/update", "entity_id": "calendar.family", "uid": "abc" }),
    ] {
        assert!(!ok(bad.clone()), "{bad}");
    }
}

// --- A display's agenda on a Home Assistant calendar --------------------------------------------

mod on_a_display {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use den_dash::store::Store;
    use den_dash::web::{self, AppState};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    struct Res {
        status: StatusCode,
        cookies: Vec<String>,
        body: String,
    }

    async fn send(app: &Router, req: Request<Body>) -> Res {
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cookies = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .map(|c| c.split(';').next().unwrap_or("").to_string())
            .collect();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            cookies,
            body: String::from_utf8_lossy(&body).into_owned(),
        }
    }

    fn cookie(r: &Res, name: &str) -> String {
        r.cookies
            .iter()
            .find_map(|c| c.strip_prefix(&format!("{name}=")).map(str::to_string))
            .unwrap_or_else(|| panic!("no {name} cookie"))
    }

    async fn get(app: &Router, uri: &str, cookie: &str) -> Res {
        send(
            app,
            Request::get(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    async fn admin_form(app: &Router, uri: &str, form: &str) -> Res {
        send(
            app,
            Request::post(uri)
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form.to_string()))
                .unwrap(),
        )
        .await
    }

    async fn screen_json(app: &Router, uri: &str, device: &str, body: Value) -> Res {
        send(
            app,
            Request::post(uri)
                .header(header::COOKIE, format!("dd_display={device}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
    }

    /// Pair a screen with the kitchen panel, unlock it with its PIN, and return its token.
    async fn unlocked_panel(app: &Router) -> String {
        let first = get(app, "/d/kitchen-panel", "").await;
        let pairing = cookie(&first, "dd_pairing");
        let code = pairing.split_once('.').unwrap().1.to_string();
        let r = admin_form(
            app,
            "/settings/displays/kitchen-panel/pair",
            &format!("code={code}"),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        let claimed = get(app, "/d/kitchen-panel", &format!("dd_pairing={pairing}")).await;
        let device = cookie(&claimed, "dd_display");
        let r = admin_form(app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
        assert!(
            r.status.is_redirection() || r.status.is_success(),
            "{}",
            r.body
        );
        let r = screen_json(
            app,
            "/api/v0/displays/kitchen-panel/unlock",
            &device,
            json!({ "pin": "2468" }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        device
    }

    /// Every text of a card in a scene, joined.
    fn texts_of(scene: &Value, id: &str) -> String {
        fn walk(v: &Value, out: &mut Vec<String>) {
            match v {
                Value::Object(m) => {
                    if let Some(t) = m.get("text").and_then(Value::as_str) {
                        out.push(t.to_string());
                    }
                    m.values().for_each(|x| walk(x, out));
                }
                Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let card = scene["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap();
        let mut out = vec![];
        walk(&card["view"], &mut out);
        out.join(" | ")
    }

    /// The kitchen panel's agenda reads the Home Assistant calendar (picked on its Calendars
    /// form), and an event added on the panel is on it in the very next read of the scene, as the
    /// screen reads it right after its add: on a Home Assistant that is asked again for its events
    /// (`cal` Old) and on one whose subscription brings the change (New).
    async fn an_added_event_is_on_the_agenda_at_once(cal: Cal) {
        let tmp = tempfile::tempdir().unwrap();
        let fake = fake_home_assistant_with(cal).await;
        let store = Store::open_in_memory().unwrap();
        store
            .install_fixture(
                &den_dash::fixture::parse(den_dash::samples::SAMPLE_HOUSEHOLD).unwrap(),
                "test",
            )
            .unwrap();
        den_dash::settings::bind_samples(&store, "test").unwrap();
        store.add_admin_session(ADMIN, 3600).unwrap();
        store.set_time_zone(Some("America/Denver"), "test").unwrap();
        let mut b = hub_binding(fake.port, TOKEN);
        b.id = "house-calendar".into();
        b.capability = Capability::Calendar;
        b.is_default = false;
        store.save_binding(&b, "test").unwrap();
        store
            .set_event_calendar(Some(("house-calendar", "calendar.family")), "test")
            .unwrap();
        let ints = Arc::new(hub_host(tmp.path()));
        let st = AppState::with_integrations(
            store,
            None,
            None,
            Box::new(den_dash::intent::Providers::new(ints.clone())),
            ints.clone(),
        );
        st.fix_clock("2026-12-05T16:00:00Z".parse().unwrap());
        ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
        until(&ints, &b, "the calendar's events", |v| {
            v["events"].as_array().is_some_and(|e| !e.is_empty())
        })
        .await;
        let app = web::router(st.clone());

        // The agenda reads the default calendar (the sample's) until its form picks Home
        // Assistant's; the form doesn't warn, since new events go to a calendar it now shows.
        let scene = || async {
            let r = get(
                &app,
                "/api/v0/displays/kitchen-panel/scenes/day-board",
                &format!("dd_admin={ADMIN}"),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            texts_of(&serde_json::from_str(&r.body).unwrap(), "agenda")
        };
        assert!(!scene().await.contains("Bins out"));
        let r = admin_form(
            &app,
            "/settings/displays/kitchen-panel/calendars",
            "binding=house-calendar",
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
        let agenda = scene().await;
        assert!(agenda.contains("Bins out"), "{agenda}");
        assert!(!agenda.contains("Recital"), "{agenda}");

        // Added on the panel: the next read of the scene shows it.
        let device = unlocked_panel(&app).await;
        let r = screen_json(
            &app,
            "/api/v0/displays/kitchen-panel/intents",
            &device,
            json!({ "intent": "calendar.add_event",
                "params": { "title": "Recital", "start": "2026-12-07T19:30" } }),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        let agenda = scene().await;
        assert!(agenda.contains("Recital"), "{agenda}");
        assert!(agenda.contains("Bins out"), "{agenda}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_event_added_on_a_display_is_on_its_agenda_at_once_when_read_again() {
        an_added_event_is_on_the_agenda_at_once(Cal::Old).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_event_added_on_a_display_is_on_its_agenda_at_once_when_subscribed() {
        an_added_event_is_on_the_agenda_at_once(Cal::New).await;
    }
}

/// D66: `update.notify`'s one call, as the shipped manifest's closed pattern checks it: the notify
/// domain, the service the intent names, the line, Den Dash's title, and nothing else.
#[test]
fn a_line_to_the_operator_passes_the_manifest_only_as_a_notify_call() {
    let reg = Registry::builtin_only();
    let entry = &reg.integration("home-assistant/hub").unwrap().entry;
    let patterns = &entry.connection.as_ref().unwrap().on_act["update.notify"];
    let mut p = serde_json::Map::new();
    p.insert("service".into(), "mobile_app_pixel".into());
    p.insert("message".into(), "Den Dash updated to v2 (from v1)".into());
    let ok = |f: Value| {
        den_dash::pack::integration::allowed_action_frame(&f.to_string(), patterns, &p).is_some()
    };
    let call = |domain: &str, service: &str, data: Value| json!({ "id": 9, "type": "call_service", "domain": domain, "service": service, "service_data": data });
    let line = json!({ "message": "Den Dash updated to v2 (from v1)", "title": "Den Dash" });
    assert!(ok(call("notify", "mobile_app_pixel", line.clone())));
    for (f, why) in [
        (
            call("light", "mobile_app_pixel", line.clone()),
            "another domain",
        ),
        (
            call("notify", "mobile_app_tablet", line.clone()),
            "another service than the intent names",
        ),
        (
            call(
                "notify",
                "mobile_app_pixel",
                json!({ "message": "something else", "title": "Den Dash" }),
            ),
            "another line",
        ),
        (
            call(
                "notify",
                "mobile_app_pixel",
                json!({ "message": "Den Dash updated to v2 (from v1)", "title": "Hi" }),
            ),
            "another title",
        ),
        (
            call(
                "notify",
                "mobile_app_pixel",
                json!({ "message": "Den Dash updated to v2 (from v1)", "title": "Den Dash", "data": { "url": "x" } }),
            ),
            "more data",
        ),
        (
            {
                let mut f = call("notify", "mobile_app_pixel", line.clone());
                f["target"] = json!({ "entity_id": "notify.x" });
                f
            },
            "a target",
        ),
    ] {
        assert!(!ok(f), "{why}");
    }
}

/// D66 end to end: Home Assistant's notify services reach the Voice data, and `update.notify` to
/// the stored target goes out as that one call, through the real component and host. A target Home
/// Assistant doesn't list, or one outside the notify domain, is refused before anything is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_line_to_the_operator_goes_to_the_stored_notify_service_and_nowhere_else() {
    use den_dash::store::updates::NotifyTarget;
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_home_assistant().await;
    let ints = Arc::new(hub_host(tmp.path()));
    let reg = Registry::builtin_only();
    let mut b = hub_binding(fake.port, TOKEN);
    b.id = "house-voice".into();
    b.capability = Capability::Voice;
    ints.hold_connections(&reg, std::slice::from_ref(&b));
    for _ in 0..200 {
        if !ints.notify_services(&b).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        ints.notify_services(&b),
        ["mobile_app_pixel"],
        "send_message is left out"
    );
    // The names are usually people's phones: what agents and cards read (the host's read, and its
    // JSON) never carries them.
    match ints.read(&b).and_then(|r| r.data) {
        Some(d @ den_dash::capability::Data::Voice(_)) => {
            let den_dash::capability::Data::Voice(v) = &d else {
                unreachable!()
            };
            assert!(v.notify.is_empty(), "{:?}", v.notify);
            let json = serde_json::to_string(&d).unwrap();
            assert!(
                !json.contains("mobile_app") && !json.contains("notify"),
                "{json}"
            );
        }
        other => panic!("{other:?}"),
    }
    let store = den_dash::store::Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    let exec = den_dash::intent::Providers::new(ints.clone());
    let send = |service: &str| {
        store
            .set_update_notify_target(
                Some(&NotifyTarget {
                    binding: b.id.clone(),
                    service: service.into(),
                }),
                "admin",
            )
            .unwrap();
        den_dash::intent::update_notify(
            &store,
            &reg,
            &exec,
            &ints,
            "Den Dash updated to v2 (from v1)",
        )
        .unwrap()
    };
    while let Ok(f) = fake.frames.try_recv() {
        drop(f);
    }
    for (service, why) in [
        ("notify.mobile_app_tablet", "Home Assistant doesn't list it"),
        ("notify.send_message", "needs an entity"),
        ("light.turn_on", "not the notify domain"),
        ("notify.mobile_app_pixel.x", "not a plain name"),
    ] {
        assert!(send(service).is_err(), "{why}");
    }
    assert_eq!(send("notify.mobile_app_pixel"), Ok(()));
    let mut seen = Vec::new();
    for _ in 0..200 {
        while let Ok(f) = fake.frames.try_recv() {
            seen.push(f);
        }
        if seen.iter().any(|f| f["type"] == "call_service") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let calls: Vec<&Value> = seen
        .iter()
        .filter(|f| f["type"] == "call_service")
        .collect();
    assert_eq!(calls.len(), 1, "{seen:?}");
    let mut call = calls[0].clone();
    call.as_object_mut().unwrap().remove("id");
    assert_eq!(
        call,
        json!({ "type": "call_service", "domain": "notify", "service": "mobile_app_pixel",
                "service_data": { "message": "Den Dash updated to v2 (from v1)", "title": "Den Dash" } })
    );
    // Each send, refused or not, is logged.
    assert_eq!(store.events_of("update.notify").unwrap().len(), 5);
}
