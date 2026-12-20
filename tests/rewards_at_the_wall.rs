//! Asking for a reward at the wall (D50, ADR 0005), through the router as a paired screen uses it:
//! the person's own PIN on every ask and withdrawal (checked as an unlock is), the display's PIN
//! to decide at the panel, `rewards.request` refused by the kind of actor for anyone but a person
//! at a display, and a log that keeps fixed codes and ids only, never the words, names or PINs.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::intent::{self, Actor, Outcome};
use den_dash::samples;
use den_dash::store::Store;
use den_dash::store::ledger::NewPosting;
use den_dash::store::rewards::RequestState;
use den_dash::web::{self, AppState};
use den_dash::{fixture, mcp};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PANEL: &str = "kitchen-panel";
const COINS: &str = "ledger/coins";
/// The panel's own PIN (the adult key) and the people's.
const DISPLAY_PIN: &str = "602418";
const PIP_PIN: &str = "731905";
const JUNIPER_PIN: &str = "845327";
const ROWAN_PIN: &str = "918264";
const TEO_PIN: &str = "506173";
/// Names no event may carry.
const RIDE: &str = "Zeppelin ride";
const KITE: &str = "Velvet kite";
const MEMO: &str = "Envelope from the attic";

struct Res {
    status: StatusCode,
    body: String,
}

impl Res {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

fn household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
}

async fn send(app: &Router, req: Request<Body>) -> Res {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn cookie_of(res: &axum::http::Response<Body>, name: &str) -> Option<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| {
            let (kv, _) = c.split_once(';').unwrap_or((c, ""));
            let (k, v) = kv.split_once('=')?;
            (k == name).then(|| v.to_string())
        })
}

async fn get_cookie(app: &Router, uri: &str, cookie: Option<&str>, name: &str) -> String {
    let mut r = Request::get(uri);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let res = app
        .clone()
        .oneshot(r.body(Body::empty()).unwrap())
        .await
        .unwrap();
    cookie_of(&res, name).unwrap_or_else(|| panic!("a {name} cookie"))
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

async fn screen(app: &Router, uri: &str, device: &str, body: Value) -> Res {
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

async fn pair(app: &Router) -> String {
    let pairing = get_cookie(app, &format!("/d/{PANEL}"), None, "dd_pairing").await;
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = admin_form(
        app,
        &format!("/settings/displays/{PANEL}/pair"),
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    get_cookie(
        app,
        &format!("/d/{PANEL}"),
        Some(&format!("dd_pairing={pairing}")),
        "dd_display",
    )
    .await
}

/// Pip's, Juniper's, Rowan's and Teo's own PINs; the panel's too, unless `display_pin` is false.
async fn pins(app: &Router, display_pin: bool) {
    if display_pin {
        let r = admin_form(
            app,
            &format!("/settings/displays/{PANEL}/pin"),
            &format!("pin={DISPLAY_PIN}"),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    for (p, pin) in [
        ("pip", PIP_PIN),
        ("juniper", JUNIPER_PIN),
        ("rowan", ROWAN_PIN),
        ("teo", TEO_PIN),
    ] {
        let r = admin_form(
            app,
            &format!("/settings/household/people/{p}/pin"),
            &format!("pin={pin}"),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{p}: {}", r.body);
    }
}

/// The paired panel, every PIN set, and a ride (40 coins) and a kite (10). Their ids.
async fn ready() -> (Arc<AppState>, Router, String, i64, i64) {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app, true).await;
    let (ride, kite) = rewards(&st);
    (st, app, device, ride, kite)
}

fn rewards(st: &AppState) -> (i64, i64) {
    let units = vec![COINS.to_string()];
    let ride = st
        .store
        .add_reward(RIDE, COINS, 40, &units, "admin")
        .unwrap();
    let kite = st
        .store
        .add_reward(KITE, COINS, 10, &units, "admin")
        .unwrap();
    (ride.id, kite.id)
}

fn give(st: &AppState, person: &str, amount: i64) {
    st.store
        .post(
            &NewPosting {
                person,
                unit: COINS,
                amount,
                memo: MEMO,
                rule: None,
                event: None,
                proposal: None,
            },
            "admin",
        )
        .unwrap();
}

async fn ask(app: &Router, device: &str, person: &str, reward: i64, pin: &str) -> Res {
    screen(
        app,
        &format!("/api/v0/displays/{PANEL}/rewards/ask"),
        device,
        json!({ "person": person, "reward": reward, "pin": pin }),
    )
    .await
}

async fn withdraw(app: &Router, device: &str, person: &str, request: i64, pin: &str) -> Res {
    screen(
        app,
        &format!("/api/v0/displays/{PANEL}/rewards/withdraw"),
        device,
        json!({ "person": person, "request": request, "pin": pin }),
    )
    .await
}

async fn decide(app: &Router, device: &str, request: i64, answer: &str, pin: &str) -> Res {
    screen(
        app,
        &format!("/api/v0/displays/{PANEL}/rewards/requests/{request}/decide"),
        device,
        json!({ "answer": answer, "pin": pin }),
    )
    .await
}

/// Every event, oldest first: (actor, action, subject, detail).
fn events(st: &AppState) -> Vec<(String, String, String, Value)> {
    st.store.set_ledger_cursor(0).unwrap();
    st.store
        .ledger_events(100_000)
        .unwrap()
        .into_iter()
        .map(|e| (e.actor, e.action, e.subject, e.detail))
        .collect()
}

/// The details of the `intent.denied` events of `intent`, in order.
fn denied(st: &AppState, intent: &str) -> Vec<Value> {
    events(st)
        .into_iter()
        .filter(|(_, a, s, _)| a == "intent.denied" && s == intent)
        .map(|(_, _, _, d)| d)
        .collect()
}

/// The last refusal of `intent` holds only its code and ids: `{reason, display, person}`.
fn last_refusal_is(st: &AppState, intent: &str, code: &str, person: &str) {
    let d = denied(st, intent).pop().expect("a refusal logged");
    assert_eq!(
        d,
        json!({ "reason": code, "display": PANEL, "person": person }),
        "{intent}"
    );
}

fn waiting_for(st: &AppState, person: &str) -> usize {
    st.store
        .waiting_requests()
        .unwrap()
        .iter()
        .filter(|r| r.person == person)
        .count()
}

#[tokio::test]
async fn each_refusal_of_an_ask_at_the_wall_is_its_code_in_the_log_and_words_on_the_screen() {
    let (st, app, device, ride, kite) = ready().await;

    // Too few coins.
    let r = ask(&app, &device, "pip", ride, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(r.json()["status"], "denied");
    assert_eq!(r.json()["reason"], "That needs 40 coins; you have 0 free.");
    last_refusal_is(&st, intent::REWARDS_REQUEST, "balance", "pip");

    // Three waiting: the fourth is refused.
    give(&st, "pip", 100);
    for _ in 0..3 {
        let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        assert_eq!(r.json()["status"], "executed");
        assert_eq!(r.json()["state"], "waiting");
        assert!(r.json()["request"].as_i64().is_some(), "{}", r.body);
    }
    let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.json()["reason"].as_str().unwrap().contains("three"));
    last_refusal_is(&st, intent::REWARDS_REQUEST, "three_waiting", "pip");
    assert_eq!(waiting_for(&st, "pip"), 3);

    // A removed reward, and one there never was.
    give(&st, "juniper", 100);
    st.store.remove_reward(ride, "admin").unwrap();
    for id in [ride, 9_999] {
        let r = ask(&app, &device, "juniper", id, JUNIPER_PIN).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
        last_refusal_is(&st, intent::REWARDS_REQUEST, "reward_removed", "juniper");
    }

    // A unit no longer declared (its pack gone).
    let lost = st
        .store
        .add_reward(
            "Moon pebble",
            "gone-pack/stars",
            1,
            &["gone-pack/stars".to_string()],
            "admin",
        )
        .unwrap();
    let r = ask(&app, &device, "juniper", lost.id, JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    last_refusal_is(&st, intent::REWARDS_REQUEST, "unit_gone", "juniper");

    // A role the panel doesn't let act (a guest): refused before any PIN, as an unlock is (ADR
    // 0004). Their right PIN and a wrong one get the same answer, counted at the display only: the
    // screen learns nothing of their PIN, and never counts against their own.
    // (One try: the display's count allows only so many in this test.) The answer is exactly the
    // one someone unknown gets (below), and the log doesn't name them.
    give(&st, "teo", 100);
    let before = events(&st).len();
    let guest = ask(&app, &device, "teo", kite, TEO_PIN).await;
    assert_eq!(guest.status, StatusCode::FORBIDDEN, "{}", guest.body);
    assert!(guest.body.contains("can't ask here"), "{}", guest.body);
    let logged: Vec<_> = events(&st).into_iter().skip(before).collect();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(
        (logged[0].1.as_str(), logged[0].2.as_str(), &logged[0].3),
        ("display.unlock_refused", PANEL, &json!({}))
    );
    assert!(st.store.held().unwrap().iter().all(|h| h.person != "teo"));
    // Behind that, the intent path refuses the role too (`role`), should anything reach it.
    let reg = st.registry().unwrap();
    let mut params = serde_json::Map::new();
    params.insert("reward".into(), kite.to_string().into());
    let o = intent::request_at_wall(
        &st.store,
        &reg,
        st.executor.as_ref(),
        PANEL,
        "teo",
        intent::REWARDS_REQUEST,
        params,
    )
    .unwrap();
    assert!(matches!(o, intent::Outcome::Denied { .. }), "{o:?}");
    last_refusal_is(&st, intent::REWARDS_REQUEST, "role", "teo");

    // A wrong PIN: refused as an unlock is, with ids only, and nothing is held.
    let r = ask(&app, &device, "juniper", kite, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("wrong PIN"));
    let last = events(&st).pop().unwrap();
    assert_eq!(
        (last.1.as_str(), last.2.as_str(), &last.3),
        ("display.unlock_refused", PANEL, &json!({ "as": "juniper" }))
    );
    // Someone who can't ask here at all (nobody, no PIN, an agent): refused before any PIN.
    for who in ["nobody", "ada", "house-helper"] {
        let r = ask(&app, &device, who, kite, PIP_PIN).await;
        assert_eq!(r.body, guest.body, "{who}: the same as a guest's right PIN");
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{who}: {}", r.body);
        assert!(r.body.contains("can't ask here"), "{who}: {}", r.body);
        let last = events(&st).pop().unwrap();
        assert_eq!(
            (last.1.as_str(), &last.3),
            ("display.unlock_refused", &json!({}))
        );
    }
    assert_eq!(waiting_for(&st, "juniper"), 0);
    assert_eq!(waiting_for(&st, "teo"), 0);
    assert_eq!(st.store.account("juniper", COINS).unwrap().held, 0);

    // A body that isn't one.
    let r = screen(
        &app,
        &format!("/api/v0/displays/{PANEL}/rewards/ask"),
        &device,
        json!({ "person": "juniper", "pin": JUNIPER_PIN }),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // An agent: refused by the kind of actor, through the intent path and through MCP, whatever
    // it is granted. The log has only the code.
    st.store
        .set_grants("person:house-helper", &["*".to_string()], "test")
        .unwrap();
    let token = mcp::new_token();
    st.store
        .add_agent_token("t1", &token, "house-helper", None, "x", "test")
        .unwrap();
    let rpc = |method: &str, params: Value| {
        Request::post("/mcp")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(
                json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
                    .to_string(),
            ))
            .unwrap()
    };
    let listed = send(&app, rpc("tools/list", json!({}))).await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    let names: Vec<String> = listed.json()["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"ledger_post".to_string()), "{names:?}");
    for not in ["rewards_request", "rewards_withdraw", "rewards_decide"] {
        assert!(!names.contains(&not.to_string()), "{not} listed: {names:?}");
    }
    let called = send(
        &app,
        rpc(
            "tools/call",
            json!({ "name": "rewards_request", "arguments": { "reward": kite.to_string() } }),
        ),
    )
    .await;
    let v = called.json();
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert_eq!(v["result"]["structuredContent"]["status"], "denied", "{v}");
    let d = denied(&st, intent::REWARDS_REQUEST).pop().unwrap();
    assert_eq!(d, json!({ "reason": "actor_kind" }));
    // rewards.decide isn't even a tool to call.
    let called = send(
        &app,
        rpc(
            "tools/call",
            json!({ "name": "rewards_decide", "arguments": { "request": "1", "answer": "yes" } }),
        ),
    )
    .await;
    assert!(called.json()["error"].is_object(), "{}", called.body);
    assert_eq!(waiting_for(&st, "house-helper"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_racing_asks_through_the_server_can_t_both_pass() {
    let (st, app, device, ride, _) = ready().await;
    // 50 coins cover one ride of 40, not two.
    give(&st, "juniper", 50);
    let (a, b) = tokio::join!(
        ask(&app, &device, "juniper", ride, JUNIPER_PIN),
        ask(&app, &device, "juniper", ride, JUNIPER_PIN),
    );
    let passed = [&a, &b]
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(passed, 1, "{} / {}", a.body, b.body);
    // The other is refused: by the coins (409), or while the first PIN is checked (429).
    for r in [&a, &b] {
        assert!(
            [
                StatusCode::OK,
                StatusCode::CONFLICT,
                StatusCode::TOO_MANY_REQUESTS
            ]
            .contains(&r.status),
            "{}",
            r.body
        );
    }
    let acc = st.store.account("juniper", COINS).unwrap();
    assert_eq!((acc.balance, acc.held, acc.available), (50, 40, 10));
    // Asked again now, it is the coins that refuse it.
    let r = ask(&app, &device, "juniper", ride, JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert_eq!(waiting_for(&st, "juniper"), 1);

    // The PIN check lets one ask per person through at a time; past it, asks that do race (as
    // from two screens a moment apart) meet in the store's one transaction: one passes.
    give(&st, "pip", 50);
    let reg = Arc::new(st.registry().unwrap());
    let racers: Vec<_> = (0..8)
        .map(|_| {
            let (st, reg) = (st.clone(), reg.clone());
            std::thread::spawn(move || {
                let mut params = serde_json::Map::new();
                params.insert("reward".into(), ride.to_string().into());
                intent::request_at_wall(
                    &st.store,
                    &reg,
                    st.executor.as_ref(),
                    PANEL,
                    "pip",
                    intent::REWARDS_REQUEST,
                    params,
                )
                .unwrap()
            })
        })
        .collect();
    let outcomes: Vec<Outcome> = racers.into_iter().map(|t| t.join().unwrap()).collect();
    let passed = outcomes
        .iter()
        .filter(|o| matches!(o, Outcome::Executed { .. }))
        .count();
    assert_eq!(passed, 1, "{outcomes:?}");
    assert_eq!(waiting_for(&st, "pip"), 1);
    assert_eq!(st.store.account("pip", COINS).unwrap().held, 40);
    let balance = denied(&st, intent::REWARDS_REQUEST)
        .into_iter()
        .filter(|d| d["reason"] == "balance" && d["person"] == "pip")
        .count();
    assert_eq!(balance, 7);
}

#[tokio::test]
async fn rewards_request_is_refused_for_every_actor_but_a_person_at_a_display() {
    let (st, app, device, _, kite) = ready().await;
    give(&st, "pip", 100);
    give(&st, "house-helper", 100);
    st.store
        .set_grants("person:house-helper", &["*".to_string()], "test")
        .unwrap();
    let reg = st.registry().unwrap();
    let actors = [
        Actor::Admin,
        Actor::Person("pip".into()),
        Actor::Person("rowan".into()),
        Actor::Display(PANEL.into()),
        Actor::Service {
            person: "house-helper".into(),
            token: "t1".into(),
            for_person: None,
        },
        Actor::Service {
            person: "house-helper".into(),
            token: "t1".into(),
            for_person: Some("pip".into()),
        },
        // At the display, but without a PIN typed for this ask (an unlock's tap): refused too.
        Actor::AtDisplay {
            display: PANEL.into(),
            person: "pip".into(),
        },
    ];
    for name in [intent::REWARDS_REQUEST, intent::REWARDS_WITHDRAW] {
        let param = if name == intent::REWARDS_REQUEST {
            "reward"
        } else {
            "request"
        };
        for actor in &actors {
            let mut params = serde_json::Map::new();
            params.insert(param.into(), kite.to_string().into());
            let o = intent::request(
                &st.store,
                &reg,
                st.executor.as_ref(),
                intent::Request {
                    actor,
                    intent: name,
                    binding: None,
                    params,
                },
            )
            .unwrap();
            assert!(matches!(o, Outcome::Denied { .. }), "{actor:?}: {o:?}");
            let d = denied(&st, name).pop().unwrap();
            assert_eq!(d["reason"], "actor_kind", "{actor:?}");
            let fields: Vec<&String> = d.as_object().unwrap().keys().collect();
            assert!(
                fields
                    .iter()
                    .all(|k| ["reason", "display", "person"].contains(&k.as_str())),
                "{d}"
            );
        }
    }
    // Refused by the kind of actor before grants: an agent with no grant at all, and a guest,
    // hear `actor_kind`, not "not granted".
    st.store
        .set_grants("person:house-helper", &[], "test")
        .unwrap();
    for actor in [
        Actor::Service {
            person: "house-helper".into(),
            token: "t1".into(),
            for_person: None,
        },
        Actor::Person("teo".into()),
    ] {
        let mut params = serde_json::Map::new();
        params.insert("reward".into(), kite.to_string().into());
        let o = intent::request(
            &st.store,
            &reg,
            st.executor.as_ref(),
            intent::Request {
                actor: &actor,
                intent: intent::REWARDS_REQUEST,
                binding: None,
                params,
            },
        )
        .unwrap();
        assert!(matches!(o, Outcome::Denied { .. }), "{actor:?}: {o:?}");
        assert_eq!(
            denied(&st, intent::REWARDS_REQUEST).pop().unwrap(),
            json!({ "reason": "actor_kind" }),
            "{actor:?}"
        );
    }
    // A decision never comes through the intent path, not even an adult's.
    let mut params = serde_json::Map::new();
    params.insert("request".into(), "1".into());
    params.insert("answer".into(), "yes".into());
    let o = intent::request(
        &st.store,
        &reg,
        st.executor.as_ref(),
        intent::Request {
            actor: &Actor::Admin,
            intent: intent::REWARDS_DECIDE,
            binding: None,
            params,
        },
    )
    .unwrap();
    assert!(matches!(o, Outcome::Denied { .. }), "{o:?}");
    assert_eq!(
        denied(&st, intent::REWARDS_DECIDE).pop().unwrap(),
        json!({ "reason": "actor_kind" })
    );
    assert!(!intent::agent_callable(
        &intent::find(intent::REWARDS_DECIDE).unwrap()
    ));

    // A screen unlocked as Pip can't ask with a tap either: only the PIN typed for the ask.
    let r = screen(
        &app,
        &format!("/api/v0/displays/{PANEL}/unlock"),
        &device,
        json!({ "person": "pip", "pin": PIP_PIN }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = screen(
        &app,
        &format!("/api/v0/displays/{PANEL}/intents"),
        &device,
        json!({ "intent": "rewards.request", "params": { "reward": kite.to_string() } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    last_refusal_is(&st, intent::REWARDS_REQUEST, "actor_kind", "pip");
    assert!(st.store.waiting_requests().unwrap().is_empty());

    // The one that passes: Pip at the panel with their PIN, a child by the default grants.
    let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let q = st.store.waiting_requests().unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].display.as_deref(), Some(PANEL));
    assert!(intent::default_grants("child").contains(&intent::REWARDS_REQUEST));
    assert!(intent::default_grants("child").contains(&intent::REWARDS_WITHDRAW));
    let executed = events(&st)
        .into_iter()
        .rfind(|(_, a, s, _)| a == "intent.executed" && s == intent::REWARDS_REQUEST)
        .expect("logged as executed");
    assert_eq!(executed.0, "person:pip (at display:kitchen-panel)");
    assert_eq!(executed.3["params"], json!({ "reward": kite.to_string() }));
}

#[tokio::test]
async fn an_adult_decides_at_the_panel_with_the_display_s_pin_only() {
    let (st, app, device, ride, kite) = ready().await;
    give(&st, "pip", 100);
    let asked = |r: Res| {
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.json()["request"].as_i64().unwrap()
    };
    let yes = asked(ask(&app, &device, "pip", ride, PIP_PIN).await);
    let no = asked(ask(&app, &device, "pip", kite, PIP_PIN).await);

    // A wrong PIN, and a person's own PIN (an adult's included): refused, still waiting.
    for pin in ["000000", ROWAN_PIN, PIP_PIN] {
        let r = decide(&app, &device, yes, "yes", pin).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{pin}: {}", r.body);
        let last = events(&st).pop().unwrap();
        assert_eq!(
            (last.0.as_str(), last.1.as_str(), &last.3),
            (
                "display:kitchen-panel",
                "display.confirm_refused",
                &json!({ "request": yes })
            )
        );
    }
    // A screen merely unlocked doesn't decide without the PIN either.
    let r = screen(
        &app,
        &format!("/api/v0/displays/{PANEL}/unlock"),
        &device,
        json!({ "pin": DISPLAY_PIN }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = decide(&app, &device, yes, "yes", "").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(
        st.store.reward_request(yes).unwrap().unwrap().state,
        RequestState::Waiting
    );

    // Yes, with the display's PIN: spent, by the display.
    let r = decide(&app, &device, yes, "yes", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "spent");
    let q = st.store.reward_request(yes).unwrap().unwrap();
    assert_eq!(q.state, RequestState::Spent);
    assert_eq!(q.decided_by.as_deref(), Some("display:kitchen-panel"));
    let posting = st
        .store
        .postings(10)
        .unwrap()
        .into_iter()
        .find(|p| Some(p.seq) == q.posting)
        .unwrap();
    assert_eq!(posting.amount, -40);
    assert_eq!(posting.approved_by, "display:kitchen-panel");

    // No: declined, nothing posted.
    let before = st.store.postings(100).unwrap().len();
    let r = decide(&app, &device, no, "no", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "declined");
    let q = st.store.reward_request(no).unwrap().unwrap();
    assert_eq!(q.state, RequestState::Declined);
    assert_eq!(q.decided_by.as_deref(), Some("display:kitchen-panel"));
    assert_eq!(st.store.postings(100).unwrap().len(), before);

    // Already answered: 409 before any PIN counts; one there isn't: 404; a bad answer: 400.
    let r = decide(&app, &device, no, "yes", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let r = decide(&app, &device, 9_999, "yes", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    let r = decide(&app, &device, no, "maybe", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // A yes that no longer fits: refused in words, the code and the request's id in the log.
    let late = asked(ask(&app, &device, "pip", kite, PIP_PIN).await);
    give(&st, "pip", -55);
    let r = decide(&app, &device, late, "yes", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.json()["reason"].as_str().unwrap().contains("free now"));
    assert_eq!(
        denied(&st, intent::REWARDS_DECIDE).pop().unwrap(),
        json!({ "reason": "balance", "request": late })
    );
    assert_eq!(
        st.store.reward_request(late).unwrap().unwrap().state,
        RequestState::Waiting
    );
}

#[tokio::test]
async fn a_display_with_no_pin_can_t_decide() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app, false).await;
    let (_, kite) = rewards(&st);
    give(&st, "pip", 100);
    let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = r.json()["request"].as_i64().unwrap();
    let r = decide(&app, &device, id, "yes", ROWAN_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    assert!(r.body.contains("decide it in Settings"));
    assert_eq!(waiting_for(&st, "pip"), 1);
}

#[tokio::test]
async fn a_person_withdraws_their_own_request_with_their_pin_and_no_one_else_s() {
    let (st, app, device, _, kite) = ready().await;
    give(&st, "pip", 100);
    give(&st, "juniper", 100);
    let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
    let pips = r.json()["request"].as_i64().unwrap();

    // Juniper can't withdraw Pip's, with her own PIN or with his.
    let r = withdraw(&app, &device, "juniper", pips, JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    last_refusal_is(&st, intent::REWARDS_WITHDRAW, "not_waiting", "juniper");
    let r = withdraw(&app, &device, "juniper", pips, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    // Nor Pip without his.
    let r = withdraw(&app, &device, "pip", pips, JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(waiting_for(&st, "pip"), 1);

    let r = withdraw(&app, &device, "pip", pips, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["state"], "withdrawn");
    let q = st.store.reward_request(pips).unwrap().unwrap();
    assert_eq!(q.state, RequestState::Withdrawn);
    assert_eq!(
        q.decided_by.as_deref(),
        Some("person:pip (at display:kitchen-panel)")
    );
    assert_eq!(st.store.account("pip", COINS).unwrap().held, 0);
    // Withdrawn once is all.
    let r = withdraw(&app, &device, "pip", pips, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    last_refusal_is(&st, intent::REWARDS_WITHDRAW, "not_waiting", "pip");
}

#[tokio::test]
async fn an_ask_lifts_safe_mode_for_itself_and_leaves_the_screen_locked() {
    let (st, app, device, _, kite) = ready().await;
    give(&st, "pip", 100);
    let locked = |v: Value| v["locked"].as_bool();
    let info = || async {
        let r = send(
            &app,
            Request::get(format!("/api/v0/displays/{PANEL}"))
                .header(header::COOKIE, format!("dd_display={device}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        r.json()
    };
    let v = info().await;
    assert_eq!(v["safe_mode"], true, "{v}");
    assert_eq!(locked(v), Some(true));
    let r = ask(&app, &device, "pip", kite, PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = info().await;
    assert_eq!(locked(v.clone()), Some(true), "{v}");
    assert!(v.get("unlocked_as").is_none_or(Value::is_null), "{v}");
    assert_eq!(waiting_for(&st, "pip"), 1);
}

#[tokio::test]
async fn the_log_holds_no_name_memo_words_or_pin_after_a_run_with_refusals() {
    let (st, app, device, ride, kite) = ready().await;
    let _ = ask(&app, &device, "pip", ride, PIP_PIN).await;
    give(&st, "pip", 60);
    let a = ask(&app, &device, "pip", ride, PIP_PIN).await;
    let a = a.json()["request"].as_i64().unwrap();
    let _ = ask(&app, &device, "pip", kite, JUNIPER_PIN).await;
    let _ = ask(&app, &device, "teo", kite, TEO_PIN).await;
    let _ = ask(&app, &device, "nobody", kite, TEO_PIN).await;
    let k = ask(&app, &device, "pip", kite, PIP_PIN).await;
    let k = k.json()["request"].as_i64().unwrap();
    let _ = withdraw(&app, &device, "juniper", k, JUNIPER_PIN).await;
    let _ = decide(&app, &device, a, "yes", ROWAN_PIN).await;
    // 45 left, 10 of them held for the kite: a yes for the ride no longer fits.
    give(&st, "pip", -15);
    let _ = decide(&app, &device, a, "yes", DISPLAY_PIN).await;
    let _ = decide(&app, &device, a, "no", DISPLAY_PIN).await;
    let _ = withdraw(&app, &device, "pip", k, PIP_PIN).await;
    st.store.remove_reward(kite, "admin").unwrap();
    let _ = ask(&app, &device, "pip", kite, PIP_PIN).await;

    assert_eq!(
        denied(&st, intent::REWARDS_DECIDE),
        [json!({ "reason": "balance", "request": a })]
    );
    let all = events(&st);
    for action in [
        "reward.requested",
        "reward.declined",
        "reward.withdrawn",
        "display.unlock_refused",
        "display.confirm_refused",
        "intent.denied",
    ] {
        assert!(all.iter().any(|e| e.1 == action), "no {action}");
    }
    for (actor, action, subject, detail) in all {
        let text = format!("{actor} {action} {subject} {detail}");
        for bad in [
            RIDE,
            KITE,
            MEMO,
            "Reward:",
            "Pip",
            "Juniper",
            "Grandpa",
            "free",
            "held for",
            "That ",
            "You ",
            "can't",
            "waiting any more",
            DISPLAY_PIN,
            PIP_PIN,
            JUNIPER_PIN,
            ROWAN_PIN,
            TEO_PIN,
        ] {
            assert!(!text.contains(bad), "{bad} in {text}");
        }
    }
}
