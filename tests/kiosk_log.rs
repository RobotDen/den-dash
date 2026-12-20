//! Neither a kiosk key nor a ticket is ever logged (ADR 0003). A binary of its own: the log is
//! captured for this test's thread, which other tests running beside it would confuse.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, header};
use axum::{Extension, Router};
use den_dash::kiosk::{self, Peer};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use http_body_util::BodyExt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const UID: u32 = 1000;
const DISPLAY: &str = "kitchen-panel";

async fn send(app: &Router, req: Request<Body>) -> String {
    let res = app.clone().oneshot(req).await.unwrap();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&body).into_owned()
}

fn attach(ticket: &str) -> Request<Body> {
    Request::get(format!("/d/{DISPLAY}/attach?ticket={ticket}"))
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::empty())
        .unwrap()
}

fn ticket_req(key: &str) -> Request<Body> {
    Request::post(format!("/d/{DISPLAY}/kiosk-ticket"))
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::empty())
        .unwrap()
}

/// A writer the test's log goes to.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn neither_the_key_nor_a_ticket_is_ever_logged() {
    let log = Captured::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(log.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("den-dash.db");
    let store = Store::open(&db).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let st = AppState::new(store, None);
    let key = kiosk::make_key(&st.store, DISPLAY, UID).unwrap();
    let sock = |uid| kiosk::socket_router(st.clone()).layer(Extension(ConnectInfo(Peer { uid })));
    let at = |peer: &str| {
        web::router(st.clone()).layer(Extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap())))
    };
    let v: serde_json::Value =
        serde_json::from_str(&send(&sock(Some(UID)), ticket_req(&key)).await).unwrap();
    let t = v["ticket"].as_str().unwrap().to_string();
    // Attached, a spent ticket, one from elsewhere, and a refused key.
    send(&at("127.0.0.1:5000"), attach(&t)).await;
    send(&at("127.0.0.1:5000"), attach(&t)).await;
    send(
        &at("192.0.2.10:5000"),
        attach("0123456789abcdef0123456789abcdef"),
    )
    .await;
    send(&sock(Some(UID + 1)), ticket_req(&key)).await;

    let logged = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("a kiosk attached"),
        "the test sees the log: {logged}"
    );
    // The event log, every column of every row.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mut stmt = conn.prepare("SELECT * FROM events").unwrap();
    let n = stmt.column_count();
    let rows: Vec<String> = stmt
        .query_map([], |r| {
            Ok((0..n)
                .map(|i| match r.get::<_, rusqlite::types::Value>(i).unwrap() {
                    rusqlite::types::Value::Text(s) => s,
                    v => format!("{v:?}"),
                })
                .collect::<Vec<_>>()
                .join("|"))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let events = rows.join("\n");
    assert!(
        events.contains("kiosk_key.attached") && events.contains("kiosk_key.refused"),
        "{events}"
    );
    for secret in [key.as_str(), key.trim_start_matches("ddk_"), t.as_str()] {
        assert!(!logged.contains(secret), "the log holds a secret");
        assert!(!events.contains(secret), "the event log holds a secret");
    }
}
