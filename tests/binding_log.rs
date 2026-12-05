//! The log says when a binding starts working, stops, and works again: one line each, naming the
//! integration and the binding, never the address or a secret. A polled JSON feed, through a
//! stand-in fetcher whose answer the test changes, with invented data.

use den_dash::capability::{Binding, Capability};
use den_dash::integration_host::{Fetch, Fetched, Integrations};
use den_dash::pack::Registry;
use std::path::Path;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "invented-feed-token";

const STATUS: &str = r#"{"groups":[{"id":"cluster","name":"Cluster"}],
  "items":[{"id":"elm","name":"elm","group":"cluster","state":"running","detail":"Invented job"}]}"#;
const NOT_STATUS: &str = r#"{"items":[{"id":"x","name":"x","group":"nowhere","state":"ok"}]}"#;

/// Answers every address with `body`.
struct Stub(Mutex<String>);

impl Fetch for Stub {
    fn get<'a>(
        &'a self,
        _url: &'a str,
        _headers: &'a [(String, String)],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Fetched, String>> + Send + 'a>>
    {
        let body = self.0.lock().unwrap().clone().into_bytes();
        Box::pin(async move { Ok(Fetched { status: 200, body }) })
    }
}

/// The log, for this test file's one test.
fn log() -> Arc<Mutex<Vec<u8>>> {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let w = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(move || Writer(w.clone()))
        .finish();
    tracing::subscriber::set_global_default(sub).expect("one log for the test");
    buf
}

struct Writer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Writer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn about(log: &Arc<Mutex<Vec<u8>>>, binding: &str) -> Vec<String> {
    String::from_utf8_lossy(&log.lock().unwrap())
        .lines()
        .filter(|l| l.contains(&format!("binding {binding} ")))
        .map(str::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn working_failing_and_working_again_are_each_logged_once() {
    let log = log();
    let tmp = tempfile::tempdir().unwrap();
    let stub = Arc::new(Stub(Mutex::new(STATUS.into())));
    let ints = Integrations::new(
        &tmp.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        stub.clone(),
    )
    .unwrap();
    let reg = Registry::builtin_only();
    let mut settings = serde_json::Map::new();
    settings.insert("url".into(), "https://status.example/lab.json".into());
    settings.insert("token".into(), TOKEN.into());
    let b = Binding {
        id: "lab-feed".into(),
        capability: Capability::Status,
        provider: "json-feed/public".into(),
        label: "Lab feed".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    };
    let bs = std::slice::from_ref(&b);
    // One round of the server's loop, after a poll.
    let round = || {
        ints.hold_connections(&reg, bs);
        ints.log_changes(bs);
    };

    // Before any poll: nothing to say.
    round();
    assert!(about(&log, "lab-feed").is_empty());

    // It works: one INFO, however many rounds.
    ints.poll(&reg, &b).await.unwrap();
    round();
    ints.poll(&reg, &b).await.unwrap();
    round();
    let said = about(&log, "lab-feed");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("INFO")
            && said[0].contains("integration json-feed/public: binding lab-feed is working"),
        "{}",
        said[0]
    );

    // It stops: one WARN with its error, though it fails again the same way.
    *stub.0.lock().unwrap() = NOT_STATUS.into();
    for _ in 0..3 {
        assert!(ints.poll(&reg, &b).await.is_err());
        round();
    }
    let said = about(&log, "lab-feed");
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[1].contains("WARN") && said[1].contains("binding lab-feed is not working: "),
        "{}",
        said[1]
    );
    assert!(said[1].contains("not valid"), "{}", said[1]);

    // It works again: one INFO saying so.
    *stub.0.lock().unwrap() = STATUS.into();
    for _ in 0..2 {
        ints.poll(&reg, &b).await.unwrap();
        round();
    }
    let said = about(&log, "lab-feed");
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said[2].contains("INFO") && said[2].contains("binding lab-feed is working again"),
        "{}",
        said[2]
    );

    // New settings: its first success is news again.
    let mut b2 = b.clone();
    b2.settings
        .insert("url".into(), "https://status.example/other.json".into());
    let bs2 = std::slice::from_ref(&b2);
    ints.poll(&reg, &b2).await.unwrap();
    ints.hold_connections(&reg, bs2);
    ints.log_changes(bs2);
    let said = about(&log, "lab-feed");
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(
        said[3].ends_with("binding lab-feed is working"),
        "{}",
        said[3]
    );

    for l in String::from_utf8_lossy(&log.lock().unwrap()).lines() {
        assert!(!l.contains(TOKEN) && !l.contains("status.example"), "{l}");
    }
}
