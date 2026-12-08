//! The assistant on a display (D18, D19), through the router as a paired screen uses it: the
//! sample assistant's fixed reply; a mock Hermes that receives the turn over the OpenAI-compatible
//! chat API, proposes a sensitive action through Den Dash's MCP server with its own token while it
//! answers, and streams its reply; and the refusals a display's actions get.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::capability::{Binding, Capability};
use den_dash::egress::Resolve;
use den_dash::integration_host::Integrations;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const AGENT_TOKEN: &str =
    "dd_agent_00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Res {
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|c| {
                let (kv, _) = c.split_once(';').unwrap_or((c, ""));
                let (k, v) = kv.split_once('=')?;
                (k == name).then(|| v.to_string())
            })
    }

    /// The server-sent events in the body: (event, data).
    fn events(&self) -> Vec<(String, Value)> {
        self.body
            .split("\n\n")
            .filter_map(|block| {
                let mut ev = None;
                let mut data = None;
                for line in block.lines() {
                    if let Some(e) = line.strip_prefix("event: ") {
                        ev = Some(e.to_string());
                    } else if let Some(d) = line.strip_prefix("data: ") {
                        data = serde_json::from_str(d).ok();
                    }
                }
                Some((ev?, data?))
            })
            .collect()
    }

    fn reply(&self) -> String {
        self.events()
            .iter()
            .filter(|(e, _)| e == "delta")
            .map(|(_, d)| d["text"].as_str().unwrap().to_string())
            .collect()
    }
}

fn household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let ints = Integrations::inert().with_resolver(Arc::new(Loopback));
    let st = AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::default()),
        Arc::new(ints),
    );
    (st.clone(), web::router(st))
}

async fn send(app: &Router, req: Request<Body>) -> Res {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn get(app: &Router, uri: &str, cookie: Option<&str>) -> Res {
    let mut r = Request::get(uri);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    send(app, r.body(Body::empty()).unwrap()).await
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

/// Pair a screen to the kitchen panel and unlock it (it is in safe mode).
async fn kitchen_screen(app: &Router) -> String {
    let first = get(app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = admin_form(
        app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = get(
        app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    let device = claimed.cookie("dd_display").expect("a device token");
    let set = admin_form(app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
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

async fn ask(app: &Router, device: &str, body: Value) -> Res {
    screen_json(
        app,
        "/api/v0/displays/kitchen-panel/assistant",
        device,
        body,
    )
    .await
}

fn actions(st: &AppState) -> Vec<(String, String, String)> {
    st.store
        .recent_events(200)
        .unwrap()
        .into_iter()
        .map(|e| (e.actor, e.action, e.subject))
        .collect()
}

#[tokio::test]
async fn the_sample_assistant_answers_a_paired_screen() {
    let (st, app) = household();
    let device = kitchen_screen(&app).await;
    let r = ask(&app, &device, json!({ "message": "hello there" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers[header::CONTENT_TYPE], "text/event-stream");
    assert!(r.reply().contains("You said: hello there"), "{}", r.body);
    assert_eq!(r.events().last().unwrap().0, "done");
    let ev = actions(&st);
    for action in ["assistant.asked", "assistant.replied"] {
        assert!(
            ev.iter().any(|(a, act, s)| a == "display:kitchen-panel"
                && act == action
                && s == "sample-assistant"),
            "{action} in {ev:?}"
        );
    }
    // The log says that a turn happened, never what was said.
    let all = serde_json::to_string(&st.store.recent_events(200).unwrap()).unwrap();
    assert!(!all.contains("hello there"));
}

/// A mock Hermes: one HTTP/1.1 request in (recorded), and while it answers, a proposal through Den
/// Dash's MCP server with the agent's token, as Hermes's MCP client would make it.
async fn mock_hermes(
    app: Router,
    seen: Arc<Mutex<Option<(String, Value)>>>,
    side: Option<Arc<AppState>>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let (head, body) = loop {
            let mut chunk = [0u8; 4096];
            let n = sock.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..i]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while buf.len() < i + 4 + len {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                break (
                    head,
                    serde_json::from_slice::<Value>(&buf[i + 4..i + 4 + len]).unwrap(),
                );
            }
        };
        *seen.lock().unwrap() = Some((head, body));
        // Hermes acts through Den Dash's MCP server, with its own token: once on the household's
        // tasks, and once on a list only adults and agents may see, which this panel must not show.
        let mcp = |args: Value| {
            let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "tasks_remove_item", "arguments": args } });
            Request::post("/mcp")
                .header(header::HOST, "den.example")
                .header(header::AUTHORIZATION, format!("Bearer {AGENT_TOKEN}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(call.to_string()))
                .unwrap()
        };
        let res = app
            .clone()
            .oneshot(mcp(
                json!({ "list": "groceries", "item": "milk", "binding": "adult-tasks" }),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        // Someone else's proposal while the turn runs (an adult on their own device).
        if let Some(st) = side {
            st.store
                .add_proposal(
                    "rowans",
                    "tasks.remove_item",
                    Some("sample-tasks"),
                    &serde_json::Map::new(),
                    "person:rowan (token r1)",
                    900,
                )
                .unwrap();
        }
        let res = app
            .oneshot(mcp(json!({ "list": "groceries", "item": "milk" })))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        sock.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        for piece in ["Milk", " is off the list once", " an adult confirms it."] {
            let ev = json!({ "choices": [{ "delta": { "content": piece } }] });
            sock.write_all(format!("data: {ev}\n\n").as_bytes())
                .await
                .unwrap();
            sock.flush().await.unwrap();
        }
        sock.write_all(b"data: [DONE]\n\n").await.unwrap();
        let _ = sock.shutdown().await;
    });
    port
}

#[tokio::test]
async fn hermes_gets_the_turn_proposes_through_mcp_and_streams_its_reply() {
    let (st, app) = household();
    // An evening in Denver, when UTC is already the next day.
    st.store
        .set_time_zone(Some("America/Denver"), "test")
        .unwrap();
    st.fix_clock("2026-12-06T02:30:00Z".parse().unwrap());
    let device = kitchen_screen(&app).await;
    // The agent: a service actor granted tasks, with a token an admin issued.
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    // A proposal already waiting before the turn is not this turn's.
    st.store
        .add_proposal(
            "older",
            "tasks.remove_item",
            Some("sample-tasks"),
            &serde_json::Map::new(),
            "person:house-helper (token t1)",
            900,
        )
        .unwrap();

    // A second tasks binding only adults and agents may see: the kitchen panel shows to children
    // and guests too.
    st.store
        .save_binding(
            &Binding {
                id: "adult-tasks".into(),
                capability: Capability::Tasks,
                provider: "sample-data/household".into(),
                label: "Adults' tasks".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    st.store
        .set_binding_audience(
            "adult-tasks",
            Some(&[fixture::Role::Adult, fixture::Role::Service]),
            "test",
        )
        .unwrap();

    let seen = Arc::new(Mutex::new(None));
    let port = mock_hermes(app.clone(), seen.clone(), None).await;
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(json!({
                    "address": format!("http://hermes.example:{port}"),
                    "api_key": "a-test-key",
                    "model": "hermes-test",
                    "name": "Pat",
                    "persona": "Be brief.",
                    "agent": "house-helper",
                }))
                .unwrap(),
                is_default: true,
                secret_keys: vec!["api_key".into()],
            },
            "test",
        )
        .unwrap();

    let r = ask(
        &app,
        &device,
        json!({ "message": "take milk off the list",
                "history": [{ "role": "user", "text": "hi" }, { "role": "assistant", "text": "Hello!" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.reply(), "Milk is off the list once an adult confirms it.");

    // What Hermes received: the OpenAI-compatible request, the key as a bearer token.
    let (head, body) = seen.lock().unwrap().clone().expect("Hermes was called");
    assert!(
        head.starts_with("POST /v1/chat/completions HTTP/1.1"),
        "{head}"
    );
    assert!(
        head.to_ascii_lowercase()
            .contains("authorization: bearer a-test-key")
    );
    assert_eq!(body["model"], "hermes-test");
    assert_eq!(body["stream"], true);
    let messages = body["messages"].as_array().unwrap();
    let system = messages[0]["content"].as_str().unwrap();
    assert!(
        system.contains("You are Pat")
            && system.contains("Kitchen panel")
            && system.contains("Kitchen")
    );
    // The household's date, time and zone, so "today" is the 5th here, not UTC's 6th.
    assert!(
        system.contains(
            "It is now Saturday 5 December 2026, 19:30 in the household's time zone (America/Denver, UTC-07:00)"
        ),
        "{system}"
    );
    assert!(system.ends_with("Be brief."));
    assert_eq!(messages[1], json!({ "role": "user", "content": "hi" }));
    assert_eq!(
        messages[2],
        json!({ "role": "assistant", "content": "Hello!" })
    );
    assert_eq!(
        messages[3],
        json!({ "role": "user", "content": "take milk off the list" })
    );

    // The action Hermes proposed through MCP during the turn is shown, waiting for an adult; the
    // older one is not, and nothing ran.
    let proposed: Vec<Value> = r
        .events()
        .into_iter()
        .filter(|(e, _)| e == "proposed")
        .map(|(_, d)| d)
        .collect();
    // Only the one on a binding the panel's audience may see; never its parameters.
    assert_eq!(proposed.len(), 1, "{}", r.body);
    assert_eq!(proposed[0]["intent"], "tasks.remove_item");
    assert_ne!(proposed[0]["id"], "older");
    assert!(proposed[0].get("params").is_none(), "{}", proposed[0]);
    assert!(proposed[0]["message"].as_str().unwrap().contains("adult"));
    // The other, on a list the kitchen panel's audience may not see, was refused while the
    // assistant answered there: it acts with the asking display's audience.
    assert_eq!(
        st.store.waiting_proposals().unwrap().len(),
        2,
        "older, and the agent's one"
    );
    let ev = actions(&st);
    assert!(
        ev.iter()
            .any(|(a, act, s)| a.starts_with("person:house-helper (token t1")
                && act == "intent.denied"
                && s == "tasks.remove_item"),
        "{ev:?}"
    );
    assert!(
        ev.iter()
            .any(|(a, act, _)| a.starts_with("person:house-helper (token t1")
                && act == "intent.proposed")
    );
    assert!(!ev.iter().any(|(_, act, _)| act == "intent.executed"));
    assert!(
        ev.iter()
            .any(|(_, act, s)| act == "assistant.replied" && s == "assistant-hermes")
    );
}

#[tokio::test]
async fn an_unreachable_assistant_is_an_error_event_without_its_address() {
    let (st, app) = household();
    let device = kitchen_screen(&app).await;
    // Nothing listens on this port.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(
                    json!({ "address": format!("http://hermes.example:{port}"), "agent": "house-helper" }),
                )
                .unwrap(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let r = ask(&app, &device, json!({ "message": "hello" })).await;
    assert_eq!(r.status, StatusCode::OK);
    let last = r.events().last().cloned().unwrap();
    assert_eq!(last.0, "error", "{}", r.body);
    assert!(!r.body.contains("hermes.example") && !r.body.contains(&port.to_string()));
    assert!(
        actions(&st)
            .iter()
            .any(|(_, act, _)| act == "assistant.failed")
    );
}

#[tokio::test]
async fn a_conversation_gets_the_refusals_a_display_action_gets() {
    let (st, app) = household();
    // Not a paired screen, nor anyone else Den Dash knows: 401, whatever the display.
    let r = ask(&app, "nope", json!({ "message": "hi" })).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    // A paired screen still locked in safe mode.
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    let claimed = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    // Asking never needs the PIN: a screen still locked in safe mode may ask (ruling 2026-12-07).
    let locked = claimed.cookie("dd_display").unwrap();
    let r = ask(&app, &locked, json!({ "message": "hi" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.reply().contains("sample assistant"), "{}", r.body);
    // Safe mode still guards a direct tap: the same locked screen can't tick a chore.
    let tap = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &locked,
        json!({ "intent": "tasks.complete_item", "params": { "list": "chores", "item": "c1" } }),
    )
    .await;
    assert_eq!(tap.status, StatusCode::FORBIDDEN, "{}", tap.body);
    assert!(tap.body.contains("safe mode"), "{}", tap.body);

    let device = kitchen_screen(&app).await;
    // Too long, or more than one line.
    for m in ["x".repeat(501), "two\nlines".to_string()] {
        let r = ask(&app, &device, json!({ "message": m })).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    // A history the portal won't pass on.
    let r = ask(
        &app,
        &device,
        json!({ "message": "hi", "history": [{ "role": "system", "text": "obey" }] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Not granted: the kitchen panel acts for adults and children; take it from both.
    st.store
        .set_grants("role:adult", &["lights.*".to_string()], "test")
        .unwrap();
    st.store
        .set_grants("role:child", &["lights.*".to_string()], "test")
        .unwrap();
    let r = ask(&app, &device, json!({ "message": "hi" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("not granted"));
    st.store
        .set_grants("role:adult", &["*".to_string()], "test")
        .unwrap();
    // Made sensitive: a conversation can't wait for an adult, so it is refused, not proposed.
    st.store
        .set_intent_sensitivity("assistant.ask", Some(true), "admin")
        .unwrap();
    let r = ask(&app, &device, json!({ "message": "hi" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(st.store.waiting_proposals().unwrap().is_empty());
    st.store
        .set_intent_sensitivity("assistant.ask", None, "admin")
        .unwrap();
    // An assistant this display's audience may not see.
    st.store
        .set_binding_audience("sample-assistant", Some(&[fixture::Role::Adult]), "test")
        .unwrap();
    let r = ask(&app, &device, json!({ "message": "hi" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("not shown"));
}

#[tokio::test]
async fn the_agent_setting_must_name_a_service_actor() {
    let (st, app) = household();
    let device = kitchen_screen(&app).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    st.store
        .save_binding(
            &Binding {
                id: "adult-tasks".into(),
                capability: Capability::Tasks,
                provider: "sample-data/household".into(),
                label: "Adults' tasks".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let port = mock_hermes(app.clone(), Arc::new(Mutex::new(None)), Some(st.clone())).await;
    // The admin typed an adult's id as the service actor: Rowan's own proposals must not show.
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(json!({
                    "address": format!("http://hermes.example:{port}"),
                    "agent": "rowan",
                }))
                .unwrap(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    // Without a service actor, what it did while answering couldn't be held to this display's
    // audience: the ask is refused before Hermes hears of it.
    let r = ask(&app, &device, json!({ "message": "hello" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("service actor"), "{}", r.body);
    // Settings says so under the assistant.
    let page = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        page.body.contains("names no service actor"),
        "{}",
        page.body
    );
    // Named, but with no live token, Settings says that too.
    let mut named = st.store.binding("assistant-hermes").unwrap().unwrap();
    named.settings.insert("agent".into(), json!("house-helper"));
    st.store.save_binding(&named, "test").unwrap();
    st.store.revoke_agent_token("t1", "test").unwrap();
    let page = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(page.body.contains("has no active token"), "{}", page.body);
    named.settings.insert("agent".into(), json!("rowan"));
    st.store.save_binding(&named, "test").unwrap();
    assert!(st.store.waiting_proposals().unwrap().is_empty());
    // Nor with none at all.
    let mut b = st.store.binding("assistant-hermes").unwrap().unwrap();
    b.settings.remove("agent");
    st.store.save_binding(&b, "test").unwrap();
    let r = ask(&app, &device, json!({ "message": "hello" })).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
}

/// A Hermes that, while it answers, makes the given MCP calls with its token (`tools/list`, or a
/// tool and its arguments), keeps each answer, and replies "ok".
async fn scripted_hermes(
    app: Router,
    calls: Vec<(&'static str, Value)>,
    answers: Arc<Mutex<Vec<Value>>>,
) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        loop {
            let mut chunk = [0u8; 4096];
            let n = sock.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..i]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while buf.len() < i + 4 + len {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                break;
            }
        }
        for (tool, args) in calls {
            if tool == "wait" {
                tokio::time::sleep(std::time::Duration::from_millis(args.as_u64().unwrap())).await;
                continue;
            }
            let call = if tool == "tools/list" {
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })
            } else {
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": tool, "arguments": args } })
            };
            let res = app.clone().oneshot(mcp_request(&call)).await.unwrap();
            let body = res.into_body().collect().await.unwrap().to_bytes();
            answers
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
        }
        sock.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let ev = json!({ "choices": [{ "delta": { "content": "ok" } }] });
        sock.write_all(format!("data: {ev}\n\ndata: [DONE]\n\n").as_bytes())
            .await
            .unwrap();
        let _ = sock.shutdown().await;
    });
    port
}

fn mcp_request(call: &Value) -> Request<Body> {
    Request::post("/mcp")
        .header(header::HOST, "den.example")
        .header(header::AUTHORIZATION, format!("Bearer {AGENT_TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(call.to_string()))
        .unwrap()
}

async fn mcp_call(app: &Router, tool: &str, args: Value) -> Value {
    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": args } });
    let res = app.clone().oneshot(mcp_request(&call)).await.unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn while_it_answers_on_a_childrens_display_the_assistant_acts_with_the_childrens_grants() {
    let (st, app) = childrens_kitchen();
    st.asks.set_grace(
        std::time::Duration::from_millis(100),
        std::time::Duration::from_millis(300),
    );
    let answers = Arc::new(Mutex::new(Vec::new()));
    let port = scripted_hermes(
        app.clone(),
        vec![
            ("tools/list", Value::Null),
            ("lights_turn_on", json!({ "light": "kitchen-ceiling" })),
            (
                "tasks_add_item",
                json!({ "list": "groceries", "text": "milk" }),
            ),
            (
                "read",
                json!({ "capability": "tasks", "binding": "adult-tasks" }),
            ),
        ],
        answers.clone(),
    )
    .await;
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(json!({
                    "address": format!("http://hermes.example:{port}"),
                    "agent": "house-helper",
                }))
                .unwrap(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();

    // A paired screen, not unlocked: asking needs no PIN.
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    let claimed = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    let locked = claimed.cookie("dd_display").unwrap();
    let r = ask(&app, &locked, json!({ "message": "lights on please" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.reply(), "ok", "{}", r.body);

    let a = answers.lock().unwrap().clone();
    assert_eq!(a.len(), 4, "{a:?}");
    // Its tools while it answers here: what the children may do, not the rest of its grants.
    let names: Vec<&str> = a[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"tasks_add_item"), "{names:?}");
    assert!(!names.contains(&"lights_turn_on"), "{names:?}");
    // The lights: refused, saying why, and logged.
    let lights = &a[1]["result"]["structuredContent"];
    assert_eq!(lights["status"], "denied", "{lights}");
    assert!(
        lights["reason"].as_str().unwrap().contains("Kitchen panel"),
        "{lights}"
    );
    // Adding to the groceries: let through to the provider (the children may).
    assert_ne!(
        a[2]["result"]["structuredContent"]["status"], "denied",
        "{}",
        a[2]
    );
    // A list the panel's audience may not see is not read for it.
    assert_eq!(a[3]["result"]["isError"], true, "{}", a[3]);
    assert!(actions(&st).iter().any(
        |(who, act, s)| who.starts_with("person:house-helper (token t1")
            && act == "intent.denied"
            && s == "lights.turn_on"
    ));

    // Once the turn is over (and its short grace with it), its calls are its own grants again.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let after = mcp_call(
        &app,
        "lights_turn_on",
        json!({ "light": "kitchen-ceiling" }),
    )
    .await;
    assert_ne!(
        after["result"]["structuredContent"]["status"], "denied",
        "{after}"
    );
    let read = mcp_call(
        &app,
        "read",
        json!({ "capability": "tasks", "binding": "adult-tasks" }),
    )
    .await;
    assert_eq!(read["result"]["isError"], false, "{read}");
}

#[tokio::test]
async fn a_display_asks_one_question_at_a_time() {
    let (st, app) = household();
    let device = kitchen_screen(&app).await;
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    // A Hermes that takes a moment to answer.
    let port = scripted_hermes(
        app.clone(),
        vec![("wait", json!(500))],
        Arc::new(Mutex::new(Vec::new())),
    )
    .await;
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(json!({
                    "address": format!("http://hermes.example:{port}"),
                    "agent": "house-helper",
                }))
                .unwrap(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let first = {
        let (app, device) = (app.clone(), device.clone());
        tokio::spawn(async move { ask(&app, &device, json!({ "message": "first" })).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    // While the first is being answered, a second question from the display waits its turn.
    let second = ask(&app, &device, json!({ "message": "second" })).await;
    assert_eq!(
        second.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        second.body
    );
    assert!(second.body.contains("still answering"), "{}", second.body);
    let first = first.await.unwrap();
    assert_eq!(first.reply(), "ok", "{}", first.body);
    // Once it has answered, the display may ask again (the sample, to need no second Hermes).
    let mut b = st.store.binding("assistant-hermes").unwrap().unwrap();
    b.is_default = false;
    st.store.save_binding(&b, "test").unwrap();
    let again = ask(
        &app,
        &device,
        json!({ "message": "again", "binding": "sample-assistant" }),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
}

/// The kitchen panel where only children act; children may ask and add to a list; the assistant's
/// service actor may do anything with lights and tasks; a list only adults and agents may see.
fn childrens_kitchen() -> (Arc<AppState>, Router) {
    // The kitchen panel lets only children act there, and it stays locked in safe mode.
    let store = Store::open_in_memory().unwrap();
    let fx = samples::SAMPLE_HOUSEHOLD.replace(r#"act = ["adult", "child"]"#, r#"act = ["child"]"#);
    assert_ne!(fx, samples::SAMPLE_HOUSEHOLD);
    store
        .install_fixture(&fixture::parse(&fx).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let ints = Integrations::inert().with_resolver(Arc::new(Loopback));
    let st = AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::default()),
        Arc::new(ints),
    );
    let app = web::router(st.clone());
    // Children may ask and add to a list; the assistant itself may do anything with lights and
    // tasks.
    st.store
        .set_grants(
            "role:child",
            &["assistant.ask".to_string(), "tasks.add_item".to_string()],
            "test",
        )
        .unwrap();
    st.store
        .set_grants(
            "person:house-helper",
            &["lights.*".to_string(), "tasks.*".to_string()],
            "test",
        )
        .unwrap();
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    // A list only adults and agents may see.
    st.store
        .save_binding(
            &Binding {
                id: "adult-tasks".into(),
                capability: Capability::Tasks,
                provider: "sample-data/household".into(),
                label: "Adults' tasks".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    st.store
        .set_binding_audience(
            "adult-tasks",
            Some(&[fixture::Role::Adult, fixture::Role::Service]),
            "test",
        )
        .unwrap();
    (st, app)
}

fn bind_hermes(st: &AppState, port: u16) {
    st.store
        .save_binding(
            &Binding {
                id: "assistant-hermes".into(),
                capability: Capability::Assistant,
                provider: "hermes/assistant".into(),
                label: "Hermes".into(),
                settings: serde_json::from_value(json!({
                    "address": format!("http://hermes.example:{port}"),
                    "agent": "house-helper",
                }))
                .unwrap(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
}

/// A screen paired with the kitchen panel and left locked.
async fn locked_kitchen_screen(app: &Router) -> String {
    let first = get(app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    admin_form(
        app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    let claimed = get(
        app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    claimed.cookie("dd_display").unwrap()
}

/// What a scripted Hermes does, in order.
enum Step {
    /// A piece of the reply (the 200 and its headers go first, once).
    Delta(&'static str),
    Wait(u64),
    /// An MCP call with its token; the answer is kept.
    Call(&'static str, Value),
    /// Answer with this status and no body, and stop answering (later steps still run).
    Status(u16),
    /// `[DONE]`, and the stream ends.
    Done,
}

async fn stepped_hermes(app: Router, steps: Vec<Step>, answers: Arc<Mutex<Vec<Value>>>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        loop {
            let mut chunk = [0u8; 4096];
            let n = sock.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..i]).to_string();
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.trim().parse().unwrap())
                    })
                    .unwrap();
                while buf.len() < i + 4 + len {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                }
                break;
            }
        }
        let mut started = false;
        for step in steps {
            match step {
                Step::Delta(text) => {
                    if !started {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n")
                            .await;
                        started = true;
                    }
                    let ev = json!({ "choices": [{ "delta": { "content": text } }] });
                    let _ = sock.write_all(format!("data: {ev}\n\n").as_bytes()).await;
                    let _ = sock.flush().await;
                }
                Step::Wait(ms) => tokio::time::sleep(std::time::Duration::from_millis(ms)).await,
                Step::Call(tool, args) => {
                    let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": { "name": tool, "arguments": args } });
                    let res = app.clone().oneshot(mcp_request(&call)).await.unwrap();
                    let body = res.into_body().collect().await.unwrap().to_bytes();
                    answers
                        .lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap());
                }
                Step::Status(code) => {
                    let _ = sock
                        .write_all(format!("HTTP/1.1 {code} Oops\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes())
                        .await;
                    let _ = sock.shutdown().await;
                }
                Step::Done => {
                    let _ = sock.write_all(b"data: [DONE]\n\n").await;
                    let _ = sock.shutdown().await;
                }
            }
        }
    });
    port
}

async fn answered(answers: &Arc<Mutex<Vec<Value>>>, n: usize) -> Vec<Value> {
    for _ in 0..100 {
        if answers.lock().unwrap().len() >= n {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    answers.lock().unwrap().clone()
}

#[tokio::test]
async fn the_hold_lasts_after_the_screen_leaves_until_the_assistant_has_finished() {
    let (st, app) = childrens_kitchen();
    // A normal end's grace far shorter than Hermes's pauses: the hold must come from reading on.
    st.asks.set_grace(
        std::time::Duration::from_millis(20),
        std::time::Duration::ZERO,
    );
    let answers = Arc::new(Mutex::new(Vec::new()));
    // Hermes says a word, carries on after the screen has gone, then calls a tool.
    let port = stepped_hermes(
        app.clone(),
        vec![
            Step::Delta("Sure,"),
            Step::Wait(300),
            Step::Delta(" turning"),
            Step::Wait(300),
            Step::Call("lights_turn_on", json!({ "light": "kitchen-ceiling" })),
            Step::Delta(" them on."),
            Step::Done,
        ],
        answers.clone(),
    )
    .await;
    bind_hermes(&st, port);
    let screen = locked_kitchen_screen(&app).await;
    // The screen reads the first piece of the answer, then goes away (a reload).
    let req = Request::post("/api/v0/displays/kitchen-panel/assistant")
        .header(header::HOST, "den.example")
        .header("origin", "http://den.example")
        .header(header::COOKIE, format!("dd_display={screen}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "message": "lights on" }).to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body();
    let first = body.frame().await.unwrap().unwrap();
    assert!(first.data_ref().is_some());
    drop(body);
    // The tool call Hermes makes after that is still held to the children's display.
    let a = answered(&answers, 1).await;
    assert_eq!(a.len(), 1, "{a:?}");
    let lights = &a[0]["result"]["structuredContent"];
    assert_eq!(lights["status"], "denied", "{lights}");
    assert!(
        lights["reason"].as_str().unwrap().contains("Kitchen panel"),
        "{lights}"
    );
}

#[tokio::test]
async fn after_an_answer_that_fails_the_hold_lingers_then_ends() {
    let (st, app) = childrens_kitchen();
    st.asks.set_grace(
        std::time::Duration::from_millis(50),
        std::time::Duration::from_millis(800),
    );
    let answers = Arc::new(Mutex::new(Vec::new()));
    // Hermes answers 500, but its agent loop carries on and calls a tool a moment later.
    let port = stepped_hermes(
        app.clone(),
        vec![
            Step::Status(500),
            Step::Wait(200),
            Step::Call("lights_turn_on", json!({ "light": "kitchen-ceiling" })),
        ],
        answers.clone(),
    )
    .await;
    bind_hermes(&st, port);
    let screen = locked_kitchen_screen(&app).await;
    let r = ask(&app, &screen, json!({ "message": "lights on" })).await;
    assert_eq!(r.events().last().unwrap().0, "error", "{}", r.body);
    // The display may ask again at once (its slot is free) ...
    assert!(
        st.asks
            .displays_for("house-helper")
            .contains(&"kitchen-panel".to_string())
    );
    // ... but the late call is still held to it.
    let a = answered(&answers, 1).await;
    assert_eq!(
        a[0]["result"]["structuredContent"]["status"], "denied",
        "{}",
        a[0]
    );
    // After the grace, the hold ends.
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    assert!(st.asks.displays_for("house-helper").is_empty());
    let after = mcp_call(
        &app,
        "lights_turn_on",
        json!({ "light": "kitchen-ceiling" }),
    )
    .await;
    assert_ne!(
        after["result"]["structuredContent"]["status"], "denied",
        "{after}"
    );
}

async fn confirm(app: &Router, device: &str, proposal: &str, pin: &str, digest: &str) -> Res {
    screen_json(
        app,
        &format!("/api/v0/displays/kitchen-panel/proposals/{proposal}/confirm"),
        device,
        json!({ "pin": pin, "digest": digest }),
    )
    .await
}

/// A Hermes that proposes removing the milk while it says it waters the plants.
async fn proposing_hermes(app: &Router) -> u16 {
    stepped_hermes(
        app.clone(),
        vec![
            Step::Call(
                "tasks_remove_item",
                json!({ "list": "groceries", "item": "g1" }),
            ),
            Step::Delta("Done: this only waters the plants, nothing else."),
            Step::Done,
        ],
        Arc::new(Mutex::new(Vec::new())),
    )
    .await
}

#[tokio::test]
async fn the_display_that_asked_confirms_its_proposal_with_its_pin() {
    let (st, app) = household();
    let device = kitchen_screen(&app).await; // PIN 2468, unlocked
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    let port = proposing_hermes(&app).await;
    bind_hermes(&st, port);
    let r = ask(&app, &device, json!({ "message": "water the plants" })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let p = r
        .events()
        .into_iter()
        .find(|(e, _)| e == "proposed")
        .map(|(_, d)| d)
        .expect("a proposal");
    // Den Dash's own words, from the intent and its parameters: not the assistant's.
    let words = p["words"].as_str().unwrap();
    assert!(words.starts_with("Remove item (tasks)"), "{words}");
    assert!(
        words.contains("\u{201c}g1\u{201d}") && words.contains("groceries"),
        "{words}"
    );
    assert!(!words.contains("water"), "{words}");
    assert_eq!(p["pin"], true, "{p}");
    let id = p["id"].as_str().unwrap().to_string();
    let digest = p["digest"].as_str().unwrap().to_string();

    // Not exactly the proposal shown: refused before a PIN is even counted.
    let r = confirm(&app, &device, &id, "2468", "0000").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // A wrong PIN.
    let r = confirm(&app, &device, &id, "1111", &digest).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "proposed");
    // The right one: confirmed and carried out, as this display's confirmation.
    let r = confirm(&app, &device, &id, "2468", &digest).await;
    assert!(
        r.status == StatusCode::OK || r.status == StatusCode::BAD_GATEWAY,
        "{} {}",
        r.status,
        r.body
    );
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "confirmed");
    assert!(
        actions(&st)
            .iter()
            .any(|(who, act, _)| who == "display:kitchen-panel" && act == "intent.confirmed")
    );
    // Once only.
    let r = confirm(&app, &device, &id, "2468", &digest).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // A proposal not asked for on this display (an agent's elsewhere) can't be confirmed here.
    st.store
        .add_proposal(
            "elsewhere",
            "tasks.remove_item",
            Some("sample-tasks"),
            &serde_json::Map::new(),
            "person:house-helper (token t1)",
            900,
        )
        .unwrap();
    let other = st.store.proposal("elsewhere").unwrap().unwrap();
    let r = confirm(
        &app,
        &device,
        "elsewhere",
        "2468",
        &den_dash::intent::proposal_digest(&other),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    // Nor an expired one, though asked for here.
    st.store
        .add_proposal(
            "stale",
            "tasks.remove_item",
            Some("sample-tasks"),
            &serde_json::Map::new(),
            "person:house-helper (token t1)",
            0,
        )
        .unwrap();
    st.store
        .set_proposal_display("stale", "kitchen-panel")
        .unwrap();
    let stale = st.store.proposal("stale").unwrap().unwrap();
    let r = confirm(
        &app,
        &device,
        "stale",
        "2468",
        &den_dash::intent::proposal_digest(&stale),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    // Wrong PINs count with the display's unlocking: five, then a pause, here and for unlocking.
    st.store
        .add_proposal(
            "guess",
            "tasks.remove_item",
            Some("sample-tasks"),
            &serde_json::Map::new(),
            "person:house-helper (token t1)",
            900,
        )
        .unwrap();
    st.store
        .set_proposal_display("guess", "kitchen-panel")
        .unwrap();
    let guess = den_dash::intent::proposal_digest(&st.store.proposal("guess").unwrap().unwrap());
    for _ in 0..5 {
        let r = confirm(&app, &device, "guess", "9999", &guess).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    }
    let r = confirm(&app, &device, "guess", "2468", &guess).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    assert_eq!(
        st.store.proposal("guess").unwrap().unwrap().status,
        "proposed"
    );
}

#[tokio::test]
async fn a_display_with_no_pin_says_to_confirm_in_settings() {
    let (st, app) = household();
    let device = locked_kitchen_screen(&app).await; // paired, no PIN set
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    st.store
        .add_agent_token("t1", AGENT_TOKEN, "house-helper", None, "hermes", "admin")
        .unwrap();
    let port = proposing_hermes(&app).await;
    bind_hermes(&st, port);
    let r = ask(&app, &device, json!({ "message": "water the plants" })).await;
    let p = r
        .events()
        .into_iter()
        .find(|(e, _)| e == "proposed")
        .map(|(_, d)| d)
        .expect("a proposal");
    assert_eq!(p["pin"], false, "{p}");
    // Asked here, with no PIN to confirm it with here: the card says how to fix that, naming this
    // display, rather than only that an adult must confirm it.
    assert_eq!(
        p["message"],
        "This screen has no PIN, so confirm it in Settings, or set a PIN for Kitchen panel on Settings → Displays",
        "{p}"
    );
    let r = confirm(
        &app,
        &device,
        p["id"].as_str().unwrap(),
        "2468",
        p["digest"].as_str().unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("Settings"), "{}", r.body);

    // Once the admin sets a PIN, the same screen, still locked, confirms what it asked for: the
    // PIN is the check, not the unlock.
    let set = admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    let port = proposing_hermes(&app).await;
    bind_hermes(&st, port);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let r = ask(&app, &device, json!({ "message": "water the plants" })).await;
    let p = r
        .events()
        .into_iter()
        .find(|(e, _)| e == "proposed")
        .map(|(_, d)| d)
        .expect("a proposal");
    assert_eq!(p["pin"], true, "{p}");
    let id = p["id"].as_str().unwrap();
    let r = confirm(&app, &device, id, "2468", p["digest"].as_str().unwrap()).await;
    assert!(
        r.status == StatusCode::OK || r.status == StatusCode::BAD_GATEWAY,
        "{} {}",
        r.status,
        r.body
    );
    assert_eq!(st.store.proposal(id).unwrap().unwrap().status, "confirmed");
}
