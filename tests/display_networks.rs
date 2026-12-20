//! The screens' network allowlist (`--display-networks`), through the router: with it set, a
//! display's page (and its pairing), the display API and pictures answer only screens on the allowed
//! networks and this machine; the signed-in admin and agents with a token aren't held to it; a
//! header never stands in for the connection's address. Off, nothing changes.

use axum::Extension;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::display_networks::Networks;
use den_dash::fixture;
use den_dash::samples;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const AGENT: &str = "dd_agent_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const INSIDE: &str = "192.0.2.10:50000";
const OUTSIDE: &str = "203.0.113.5:50000";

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
}

fn state(nets: Option<&str>) -> Arc<AppState> {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store
        .add_agent_token("t1", AGENT, "house-helper", None, "test", "test")
        .unwrap();
    let st = AppState::new(store, None);
    if let Some(n) = nets {
        st.set_display_networks(Networks::parse(n).unwrap());
    }
    st
}

/// The router as a connection from `peer` reaches it (None: no address at all).
fn app(st: &Arc<AppState>, peer: Option<&str>) -> Router {
    let r = web::router(st.clone());
    match peer {
        Some(p) => r.layer(Extension(ConnectInfo(p.parse::<SocketAddr>().unwrap()))),
        None => r,
    }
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

async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Res {
    let mut r = Request::get(uri);
    for (k, v) in headers {
        r = r.header(*k, *v);
    }
    send(app, r.body(Body::empty()).unwrap()).await
}

/// Pair a screen at `peer`, as in tests/displays.rs: its code, entered by the admin.
async fn pair(st: &Arc<AppState>, peer: &str) -> String {
    let screen = app(st, Some(peer));
    let first = get(&screen, "/d/kitchen-panel", &[]).await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = send(
        &app(st, Some(peer)),
        Request::post("/settings/displays/kitchen-panel/pair")
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("code={code}")))
            .unwrap(),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = get(
        &screen,
        "/d/kitchen-panel",
        &[("cookie", &format!("dd_pairing={pairing}"))],
    )
    .await;
    claimed.cookie("dd_display").expect("a device token")
}

#[tokio::test]
async fn off_by_default_any_network_reaches_a_display_page() {
    let st = state(None);
    let r = get(&app(&st, Some(OUTSIDE)), "/d/kitchen-panel", &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Pair this screen"));
}

#[tokio::test]
async fn set_only_allowed_networks_and_this_machine_reach_screens_routes() {
    let st = state(Some("192.0.2.0/24"));

    // Outside: no pairing code, no display API, no pictures; nothing about the display.
    let outside = app(&st, Some(OUTSIDE));
    for uri in [
        "/d/kitchen-panel",
        "/api/v0/displays",
        "/api/v0/displays/kitchen-panel",
        "/media/sample/1",
    ] {
        let r = get(&outside, uri, &[]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}");
        assert!(!r.body.contains("kitchen"), "{uri}: {}", r.body);
        assert!(r.cookie("dd_pairing").is_none(), "{uri}");
    }
    // A header saying it is inside changes nothing: only the connection counts.
    for (k, v) in [
        ("x-forwarded-for", "192.0.2.10"),
        ("x-real-ip", "192.0.2.10"),
        ("forwarded", "for=192.0.2.10"),
    ] {
        let r = get(&outside, "/d/kitchen-panel", &[(k, v)]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{k}");
    }
    // No address at all: refused while the list is set.
    assert_eq!(
        get(&app(&st, None), "/d/kitchen-panel", &[]).await.status,
        StatusCode::FORBIDDEN
    );

    // Inside, and this machine itself: a screen pairs as usual.
    for peer in [
        INSIDE,
        "127.0.0.1:50000",
        "[::1]:50000",
        "[::ffff:192.0.2.20]:50000",
    ] {
        let r = get(&app(&st, Some(peer)), "/d/kitchen-panel", &[]).await;
        assert_eq!(r.status, StatusCode::OK, "{peer}");
        assert!(r.body.contains("Pair this screen"), "{peer}");
    }

    // Other routes aren't the list's: health and the settings sign-in answer as usual.
    assert_eq!(get(&outside, "/healthz", &[]).await.status, StatusCode::OK);
    assert_ne!(
        get(&outside, "/admin", &[]).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn a_paired_screen_s_cookie_works_only_from_inside() {
    let st = state(Some("192.0.2.0/24"));
    let device = pair(&st, INSIDE).await;
    let cookie = format!("dd_display={device}");
    let r = get(
        &app(&st, Some(INSIDE)),
        "/api/v0/displays/kitchen-panel",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The same cookie, taken outside: refused.
    let r = get(
        &app(&st, Some(OUTSIDE)),
        "/api/v0/displays/kitchen-panel",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = get(
        &app(&st, Some(OUTSIDE)),
        "/d/kitchen-panel",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // On the rest of the API too: the people its audience sees, its place, the install's shape.
    for uri in [
        "/api/v0/people",
        "/api/v0/places",
        "/api/v0/packs",
        "/api/v0/capabilities",
        "/api/v0/intents",
    ] {
        let inside = get(&app(&st, Some(INSIDE)), uri, &[("cookie", &cookie)]).await;
        assert_eq!(inside.status, StatusCode::OK, "{uri}: {}", inside.body);
        let r = get(&app(&st, Some(OUTSIDE)), uri, &[("cookie", &cookie)]).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri}: {}", r.body);
        assert!(!r.body.contains("kitchen"), "{uri}: {}", r.body);
    }
    // Without the cookie the API answers as it always does: nobody signed in.
    let r = get(&app(&st, Some(OUTSIDE)), "/api/v0/people", &[]).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_admin_and_agents_are_not_held_to_it_and_a_made_up_credential_is() {
    let st = state(Some("192.0.2.0/24"));
    let outside = app(&st, Some(OUTSIDE));
    // The signed-in admin's preview.
    let r = get(
        &outside,
        "/d/kitchen-panel",
        &[("cookie", &format!("dd_admin={ADMIN}"))],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // An agent with its token.
    let r = get(
        &outside,
        "/api/v0/displays",
        &[("authorization", &format!("Bearer {AGENT}"))],
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Made-up ones: an admin cookie that is no session, a token that isn't issued.
    let fake = "f".repeat(64);
    let r = get(
        &outside,
        "/d/kitchen-panel",
        &[("cookie", &format!("dd_admin={fake}"))],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.cookie("dd_pairing").is_none());
    let r = get(
        &outside,
        "/api/v0/displays",
        &[("authorization", &format!("Bearer dd_agent_{fake}"))],
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}
