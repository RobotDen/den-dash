//! Voice (D46): a display's ear. A fake Home Assistant with an invented voice satellite, the real
//! Home Assistant component, and the server: the admin chooses the satellite on Settings →
//! Displays, the scene says what it is doing, and each change reaches `voice_changes` as it
//! happens, once.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability};
use den_dash::egress::Resolve;
use den_dash::integration_host::Integrations;
use den_dash::integration_socket::Timing;
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const TOKEN: &str = "invented-token";
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

fn satellite(state: &str) -> Value {
    json!({
        "entity_id": "assist_satellite.kitchen", "state": state,
        "attributes": { "friendly_name": "Kitchen voice" },
        "last_changed": "2026-12-08T07:30:00+00:00",
    })
}

/// A Home Assistant with one voice satellite, idle. The test pushes its state changes through
/// `states`, and drops the connection with `drop_now`.
async fn fake_home_assistant() -> (u16, mpsc::UnboundedSender<String>, Arc<Notify>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (states_tx, states) = mpsc::unbounded_channel::<String>();
    let states = Arc::new(tokio::sync::Mutex::new(states));
    let drop_now = Arc::new(Notify::new());
    let dropper = drop_now.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let send = |v: Value| Message::text(v.to_string());
            ws.send(send(json!({ "type": "auth_required" })))
                .await
                .unwrap();
            let Some(Ok(Message::Text(_auth))) = ws.next().await else {
                continue;
            };
            ws.send(send(json!({ "type": "auth_ok" }))).await.unwrap();
            let mut subscription = None;
            let mut states = states.lock().await;
            loop {
                let frame = tokio::select! {
                    f = ws.next() => f,
                    s = states.recv(), if subscription.is_some() => {
                        let Some(s) = s else { break };
                        let ev = json!({ "id": subscription, "type": "event",
                            "event": { "event_type": "state_changed", "data": {
                                "entity_id": "assist_satellite.kitchen", "new_state": satellite(&s),
                            } } });
                        ws.send(send(ev)).await.unwrap();
                        continue;
                    }
                    _ = dropper.notified() => break,
                };
                let Some(Ok(Message::Text(text))) = frame else {
                    break;
                };
                let f: Value = serde_json::from_str(&text).unwrap();
                let id = f["id"].clone();
                let result = |r: Value| {
                    send(json!({ "id": id, "type": "result", "success": true, "result": r }))
                };
                match f["type"].as_str().unwrap_or("") {
                    "get_states" => ws.send(result(json!([satellite("idle")]))).await.unwrap(),
                    "subscribe_events" => {
                        subscription = Some(id.clone());
                        ws.send(result(Value::Null)).await.unwrap();
                    }
                    _ => ws.send(result(json!([]))).await.unwrap(),
                }
            }
        }
    });
    (port, states_tx, drop_now)
}

async fn send(app: &axum::Router, req: Request<Body>) -> (StatusCode, String) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn admin_form(app: &axum::Router, uri: &str, form: &str) -> (StatusCode, String) {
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

/// The next display id `voice_changes` sends, within 5 s.
async fn next_change(rx: &mut tokio::sync::broadcast::Receiver<String>) -> String {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("no voice change within 5 s")
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_display_s_ear_is_chosen_shown_and_followed_live() {
    let tmp = tempfile::tempdir().unwrap();
    let (port, states, drop_now) = fake_home_assistant().await;
    let ints = Arc::new(
        Integrations::new(
            &tmp.path().join("components"),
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
        }),
    );
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://hub.example:{port}").into(),
    );
    settings.insert("token".into(), TOKEN.into());
    let b = Binding {
        id: "house-voice".into(),
        capability: Capability::Voice,
        provider: "home-assistant/hub".into(),
        label: "House".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    };
    store.save_binding(&b, "admin").unwrap();
    let st = AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints.clone(),
    );
    let app = web::router(st.clone());
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));

    // The satellite is listed once Home Assistant has answered.
    let mut listed = String::new();
    for _ in 0..200 {
        let (_, body) = send(
            &app,
            Request::get("/settings/displays")
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        listed = body;
        if listed.contains("House: Kitchen voice") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(listed.contains("House: Kitchen voice"), "{listed}");
    assert!(
        den_dash::voice::state_for_display(&st, "kitchen-panel")
            .unwrap()
            .is_none()
    );

    // The admin makes it the kitchen panel's ear; watchers hear of it.
    let mut rx = st.voice_changes();
    let (status, body) = admin_form(
        &app,
        "/settings/displays/kitchen-panel/voice",
        "ear=house-voice%7Cassist_satellite.kitchen",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Voice set."), "{body}");
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");
    let now = den_dash::voice::state_for_display(&st, "kitchen-panel")
        .unwrap()
        .unwrap();
    assert_eq!(
        (now.satellite.as_str(), now.state),
        ("Kitchen voice", "idle")
    );
    // The scene says so for its first draw (here the admin's preview).
    let scene = || async {
        let (status, body) = send(
            &app,
            Request::get("/api/v0/displays/kitchen-panel/scenes/day-board")
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    assert_eq!(
        scene().await["voice"],
        json!({ "satellite": "Kitchen voice", "state": "idle" })
    );

    // The display's event stream says it on connect, and each change as it comes.
    let res = app
        .clone()
        .oneshot(
            Request::get("/api/v0/displays/kitchen-panel/events")
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut events = res.into_body();
    let mut heard = String::new();
    let mut hear_until = async |want: &str, heard: &mut String| {
        while !heard.contains(want) {
            let frame = tokio::time::timeout(Duration::from_secs(5), events.frame())
                .await
                .unwrap_or_else(|_| panic!("no {want} on the stream: {heard}"))
                .unwrap()
                .unwrap();
            if let Ok(d) = frame.into_data() {
                heard.push_str(&String::from_utf8_lossy(&d));
            }
        }
    };
    hear_until(
        "event: voice_state\ndata: {\"satellite\":\"Kitchen voice\",\"state\":\"idle\"}",
        &mut heard,
    )
    .await;
    // The same state published again (the watcher catching up on the change the stream already
    // sent on connect) isn't sent twice: each state is said once.
    st.display_events.publish(
        "kitchen-panel",
        "voice_state",
        &den_dash::voice::event_data(
            den_dash::voice::state_for_display(&st, "kitchen-panel")
                .unwrap()
                .as_ref(),
        ),
    );
    states.send("listening".into()).unwrap();
    hear_until(
        "event: voice_state\ndata: {\"satellite\":\"Kitchen voice\",\"state\":\"listening\"}",
        &mut heard,
    )
    .await;
    assert_eq!(
        heard.matches("\"state\":\"idle\"").count(),
        1,
        "idle said once: {heard}"
    );
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");
    states.send("idle".into()).unwrap();
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");

    // Each change in Home Assistant arrives as it happens, once.
    for s in ["listening", "processing", "responding", "idle"] {
        states.send(s.into()).unwrap();
        assert_eq!(next_change(&mut rx).await, "kitchen-panel", "{s}");
        let now = den_dash::voice::state_for_display(&st, "kitchen-panel")
            .unwrap()
            .unwrap();
        assert_eq!(now.state, s);
    }
    states.send("idle".into()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(500), rx.recv())
            .await
            .is_err(),
        "no change, nothing sent"
    );

    // A satellite the provider can't speak for reads unavailable.
    states.send("unavailable".into()).unwrap();
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");
    assert_eq!(
        den_dash::voice::state_for_display(&st, "kitchen-panel")
            .unwrap()
            .unwrap()
            .state,
        "unavailable"
    );
    states.send("idle".into()).unwrap();
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");

    // The link drops: unavailable, said once; and when it is back, that is heard too.
    drop_now.notify_waiters();
    // (It may already be back by now: the fake answers again within 50 ms.)
    assert_eq!(next_change(&mut rx).await, "kitchen-panel");
    loop {
        assert_eq!(
            next_change(&mut rx).await,
            "kitchen-panel",
            "the reconnect is heard"
        );
        if den_dash::voice::state_for_display(&st, "kitchen-panel")
            .unwrap()
            .unwrap()
            .state
            == "idle"
        {
            break;
        }
    }

    // Only a satellite listed may be chosen; none clears it, and watchers hear of that too.
    let (status, _) = admin_form(
        &app,
        "/settings/displays/kitchen-panel/voice",
        "ear=house-voice%7Cassist_satellite.attic",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = admin_form(&app, "/settings/displays/kitchen-panel/voice", "ear=").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    loop {
        let d = next_change(&mut rx).await;
        assert_eq!(d, "kitchen-panel");
        if den_dash::voice::state_for_display(&st, "kitchen-panel")
            .unwrap()
            .is_none()
        {
            break;
        }
    }
    assert!(scene().await.get("voice").is_none());
}
