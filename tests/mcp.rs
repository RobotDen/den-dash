//! The MCP server (D18, D39, D44) through a fake MCP client: JSON-RPC over `POST /mcp` with an
//! agent token issued on the settings pages. It reads a capability, runs an everyday intent,
//! proposes a sensitive one (held for an adult), is refused outside its grants and outside the
//! grants of the person it acts for, and stops working once its token is revoked; the event log
//! shows each step.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::Binding;
use den_dash::intent::{Executor, Intent};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::{fixture, samples, settings, web};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Executor for Recorder {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        _: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0.lock().unwrap().push(i.name.clone());
        Ok(json!({ "ok": true }))
    }
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: String,
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn form(uri: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(header::HOST, "den.example")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn app() -> (Router, Arc<web::AppState>, Recorder) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    let rec = Recorder::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(rec.clone()));
    (web::router(st.clone()), st, rec)
}

async fn sign_in(app: &Router, st: &web::AppState) -> String {
    let code = settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/admin")
                .header(header::HOST, "den.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("code={code}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let c = r.headers()[header::SET_COOKIE].to_str().unwrap();
    c.split(';').next().unwrap().to_string()
}

/// Issue a token on the settings page, as an admin would, and read it off the page.
async fn issue(app: &Router, cookie: &str, body: &str) -> String {
    let r = send(app, form("/settings/agents/tokens", cookie, body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let start = r.body.find("dd_agent_").expect("the token is shown once");
    r.body[start..start + "dd_agent_".len() + 64].to_string()
}

/// The fake MCP client: one JSON-RPC message.
async fn rpc(app: &Router, token: Option<&str>, method: &str, params: Value) -> Resp {
    let mut r = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::HOST, "den.example")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(t) = token {
        r = r.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    send(app, r.body(Body::from(msg.to_string())).unwrap()).await
}

async fn call(app: &Router, token: &str, tool: &str, args: Value) -> Value {
    let r = rpc(
        app,
        Some(token),
        "tools/call",
        json!({ "name": tool, "arguments": args }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    v["result"].clone()
}

fn events(st: &web::AppState) -> Vec<(String, String, String)> {
    st.store
        .recent_events(200)
        .unwrap()
        .into_iter()
        .map(|e| (e.actor, e.action, e.subject))
        .collect()
}

#[tokio::test]
async fn an_agent_reads_acts_proposes_and_is_held_to_its_grants() {
    let (app, st, rec) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants(
            "person:house-helper",
            &["lights.*".to_string(), "tasks.*".to_string()],
            "test",
        )
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;

    // Without a token, nothing.
    let r = rpc(&app, None, "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.headers.contains_key(header::WWW_AUTHENTICATE));

    // The handshake.
    let r = rpc(
        &app,
        Some(&token),
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "fake", "version": "0" } }),
    )
    .await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    assert!(v["result"]["capabilities"]["tools"].is_object());

    // Its tools: the lookups and what it is granted, sensitivity unchanged; nothing else.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tools = v["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in [
        "discover",
        "read",
        "proposal",
        "lights_turn_on",
        "tasks_remove_item",
    ] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(
        !names.iter().any(|n| n.starts_with("media_player_")),
        "not granted"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("settings_") || n.starts_with("tokens_"))
    );
    let tool = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap().clone();
    assert_eq!(
        tool("tasks_remove_item")["_meta"]["den-dash/sensitive"],
        true
    );
    assert_eq!(tool("lights_turn_on")["_meta"]["den-dash/sensitive"], false);
    assert_eq!(
        tool("lights_turn_on")["_meta"]["den-dash/intent"],
        "lights.turn_on"
    );
    // D39: each names its siblings and the read tool.
    let d = tool("lights_turn_on")["description"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        d.contains("lights_turn_off") && d.contains("call read"),
        "{d}"
    );

    // Discovery: who, where and what, in one call.
    let found = call(&app, &token, "discover", json!({})).await;
    assert_eq!(found["isError"], false);
    let s = &found["structuredContent"];
    assert_eq!(s["you"]["id"], "house-helper");
    assert!(s["state"]["lights"].is_object(), "{s}");
    assert!(s["context"].is_object());
    assert!(
        s["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["tool"] == "tasks_remove_item" && t["sensitive"] == true)
    );

    // A non-sensitive read.
    let read = call(&app, &token, "read", json!({ "capability": "lights" })).await;
    assert_eq!(read["isError"], false);
    assert!(read["structuredContent"]["lights"].is_object());

    // A non-sensitive intent runs.
    let done = call(
        &app,
        &token,
        "lights_turn_on",
        json!({ "light": "kitchen" }),
    )
    .await;
    assert_eq!(done["structuredContent"]["status"], "executed", "{done}");
    assert_eq!(rec.0.lock().unwrap().as_slice(), ["lights.turn_on"]);

    // A sensitive one is held: proposed, not run.
    let held = call(
        &app,
        &token,
        "tasks_remove_item",
        json!({ "list": "groceries", "item": "milk" }),
    )
    .await;
    let s = &held["structuredContent"];
    assert_eq!(s["status"], "proposed", "{held}");
    assert!(
        s["message"]
            .as_str()
            .unwrap()
            .contains("awaiting confirmation")
    );
    let proposal = s["proposal"].as_str().unwrap().to_string();
    assert_eq!(rec.0.lock().unwrap().len(), 1, "nothing ran");
    let p = call(&app, &token, "proposal", json!({ "id": proposal })).await;
    assert_eq!(p["structuredContent"]["status"], "proposed");

    // An adult confirms it on the settings pages; then it runs, and the agent can see that.
    let r = send(
        &app,
        form(
            &format!("/settings/proposals/{proposal}/confirm"),
            &cookie,
            "",
        ),
    )
    .await;
    assert!(
        r.status.is_redirection() || r.status == StatusCode::OK,
        "{}",
        r.body
    );
    assert_eq!(
        rec.0.lock().unwrap().as_slice(),
        ["lights.turn_on", "tasks.remove_item"]
    );
    let p = call(&app, &token, "proposal", json!({ "id": proposal })).await;
    assert_eq!(p["structuredContent"]["status"], "confirmed");

    // Outside its grants: refused, and logged.
    let no = call(
        &app,
        &token,
        "media_player_play",
        json!({ "player": "kitchen" }),
    )
    .await;
    assert_eq!(no["isError"], true);
    assert_eq!(no["structuredContent"]["status"], "denied");
    assert_eq!(no["structuredContent"]["reason"], "not granted");
    assert_eq!(rec.0.lock().unwrap().len(), 2);
    // A name that is no tool at all is a protocol error.
    let r = rpc(
        &app,
        Some(&token),
        "tools/call",
        json!({ "name": "settings_bind", "arguments": {} }),
    )
    .await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"]["code"], -32602);

    // The log shows the agent, through its token, at each step.
    let ev = events(&st);
    let by_agent = |action: &str| {
        ev.iter()
            .any(|(a, act, _)| act == action && a.starts_with("person:house-helper (token "))
    };
    for action in ["intent.executed", "intent.proposed", "intent.denied"] {
        assert!(by_agent(action), "{action} in {ev:?}");
    }
    assert!(
        ev.iter()
            .any(|(a, act, _)| a == "admin" && act == "tokens.issued")
    );

    // Revoked: it stops working at once.
    let id = st.store.agent_tokens().unwrap()[0].id.clone();
    let r = send(
        &app,
        form(&format!("/settings/agents/tokens/{id}/revoke"), &cookie, ""),
    )
    .await;
    assert!(r.status.is_redirection(), "{}", r.body);
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let ev = events(&st);
    assert!(
        ev.iter()
            .any(|(a, act, s)| a == "admin" && act == "tokens.revoked" && *s == id)
    );
    assert!(ev.iter().any(|(_, act, _)| act == "agent.refused"));
}

#[tokio::test]
async fn acting_for_a_person_is_held_to_what_both_may_do() {
    let (app, st, rec) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    // Juniper is a child: the defaults let children add and complete items, not remove them.
    let token = issue(
        &app,
        &cookie,
        "person=house-helper&for_person=juniper&label=for+juniper",
    )
    .await;

    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let names: Vec<String> = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"tasks_add_item".to_string()));
    assert!(!names.contains(&"tasks_remove_item".to_string()));
    assert!(
        !names.contains(&"lights_turn_on".to_string()),
        "the agent has no lights grant"
    );

    let ok = call(
        &app,
        &token,
        "tasks_add_item",
        json!({ "list": "groceries", "text": "pears" }),
    )
    .await;
    assert_eq!(ok["structuredContent"]["status"], "executed", "{ok}");
    let no = call(
        &app,
        &token,
        "tasks_remove_item",
        json!({ "list": "groceries", "item": "milk" }),
    )
    .await;
    assert_eq!(no["structuredContent"]["status"], "denied");
    assert_eq!(rec.0.lock().unwrap().as_slice(), ["tasks.add_item"]);
    assert!(
        st.store.waiting_proposals().unwrap().is_empty(),
        "not even proposed"
    );

    let found = call(&app, &token, "discover", json!({})).await;
    assert_eq!(found["structuredContent"]["acting_for"]["id"], "juniper");
}

#[tokio::test]
async fn tokens_are_only_for_service_actors_and_only_an_admin_issues_them() {
    let (app, st, _) = app();
    // Not signed in: refused.
    let r = send(
        &app,
        form(
            "/settings/agents/tokens",
            "dd_admin=nope",
            "person=house-helper&label=x",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let cookie = sign_in(&app, &st).await;
    // A person who is not a service actor gets no token.
    let r = send(
        &app,
        form("/settings/agents/tokens", &cookie, "person=ada&label=x"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    // Nor may a token act for another service actor, or for nobody that exists.
    let r = send(
        &app,
        form(
            "/settings/agents/tokens",
            &cookie,
            "person=house-helper&for_person=house-helper&label=x",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = send(
        &app,
        form(
            "/settings/agents/tokens",
            &cookie,
            "person=house-helper&for_person=nobody&label=x",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(st.store.agent_tokens().unwrap().is_empty());
    // The page lists the service actors and never shows a stored token again.
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;
    let page = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/settings/agents")
                .header(header::HOST, "den.example")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = page.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("House helper"));
    assert!(!body.contains(&token));
}

#[tokio::test]
async fn the_endpoint_refuses_other_origins_streams_and_batches() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["lights.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;
    // A page on another site, through a browser.
    let r = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, "den.example")
            .header(header::ORIGIN, "https://elsewhere.example")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(
                json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // No server-sent stream.
    let r = send(
        &app,
        Request::builder()
            .uri("/mcp")
            .header(header::HOST, "den.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::METHOD_NOT_ALLOWED);
    // A notification is accepted with no answer; a batch is refused.
    let note = |body: Value| {
        Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::HOST, "den.example")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let r = send(
        &app,
        note(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED);
    let r = send(
        &app,
        note(json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }])),
    )
    .await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"]["code"], -32600);
    // Removing the token's service actor from the household revokes the token: refused at the door.
    st.store.remove_person("house-helper", "test").unwrap();
    let r = rpc(
        &app,
        Some(&token),
        "tools/call",
        json!({ "name": "lights_turn_on", "arguments": { "light": "kitchen" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"], "token revoked", "{v}");
}

#[tokio::test]
async fn an_agent_acts_only_on_bindings_it_may_see() {
    let (app, st, rec) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["lights.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;

    // Control: the default lights binding is seen and acted on.
    let ok = call(
        &app,
        &token,
        "lights_turn_on",
        json!({ "light": "kitchen" }),
    )
    .await;
    assert_eq!(ok["structuredContent"]["status"], "executed", "{ok}");

    // Now only adults may see it: an agent may neither read it nor act on it, named or by default.
    st.store
        .set_binding_audience("sample-lights", Some(&[fixture::Role::Adult]), "test")
        .unwrap();
    let read = call(&app, &token, "read", json!({ "capability": "lights" })).await;
    assert_eq!(read["isError"], true, "{read}");
    for args in [
        json!({ "light": "kitchen" }),
        json!({ "light": "kitchen", "binding": "sample-lights" }),
    ] {
        let no = call(&app, &token, "lights_turn_off", args).await;
        assert_eq!(no["structuredContent"]["status"], "denied", "{no}");
        assert!(
            no["structuredContent"]["reason"]
                .as_str()
                .unwrap()
                .contains("not shown to you")
        );
    }
    assert_eq!(rec.0.lock().unwrap().as_slice(), ["lights.turn_on"]);
    assert!(events(&st).iter().any(|(a, act, s)| act == "intent.denied"
        && s == "lights.turn_off"
        && a.starts_with("person:house-helper")));
}

#[tokio::test]
async fn an_agent_may_propose_a_ledger_posting_and_never_make_one() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["ledger.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tool = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "ledger_post")
        .cloned()
        .expect("ledger.post is offered");
    assert_eq!(tool["_meta"]["den-dash/sensitive"], true);
    assert!(tool["inputSchema"]["properties"].get("binding").is_none());
    assert_eq!(
        tool["inputSchema"]["properties"]["amount"]["type"],
        "integer"
    );
    let held = call(
        &app,
        &token,
        "ledger_post",
        json!({ "person": "juniper", "unit": "ledger/coins", "amount": 5, "memo": "Tidied up" }),
    )
    .await;
    assert_eq!(held["structuredContent"]["status"], "proposed", "{held}");
    assert!(st.store.balances().unwrap().is_empty(), "nothing posted");
}

#[tokio::test]
async fn an_agent_cant_post_an_amount_outside_the_ledger_s_range() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["ledger.post".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;
    // i64::MIN.abs() overflows: the server's own check holds whatever the schema says.
    for amount in [i64::MIN, i64::MAX, 1_000_001, 0] {
        let r = call(
            &app,
            &token,
            "ledger_post",
            json!({ "person": "pip", "unit": "ledger/coins", "amount": amount, "memo": "x" }),
        )
        .await;
        assert_eq!(r["structuredContent"]["status"], "denied", "{amount}: {r}");
    }
    // In range: proposed, never posted (the agent isn't an adult).
    let r = call(
        &app,
        &token,
        "ledger_post",
        json!({ "person": "pip", "unit": "ledger/coins", "amount": 3, "memo": "x" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "proposed", "{r}");
    assert!(st.store.postings(10).unwrap().is_empty());
}

#[tokio::test]
async fn an_agent_is_told_the_household_s_date_and_time_with_the_calendar() {
    let (app, st, _) = app();
    // An evening in Denver, when UTC is already the next day: the field report's case.
    st.store
        .set_time_zone(Some("America/Denver"), "test")
        .unwrap();
    st.fix_clock("2026-12-06T02:30:00Z".parse().unwrap());
    let cookie = sign_in(&app, &st).await;
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let want = json!({
        "zone": "America/Denver",
        "now": "2026-12-05T19:30:00-07:00",
        "date": "2026-12-05",
        "weekday": "Saturday",
        "utc_offset": "-07:00",
    });

    let found = call(&app, &token, "discover", json!({})).await;
    let s = &found["structuredContent"];
    assert_eq!(s["time"], want, "{s}");

    // A calendar read says it too, and its events are as they were: an RFC 3339 time with its
    // offset, or a date for an all-day event.
    let cal = call(&app, &token, "read", json!({ "capability": "calendar" })).await;
    assert_eq!(cal["isError"], false, "{cal}");
    let c = &cal["structuredContent"];
    assert_eq!(c["time"], want);
    let events = c["calendar"]["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["all_day"] == true && e["start"].as_str().unwrap().len() == 10),
        "{c}"
    );
    assert!(
        events
            .iter()
            .any(|e| e["all_day"] == false && e["start"].as_str().unwrap().contains('T')),
        "{c}"
    );
    let timers = call(&app, &token, "read", json!({ "capability": "timers" })).await;
    assert_eq!(timers["isError"], false, "{timers}");
    assert_eq!(timers["structuredContent"]["time"], want);
    // Other capabilities are unchanged.
    let lights = call(&app, &token, "read", json!({ "capability": "lights" })).await;
    assert!(lights["structuredContent"].get("time").is_none());
}

/// An executor that keeps each intent with its list, as the provider would get it.
#[derive(Default, Clone)]
struct Lists(Arc<Mutex<Vec<(String, String)>>>);

impl Executor for Lists {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        let list = params
            .get("list")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.0.lock().unwrap().push((i.name.clone(), list));
        Ok(json!({ "ok": true }))
    }
}

#[tokio::test]
async fn a_task_list_is_named_as_read_shows_it_or_by_id_or_left_out_when_there_is_one() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    let lists = Lists::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(lists.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let add = |list: Option<&str>, binding: Option<&str>| {
        let mut a = json!({ "text": "milk" });
        if let Some(l) = list {
            a["list"] = json!(l);
        }
        if let Some(b) = binding {
            a["binding"] = json!(b);
        }
        a
    };
    let last = || lists.0.lock().unwrap().last().cloned();

    // The tool says how to name a list, and doesn't require one.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tool = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "tasks_add_item")
        .unwrap()
        .clone();
    assert!(
        tool["inputSchema"]["properties"]["list"]["description"]
            .as_str()
            .unwrap()
            .contains("name as read shows it")
    );
    assert!(
        !tool["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("list"))
    );

    // By id, as before.
    let r = call(&app, &token, "tasks_add_item", add(Some("groceries"), None)).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(last(), Some(("tasks.add_item".into(), "groceries".into())));
    // By the name read shows, in any case and with spaces around it.
    let r = call(
        &app,
        &token,
        "tasks_add_item",
        add(Some(" GROCERIES "), None),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(last(), Some(("tasks.add_item".into(), "groceries".into())));
    // A name that matches nothing: refused, with the lists there are, so one more try is enough.
    // Den Dash's own Chores list isn't one to add an item to (that is chores.add): it isn't
    // offered, and isn't counted below either.
    let r = call(&app, &token, "tasks_add_item", add(Some("Reminders"), None)).await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    let reason = r["structuredContent"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("no list is called Reminders")
            && reason.contains("Groceries (groceries)")
            && !reason.contains("Chores (chores)"),
        "{reason}"
    );
    let r = call(&app, &token, "tasks_add_item", add(Some("Chores"), None)).await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    // Left out, with only the groceries to add to: that list.
    let r = call(&app, &token, "tasks_add_item", add(None, None)).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(last(), Some(("tasks.add_item".into(), "groceries".into())));
    // Left out, with more than one list (the sample lab's runbook and experiment log, bound
    // too): refused the same way.
    st.store
        .save_binding(
            &Binding {
                id: "lab-lists".into(),
                capability: den_dash::capability::Capability::Tasks,
                provider: "sample-data/lab".into(),
                label: "Lab lists".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let r = call(&app, &token, "tasks_add_item", add(None, Some("lab-lists"))).await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert!(
        r["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("name a list"),
        "{r}"
    );

    // The field's case: a single list, "Reminders", whose id is todo.reminders. Pushed here, as
    // Home Assistant would read it.
    let secret = "an-invented-push-secret-for-this-test-only";
    st.store
        .save_binding(
            &Binding {
                id: "ha-todo".into(),
                capability: den_dash::capability::Capability::Tasks,
                provider: "push/webhook".into(),
                label: "Reminders".into(),
                settings: serde_json::from_value(json!({ "secret": secret })).unwrap(),
                is_default: false,
                secret_keys: vec!["secret".into()],
            },
            "test",
        )
        .unwrap();
    let pushed = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/v0/push/ha-todo")
            .header(header::HOST, "den.example")
            .header(header::AUTHORIZATION, format!("Bearer {secret}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "lists": [{ "id": "todo.reminders", "name": "Reminders", "items": [] }] })
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(pushed.status, StatusCode::NO_CONTENT, "{}", pushed.body);
    let r = call(
        &app,
        &token,
        "tasks_add_item",
        add(Some("reminders"), Some("ha-todo")),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        last(),
        Some(("tasks.add_item".into(), "todo.reminders".into()))
    );
    // With only that one list, it may be left out.
    let r = call(&app, &token, "tasks_add_item", add(None, Some("ha-todo"))).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        last(),
        Some(("tasks.add_item".into(), "todo.reminders".into()))
    );
    // The same for the other tasks intents: completing an item by the list's name.
    let r = call(
        &app,
        &token,
        "tasks_complete_item",
        json!({ "list": "Reminders", "item": "x", "binding": "ha-todo" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        last(),
        Some(("tasks.complete_item".into(), "todo.reminders".into()))
    );
}

#[tokio::test]
async fn a_sensitive_tool_says_the_asking_display_may_confirm_it_too() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    for t in v["result"]["tools"].as_array().unwrap() {
        if t["_meta"]["den-dash/sensitive"] == true {
            let d = t["description"].as_str().unwrap();
            assert!(d.contains("display's PIN"), "{d}");
        }
    }
    let r = rpc(
        &app,
        Some(&token),
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "fake", "version": "0" } }),
    )
    .await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert!(
        v["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("display's PIN")
    );
}

#[tokio::test]
async fn an_agent_that_proposes_the_same_thing_twice_gets_the_first_one_back() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let remove = json!({ "list": "groceries", "item": "g1" });
    let first = call(&app, &token, "tasks_remove_item", remove.clone()).await;
    let first = &first["structuredContent"];
    assert_eq!(first["status"], "proposed", "{first}");
    assert_eq!(first["already_waiting"], false);
    let again = call(&app, &token, "tasks_remove_item", remove).await;
    let again = &again["structuredContent"];
    assert_eq!(again["status"], "proposed", "{again}");
    assert_eq!(again["already_waiting"], true);
    assert_eq!(again["proposal"], first["proposal"]);
    assert!(
        again["message"]
            .as_str()
            .unwrap()
            .contains("Don't propose it again")
    );
    assert_eq!(st.store.waiting_proposals().unwrap().len(), 1);
    assert!(
        events(&st)
            .iter()
            .any(|(_, act, _)| act == "intent.already_proposed")
    );
}

/// With nothing bound at all, an agent can still set a timer, and read it back: Den Dash keeps
/// timers itself. Another capability with nothing bound still says nothing provides it.
#[tokio::test]
async fn an_agent_sets_and_reads_a_timer_with_nothing_bound() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store
        .set_grants("person:house-helper", &["timers.*".into()], "admin")
        .unwrap();
    let st = web::AppState::with_executor(store, None, None, Box::new(Recorder::default()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;

    let r = call(
        &app,
        &token,
        "timers_start",
        json!({ "name": "Pizza", "seconds": 720 }),
    )
    .await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    let read = call(&app, &token, "read", json!({ "capability": "timers" })).await;
    assert_eq!(read["isError"], false, "{read}");
    let t = &read["structuredContent"]["timers"]["timers"];
    assert_eq!(t[0]["name"], "Pizza", "{read}");
    assert_eq!(t[0]["state"], "running", "{read}");
    let lights = call(&app, &token, "read", json!({ "capability": "lights" })).await;
    assert_eq!(lights["isError"], true, "{lights}");
}

/// An executor that keeps each intent's due, as the provider would get it.
#[derive(Default, Clone)]
struct Dues(Arc<Mutex<Vec<Value>>>);

impl Executor for Dues {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        _: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0
            .lock()
            .unwrap()
            .push(params.get("due").cloned().unwrap_or(Value::Null));
        Ok(json!({ "ok": true }))
    }
}

#[tokio::test]
async fn a_reminder_is_an_item_with_a_due_time_in_the_household_s_zone() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    store.set_time_zone(Some("America/Denver"), "test").unwrap();
    let dues = Dues::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(dues.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["tasks.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;

    // The tool offers a due, and doesn't require it.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tool = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "tasks_add_item")
        .unwrap()
        .clone();
    assert!(
        tool["inputSchema"]["properties"]["due"]["description"]
            .as_str()
            .unwrap()
            .contains("household")
    );
    assert!(
        !tool["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!("due"))
    );

    // "Remind me at half past nine": a time with no offset is the household's.
    let r = call(
        &app,
        &token,
        "tasks_add_item",
        json!({ "list": "groceries", "text": "Call the plumber", "due": "2026-12-07T21:30" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    // Without one, as before; with a bad one, refused, saying what it takes.
    let r = call(
        &app,
        &token,
        "tasks_add_item",
        json!({ "list": "groceries", "text": "Rice" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    let r = call(
        &app,
        &token,
        "tasks_add_item",
        json!({ "list": "groceries", "text": "Rice", "due": "in an hour" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert!(
        r["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("due"),
        "{r}"
    );
    assert_eq!(
        *dues.0.lock().unwrap(),
        vec![json!("2026-12-07T21:30:00-07:00"), Value::Null]
    );
}

/// An executor that keeps each intent's parameters and binding, as the provider would get them.
#[derive(Default, Clone)]
struct Events(Arc<Mutex<Vec<Sent>>>);

/// The binding an intent went through, and its parameters.
type Sent = (Option<String>, Map<String, Value>);

impl Executor for Events {
    fn execute(
        &self,
        _: &Registry,
        b: Option<&Binding>,
        _: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0
            .lock()
            .unwrap()
            .push((b.map(|b| b.id.clone()), params.clone()));
        Ok(json!({ "ok": true }))
    }
}

#[tokio::test]
async fn a_new_event_goes_to_the_picked_calendar_and_says_it_can_t_be_undone() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    store.set_time_zone(Some("America/Denver"), "test").unwrap();
    let events = Events::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(events.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants("person:house-helper", &["calendar.*".to_string()], "test")
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;

    // The tool asks for a title and a start. The calendar is optional: left out, Den Dash fills
    // the picked one; named, it may be only that, or, answering on a display, its dinner calendar.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tool = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "calendar_add_event")
        .unwrap()
        .clone();
    let props = &tool["inputSchema"]["properties"];
    let cal = props["calendar"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        cal.contains("Leave it out") && cal.contains("dinner card"),
        "{tool}"
    );
    assert!(
        props.get("title").is_some() && props.get("end").is_some(),
        "{tool}"
    );
    assert_eq!(
        tool["inputSchema"]["required"],
        json!(["title", "start"]),
        "{tool}"
    );
    let about = tool["description"].as_str().unwrap();
    assert!(about.contains("family calendar"), "{about}");
    // It says how a wrong one is taken back: a removal an adult confirms.
    assert!(about.contains("calendar_remove_event"), "{about}");
    assert!(about.contains("an adult confirms"), "{about}");
    // The removal names the event only; Den Dash takes the calendar and uid from it.
    let remove = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "calendar_remove_event")
        .unwrap()
        .clone();
    let rp = remove["inputSchema"]["properties"].as_object().unwrap();
    assert!(
        rp.contains_key("event") && !rp.contains_key("calendar") && !rp.contains_key("uid"),
        "{remove}"
    );
    assert_eq!(
        remove["inputSchema"]["required"],
        json!(["event"]),
        "{remove}"
    );
    assert!(
        remove["description"]
            .as_str()
            .unwrap()
            .contains("Sensitive"),
        "{remove}"
    );

    // No calendar picked yet: refused in words a screen can show, and nothing is sent.
    let add = |args: Value| call(&app, &token, "calendar_add_event", args);
    let r = add(json!({ "title": "Dentist", "start": "2026-12-07" })).await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert_eq!(
        r["structuredContent"]["reason"],
        den_dash::intent::NO_EVENT_CALENDAR,
        "{r}"
    );
    assert!(events.0.lock().unwrap().is_empty());

    // A calendar through a binding that can write, picked on Settings.
    st.store
        .save_binding(
            &Binding {
                id: "house-calendar".into(),
                capability: den_dash::capability::Capability::Calendar,
                provider: "home-assistant/hub".into(),
                label: "House".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    st.store
        .set_event_calendar(Some(("house-calendar", "calendar.family")), "test")
        .unwrap();

    // A day is all day, ending the next day; a time is the household's, an hour long.
    let r = add(json!({ "title": "Dentist", "start": "2026-12-07" })).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        r["structuredContent"]["result"]["note"],
        den_dash::intent::EVENT_NO_UNDO,
        "{r}"
    );
    let r = add(json!({ "title": "Recital", "start": "2026-12-07T19:30" })).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    let r = add(json!({ "title": "Trip", "start": "2026-12-20", "end": "2026-12-23" })).await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    {
        let sent = events.0.lock().unwrap();
        let got: Vec<(Option<&str>, &Value, &Value, &Value)> = sent
            .iter()
            .map(|(b, p)| (b.as_deref(), &p["calendar"], &p["start"], &p["end"]))
            .collect();
        assert_eq!(
            got,
            [
                (
                    Some("house-calendar"),
                    &json!("calendar.family"),
                    &json!("2026-12-07"),
                    &json!("2026-12-08")
                ),
                (
                    Some("house-calendar"),
                    &json!("calendar.family"),
                    &json!("2026-12-07T19:30:00-07:00"),
                    &json!("2026-12-07T20:30:00-07:00")
                ),
                (
                    Some("house-calendar"),
                    &json!("calendar.family"),
                    &json!("2026-12-20"),
                    &json!("2026-12-23")
                ),
            ]
        );
    }

    // Refused, and nothing sent: a day with a time, an end before the start, another calendar,
    // another binding.
    for (args, why) in [
        (
            json!({ "title": "x", "start": "2026-12-07", "end": "2026-12-07T10:00" }),
            "both days",
        ),
        (
            json!({ "title": "x", "start": "2026-12-07T10:00", "end": "2026-12-07T09:00" }),
            "ends after it starts",
        ),
        (
            json!({ "title": "x", "start": "2026-12-07", "end": "2026-12-07" }),
            "ends after it starts",
        ),
        (
            json!({ "title": "x", "start": "2026-12-07", "calendar": "calendar.work" }),
            "picked on Settings",
        ),
        (
            json!({ "title": "x", "start": "2026-12-07", "binding": "sample-calendar" }),
            "picked on Settings",
        ),
    ] {
        let r = add(args.clone()).await;
        assert_eq!(r["structuredContent"]["status"], "denied", "{args}: {r}");
        assert!(
            r["structuredContent"]["reason"]
                .as_str()
                .unwrap_or("")
                .contains(why),
            "{args}: {r}"
        );
    }
    assert_eq!(events.0.lock().unwrap().len(), 3);
}

/// An executor that keeps each intent with the player it got, as the provider would get it.
#[derive(Default, Clone)]
struct Players(Arc<Mutex<Vec<(String, String)>>>);

impl Executor for Players {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        let mut player = params
            .get("player")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // A join's leader too, after the player.
        if let Some(leader) = params.get("leader").and_then(Value::as_str) {
            player = format!("{player} with {leader}");
        }
        self.0.lock().unwrap().push((i.name.clone(), player));
        Ok(json!({ "ok": true }))
    }
}

/// The field case: an agent names a speaker as `read` shows it ("set the kitchen speaker to 40").
/// Every media action takes the player's id or its name in any case, and the provider always gets
/// the id; a name that matches no player is refused with the players to choose from.
#[tokio::test]
async fn a_media_player_is_named_by_id_or_by_its_name_in_any_case() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    let players = Players::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(players.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants(
            "person:house-helper",
            &["media_player.*".to_string()],
            "test",
        )
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let last = || players.0.lock().unwrap().last().cloned();

    // Each media tool says how to name a player.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    for name in [
        "media_player_play",
        "media_player_pause",
        "media_player_next",
        "media_player_previous",
        "media_player_set_volume",
    ] {
        let tool = v["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .clone();
        let d = tool["inputSchema"]["properties"]["player"]["description"]
            .as_str()
            .unwrap();
        assert!(d.contains("its id from read, or its name"), "{name}: {d}");
    }

    // By id, and by name in another case with spaces around: the provider gets the id.
    for given in ["kitchen-speaker", "  KITCHEN speaker "] {
        let r = call(
            &app,
            &token,
            "media_player_set_volume",
            json!({ "player": given, "volume": 40 }),
        )
        .await;
        assert_eq!(r["structuredContent"]["status"], "executed", "{given}: {r}");
        assert_eq!(
            last(),
            Some((
                "media_player.set_volume".to_string(),
                "kitchen-speaker".to_string()
            )),
            "{given}"
        );
    }
    let r = call(
        &app,
        &token,
        "media_player_pause",
        json!({ "player": "living room" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        last(),
        Some((
            "media_player.pause".to_string(),
            "living-room-tv".to_string()
        ))
    );

    // A join names both players by name: the provider gets both ids (D57).
    let r = call(
        &app,
        &token,
        "media_player_join",
        json!({ "player": "Living Room", "leader": " kitchen SPEAKER" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "executed", "{r}");
    assert_eq!(
        last(),
        Some((
            "media_player.join".to_string(),
            "living-room-tv with kitchen-speaker".to_string()
        ))
    );
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let join = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "media_player_join")
        .unwrap()
        .clone();
    assert!(
        join["inputSchema"]["properties"]["leader"]["description"]
            .as_str()
            .unwrap()
            .contains("its id from read, or its name")
    );
    // A leader no player is called: refused, nothing sent.
    let before = players.0.lock().unwrap().len();
    let r = call(
        &app,
        &token,
        "media_player_join",
        json!({ "player": "living room", "leader": "Attic" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert_eq!(players.0.lock().unwrap().len(), before);

    // No player called so: refused before the provider, with the players to choose from.
    let before = players.0.lock().unwrap().len();
    let r = call(
        &app,
        &token,
        "media_player_set_volume",
        json!({ "player": "Attic", "volume": 40 }),
    )
    .await;
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    let reason = r["structuredContent"]["reason"].as_str().unwrap();
    assert!(reason.contains("no player is called Attic"), "{reason}");
    assert!(
        reason.contains("Kitchen speaker (kitchen-speaker)")
            && reason.contains("Living room (living-room-tv)"),
        "{reason}"
    );
    assert_eq!(players.0.lock().unwrap().len(), before);
    // The refusal is logged against the intent.
    assert!(
        st.store
            .recent_events(5)
            .unwrap()
            .iter()
            .any(|e| e.action == "intent.denied" && e.subject == "media_player.set_volume")
    );
}

/// An executor that keeps each intent's parameters, as the provider would get them.
#[derive(Default, Clone)]
struct Params(Arc<Mutex<Vec<Asked>>>);

/// An intent and its parameters.
type Asked = (String, Map<String, Value>);

impl Executor for Params {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0
            .lock()
            .unwrap()
            .push((i.name.clone(), params.clone()));
        // A search finds what an invented catalog has (Music Assistant's answer, as checked).
        if i.name == "media_player.search" {
            let item = |kind: &str, id: &str, name: &str| json!({ "id": format!("spotify://{kind}/{id}"), "name": name, "kind": kind });
            return Ok(answered(
                match params["query"]
                    .as_str()
                    .unwrap_or("")
                    .to_lowercase()
                    .as_str()
                {
                    // The search's own order puts tracks first: the artist must still win.
                    "sample band" => json!({ "items": [
                    item("track", "t1", "Sample Band"),
                    item("track", "t2", "Sample Song"),
                    item("playlist", "p1", "Sample Band essentials"),
                    item("album", "a1", "Sample Band"),
                    item("artist", "r1", "Sample Band"),
                ] }),
                    // No name the same, nor one with a version: the search's first result.
                    "quiet evening" => json!({ "items": [
                    item("track", "t3", "A quiet evening in"),
                    item("album", "a2", "Quiet evenings"),
                ] }),
                    // As catalogs name songs: with a version. An unrelated artist, found too and
                    // first, must not win.
                    "sample song" => json!({ "items": [
                    item("artist", "r2", "Unrelated Artist"),
                    item("album", "a3", "Sample Song (Deluxe)"),
                    item("track", "t4", "Sample Song - Remastered 2015"),
                    item("track", "t5", "Sample Songbook"),
                ] }),
                    _ => json!({ "items": [] }),
                },
            ));
        }
        Ok(json!({ "ok": true }))
    }
}

/// A search's answer as the component host gives it to the executor's caller: the reply, one
/// level down, beside how many frames were sent.
fn answered(reply: Value) -> Value {
    json!({ "sent": 1, "result": reply })
}

/// D47: an agent plays an item from the library by its name as `read` shows it, in any case, or
/// by its id; on a player by name too. The provider gets both ids. A name the library doesn't
/// have is refused with what it has.
#[tokio::test]
async fn an_agent_plays_a_library_item_by_name_or_id() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    let got = Params::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(got.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants(
            "person:house-helper",
            &["media_player.*".to_string()],
            "test",
        )
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;
    let last = || got.0.lock().unwrap().last().cloned().unwrap();

    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let tool = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "media_player_play_item")
        .expect("a play_item tool")
        .clone();
    let d = tool["inputSchema"]["properties"]["item"]["description"]
        .as_str()
        .unwrap();
    assert!(
        d.contains("any other name is searched for and the best match is played"),
        "{d}"
    );
    let what = tool["description"].as_str().unwrap();
    assert!(
        what.contains("in one call") && what.contains("played says what it was"),
        "{what}"
    );

    for (item, want) in [
        ("SUNDAY MORNING", "library://playlist/1"),
        ("library://album/1", "library://album/1"),
        // An id the library doesn't list (a search result's) goes as it is.
        (
            "spotify://playlist/elsewhere",
            "spotify://playlist/elsewhere",
        ),
    ] {
        let r = call(
            &app,
            &token,
            "media_player_play_item",
            json!({ "player": "kitchen speaker", "item": item }),
        )
        .await;
        assert_eq!(r["structuredContent"]["status"], "executed", "{item}: {r}");
        let (intent, params) = last();
        assert_eq!(intent, "media_player.play_item");
        assert_eq!(params["player"], "kitchen-speaker", "{item}");
        assert_eq!(params["item"], want, "{item}");
    }

    // From the library by name: what it played comes back, to say.
    let r = call(
        &app,
        &token,
        "media_player_play_item",
        json!({ "player": "kitchen speaker", "item": "sunday morning" }),
    )
    .await;
    assert_eq!(
        r["structuredContent"]["played"],
        json!({ "kind": "playlist", "name": "Sunday morning", "id": "library://playlist/1" }),
        "{r}"
    );

    let before = got.0.lock().unwrap().len();
    // An address is never something to play.
    let r = call(
        &app,
        &token,
        "media_player_play_item",
        json!({ "player": "kitchen-speaker", "item": "http://192.0.2.1/x.mp3" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert!(
        r["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("an address is not something to play"),
        "{r}"
    );
    let r = call(
        &app,
        &token,
        "media_player_play_item",
        json!({ "player": "kitchen-speaker", "item": "Jazz night" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    let reason = r["structuredContent"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("nothing in the library is called Jazz night")
            && reason.contains("Sunday morning (library://playlist/1)")
            && reason.contains("a search found nothing for it"),
        "{reason}"
    );
    // It was searched for, and nothing was played.
    let asked: Vec<String> = got.0.lock().unwrap()[before..]
        .iter()
        .map(|a| a.0.clone())
        .collect();
    assert_eq!(asked, ["media_player.search"]);
}

/// A name the library doesn't have is searched for and the best match played, in one call:
/// "play Sample Band" (field report: four tool calls and fifteen seconds). An item called exactly
/// that wins, an artist before an album, a playlist or a track; else one called that with a version
/// (a track first, never an unrelated artist the search also found); else the search's first. The answer says what was played. Without the search's grant, no search.
#[tokio::test]
async fn a_name_not_in_the_library_is_searched_for_and_the_best_match_played() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&store, "test").unwrap();
    let got = Params::default();
    let st = web::AppState::with_executor(store, None, None, Box::new(got.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants(
            "person:house-helper",
            &["media_player.*".to_string()],
            "test",
        )
        .unwrap();
    let token = issue(&app, &cookie, "person=house-helper&label=kitchen+assistant").await;

    for (name, played) in [
        (
            "sample band",
            json!({ "kind": "artist", "name": "Sample Band", "id": "spotify://artist/r1" }),
        ),
        (
            "quiet evening",
            json!({ "kind": "track", "name": "A quiet evening in", "id": "spotify://track/t3" }),
        ),
        (
            "sample song",
            json!({ "kind": "track", "name": "Sample Song - Remastered 2015", "id": "spotify://track/t4" }),
        ),
    ] {
        let before = got.0.lock().unwrap().len();
        let r = call(
            &app,
            &token,
            "media_player_play_item",
            json!({ "player": "kitchen speaker", "item": name }),
        )
        .await;
        assert_eq!(r["structuredContent"]["status"], "executed", "{name}: {r}");
        assert_eq!(r["structuredContent"]["played"], played, "{name}");
        // One tool call: the search, then the item played by its id.
        let asked: Vec<Asked> = got.0.lock().unwrap()[before..].to_vec();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert_eq!(asked[0].0, "media_player.search");
        assert_eq!(asked[0].1["query"], name);
        assert_eq!(asked[1].0, "media_player.play_item");
        assert_eq!(asked[1].1["item"], played["id"]);
        assert_eq!(asked[1].1["player"], "kitchen-speaker");
    }

    // Allowed to play but not to search: no search, and the agent is told to give an id.
    st.store
        .set_grants(
            "person:house-helper",
            &["media_player.play_item".to_string()],
            "test",
        )
        .unwrap();
    let before = got.0.lock().unwrap().len();
    let r = call(
        &app,
        &token,
        "media_player_play_item",
        json!({ "player": "kitchen-speaker", "item": "sample band" }),
    )
    .await;
    assert_eq!(r["structuredContent"]["status"], "denied", "{r}");
    assert!(
        r["structuredContent"]["reason"]
            .as_str()
            .unwrap()
            .contains("searching isn't granted to you"),
        "{r}"
    );
    assert_eq!(got.0.lock().unwrap().len(), before, "nothing asked");
}

/// docs/home-assistant.md, "Fixed sentences when the assistant is down": a service actor granted only
/// calendar.add_event, timers.start and tasks.add_item, as Home Assistant's sentence triggers use it.
/// It may call those three, and is refused anything else, with nothing carried out.
#[tokio::test]
async fn a_sentence_trigger_actor_may_add_an_event_set_a_timer_and_add_an_item_and_nothing_else() {
    let (app, st, rec) = app();
    let cookie = sign_in(&app, &st).await;
    st.store
        .set_grants(
            "person:house-helper",
            &[
                "calendar.add_event".to_string(),
                "timers.start".to_string(),
                "tasks.add_item".to_string(),
            ],
            "test",
        )
        .unwrap();
    let token = issue(
        &app,
        &cookie,
        "person=house-helper&label=home+assistant+sentences",
    )
    .await;

    // Its intent tools are exactly those three, beside the lookups.
    let r = rpc(&app, Some(&token), "tools/list", json!({})).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let mut names: Vec<String> = v["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "calendar_add_event",
            "discover",
            "proposal",
            "read",
            "tasks_add_item",
            "timers_start"
        ]
    );

    // A timer works with nothing bound (Den Dash keeps it), as the recipe's first sentence does.
    let ok = call(
        &app,
        &token,
        "timers_start",
        json!({ "name": "Pasta", "seconds": 600 }),
    )
    .await;
    assert_eq!(ok["isError"], false, "{ok}");
    assert_eq!(ok["structuredContent"]["status"], "executed", "{ok}");

    // Anything else is refused and carried out nowhere: an everyday intent, and a sensitive one.
    let before = rec.0.lock().unwrap().len();
    for (tool, args) in [
        ("lights_turn_on", json!({ "light": "light.kitchen" })),
        (
            "tasks_complete_item",
            json!({ "list": "groceries", "item": "milk" }),
        ),
        (
            "tasks_remove_item",
            json!({ "list": "groceries", "item": "milk" }),
        ),
        ("timers_cancel", json!({ "timer": "anything" })),
    ] {
        let no = call(&app, &token, tool, args).await;
        assert_eq!(no["isError"], true, "{tool}: {no}");
        assert_eq!(no["structuredContent"]["status"], "denied", "{tool}: {no}");
        assert_eq!(
            no["structuredContent"]["reason"], "not granted",
            "{tool}: {no}"
        );
    }
    assert_eq!(rec.0.lock().unwrap().len(), before);
    assert!(
        st.store.waiting_proposals().unwrap().is_empty(),
        "nothing was proposed either"
    );
}

/// D66: Home Assistant's notify service names (usually people's phones) are Den Dash's own, for
/// update.notify and Settings -> Updates: an agent's read of voice, and its state summary, never
/// carry them.
#[tokio::test]
async fn an_agent_never_reads_home_assistant_s_notify_services() {
    use den_dash::capability::{Capability, Data};
    let (app, st, _) = app();
    let b = Binding {
        id: "ha-voice".into(),
        capability: Capability::Voice,
        provider: "home-assistant/hub".into(),
        label: "Home Assistant".into(),
        settings: Map::new(),
        is_default: true,
        secret_keys: Vec::new(),
    };
    st.store.save_binding(&b, "test").unwrap();
    let data = json!({
        "satellites": [{ "id": "hall", "name": "Hall", "state": "idle" }],
        "notify": ["mobile_app_someones_phone"],
    });
    st.integrations
        .accept_push(&b, Data::parse(Capability::Voice, data).unwrap());
    assert_eq!(
        st.integrations.notify_services(&b),
        ["mobile_app_someones_phone"]
    );
    let cookie = sign_in(&app, &st).await;
    let token = issue(&app, &cookie, "person=house-helper&label=x").await;
    let read = call(&app, &token, "read", json!({ "capability": "voice" })).await;
    let text = read.to_string();
    assert!(text.contains("Hall"), "the satellites are read: {text}");
    assert!(!text.contains("mobile_app"), "{text}");
    let summary = call(&app, &token, "discover", json!({})).await;
    assert!(!summary.to_string().contains("mobile_app"), "{summary}");
}
