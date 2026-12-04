//! The first-party MQTT status pack end to end: the built `.wasm` it ships, in the real component
//! host, holding a read-only subscription to a local fake broker with invented topics.

use bytes::BytesMut;
use den_dash::capability::{Binding, Capability};
use den_dash::egress::Resolve;
use den_dash::integration_host::Integrations;
use den_dash::integration_socket::Timing;
use den_dash::pack::Registry;
use rumqttc::mqttbytes::QoS;
use rumqttc::mqttbytes::v4::SubscribeReasonCode;
use rumqttc::mqttbytes::v4::{ConnAck, ConnectReturnCode, Packet, Publish, SubAck};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Points every name at the fake broker on loopback.
struct Loopback;

impl Resolve for Loopback {
    fn resolve(&self, _host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

#[derive(Default, Debug)]
struct Seen {
    login: Option<(String, String)>,
    filters: Vec<String>,
    /// Every packet the client sent after subscribing, by kind.
    after: Vec<String>,
}

async fn send(s: &mut tokio::net::TcpStream, p: Packet) {
    let mut out = BytesMut::new();
    p.write(&mut out, usize::MAX).unwrap();
    s.write_all(&out).await.unwrap();
}

async fn recv(s: &mut tokio::net::TcpStream, buf: &mut BytesMut) -> Option<Packet> {
    loop {
        if let Ok(p) = Packet::read(buf, 1 << 20) {
            return Some(p);
        }
        if s.read_buf(buf).await.ok()? == 0 {
            return None;
        }
    }
}

/// A broker that signs the client in, grants its subscription, then publishes `messages` (one
/// on a topic outside the subscription) and records everything the client sends after.
async fn fake_broker(messages: Vec<(String, String)>, seen: Arc<Mutex<Seen>>) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = BytesMut::new();
        let Some(Packet::Connect(c)) = recv(&mut s, &mut buf).await else {
            panic!("connect first")
        };
        seen.lock().unwrap().login = c.login.map(|l| (l.username, l.password));
        send(
            &mut s,
            Packet::ConnAck(ConnAck::new(ConnectReturnCode::Success, false)),
        )
        .await;
        let Some(Packet::Subscribe(sub)) = recv(&mut s, &mut buf).await else {
            panic!("subscribe next")
        };
        seen.lock().unwrap().filters = sub.filters.iter().map(|f| f.path.clone()).collect();
        let codes = vec![SubscribeReasonCode::Success(QoS::AtMostOnce); sub.filters.len()];
        send(&mut s, Packet::SubAck(SubAck::new(sub.pkid, codes))).await;
        for (topic, payload) in messages {
            send(
                &mut s,
                Packet::Publish(Publish::new(topic, QoS::AtMostOnce, payload.into_bytes())),
            )
            .await;
        }
        while let Some(p) = recv(&mut s, &mut buf).await {
            let kind = match p {
                Packet::PingReq => {
                    send(&mut s, Packet::PingResp).await;
                    "PingReq".to_string()
                }
                other => format!("{other:?}"),
            };
            seen.lock().unwrap().after.push(kind);
        }
    });
    port
}

fn binding(port: u16) -> Binding {
    let mut settings = serde_json::Map::new();
    for (k, v) in [
        ("broker", format!("mqtt://broker.example:{port}")),
        ("topics", "lab/nodes/+ lab/jobs/#".to_string()),
        ("username", "dash".to_string()),
        ("password", "in-vented-password".to_string()),
    ] {
        settings.insert(k.into(), v.into());
    }
    Binding {
        id: "lab-status".into(),
        capability: Capability::Status,
        provider: "mqtt-status/broker".into(),
        label: "Lab".into(),
        settings,
        is_default: true,
        secret_keys: vec!["password".into()],
    }
}

async fn until(ints: &Integrations, b: &Binding, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        if let Some(d) = ints.read(b).and_then(|r| r.data)
            && let Ok(v) = serde_json::to_value(d)
            && check(&v)
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no status yet: {:?}", ints.read(b));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broker_s_topics_become_a_live_status_list_and_nothing_goes_out() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    // Topics and groups too long to be ids as they are, in bytes (multibyte text included): the
    // host must still take the whole list.
    let long = format!("lab/jobs/{}", "x".repeat(300));
    let wide = format!("lab/jobs/{}", "\u{fc}".repeat(100));
    let wide_group = json!({ "state": "ok", "group": "\u{1d11e}".repeat(100) }).to_string();
    let messages: Vec<(String, String)> = [
        ("lab/nodes/atlas", "up"),
        ("lab/nodes/borealis", "down"),
        (
            "lab/jobs/nightly",
            r#"{"state":"running","name":"Nightly build","detail":"step 3 of 5","progress":60}"#,
        ),
        // Not in the admin's topics: a broker that sends it anyway is ignored.
        ("home/door", "open"),
        (&long, "ok"),
        (&wide, "failed"),
        ("lab/jobs/grouped", &wide_group),
    ]
    .into_iter()
    .map(|(t, p)| (t.to_string(), p.to_string()))
    .collect();
    let port = fake_broker(messages, seen.clone()).await;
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
        ping_every: Duration::from_millis(200),
        ..Timing::default()
    });
    let reg = Registry::builtin_only();
    let b = binding(port);
    ints.hold_connections(&reg, std::slice::from_ref(&b));

    let v = until(&ints, &b, |v| {
        v["items"].as_array().is_some_and(|i| i.len() == 6)
    })
    .await;
    let item = |id: &str| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .unwrap_or_else(|| panic!("no {id}: {v}"))
            .clone()
    };
    assert_eq!(item("lab/nodes/atlas")["state"], "ok");
    assert_eq!(item("lab/nodes/borealis")["state"], "offline");
    let job = item("lab/jobs/nightly");
    assert_eq!(job["state"], "running");
    assert_eq!(job["progress"], 60);
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    let group_ids: Vec<&str> = v["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.iter().chain(&group_ids).all(|id| id.len() <= 200),
        "{ids:?} {group_ids:?}"
    );
    assert_eq!(group_ids.len(), 2, "{group_ids:?}");
    assert!(group_ids.contains(&"lab"), "{group_ids:?}");

    // An action on a read-only link is refused.
    let err = ints
        .act(&b, "status.anything", &serde_json::Map::new())
        .unwrap_err();
    assert!(err.contains("only reads"), "{err}");

    // Let a few keep-alive pings go by, then check what the client ever sent.
    tokio::time::sleep(Duration::from_millis(700)).await;
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.login,
        Some(("dash".into(), "in-vented-password".into()))
    );
    assert_eq!(seen.filters, ["lab/nodes/+", "lab/jobs/#"]);
    assert!(!seen.after.is_empty(), "keep-alive pings");
    assert!(
        seen.after.iter().all(|p| p == "PingReq"),
        "only pings after subscribing: {:?}",
        seen.after
    );
}
