//! The first-party Music Assistant pack end to end: the built `.wasm` it ships, in the real
//! component host, holding a WebSocket to a local fake Music Assistant with invented players. The
//! fake behaves like Music Assistant 2.7 and later (API schema 28 on): nothing is answered before
//! an `auth` command with the right token; or, for an older server, there is no sign-in at all.

use den_dash::capability::{Binding, Capability};
use den_dash::component::{Host, Limits};
use den_dash::egress::Resolve;
use den_dash::integration_host::{
    Integrations, STAGE_CONNECTING, STILL_WAITING, STILL_WAITING_AFTER,
};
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
                let id = f["message_id"].clone();
                let command = f["command"].as_str().unwrap_or("");
                // The library listings (D47) are answered but not recorded, so the tests see the
                // players and the commands in order.
                if command.starts_with("music/") && command.ends_with("/library_items") {
                    let result = if command == "music/playlists/library_items" && signed_in {
                        json!([{ "item_id": "9", "provider": "spotify", "name": "Sunday morning",
                                 "uri": "spotify://playlist/invented", "media_type": "playlist",
                                 "favorite": true, "owner": "Invented owner" }])
                    } else {
                        json!([])
                    };
                    ws.send(send(json!({ "message_id": id, "result": result })))
                        .await
                        .unwrap();
                    continue;
                }
                tx.send(f.clone()).ok();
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
                    // A search: what it found, of several kinds. "drop the line" drops the
                    // connection instead of answering.
                    "music/search" if f["args"]["search_query"] == "drop the line" => break,
                    "music/search" => {
                        ws.send(send(json!({ "message_id": id, "result": {
                            "artists": [{ "uri": "spotify://artist/invented", "name": "The Sample Quartet" }],
                            "albums": [{ "uri": "spotify://album/invented", "name": "Indoor Weather",
                                         "artists": [{ "name": "The Sample Quartet" }] }],
                            "tracks": [], "playlists": [], "radio": [],
                        } })))
                        .await
                        .unwrap();
                    }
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
    integrations_waiting(tmp, first_answer, STILL_WAITING_AFTER)
}

/// The same, with how long a binding may show nothing at all before it says where it's stuck.
fn integrations_waiting(tmp: &Path, first_answer: Duration, still: Duration) -> Integrations {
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
    .with_still_waiting(still)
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
    // The library is listed too (D47), by the server's URI.
    let v = until(&ints, &b, "the library", |v| {
        v["library"].as_array().is_some_and(|l| !l.is_empty())
    })
    .await;
    assert_eq!(
        v["library"],
        json!([{ "id": "spotify://playlist/invented", "name": "Sunday morning", "kind": "playlist", "by": "Invented owner" }])
    );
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
    // An item from the library plays on the player's queue (D47): one play_media command, past
    // the manifest's pin on the intent's player and item.
    let mut play = serde_json::Map::new();
    play.insert("player".into(), "kitchen".into());
    play.insert("item".into(), "spotify://playlist/invented".into());
    ints.act(&b, "media_player.play_item", &play).unwrap();
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "player_queues/play_media");
    assert_eq!(
        cmd["args"],
        json!({ "queue_id": "kitchen", "media": "spotify://playlist/invented", "option": "replace" })
    );
    // The Music card's tile, drawn from this data, asks for exactly that, on the speaker it names.
    let card = reg.card("music").expect("the Music card");
    let view = serde_json::to_value(card.template.render(&json!({
        "media_player": v,
        "source": { "connected": true, "binding": "music" },
        "settings": { "player": "kitchen" },
    })))
    .unwrap();
    // (Two speakers: "Play on" comes first, then the tiles.)
    let tile = &view["children"][3]["items"][0]["children"][0];
    assert_eq!(tile["text"], "Sunday morning", "{view}");
    assert_eq!(tile["binding"], "music");
    ints.act(
        &b,
        tile["intent"].as_str().unwrap(),
        tile["params"].as_object().unwrap(),
    )
    .unwrap();
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "player_queues/play_media");
    assert_eq!(
        cmd["args"],
        json!({ "queue_id": "kitchen", "media": "spotify://playlist/invented", "option": "replace" })
    );
    // Now playing's buttons, drawn from this data, ask for exactly these commands: pause (it is
    // playing), back, next, and the volume a step either way, as a number the intent takes.
    let card = reg.card("now-playing").expect("the Now playing card");
    let view = serde_json::to_value(card.template.render(&json!({
        "media_player": v,
        "source": { "connected": true, "binding": "music" },
        "settings": {},
    })))
    .unwrap();
    let mut buttons = Vec::new();
    fn walk(v: &Value, out: &mut Vec<Value>) {
        if v["type"] == "button" {
            out.push(v.clone());
        }
        for k in ["children", "items"] {
            if let Some(a) = v[k].as_array() {
                a.iter().for_each(|c| walk(c, out));
            }
        }
    }
    walk(&view, &mut buttons);
    let asks: Vec<(String, Value)> = buttons
        .iter()
        .map(|b| {
            (
                b["intent"].as_str().unwrap().to_string(),
                b["params"].clone(),
            )
        })
        .collect();
    assert_eq!(
        asks,
        vec![
            (
                "media_player.previous".into(),
                json!({ "player": "kitchen" })
            ),
            ("media_player.pause".into(), json!({ "player": "kitchen" })),
            ("media_player.next".into(), json!({ "player": "kitchen" })),
            (
                "media_player.set_volume".into(),
                json!({ "player": "kitchen", "volume": 20 })
            ),
            (
                "media_player.set_volume".into(),
                json!({ "player": "kitchen", "volume": 40 })
            ),
        ],
        "{view}"
    );
    assert!(buttons.iter().all(|b| b["binding"] == "music"));
    // Louder: the command carries the number.
    let louder = buttons[4]["params"].as_object().unwrap().clone();
    ints.act(&b, "media_player.set_volume", &louder).unwrap();
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "players/cmd/volume_set");
    assert_eq!(
        cmd["args"],
        json!({ "player_id": "kitchen", "volume_level": 40 })
    );
    // Pause: the player's own command.
    let pause = buttons[1]["params"].as_object().unwrap().clone();
    ints.act(&b, "media_player.pause", &pause).unwrap();
    assert_eq!(next_frame(&mut fake).await["command"], "players/cmd/pause");

    // D57: the other speaker plays along with the kitchen, then stops: one command each, past the
    // manifest's pins on the intent's player and leader.
    let other = v["players"][1]["id"].as_str().unwrap().to_string();
    let mut join = serde_json::Map::new();
    join.insert("player".into(), other.clone().into());
    join.insert("leader".into(), "kitchen".into());
    ints.act(&b, "media_player.join", &join).unwrap();
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "players/cmd/group");
    assert_eq!(
        cmd["args"],
        json!({ "player_id": other, "target_player": "kitchen" })
    );
    let mut leave = serde_json::Map::new();
    leave.insert("player".into(), other.clone().into());
    ints.act(&b, "media_player.leave", &leave).unwrap();
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "players/cmd/ungroup");
    assert_eq!(cmd["args"], json!({ "player_id": other }));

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
    // notify_one keeps the signal until the fake next waits for it: notify_waiters would be lost
    // if the fake were busy sending at that moment, and the reconnect never come.
    fake.drop_now.notify_one();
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

/// What the service has logged, for every test in this file: the log is process-wide, so tests
/// look only for lines about their own binding.
fn log() -> Arc<std::sync::Mutex<Vec<u8>>> {
    static LOG: std::sync::OnceLock<Arc<std::sync::Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    LOG.get_or_init(|| {
        let buf = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = buf.clone();
        let sub = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || Writer(w.clone()))
            .finish();
        tracing::subscriber::set_global_default(sub).expect("one log for the tests");
        buf
    })
    .clone()
}

struct Writer(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Writer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn lines_with(log: &Arc<std::sync::Mutex<Vec<u8>>>, needle: &str) -> Vec<String> {
    String::from_utf8_lossy(&log.lock().unwrap())
        .lines()
        .filter(|l| l.contains(needle))
        .map(str::to_string)
        .collect()
}

/// A server that takes the TCP connection and then says nothing at all, not even to the
/// WebSocket handshake (a port that something holds open without serving Music Assistant).
async fn silent_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            held.push(tcp);
        }
    });
    port
}

/// A connection that never comes up (the handshake is never answered, and the time limit on it is
/// longer than the wait): rather than "waiting" for good, the binding says it can't finish
/// connecting, with Music Assistant's next steps, and the log says so once, naming the binding and
/// the stage but not the address or the token.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_never_comes_up_says_so_and_logs_once() {
    let log = log();
    let tmp = tempfile::tempdir().unwrap();
    let port = silent_port().await;
    let ints = integrations_waiting(
        tmp.path(),
        Timing::default().first_answer,
        Duration::from_millis(600),
    );
    let mut b = binding(port, Some(TOKEN));
    b.id = "quiet-music".into();
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    // Before the limit: waiting, not failing.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        ints.read(&b).and_then(|r| r.error).is_none(),
        "{:?}",
        ints.read(&b)
    );
    let e = error_of(&ints, &b).await;
    assert_eq!(e, format!("{STILL_WAITING}: {STAGE_CONNECTING}"));
    let p = den_dash::plain::binding("Music Assistant", "music-assistant/server", &e, None);
    assert!(
        p.what
            .contains("can't finish connecting to Music Assistant")
            && p.next.contains("add-on's Network settings"),
        "{p:?}"
    );
    // Read again (Settings and every card do): still one line in the log.
    for _ in 0..3 {
        ints.read(&b);
    }
    let said = lines_with(&log, "binding quiet-music");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("WARN")
            && said[0].contains("integration music-assistant/server")
            && said[0].contains(STAGE_CONNECTING),
        "{}",
        said[0]
    );
    for l in String::from_utf8_lossy(&log.lock().unwrap()).lines() {
        assert!(!l.contains(TOKEN) && !l.contains("music.example"), "{l}");
    }
}

/// Nothing listens at the address: each failed attempt is logged with the integration's name, and
/// the binding says the connection was refused (as before), not that it is still waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_attempt_is_logged_with_the_integration_s_name() {
    let log = log();
    let tmp = tempfile::tempdir().unwrap();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let ints = integrations_waiting(
        tmp.path(),
        Timing::default().first_answer,
        Duration::from_millis(300),
    );
    let mut b = binding(port, Some(TOKEN));
    b.id = "nobody-home".into();
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    let e = error_of(&ints, &b).await;
    assert!(!e.starts_with(STILL_WAITING), "{e}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !ints
            .read(&b)
            .and_then(|r| r.error)
            .unwrap()
            .starts_with(STILL_WAITING),
        "an error is an answer"
    );
    let tried = lines_with(
        &log,
        "integration socket music-assistant/server: could not connect",
    );
    assert!(!tried.is_empty());
    assert!(lines_with(&log, "binding nobody-home").is_empty());
}

/// The Music Assistant 2.10 path, with a short wait: the players come, and the binding never reads
/// as still waiting.
#[tokio::test(flavor = "multi_thread")]
async fn a_working_server_is_never_called_still_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(65).await;
    let ints = integrations_waiting(
        tmp.path(),
        Timing::default().first_answer,
        Duration::from_millis(300),
    );
    let b = binding(fake.port, Some(TOKEN));
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    until(&ints, &b, "the players", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = ints.read(&b).unwrap();
    assert!(r.error.is_none() && r.data.is_some(), "{r:?}");
}

/// The field case: a token Music Assistant refuses, then the right one saved. The log says the
/// binding isn't working, once, and then that it works, once; never the token or the address.
#[tokio::test(flavor = "multi_thread")]
async fn the_log_says_once_when_a_binding_fails_and_when_it_works() {
    let log = log();
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(65).await;
    let ints = integrations(tmp.path());
    let reg = Registry::builtin_only();
    let mut wrong = binding(fake.port, Some("not-the-token"));
    wrong.id = "logged-music".into();
    let round = |b: &Binding| {
        ints.hold_connections(&reg, std::slice::from_ref(b));
        ints.log_changes(std::slice::from_ref(b));
    };
    round(&wrong);
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    error_of(&ints, &wrong).await;
    for _ in 0..3 {
        round(&wrong);
    }
    let said = lines_with(&log, "binding logged-music ");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("WARN")
            && said[0].contains(
                "integration music-assistant/server: binding logged-music is not working: Music Assistant refused the token"
            ),
        "{}",
        said[0]
    );

    // The right token saved: new settings, a new connection, and one line that it works.
    let mut right = binding(fake.port, Some(TOKEN));
    right.id = "logged-music".into();
    round(&right);
    until(&ints, &right, "the players", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;
    for _ in 0..3 {
        round(&right);
    }
    let said = lines_with(&log, "binding logged-music ");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1].contains("INFO") && said[1].ends_with("binding logged-music is working"),
        "{}",
        said[1]
    );
    for l in String::from_utf8_lossy(&log.lock().unwrap()).lines() {
        assert!(!l.contains(TOKEN) && !l.contains("not-the-token"), "{l}");
        assert!(!l.contains("music.example"), "{l}");
    }
}

/// A search waits for the server's answer and returns what it found, as items `play_item` plays;
/// a connection that drops before the answer ends the wait at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_returns_what_music_assistant_found() {
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(65).await;
    let ints = integrations(tmp.path());
    let reg = Registry::builtin_only();
    let b = binding(fake.port, Some(TOKEN));
    ints.hold_connections(&reg, std::slice::from_ref(&b));
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    assert_eq!(next_frame(&mut fake).await["command"], "players/all");
    until(&ints, &b, "the players", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;

    let mut params = serde_json::Map::new();
    params.insert("query".into(), "sample quartet".into());
    let (ints2, b2) = (Arc::new(ints), b.clone());
    let out = {
        let (i, b, p) = (ints2.clone(), b2.clone(), params.clone());
        tokio::task::spawn_blocking(move || i.act(&b, "media_player.search", &p))
            .await
            .unwrap()
            .unwrap()
    };
    // The command went with a key of the host's as its message id.
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "music/search");
    assert_eq!(
        cmd["args"],
        json!({ "search_query": "sample quartet", "limit": 10 })
    );
    let key = cmd["message_id"].as_str().unwrap();
    assert!(
        key.len() == 24 && key.chars().all(|c| c.is_ascii_hexdigit()),
        "{key}"
    );
    assert_eq!(out["sent"], 1);
    assert_eq!(
        out["result"]["items"],
        json!([
            { "id": "spotify://artist/invented", "name": "The Sample Quartet", "kind": "artist" },
            { "id": "spotify://album/invented", "name": "Indoor Weather", "kind": "album", "by": "The Sample Quartet" },
        ])
    );

    // The line drops before the answer: the search fails at once, not after the whole wait.
    params.insert("query".into(), "drop the line".into());
    let began = std::time::Instant::now();
    let e = {
        let (i, b, p) = (ints2.clone(), b2.clone(), params.clone());
        tokio::task::spawn_blocking(move || i.act(&b, "media_player.search", &p))
            .await
            .unwrap()
            .unwrap_err()
    };
    assert!(e.contains("dropped before it answered"), "{e}");
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
}

/// The clean-up sprint's Search (D65) as the admin, through the real component host and the
/// shipped component: the page reads what Music Assistant found from the host's answer as it is
/// (the reply one level down), not from a hand-made flat one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sprint_settings_search_reads_music_assistant_s_real_answer() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let tmp = tempfile::tempdir().unwrap();
    let mut fake = fake_music_assistant(65).await;
    let ints = Arc::new(integrations(tmp.path()));
    let b = binding(fake.port, Some(TOKEN));
    let store = den_dash::store::Store::open_in_memory().unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store.save_binding(&b, "test").unwrap();
    ints.hold_connections(&Registry::builtin_only(), std::slice::from_ref(&b));
    assert_eq!(next_frame(&mut fake).await["command"], "auth");
    assert_eq!(next_frame(&mut fake).await["command"], "players/all");
    until(&ints, &b, "the players", |v| {
        v["players"][0]["state"] == "playing"
    })
    .await;
    let st = den_dash::web::AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints.clone(),
    );
    let app = den_dash::web::router(st);

    let req = Request::post("/settings/sprint/search")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("q=sample+quartet"))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("didn't work"), "{body}");
    assert!(body.contains("Found 2"), "{body}");
    assert!(body.contains("The Sample Quartet (artist)"), "{body}");
    assert!(
        body.contains("Indoor Weather (album, The Sample Quartet)"),
        "{body}"
    );
    // It asked Music Assistant itself.
    let cmd = next_frame(&mut fake).await;
    assert_eq!(cmd["command"], "music/search");
    assert_eq!(cmd["args"]["search_query"], "sample quartet");
}
