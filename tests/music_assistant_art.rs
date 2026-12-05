//! Music Assistant album art end to end: the shipped component names each player's art, the host
//! gives it an address on the portal, and `/media` fetches it from the server's image proxy and
//! nowhere else.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability, Data};
use den_dash::egress::{Resolve, SystemResolver};
use den_dash::integration_host::{Egress, Integrations};
use den_dash::integration_socket::Timing;
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-invented-cover";
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Every name resolves to this machine, where the fake server listens.
struct Here;
impl Resolve for Here {
    fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
    }
}

fn player(id: &str, art: &str) -> Value {
    json!({ "player_id": id, "display_name": id, "state": "playing", "powered": true, "available": true,
            "current_media": { "title": "Rainy Day Waltz", "image_url": art } })
}

/// A fake Music Assistant on one port: its WebSocket API, and an image proxy that records each
/// request line and answers with a picture.
async fn fake(asked: Arc<Mutex<Vec<String>>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut tcp, _) = l.accept().await.unwrap();
            let asked = asked.clone();
            tokio::spawn(async move {
                let mut head = [0u8; 16];
                let n = tcp.peek(&mut head).await.unwrap_or(0);
                if !head[..n].starts_with(b"GET /ws") {
                    let mut buf = vec![0u8; 4096];
                    let n = tcp.read(&mut buf).await.unwrap_or(0);
                    let line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string();
                    asked.lock().unwrap().push(line);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        PNG.len()
                    );
                    let _ = tcp.write_all(head.as_bytes()).await;
                    let _ = tcp.write_all(PNG).await;
                    return;
                }
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let text = |v: Value| Message::text(v.to_string());
                ws.send(text(
                    json!({ "server_id": "invented", "schema_version": 27 }),
                ))
                .await
                .unwrap();
                while let Some(Ok(Message::Text(t))) = ws.next().await {
                    let f: Value = serde_json::from_str(&t).unwrap();
                    let result = if f["command"] == "players/all" {
                        json!([
                            player(
                                "kitchen",
                                &format!(
                                    "http://music.example:{port}/imageproxy?path=covers%2F1.jpg&size=512"
                                )
                            ),
                            // On the internet, not the bound server: no art.
                            player("den", "https://cdn.example/cover.jpg"),
                            // On the server, but not its image proxy: no art.
                            player("attic", "/api/../settings"),
                        ])
                    } else {
                        Value::Null
                    };
                    let _ = ws
                        .send(text(
                            json!({ "message_id": f["message_id"], "result": result }),
                        ))
                        .await;
                }
            });
        }
    });
    port
}

async fn get(app: &axum::Router, uri: &str, admin: bool) -> (StatusCode, Vec<u8>) {
    let mut req = Request::get(uri);
    if admin {
        req = req.header(header::COOKIE, format!("dd_admin={ADMIN}"));
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    (
        status,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn album_art_is_served_from_the_server_s_image_proxy_only() {
    let tmp = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let port = fake(asked.clone()).await;
    let ints = Arc::new(
        Integrations::new(
            &tmp.path().join("components"),
            Path::new(env!("CARGO_BIN_EXE_den-dash")),
            Arc::new(Egress {
                resolver: Arc::new(SystemResolver),
            }),
        )
        .unwrap()
        .with_resolver(Arc::new(Here))
        .with_socket_timing(Timing {
            backoff_start: Duration::from_millis(50),
            backoff_max: Duration::from_millis(200),
            ..Timing::default()
        }),
    );
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://music.example:{port}").into(),
    );
    // The fake is an older server without a sign-in, so any token does; the binding needs one.
    settings.insert("token".into(), "invented-token".into());
    let b = Binding {
        id: "house-music".into(),
        capability: Capability::MediaPlayer,
        provider: "music-assistant/server".into(),
        label: "Music".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    };
    let reg = Registry::builtin_only();
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    let mut players = None;
    for _ in 0..200 {
        if let Some(Data::MediaPlayer(m)) = ints.read(&b).and_then(|r| r.data)
            && m.players.len() == 3
        {
            players = Some(m.players);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let players = players.unwrap_or_else(|| panic!("{:?}", ints.read(&b)));
    let art = |id: &str| players.iter().find(|p| p.id == id).unwrap().art_url.clone();
    let kitchen = art("kitchen").expect("the kitchen's art");
    let picture = kitchen
        .strip_prefix("/media/house-music/")
        .expect("on the portal, for this binding");
    assert!(picture.len() <= 100 && picture.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!((art("den"), art("attic")), (None, None));

    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    // Only whoever may see the binding, and only ids the host gave.
    assert_eq!(get(&app, &kitchen, false).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        get(&app, "/media/house-music/0123456789abcdef01234567", true)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(asked.lock().unwrap().is_empty(), "nothing fetched yet");
    let (status, body) = get(&app, &kitchen, true).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, PNG));
    assert_eq!(
        *asked.lock().unwrap(),
        ["GET /imageproxy?path=covers%2F1.jpg&size=512 HTTP/1.1"],
        "the server's image proxy, exactly as it named the art"
    );
}
