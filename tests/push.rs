//! The push API end to end, through the real router: a program pushes status lists into a
//! connector binding, and the sample lab's command center shows them. Every refusal is checked
//! too. All data and secrets here are invented.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability};
use den_dash::push::{MAX_PUSH_BYTES, hmac_sha256};
use den_dash::store::Store;
use den_dash::{fixture, samples, web};
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

const SECRET: &str = "invented-push-secret-0123456789abcdef";

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn push(id: &str, body: &str, headers: &[(&str, String)]) -> Request<Body> {
    let mut r = Request::post(format!("/api/v0/push/{id}"))
        .header(header::HOST, "den.example")
        .header(header::CONTENT_TYPE, "application/json");
    for (k, v) in headers {
        r = r.header(*k, v);
    }
    r.body(Body::from(body.to_string())).unwrap()
}

fn bearer(secret: &str) -> Vec<(&'static str, String)> {
    vec![("authorization", format!("Bearer {secret}"))]
}

fn signed(body: &str, ts: i64) -> Vec<(&'static str, String)> {
    let mut msg = ts.to_string().into_bytes();
    msg.push(b'.');
    msg.extend_from_slice(body.as_bytes());
    let sig: String = hmac_sha256(SECRET.as_bytes(), &msg)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    vec![
        ("x-den-timestamp", ts.to_string()),
        ("x-den-signature", format!("sha256={sig}")),
    ]
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// The sample lab, with its status bound to a push connector by default.
fn lab() -> (Router, Arc<web::AppState>) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_LAB).unwrap(), "test")
        .unwrap();
    let mut settings = serde_json::Map::new();
    settings.insert("secret".into(), SECRET.into());
    store
        .save_binding(
            &Binding {
                id: "lab-status".into(),
                capability: Capability::Status,
                provider: "push/webhook".into(),
                label: "Lab status".into(),
                settings,
                is_default: true,
                secret_keys: vec!["secret".into()],
            },
            "test",
        )
        .unwrap();
    // The display API answers only paired screens and the admin (D32).
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = web::AppState::new(store, None);
    (web::router(st.clone()), st)
}

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const STATUS: &str = r#"{"groups":[{"id":"cluster","name":"Cluster"}],
  "items":[{"id":"elm","name":"elm","group":"cluster","state":"failing","detail":"Invented outage"}]}"#;

async fn overview(app: &Router) -> String {
    let req = Request::get("/api/v0/displays/shelf-screen/scenes/overview")
        .header(header::HOST, "den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[tokio::test]
async fn pushed_status_reaches_the_command_center() {
    let (app, _) = lab();
    assert!(!overview(&app).await.contains("Invented outage"));

    let (status, body) = send(&app, push("lab-status", STATUS, &bearer(SECRET))).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let o = overview(&app).await;
    assert!(o.contains("Invented outage") && o.contains("elm"), "{o}");

    // A signed push replaces it.
    let next = STATUS.replace("Invented outage", "Invented recovery");
    let (status, _) = send(&app, push("lab-status", &next, &signed(&next, now()))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(overview(&app).await.contains("Invented recovery"));
}

#[tokio::test]
async fn refusals_all_look_the_same_and_change_nothing() {
    let (app, st) = lab();
    let unauthorized = [
        // A wrong, short or missing secret.
        push("lab-status", STATUS, &bearer(&SECRET.replace('0', "1"))),
        push("lab-status", STATUS, &bearer("short")),
        push("lab-status", STATUS, &[]),
        // A stale signature, or one over another body.
        push("lab-status", STATUS, &signed(STATUS, now() - 3600)),
        push("lab-status", STATUS, &signed("{}", now())),
        // A binding that doesn't exist, or isn't a connector (static sample data).
        push("nope", STATUS, &bearer(SECRET)),
        push("sample-weather", STATUS, &bearer(SECRET)),
    ];
    for req in unauthorized {
        let (status, body) = send(&app, req).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, r#"{"error":"not authorized"}"#);
    }

    // A signed-in admin's session is not a push secret.
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let res = app
        .clone()
        .oneshot(
            Request::post("/admin")
                .header(header::HOST, "den.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::ORIGIN, "http://den.example")
                .body(Body::from(format!("code={code}")))
                .unwrap(),
        )
        .await
        .unwrap();
    let session = res.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(session.starts_with("dd_admin="), "{session}");
    let r = Request::post("/api/v0/push/lab-status")
        .header(header::HOST, "den.example")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ORIGIN, "http://den.example")
        .header(header::COOKIE, session);
    let (status, _) = send(&app, r.body(Body::from(STATUS)).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Authorized, but not JSON, not the capability's shape, or too large.
    let (status, _) = send(&app, push("lab-status", "not json", &bearer(SECRET))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let wrong = r#"{"items":[{"id":"x","name":"x","group":"nowhere","state":"ok"}]}"#;
    let (status, body) = send(&app, push("lab-status", wrong, &bearer(SECRET))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains("unknown group"), "{body}");
    let big = format!(r#"{{"groups":[],"pad":"{}"}}"#, "x".repeat(MAX_PUSH_BYTES));
    let (status, _) = send(&app, push("lab-status", &big, &bearer(SECRET))).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let mut form = push("lab-status", STATUS, &bearer(SECRET));
    form.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".parse().unwrap(),
    );
    let (status, _) = send(&app, form).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // None of it was kept.
    assert!(!overview(&app).await.contains("Invented outage"));
}

#[test]
fn a_push_secret_must_be_long() {
    let reg = den_dash::pack::Registry::builtin_only();
    let entry = &reg.integration("push/webhook").unwrap().entry;
    let given = |v: &str| std::collections::BTreeMap::from([("secret".to_string(), v.to_string())]);
    let err = entry
        .check_settings(&given("too-short-invented"))
        .unwrap_err();
    assert!(
        err.contains("at least 32") && !err.contains("too-short"),
        "{err}"
    );
    assert!(entry.check_settings(&given(SECRET)).is_ok());
}
