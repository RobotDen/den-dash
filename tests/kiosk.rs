//! A kiosk re-attaches to its display by itself (ADR 0003): its key traded for a ticket over the
//! kiosk socket (the caller's uid checked), the ticket spent at /d/<display>/attach from this machine
//! only, and what stops each step.

use axum::Extension;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::kiosk::{self, Peer};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use http_body_util::BodyExt;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;

const UID: u32 = 1000;
const DISPLAY: &str = "kitchen-panel";

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(app: &Router, req: Request<Body>) -> Res {
    let res = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn state(path: &std::path::Path) -> Arc<AppState> {
    let store = Store::open(path).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    AppState::new(store, None)
}

/// The kiosk socket's router, as a caller with \`uid\` sees it.
fn socket(st: &Arc<AppState>, uid: Option<u32>) -> Router {
    kiosk::socket_router(st.clone()).layer(Extension(ConnectInfo(Peer { uid })))
}

/// The web router, as a caller at \`peer\` sees it.
fn web_at(st: &Arc<AppState>, peer: &str) -> Router {
    web::router(st.clone()).layer(Extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap())))
}

async fn ticket(app: &Router, display: &str, key: &str) -> Res {
    send(
        app,
        Request::post(format!("/d/{display}/kiosk-ticket"))
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn ticket_of(r: &Res) -> String {
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    v["ticket"].as_str().unwrap().to_string()
}

fn attach_req(ticket: &str, cookie: Option<&str>) -> Request<Body> {
    let mut b = Request::get(format!("/d/{DISPLAY}/attach?ticket={ticket}"))
        .header(header::HOST, "127.0.0.1:8080");
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, format!("dd_display={c}"));
    }
    b.body(Body::empty()).unwrap()
}

fn device_cookie(r: &Res) -> Option<String> {
    r.headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| {
            c.strip_prefix("dd_display=")
                .map(|v| v.split(';').next().unwrap().to_string())
        })
}

/// A device cookie works: the display's page draws the display, not a pairing code.
async fn works(st: &Arc<AppState>, cookie: &str) -> bool {
    let r = send(
        &web_at(st, "127.0.0.1:5000"),
        Request::get(format!("/api/v0/displays/{DISPLAY}"))
            .header(header::COOKIE, format!("dd_display={cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    r.status == StatusCode::OK
}

#[tokio::test]
async fn a_kiosk_trades_its_key_for_a_ticket_and_the_ticket_for_its_display() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    assert!(key.starts_with("ddk_") && key.len() == 68, "{key}");

    let r = ticket(&socket(&st, Some(UID)), DISPLAY, &key).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let t = ticket_of(&r);
    assert_eq!(t.len(), 32);
    assert!(st.store.kiosk_keys(DISPLAY).unwrap()[0].last_used.is_some());

    let r = send(&web_at(&st, "127.0.0.1:41000"), attach_req(&t, None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(r.headers[header::LOCATION], format!("/d/{DISPLAY}"));
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(r.headers[header::REFERRER_POLICY], "no-referrer");
    let cookie = device_cookie(&r).expect("a device cookie");
    assert!(works(&st, &cookie).await);
    // A kiosk screen on Settings.
    let screens = st.store.screens(DISPLAY).unwrap();
    assert!(
        screens.iter().any(|s| s.kind.as_deref() == Some("kiosk")),
        "{screens:?}"
    );

    // The ticket works once.
    let r = send(&web_at(&st, "127.0.0.1:41000"), attach_req(&t, None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(
        device_cookie(&r).is_none(),
        "a spent ticket attaches nothing"
    );

    // A browser that still has its cookie gets nothing new for a fresh ticket.
    let t2 = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let before = st.store.screens(DISPLAY).unwrap().len();
    let r = send(
        &web_at(&st, "127.0.0.1:41000"),
        attach_req(&t2, Some(&cookie)),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(device_cookie(&r).is_none());
    assert_eq!(st.store.screens(DISPLAY).unwrap().len(), before);
}

#[tokio::test]
async fn the_socket_refuses_another_uid_a_revoked_key_and_another_display_s() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let other_display = st
        .store
        .displays()
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .find(|d| d != DISPLAY)
        .unwrap();
    for (uid, display, k, why) in [
        (
            Some(UID + 1),
            DISPLAY,
            key.as_str(),
            "made for another user",
        ),
        (None, DISPLAY, key.as_str(), "unknown"),
        (
            Some(UID),
            other_display.as_str(),
            key.as_str(),
            "for another display",
        ),
        (Some(UID), DISPLAY, "ddk_0000", "no such kiosk key"),
        (Some(UID), DISPLAY, "", "no such kiosk key"),
    ] {
        let r = ticket(&socket(&st, uid), display, k).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{why}: {}", r.body);
        assert!(r.body.contains(why), "{why}: {}", r.body);
    }
    // A path that isn't a display's id gets no further than a 404, and isn't logged.
    let before = st.store.recent_events(1000).unwrap().len();
    for bad in ["bad%0Aid", "Kitchen", "a%20b"] {
        let r = ticket(&socket(&st, Some(UID)), bad, &key).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{bad}: {}", r.body);
    }
    assert_eq!(st.store.recent_events(1000).unwrap().len(), before);
    // A new key revokes the old one; Revoke on Settings stops it too.
    let newer = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let r = ticket(&socket(&st, Some(UID)), DISPLAY, &key).await;
    assert!(r.body.contains("revoked"), "{}", r.body);
    let id = st.store.kiosk_keys(DISPLAY).unwrap()[0].id.clone();
    assert!(st.store.revoke_kiosk_key(DISPLAY, &id, "admin").unwrap());
    let r = ticket(&socket(&st, Some(UID + 5)), DISPLAY, &newer).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn refused_requests_slow_down_only_the_uid_making_them() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    for _ in 0..5 {
        assert_eq!(
            ticket(&socket(&st, Some(4242)), DISPLAY, "ddk_wrong")
                .await
                .status,
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(
        ticket(&socket(&st, Some(4242)), DISPLAY, "ddk_wrong")
            .await
            .status,
        StatusCode::TOO_MANY_REQUESTS
    );
    // The kiosk's own user is not slowed by someone else's refusals.
    assert_eq!(
        ticket(&socket(&st, Some(UID)), DISPLAY, &key).await.status,
        StatusCode::CREATED
    );
    // Refusals are logged, never with the key.
    let events: Vec<String> = st
        .store
        .recent_events(50)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert!(
        events.iter().filter(|a| *a == "kiosk_key.refused").count() >= 5,
        "{events:?}"
    );
}

#[tokio::test]
async fn the_attach_answers_only_this_machine_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    // (peer, extra headers, why)
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a str);
    let cases: Vec<Case> = vec![
        ("192.0.2.10:5000", vec![], "another machine"),
        (
            "127.0.0.1:5000",
            vec![("x-forwarded-for", "127.0.0.1")],
            "X-Forwarded-For",
        ),
        (
            "127.0.0.1:5000",
            vec![("forwarded", "for=127.0.0.1")],
            "Forwarded",
        ),
        (
            "127.0.0.1:5000",
            vec![("x-real-ip", "127.0.0.1")],
            "X-Real-IP",
        ),
        ("127.0.0.1:5000", vec![("via", "1.1 proxy")], "Via"),
        (
            "127.0.0.1:5000",
            vec![("x-forwarded-proto", "https")],
            "X-Forwarded-Proto",
        ),
    ];
    for (peer, extra, why) in cases {
        let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
        let mut req = attach_req(&t, None);
        for (k, v) in extra {
            req.headers_mut().insert(k, v.parse().unwrap());
        }
        let r = send(&web_at(&st, peer), req).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{why}");
        assert!(device_cookie(&r).is_none(), "{why}");
        // Refused before the ticket is looked at: still good from this machine.
        let r = send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await;
        assert!(
            device_cookie(&r).is_some(),
            "{why}: the ticket was not spent by the refusal"
        );
    }
    // A Host that isn't this machine (a proxy passing the browser's own, as it must), or none.
    for host in [
        "den.example",
        "den.example:8080",
        "127.0.0.1.den.example",
        "",
    ] {
        let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
        let mut req = attach_req(&t, None);
        if host.is_empty() {
            req.headers_mut().remove(header::HOST);
        } else {
            req.headers_mut()
                .insert(header::HOST, host.parse().unwrap());
        }
        let r = send(&web_at(&st, "127.0.0.1:5000"), req).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "Host {host:?}");
    }
    for host in ["localhost:8080", "[::1]:8080", "127.0.0.1"] {
        let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
        let mut req = attach_req(&t, None);
        req.headers_mut()
            .insert(header::HOST, host.parse().unwrap());
        let r = send(&web_at(&st, "[::1]:5000"), req).await;
        assert!(device_cookie(&r).is_some(), "Host {host:?}");
    }
    // A path that isn't a display's id: 404, and the ticket is still good.
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let req = Request::get(format!("/d/bad%0Aid/attach?ticket={t}"))
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::empty())
        .unwrap();
    let r = send(&web_at(&st, "127.0.0.1:5000"), req).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let r = send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await;
    assert!(device_cookie(&r).is_some());
    // No address at all (a server not started with it): not local.
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let r = send(&web::router(st.clone()), attach_req(&t, None)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_ticket_is_for_its_display_and_thirty_seconds() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let other = st
        .store
        .displays()
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .find(|d| d != DISPLAY)
        .unwrap();
    // For another display's attach: nothing, and the ticket is gone.
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let r = send(
        &web_at(&st, "127.0.0.1:5000"),
        Request::get(format!("/d/{other}/attach?ticket={t}"))
            .header(header::HOST, "127.0.0.1:8080")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(device_cookie(&r).is_none());
    assert!(
        device_cookie(&send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await).is_none()
    );
    // Expired.
    let now = jiff::Timestamp::now();
    st.fix_clock(now);
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    st.fix_clock(now + jiff::SignedDuration::from_secs(kiosk::TICKET_SECS + 1));
    assert!(
        device_cookie(&send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await).is_none()
    );
    // Revoked between the ticket and the attach.
    st.fix_clock(now);
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let id = st.store.kiosk_keys(DISPLAY).unwrap()[0].id.clone();
    st.store.revoke_kiosk_key(DISPLAY, &id, "admin").unwrap();
    assert!(
        device_cookie(&send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await).is_none()
    );
}

#[tokio::test]
async fn a_racer_s_attaches_never_push_out_the_kiosk_s_busy_screen() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let now = jiff::Timestamp::now();
    st.fix_clock(now);
    let attach = |st: Arc<AppState>, key: String| async move {
        let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
        device_cookie(&send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await).unwrap()
    };
    let kiosk_cookie = attach(st.clone(), key.clone()).await;
    // A racer spends the next two tickets (two starts), while the kiosk's screen keeps reading.
    let mut racers = Vec::new();
    for n in 1..=2 {
        std::thread::sleep(std::time::Duration::from_millis(1100));
        racers.push(attach(st.clone(), key.clone()).await);
        assert!(
            works(&st, &kiosk_cookie).await,
            "after race {n}, the kiosk still works"
        );
    }
    // A key keeps two: the kiosk's busy one and the racer's newest; the racer's idle first is gone.
    assert!(!works(&st, &racers[0]).await);
    assert!(works(&st, &racers[1]).await);
    // Revoke unpairs them all.
    let id = st.store.kiosk_keys(DISPLAY).unwrap()[0].id.clone();
    st.store.revoke_kiosk_key(DISPLAY, &id, "admin").unwrap();
    assert!(!works(&st, &kiosk_cookie).await);
    assert!(!works(&st, &racers[1]).await);
}

#[tokio::test]
async fn settings_lists_a_display_s_kiosk_key_with_its_last_use_and_revokes_it() {
    const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join("den-dash.db"));
    st.store.add_admin_session(ADMIN, 3600).unwrap();
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let t = ticket_of(&ticket(&socket(&st, Some(UID)), DISPLAY, &key).await);
    let cookie =
        device_cookie(&send(&web_at(&st, "127.0.0.1:5000"), attach_req(&t, None)).await).unwrap();
    let id = st.store.kiosk_keys(DISPLAY).unwrap()[0].id.clone();
    let app = web_at(&st, "127.0.0.1:5000");
    let page = send(
        &app,
        Request::get("/settings/displays")
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(
        page.body.contains(&format!("Kiosk key <code>{id}</code>")),
        "{}",
        page.body
    );
    assert!(page.body.contains("last used"), "{}", page.body);
    assert!(!page.body.contains(&key), "the key itself is never shown");
    // Only the admin, from Den Dash's own pages.
    let revoke = |cookie: Option<&str>, origin: &str| {
        let mut b = Request::post(format!(
            "/settings/displays/{DISPLAY}/kiosk-keys/{id}/revoke"
        ))
        .header(header::HOST, "den.example")
        .header(header::ORIGIN, origin);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, format!("dd_admin={c}"));
        }
        b.body(Body::empty()).unwrap()
    };
    assert_ne!(
        send(&app, revoke(None, "http://den.example")).await.status,
        StatusCode::OK
    );
    assert_ne!(
        send(&app, revoke(Some(ADMIN), "http://elsewhere.example"))
            .await
            .status,
        StatusCode::OK
    );
    assert!(works(&st, &cookie).await);
    let r = send(&app, revoke(Some(ADMIN), "http://den.example")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Kiosk key revoked"), "{}", r.body);
    assert!(!works(&st, &cookie).await, "its screen is unpaired");
    assert_eq!(
        ticket(&socket(&st, Some(UID)), DISPLAY, &key).await.status,
        StatusCode::FORBIDDEN
    );
    let actions: Vec<String> = st
        .store
        .recent_events(10)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert!(
        actions.contains(&"kiosk_key.revoked".to_string()),
        "{actions:?}"
    );
}

#[tokio::test]
async fn an_export_leaves_kiosk_keys_out() {
    let tmp = tempfile::tempdir().unwrap();
    let st = state(&tmp.path().join(den_dash::store::DB_FILE));
    kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let to = tmp.path().join("export.ddx");
    let e = den_dash::ops::export(tmp.path(), &to).unwrap();
    assert_eq!(e.left_out.kiosk_keys, 1);
    assert!(
        e.left_out
            .to_do()
            .iter()
            .any(|l| l.contains("kiosk-setup.sh")),
        "{:?}",
        e.left_out.to_do()
    );
    let n: i64 = rusqlite::Connection::open(&to)
        .unwrap()
        .query_row("SELECT count(*) FROM kiosk_keys", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}
