//! The first-party Music Assistant pack end to end: the built `.wasm` it ships, in the real
//! component host, holding a WebSocket to a local fake Music Assistant with invented players.

use den_dash::capability::{Binding, Capability};
use den_dash::component::{Host, Limits};
use den_dash::egress::Resolve;
use den_dash::integration_host::Integrations;
use den_dash::integration_socket::Timing;
use den_dash::pack::Registry;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;

const WASM: &[u8] = include_bytes!("../packs/music-assistant/music-assistant.wasm");

#[test]
fn the_shipped_component_loads_and_asks_for_the_players() {
    let dir = tempfile::tempdir().unwrap();
    let h = Host::new(
        &dir.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        Limits::default(),
    )
    .unwrap();
    let c = h.load(&h.install(WASM).unwrap().key).unwrap();
    let out: Value = serde_json::from_str(
        &h.render(&c, &json!({ "op": "open", "state": null }).to_string())
            .unwrap(),
    )
    .unwrap();
    let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
    assert_eq!(frame["command"], "players/all");
}

/// Points every name at the fake server on loopback.
struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

struct Fake {
    port: u16,
    connections: Arc<AtomicUsize>,
    /// Every command frame the client sent.
    frames: mpsc::UnboundedReceiver<Value>,
    drop_now: Arc<Notify>,
}

fn player(id: &str, name: &str, state: &str, title: &str) -> Value {
    json!({ "player_id": id, "display_name": name, "state": state, "powered": true,
            "available": true, "volume_level": 30,
            "current_media": { "title": title, "artist": "The Sample Quartet", "album": "Indoor Weather" } })
}

/// A local server that speaks enough of Music Assistant's WebSocket API: server info on connect,
/// answers to commands by message id, and one player_updated event after the players are listed.
async fn fake_music_assistant() -> Fake {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let drop_now = Arc::new(Notify::new());
    let (tx, frames) = mpsc::unbounded_channel();
    let (count, dropper) = (connections.clone(), drop_now.clone());
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let send = |v: Value| Message::text(v.to_string());
            ws.send(send(
                json!({ "server_id": "invented", "server_version": "2.0.0", "schema_version": 27 }),
            ))
            .await
            .unwrap();
            loop {
                let frame = tokio::select! {
                    f = ws.next() => f,
                    _ = dropper.notified() => break,
                };
                let Some(Ok(Message::Text(text))) = frame else {
                    break;
                };
                let f: Value = serde_json::from_str(&text).unwrap();
                tx.send(f.clone()).ok();
                let id = f["message_id"].clone();
                match f["command"].as_str().unwrap_or("") {
                    "players/all" => {
                        ws.send(send(json!({ "message_id": id, "result": [
                            player("kitchen", "Kitchen speaker", "paused", "Rainy Day Waltz"),
                            player("den", "Den", "idle", ""),
                        ] })))
                        .await
                        .unwrap();
                        ws.send(send(json!({ "event": "player_updated", "object_id": "kitchen",
                            "data": player("kitchen", "Kitchen speaker", "playing", "Rainy Day Waltz") })))
                            .await
                            .unwrap();
                    }
                    _ => ws
                        .send(send(json!({ "message_id": id, "result": null })))
                        .await
                        .unwrap(),
                }
            }
        }
    });
    Fake {
        port,
        connections,
        frames,
        drop_now,
    }
}

fn binding(port: u16) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://music.example:{port}").into(),
    );
    Binding {
        id: "house-music".into(),
        capability: Capability::MediaPlayer,
        provider: "music-assistant/server".into(),
        label: "Music".into(),
        settings,
        is_default: true,
        secret_keys: vec![],
    }
}

async fn until(
    ints: &Integrations,
    b: &Binding,
    what: &str,
    check: impl Fn(&Value) -> bool,
) -> Value {
    for _ in 0..200 {
        if let Some(d) = ints.read(b).and_then(|r| r.data)
            && let Ok(v) = serde_json::to_value(d)
            && check(&v)
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("{what}: {:?}", ints.read(b));
}

#[tokio::test(flavor = "multi_thread")]
async fn music_assistant_lists_players_updates_live_acts_and_reconnects() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant().await;
    let ints = Integrations::new(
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
    });
    let reg = Registry::builtin_only();
    let b = binding(fake.port);
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    // The component asks for every player, and the event after the list makes the kitchen play.
    assert_eq!(fake.frames.recv().await.unwrap()["command"], "players/all");
    let v = until(&ints, &b, "the event's update", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;
    assert_eq!(v["players"][0]["title"], "Rainy Day Waltz");
    assert_eq!(v["players"][1]["state"], "idle");

    // A media intent becomes one command to the server, for that player.
    let mut params = serde_json::Map::new();
    params.insert("player".into(), "kitchen".into());
    params.insert("volume".into(), "40".into());
    ints.act(&b, "media_player.set_volume", &params).unwrap();
    let cmd = fake.frames.recv().await.unwrap();
    assert_eq!(cmd["command"], "players/cmd/volume_set");
    assert_eq!(
        cmd["args"],
        json!({ "player_id": "kitchen", "volume_level": 40 })
    );
    // A player the server never listed is refused by the component, said plainly with what to
    // do; nothing is sent.
    params.insert("player".into(), "nobody".into());
    let e = ints.act(&b, "media_player.play", &params).unwrap_err();
    assert!(
        e.contains("That player isn't on the Music Assistant server now")
            && e.contains("check the speaker is on"),
        "{e}"
    );

    // The link drops: the host dials again and the component lists the players afresh.
    fake.drop_now.notify_waiters();
    assert_eq!(fake.frames.recv().await.unwrap()["command"], "players/all");
    assert!(fake.connections.load(Ordering::SeqCst) >= 2);
}
