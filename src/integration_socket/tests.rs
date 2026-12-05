use super::*;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use tokio::net::TcpListener;

/// Dials a local test server directly. The real dialer goes through egress.
struct Local(SocketAddr);

impl Dial for Local {
    fn dial(&self) -> Pin<Box<dyn Future<Output = Result<BoxStream, String>> + Send + '_>> {
        Box::pin(async move {
            let s = tokio::net::TcpStream::connect(self.0)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Box::new(s) as BoxStream)
        })
    }
}

/// Records events; answers "ping?" with "pong!", and says "hello" on open.
#[derive(Default)]
struct Recorder(Mutex<Vec<Event>>);

impl Handler for Recorder {
    fn on_event(&self, event: Event) -> Reply {
        self.0.lock().unwrap().push(event.clone());
        match event {
            Event::Open => vec!["hello".into()],
            Event::Message(m) if m == "ping?" => vec!["pong!".into()],
            Event::Message(m) if m == "go away" => {
                return Reply {
                    send: vec!["bye".into()],
                    stop: true,
                };
            }
            _ => vec![],
        }
        .into()
    }
}

impl Recorder {
    fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

fn fast() -> Timing {
    Timing {
        backoff_start: Duration::from_millis(20),
        backoff_max: Duration::from_millis(100),
        stable_after: Duration::from_secs(60),
        ping_every: Duration::from_millis(50),
        dead_after: Duration::from_millis(200),
        connect_timeout: Duration::from_secs(2),
        first_answer: Duration::from_secs(30),
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {what}");
}

/// A server that records what it receives and, per connection, runs `script`.
async fn server<F, Fut>(script: F) -> (SocketAddr, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>)
where
    F: Fn(
            tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            Arc<Mutex<Vec<String>>>,
        ) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = ()> + Send,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let conns = Arc::new(AtomicUsize::new(0));
    let (g, c, script) = (got.clone(), conns.clone(), Arc::new(script));
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            c.fetch_add(1, Ordering::SeqCst);
            let (g, script) = (g.clone(), script.clone());
            tokio::spawn(async move {
                if let Ok(ws) = tokio_tungstenite::accept_async(tcp).await {
                    script(ws, g).await;
                }
            });
        }
    });
    (addr, got, conns)
}

/// Echo what arrives into `got`; on "say", send "ping?".
async fn chatty(
    mut ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    got: Arc<Mutex<Vec<String>>>,
) {
    ws.send(Message::text("ping?")).await.ok();
    while let Some(Ok(m)) = ws.next().await {
        if let Message::Text(t) = m {
            got.lock().unwrap().push(t.to_string());
        }
    }
}

fn spec(addr: SocketAddr) -> Spec {
    let mut s = Spec::new(format!("ws://{addr}/api/websocket"));
    s.first_message = Some(r#"{"type":"auth","access_token":"s3cret"}"#.into());
    s
}

#[tokio::test]
async fn the_secret_goes_first_then_frames_flow_both_ways() {
    let (addr, got, _) = server(chatty).await;
    let rec = Arc::new(Recorder::default());
    let conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), rec.clone(), fast());

    until("three frames at the server", || {
        got.lock().unwrap().len() >= 3
    })
    .await;
    let got = got.lock().unwrap().clone();
    assert_eq!(
        got[0], r#"{"type":"auth","access_token":"s3cret"}"#,
        "the secret is first"
    );
    assert_eq!(got[1], "hello", "then the component's open frames");
    assert_eq!(got[2], "pong!", "then its answer to the server's frame");
    assert_eq!(rec.events()[0], Event::Open);
    assert!(rec.events().contains(&Event::Message("ping?".into())));
    assert!(
        rec.events()
            .iter()
            .all(|e| !format!("{e:?}").contains("s3cret")),
        "the component never sees the first message"
    );
    assert!(conn.is_connected());
    conn.send(vec!["later".into()]).unwrap();
}

#[tokio::test]
async fn a_dropped_server_is_reconnected_with_a_fresh_open() {
    // The first connection is closed by the server at once; later ones stay up.
    let first = Arc::new(AtomicBool::new(true));
    let f = first.clone();
    let (addr, _, conns) = server(move |mut ws, got| {
        let close_now = f.swap(false, Ordering::SeqCst);
        async move {
            if close_now {
                ws.close(None).await.ok();
            } else {
                chatty(ws, got).await;
            }
        }
    })
    .await;
    let rec = Arc::new(Recorder::default());
    let conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), rec.clone(), fast());
    until("a second connection", || conns.load(Ordering::SeqCst) >= 2).await;
    until("connected again", || conn.is_connected()).await;
    // The link is up just before the handler hears Open, so wait for the second Open itself.
    until("a second open", || {
        rec.events().iter().filter(|e| **e == Event::Open).count() >= 2
    })
    .await;
    let ev = rec.events();
    assert!(ev.iter().any(|e| matches!(e, Event::Closed(_))), "{ev:?}");
}

#[tokio::test]
async fn nothing_is_sent_while_down() {
    // Nothing listens on this address.
    let addr: SocketAddr = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap()
    };
    let rec = Arc::new(Recorder::default());
    let conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), rec.clone(), fast());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!conn.is_connected());
    assert_eq!(conn.send(vec!["x".into()]), Err("not connected".into()));
    assert!(
        rec.events().is_empty(),
        "never opened, so never closed either"
    );
}

#[tokio::test]
async fn an_oversized_frame_drops_the_connection() {
    let (addr, _, conns) = server(|mut ws, _| async move {
        ws.send(Message::text("x".repeat(64 * 1024))).await.ok();
        while ws.next().await.is_some() {}
    })
    .await;
    let rec = Arc::new(Recorder::default());
    let mut s = spec(addr);
    s.max_message = 1024;
    let _conn = Connection::spawn(s, Arc::new(Local(addr)), rec.clone(), fast());
    until("a reconnect", || conns.load(Ordering::SeqCst) >= 2).await;
    let ev = rec.events();
    assert!(
        ev.iter()
            .any(|e| matches!(e, Event::Closed(r) if r.contains("read failed"))),
        "{ev:?}"
    );
    assert!(
        !ev.iter().any(|e| matches!(e, Event::Message(_))),
        "the big frame never reaches the component"
    );
}

#[tokio::test]
async fn a_silent_server_counts_as_dead() {
    // Accepts, then neither reads nor writes: no pongs come back.
    let (addr, _, conns) = server(|ws, _| async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        drop(ws);
    })
    .await;
    let rec = Arc::new(Recorder::default());
    let _conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), rec.clone(), fast());
    until("a reconnect", || conns.load(Ordering::SeqCst) >= 2).await;
    assert!(
        rec.events()
            .iter()
            .any(|e| matches!(e, Event::Closed(r) if r == "no answer from the server"))
    );
}

#[tokio::test]
async fn dropping_the_connection_stops_reconnecting() {
    let (addr, _, conns) = server(|mut ws, _| async move {
        ws.close(None).await.ok();
    })
    .await;
    let conn = Connection::spawn(
        spec(addr),
        Arc::new(Local(addr)),
        Arc::new(Recorder::default()),
        fast(),
    );
    until("a reconnect", || conns.load(Ordering::SeqCst) >= 2).await;
    drop(conn);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let after = conns.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(conns.load(Ordering::SeqCst), after);
}

#[test]
fn backoff_doubles_to_its_cap_and_resets() {
    let mut b = Backoff::new(Duration::from_secs(1), Duration::from_secs(60));
    let steps: Vec<u64> = (0..8).map(|_| b.step().as_secs()).collect();
    assert_eq!(steps, [1, 2, 4, 8, 16, 32, 60, 60]);
    b.reset();
    assert_eq!(b.step(), Duration::from_secs(1));
    let mut b = Backoff::new(Duration::from_secs(10), Duration::from_secs(10));
    for _ in 0..20 {
        let d = b.jittered();
        assert!(
            d <= Duration::from_secs(10) && d >= Duration::from_secs(8),
            "{d:?}"
        );
    }
}

#[tokio::test]
async fn a_handler_that_says_stop_is_not_dialled_again() {
    let (addr, got, conns) = server(|mut ws, got| async move {
        ws.send(Message::text("go away")).await.ok();
        while let Some(Ok(m)) = ws.next().await {
            if let Message::Text(t) = m {
                got.lock().unwrap().push(t.to_string());
            }
        }
    })
    .await;
    let rec = Arc::new(Recorder::default());
    let conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), rec.clone(), fast());
    until("the parting frame", || {
        got.lock().unwrap().iter().any(|f| f == "bye")
    })
    .await;
    // Ten times the longest backoff: a redial would have happened by now.
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(conns.load(Ordering::SeqCst), 1, "dialled once only");
    assert!(!conn.is_connected());
    assert!(conn.send(vec!["late".into()]).is_err());
}

/// Answers slowly, so frames pile up while it runs.
#[derive(Default)]
struct Slow(Mutex<Vec<Event>>);

impl Handler for Slow {
    fn on_event(&self, event: Event) -> Reply {
        self.0.lock().unwrap().push(event);
        std::thread::sleep(Duration::from_millis(200));
        Reply::default()
    }
}

#[tokio::test]
async fn frames_that_arrive_during_a_call_come_as_one_batch() {
    let (addr, _, _) = server(|mut ws, _| async move {
        for i in 0..20 {
            ws.send(Message::text(format!("event {i}"))).await.ok();
        }
        while let Some(Ok(_)) = ws.next().await {}
    })
    .await;
    let slow = Arc::new(Slow::default());
    let _conn = Connection::spawn(spec(addr), Arc::new(Local(addr)), slow.clone(), fast());
    let texts = |ev: &[Event]| -> Vec<String> {
        ev.iter()
            .flat_map(|e| match e {
                Event::Message(t) => vec![t.clone()],
                Event::Messages(ts) => ts.clone(),
                _ => vec![],
            })
            .collect()
    };
    until("all twenty frames", || {
        texts(&slow.0.lock().unwrap()).len() == 20
    })
    .await;
    let ev = slow.0.lock().unwrap().clone();
    let all = texts(&ev);
    let want: Vec<String> = (0..20).map(|i| format!("event {i}")).collect();
    assert_eq!(all, want, "in order, none lost");
    let calls = ev
        .iter()
        .filter(|e| matches!(e, Event::Message(_) | Event::Messages(_)))
        .count();
    assert!(calls < 20, "batched into fewer calls: {calls}");
}

#[test]
fn the_sign_in_frame_never_shows_in_debug_output() {
    let s = spec("127.0.0.1:1".parse().unwrap());
    let shown = format!("{s:?}");
    assert!(
        !shown.contains("s3cret") && shown.contains("redacted"),
        "{shown}"
    );
}

#[tokio::test]
async fn a_batch_never_holds_more_than_max_message_bytes() {
    // Ten frames of 400 bytes against a 1,000-byte limit: at most two per batch, none lost.
    let (addr, _, _) = server(|mut ws, _| async move {
        for i in 0..10 {
            ws.send(Message::text(format!("{i}{}", "x".repeat(399))))
                .await
                .ok();
        }
        while let Some(Ok(_)) = ws.next().await {}
    })
    .await;
    let slow = Arc::new(Slow::default());
    let mut s = spec(addr);
    s.max_message = 1000;
    let _conn = Connection::spawn(s, Arc::new(Local(addr)), slow.clone(), fast());
    let batches = || -> Vec<Vec<String>> {
        slow.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::Message(t) => Some(vec![t.clone()]),
                Event::Messages(ts) => Some(ts.clone()),
                _ => None,
            })
            .collect()
    };
    until("all ten frames", || batches().concat().len() == 10).await;
    let b = batches();
    for batch in &b {
        let bytes: usize = batch.iter().map(String::len).sum();
        assert!(bytes <= 1000, "{bytes} bytes in one batch");
    }
    let firsts: Vec<char> = b
        .concat()
        .iter()
        .map(|t| t.chars().next().unwrap())
        .collect();
    assert_eq!(
        firsts,
        "0123456789".chars().collect::<Vec<_>>(),
        "in order, none lost"
    );
    assert!(
        b.iter().any(|batch| batch.len() == 2),
        "still batched: {b:?}"
    );
}
