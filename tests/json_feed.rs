//! The first-party JSON feed pack end to end: the built `.wasm` it ships, polled by the real
//! integrations host through a stand-in fetcher, with invented data.

use den_dash::capability::{Binding, Capability};
use den_dash::integration_host::{Fetch, Fetched, Integrations};
use den_dash::pack::Registry;
use std::path::Path;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "invented-feed-token";

/// One request: the address and the headers the host added.
type Asked = (String, Vec<(String, String)>);

/// Answers every address with `body`, and records what it was asked for.
struct Stub {
    body: Mutex<String>,
    asked: Mutex<Vec<Asked>>,
}

impl Fetch for Stub {
    fn get<'a>(
        &'a self,
        url: &'a str,
        headers: &'a [(String, String)],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Fetched, String>> + Send + 'a>>
    {
        self.asked
            .lock()
            .unwrap()
            .push((url.to_string(), headers.to_vec()));
        let body = self.body.lock().unwrap().clone().into_bytes();
        Box::pin(async move { Ok(Fetched { status: 200, body }) })
    }
}

fn binding(token: Option<&str>) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert("url".into(), "https://status.example/lab.json".into());
    if let Some(t) = token {
        settings.insert("token".into(), t.into());
    }
    Binding {
        id: "lab-feed".into(),
        capability: Capability::Status,
        provider: "json-feed/public".into(),
        label: "Lab feed".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    }
}

const STATUS: &str = r#"{"groups":[{"id":"cluster","name":"Cluster"}],
  "items":[{"id":"elm","name":"elm","group":"cluster","state":"running","detail":"Invented job"}]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn a_polled_feed_becomes_the_binding_s_data_and_the_token_stays_host_side() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = Arc::new(Stub {
        body: Mutex::new(STATUS.into()),
        asked: Mutex::default(),
    });
    let ints = Integrations::new(
        &tmp.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        stub.clone(),
    )
    .unwrap();
    let reg = Registry::builtin_only();

    let b = binding(Some(TOKEN));
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let v = serde_json::to_value(read.data.unwrap()).unwrap();
    assert_eq!(v["items"][0]["detail"], "Invented job");
    let asked = stub.asked.lock().unwrap().clone();
    assert_eq!(asked[0].0, "https://status.example/lab.json");
    assert_eq!(
        asked[0].1,
        [("authorization".to_string(), format!("Bearer {TOKEN}"))]
    );

    // An answer that isn't the capability's shape is refused; the last good data stays, stale.
    *stub.body.lock().unwrap() =
        r#"{"items":[{"id":"x","name":"x","group":"nowhere","state":"ok"}]}"#.into();
    assert!(ints.poll(&reg, &b).await.unwrap_err().contains("not valid"));
    let read = ints.read(&b).unwrap();
    assert!(read.data.is_some() && read.error.is_some());

    // Without a token, no header at all.
    let tmp2 = tempfile::tempdir().unwrap();
    let stub2 = Arc::new(Stub {
        body: Mutex::new(STATUS.into()),
        asked: Mutex::default(),
    });
    let ints2 = Integrations::new(
        &tmp2.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        stub2.clone(),
    )
    .unwrap();
    ints2.poll(&reg, &binding(None)).await.unwrap();
    assert!(stub2.asked.lock().unwrap()[0].1.is_empty());
}

// --- On the house network: a local_url address, through LocalEndpoint ---------------------------

use den_dash::egress::Resolve;
use std::net::SocketAddr;

/// Points every name at this machine, where the test's server listens.
struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feed_on_the_house_network_is_polled_through_the_bound_address() {
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let s = seen.clone();
    let app = axum::Router::new().route(
        "/status.json",
        axum::routing::get(move |headers: axum::http::HeaderMap| {
            let s = s.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default();
                s.lock().unwrap().push(auth);
                STATUS
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    let ints = Integrations::new(
        &tmp.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        Arc::new(den_dash::integration_host::Egress {
            resolver: Arc::new(Loopback),
        }),
    )
    .unwrap()
    .with_resolver(Arc::new(Loopback));
    let reg = Registry::builtin_only();
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://lab-box.example:{port}/status.json").into(),
    );
    settings.insert("token".into(), TOKEN.into());
    let b = Binding {
        id: "lab-local".into(),
        capability: Capability::Status,
        provider: "json-feed/local".into(),
        label: "Lab".into(),
        settings,
        is_default: true,
        secret_keys: vec!["token".into()],
    };
    ints.poll(&reg, &b).await.unwrap();
    let v = serde_json::to_value(ints.read(&b).unwrap().data.unwrap()).unwrap();
    assert_eq!(v["items"][0]["detail"], "Invented job");
    assert_eq!(*seen.lock().unwrap(), [format!("Bearer {TOKEN}")]);
    // A house-network feed may be polled every 15 seconds, not just every minute.
    let entry = &reg.integration("json-feed/local").unwrap().entry;
    assert_eq!(den_dash::integration_host::min_poll_secs(entry), 15);
}
