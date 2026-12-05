//! Intents over HTTP: the list, the admin's requests, proposals confirmed in a separate request,
//! and the admin's grant and sensitivity forms.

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
    body: String,
    location: Option<String>,
    cookie: Option<String>,
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let h = |n| {
        res.headers()
            .get(n)
            .map(|v: &header::HeaderValue| v.to_str().unwrap().to_string())
    };
    let (location, cookie) = (h(header::LOCATION), h(header::SET_COOKIE));
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
        location,
        cookie,
    }
}

fn req(
    method: &str,
    uri: &str,
    cookie: Option<&str>,
    ctype: &str,
    body: String,
    origin: Option<&str>,
) -> Request<Body> {
    let mut r = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "den.example");
    if !ctype.is_empty() {
        r = r.header(header::CONTENT_TYPE, ctype);
    }
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    if let Some(o) = origin {
        r = r.header(header::ORIGIN, o);
    }
    r.body(Body::from(body)).unwrap()
}

fn intent_req(cookie: Option<&str>, body: Value, origin: Option<&str>) -> Request<Body> {
    req(
        "POST",
        "/api/v0/intents",
        cookie,
        "application/json",
        body.to_string(),
        origin,
    )
}

fn form(uri: &str, cookie: Option<&str>, body: &str) -> Request<Body> {
    req(
        "POST",
        uri,
        cookie,
        "application/x-www-form-urlencoded",
        body.to_string(),
        None,
    )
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
    let r = send(app, form("/admin", None, &format!("code={code}"))).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    r.cookie.unwrap().split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn the_intent_list_needs_a_caller_and_shows_sensitivity() {
    let (app, st, _) = app();
    let r = send(
        &app,
        req("GET", "/api/v0/intents", None, "", String::new(), None),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        r.body.matches("tasks.").count(),
        0,
        "nothing listed: {}",
        r.body
    );
    let cookie = sign_in(&app, &st).await;
    let r = send(
        &app,
        req(
            "GET",
            "/api/v0/intents",
            Some(&cookie),
            "",
            String::new(),
            None,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let find = |n: &str| {
        v.as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == n)
            .unwrap()
            .clone()
    };
    assert_eq!(find("tasks.remove_item")["sensitive"], true);
    assert_eq!(find("lights.turn_on")["sensitive"], false);
    assert_eq!(find("settings.bind")["sensitive"], true);
}

#[tokio::test]
async fn requests_need_an_admin_session_from_this_site() {
    let (app, st, rec) = app();
    let body = json!({ "intent": "lights.turn_on", "params": { "light": "sofa-lamp" } });
    assert_eq!(
        send(&app, intent_req(None, body.clone(), None))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    let cookie = sign_in(&app, &st).await;
    let r = send(
        &app,
        intent_req(Some(&cookie), body.clone(), Some("https://evil.example")),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(rec.0.lock().unwrap().is_empty());
    // From this site, an everyday intent runs.
    let r = send(
        &app,
        intent_req(Some(&cookie), body, Some("http://den.example")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(*rec.0.lock().unwrap(), ["lights.turn_on"]);
}

#[tokio::test]
async fn a_sensitive_request_is_confirmed_in_a_separate_request_once() {
    let (app, st, rec) = app();
    let cookie = sign_in(&app, &st).await;
    let body =
        json!({ "intent": "tasks.remove_item", "params": { "list": "groceries", "item": "g1" } });
    let r = send(&app, intent_req(Some(&cookie), body, None)).await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["status"], "proposed");
    let id = v["id"].as_str().unwrap().to_string();
    assert!(
        rec.0.lock().unwrap().is_empty(),
        "nothing runs on the request"
    );

    let page = send(
        &app,
        req(
            "GET",
            "/settings/intents",
            Some(&cookie),
            "",
            String::new(),
            None,
        ),
    )
    .await;
    assert!(page.body.contains("tasks.remove_item") && page.body.contains(&id));

    // Without a session, or as an unknown answer, nothing happens.
    assert_eq!(
        send(
            &app,
            form(&format!("/settings/proposals/{id}/confirm"), None, "")
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            form(
                &format!("/settings/proposals/{id}/approve"),
                Some(&cookie),
                ""
            )
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert!(rec.0.lock().unwrap().is_empty());

    let r = send(
        &app,
        form(
            &format!("/settings/proposals/{id}/confirm"),
            Some(&cookie),
            "",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(*rec.0.lock().unwrap(), ["tasks.remove_item"]);
    // Replaying the confirmation does nothing.
    let r = send(
        &app,
        form(
            &format!("/settings/proposals/{id}/confirm"),
            Some(&cookie),
            "",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(rec.0.lock().unwrap().len(), 1);
    let _ = r.location;
}

#[tokio::test]
async fn the_admin_sets_sensitivity_and_grants_and_bad_input_is_refused() {
    let (app, st, _) = app();
    let cookie = sign_in(&app, &st).await;
    let r = send(
        &app,
        form(
            "/settings/intents/sensitivity",
            Some(&cookie),
            "intent=lights.turn_on&value=sensitive",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        st.store.intent_sensitivity("lights.turn_on").unwrap(),
        Some(true)
    );
    for bad in [
        "intent=doors.open&value=sensitive",
        "intent=lights.turn_on&value=maybe",
    ] {
        assert_eq!(
            send(
                &app,
                form("/settings/intents/sensitivity", Some(&cookie), bad)
            )
            .await
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send(
            &app,
            form(
                "/settings/intents/sensitivity",
                None,
                "intent=lights.turn_on&value=everyday"
            )
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );

    let r = send(
        &app,
        form(
            "/settings/grants",
            Some(&cookie),
            "subject=role%3Achild&patterns=lights.*+timers.start",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        st.store.grants("role:child").unwrap(),
        ["lights.*", "timers.start"]
    );
    for bad in [
        "subject=role%3Aking&patterns=*",
        "subject=person%3Astranger&patterns=*",
        "subject=role%3Achild&patterns=doors.*",
        "subject=role%3Achild&patterns=lights",
    ] {
        assert_eq!(
            send(&app, form("/settings/grants", Some(&cookie), bad))
                .await
                .status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    assert_eq!(
        st.store.grants("role:child").unwrap(),
        ["lights.*", "timers.start"]
    );
    let page = send(
        &app,
        req(
            "GET",
            "/settings/intents",
            Some(&cookie),
            "",
            String::new(),
            None,
        ),
    )
    .await;
    assert!(page.body.contains("lights.* timers.start"));
    let log: Vec<String> = st
        .store
        .recent_events(5)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert!(
        log.contains(&"grants.changed".to_string())
            && log.contains(&"intents.sensitivity_set".to_string())
    );
}
