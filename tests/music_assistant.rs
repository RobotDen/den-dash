//! The first-party Music Assistant pack end to end: the built `.wasm` it ships, in the real
//! component host, holding a WebSocket to a local fake Music Assistant with invented players. The
//! fake behaves like Music Assistant 2.7 and later (API schema 28 on): nothing is answered before
//! an `auth` command with the right token; or, for an older server, there is no sign-in at all.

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
    let call = |input: Value| -> Value {
        serde_json::from_str(&h.render(&c, &input.to_string()).unwrap()).unwrap()
    };
    // Open: the host has sent the sign-in; nothing is asked until the server answers it.
    let out = call(json!({ "op": "open", "state": null }));
    assert!(out.get("send").is_none(), "{out}");
    let ok = json!({ "message_id": "auth", "result": { "authenticated": true } });
    let out = call(json!({ "op": "message", "text": ok.to_string(), "state": out["state"] }));
    let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
    assert_eq!(frame["command"], "players/all");
}

/// The token the fake accepts.
const TOKEN: &str = "invented-long-lived-token";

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
/// the sign-in, answers to commands by message id, and one player_updated event after the players
/// are listed. With `schema` 28 or later it signs in as Music Assistant 2.7 and later do: a command
/// before `auth` gets error 20, a wrong token error 23 (the connection stays open, as the server's
/// does). Under 28 there is no sign-in, and `auth` is an unknown command (error 12).
async fn fake_music_assistant(schema: u64) -> Fake {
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
                json!({ "server_id": "invented", "server_version": "2.10.0", "schema_version": schema }),
            ))
            .await
            .unwrap();
            let mut signed_in = schema < 28;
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
                let command = f["command"].as_str().unwrap_or("");
                if command == "auth" {
                    let answer = if schema < 28 {
                        json!({ "message_id": id, "error_code": 12, "details": "Invalid command: auth" })
                    } else if f["args"]["token"] == TOKEN {
                        signed_in = true;
                        json!({ "message_id": id, "result": { "authenticated": true, "user": { "username": "invented" } } })
                    } else {
                        json!({ "message_id": id, "error_code": 23, "details": "Invalid or expired token" })
                    };
                    ws.send(send(answer)).await.unwrap();
                    continue;
                }
                if !signed_in {
                    ws.send(send(json!({ "message_id": id, "error_code": 20,
                        "details": "Authentication required. Please send auth command first." })))
                        .await
                        .unwrap();
                    continue;
                }
                match command {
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

fn binding(port: u16, token: Option<&str>) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://music.example:{port}").into(),
    );
    if let Some(t) = token {
        settings.insert("token".into(), t.into());
    }
    Binding {
        id: "house-music".into(),
        capability: Capability::MediaPlayer,
        provider: "music-assistant/server".into(),
        label: "Music".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    }
}

fn integrations(tmp: &Path) -> Integrations {
    integrations_with(tmp, Timing::default().first_answer)
}

/// The same, with how long a connection may stay silent before its binding says so.
fn integrations_with(tmp: &Path, first_answer: Duration) -> Integrations {
    Integrations::new(
        &tmp.join("components"),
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
        first_answer,
        ..Timing::default()
    })
}

/// The next frame the client sent, within 10 s: a test that waits for one fails rather than hangs.
async fn next_frame(fake: &mut Fake) -> Value {
    tokio::time::timeout(Duration::from_secs(10), fake.frames.recv())
        .await
        .expect("the client sent nothing within 10 s")
        .expect("the fake is gone")
}

/// Wait until the binding's read has an error.
async fn error_of(ints: &Integrations, b: &Binding) -> String {
    for _ in 0..400 {
        if let Some(e) = ints.read(b).and_then(|r| r.error) {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no error: {:?}", ints.read(b));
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
    let mut fake = fake_music_assistant(65).await;
    let ints = integrations(tmp.path());
    let reg = Registry::builtin_only();
    let b = binding(fake.port, Some(TOKEN));
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    // The host signs in with the token first; then the component asks for every player, and the
    // event after the list makes the kitchen play.
    let auth = next_frame(&mut fake).await;
    assert_eq!(
        auth,
        json!({ "message_id": "auth", "command": "auth", "args": { "token": TOKEN } })
    );
    assert_eq!(next_frame(&mut fake).await["command"], "players/all");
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
    let cmd = next_frame(&mut fake).await;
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

    // The link drops: the host dials again, signs in again, and the component lists the players
    // afresh.
    fake.drop_now.notify_waiters();
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    assert_eq!(next_frame(&mut fake).await["command"], "players/all");
    assert!(fake.connections.load(Ordering::SeqCst) >= 2);
}

/// A wrong token: the server turns it down, the binding says so in fixed words, nothing else is
/// asked, and the host doesn't dial again with the same token.
#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_token_is_refused_said_and_not_retried() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(65).await;
    let ints = integrations(tmp.path());
    let b = binding(fake.port, Some("not-the-token"));
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    assert_eq!(
        error_of(&ints, &b).await,
        "Music Assistant refused the token"
    );
    assert!(ints.read(&b).and_then(|r| r.data).is_none());
    // Given time to retry, it hasn't: one connection, and nothing after the sign-in.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 1);
    assert!(
        fake.frames.try_recv().is_err(),
        "nothing was asked after the refusal"
    );
}

/// A binding made before the token field existed has none: it says so, and nothing is dialled.
#[tokio::test(flavor = "multi_thread")]
async fn no_token_says_it_is_needed() {
    let tmp = tempfile::tempdir().unwrap();
    let fake = fake_music_assistant(65).await;
    let ints = integrations(tmp.path());
    let b = binding(fake.port, None);
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    assert_eq!(error_of(&ints, &b).await, "the sign-in secret is not set");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fake.connections.load(Ordering::SeqCst), 0);
}

/// An older server, from before the sign-in (API schema under 28), still works: the token sent is
/// answered as an unknown command and the players are listed.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_server_without_a_sign_in_still_works() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(27).await;
    let ints = integrations(tmp.path());
    let b = binding(fake.port, Some("anything"));
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    assert_eq!(next_frame(&mut fake).await["command"], "players/all");
    let v = until(&ints, &b, "the players", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;
    assert_eq!(v["players"][0]["title"], "Rainy Day Waltz");
    assert!(ints.read(&b).and_then(|r| r.error).is_none());
    // Asked once: the answer to the unknown auth command asks for nothing more.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fake.frames.try_recv().is_err());
}

/// A server that takes the connection and says who it is, then never answers the sign-in.
async fn mute_music_assistant() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let info = json!({ "server_id": "invented", "schema_version": 65 });
                ws.send(Message::text(info.to_string())).await.ok();
                // Read everything, answer nothing.
                while let Some(Ok(_)) = ws.next().await {}
            });
        }
    });
    port
}

/// No answer to the sign-in: rather than waiting for good, the binding says the service hasn't
/// answered (plain words it), and the connection is kept, so an answer later still counts.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_the_sign_in_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let port = mute_music_assistant().await;
    let ints = integrations_with(tmp.path(), Duration::from_millis(800));
    let b = binding(port, Some(TOKEN));
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    // Before the limit: waiting, not failing.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        ints.read(&b).and_then(|r| r.error).is_none(),
        "{:?}",
        ints.read(&b)
    );
    assert_eq!(
        error_of(&ints, &b).await,
        den_dash::integration_host::NO_ANSWER
    );
    assert!(ints.read(&b).and_then(|r| r.data).is_none());
    let p = den_dash::plain::binding(
        "Music Assistant",
        "music-assistant/server",
        den_dash::integration_host::NO_ANSWER,
        None,
    );
    assert!(
        p.what.contains("hasn't answered Den Dash's sign-in"),
        "{p:?}"
    );
}
