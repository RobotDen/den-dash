use super::*;
use crate::integration_socket::{BoxStream, Dial, Event, Handler, Reply, Timing};
use rumqttc::mqttbytes::v4::{ConnAck, ConnectReturnCode, Publish, SubAck};
use std::sync::Mutex;
use std::time::Duration;

#[test]
fn topic_filters_are_the_admin_s_and_bounded() {
    assert_eq!(
        filters("lab/status/+, lab/jobs/#\nhome/door").unwrap(),
        ["lab/status/+", "lab/jobs/#", "home/door"]
    );
    for bad in [
        "",
        "#",
        "/#",
        "+/#x",
        "a/#/b",
        "a/b#",
        "a+/b",
        "$SYS/broker",
        "a/\u{7}",
        "+",
        "+/#",
        "/+/#",
        "+/+",
        "+/+/+/#",
    ] {
        assert!(filters(bad).is_err(), "{bad:?}");
    }
    assert!(filters(&"a/".repeat(80)).is_err(), "too long");
    let many: Vec<String> = (0..17).map(|i| format!("t/{i}")).collect();
    assert!(filters(&many.join(" ")).is_err());
    // A wildcard next to a named level is bounded.
    assert!(filters("+/status lab/+/temp lab/#").is_ok());
}

#[test]
fn topics_match_their_filters_only() {
    assert!(matches("lab/status/+", "lab/status/atlas"));
    assert!(!matches("lab/status/+", "lab/status/atlas/fan"));
    assert!(!matches("lab/status/+", "lab/status"));
    assert!(matches("lab/jobs/#", "lab/jobs/nightly/step"));
    assert!(matches("lab/jobs/#", "lab/jobs"));
    assert!(!matches("lab/jobs/#", "lab/other"));
    assert!(matches("home/door", "home/door"));
    assert!(!matches("home/door", "home/door/x"));
    assert!(!matches("+/status", "$SYS/status"));
}

// --- A session against an in-process fake broker -------------------------------------------------

struct Local(u16);

impl Dial for Local {
    fn dial(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<BoxStream, String>> + Send + '_>>
    {
        let port = self.0;
        Box::pin(async move {
            let s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .map_err(|e| e.to_string())?;
            Ok(Box::new(s) as BoxStream)
        })
    }
}

#[derive(Default)]
struct Heard(Mutex<Vec<Event>>);

impl Handler for Heard {
    fn on_event(&self, e: Event) -> Reply {
        self.0.lock().unwrap().push(e);
        // A component that tries to send gets nothing sent: MQTT connections are read-only.
        vec!["ignored".to_string()].into()
    }
}

async fn send(s: &mut tokio::net::TcpStream, p: Packet) {
    let mut out = BytesMut::new();
    p.write(&mut out, usize::MAX).unwrap();
    s.write_all(&out).await.unwrap();
}

async fn recv(s: &mut tokio::net::TcpStream, buf: &mut BytesMut) -> Packet {
    loop {
        if let Ok(p) = Packet::read(buf, 1 << 20) {
            return p;
        }
        assert!(s.read_buf(buf).await.unwrap() > 0, "client closed");
    }
}

/// What the fake broker saw: the login and the filters subscribed, and every later packet.
#[derive(Default, Debug)]
struct Seen {
    login: Option<(String, String)>,
    filters: Vec<String>,
    after: Vec<Packet>,
}

async fn broker(publishes: Vec<Publish>, seen: Arc<Mutex<Seen>>) -> u16 {
    broker_with(vec![], publishes, seen).await
}

/// A broker that sends `retained` before it acknowledges the subscription, and `publishes` after.
async fn broker_with(
    retained: Vec<Publish>,
    publishes: Vec<Publish>,
    seen: Arc<Mutex<Seen>>,
) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = BytesMut::new();
        let Packet::Connect(c) = recv(&mut s, &mut buf).await else {
            panic!("connect first")
        };
        seen.lock().unwrap().login = c.login.map(|l| (l.username, l.password));
        send(
            &mut s,
            Packet::ConnAck(ConnAck::new(ConnectReturnCode::Success, false)),
        )
        .await;
        let Packet::Subscribe(sub) = recv(&mut s, &mut buf).await else {
            panic!("subscribe next")
        };
        seen.lock().unwrap().filters = sub.filters.iter().map(|f| f.path.clone()).collect();
        for p in retained {
            send(&mut s, Packet::Publish(p)).await;
        }
        send(
            &mut s,
            Packet::SubAck(SubAck::new(
                sub.pkid,
                vec![SubscribeReasonCode::Success(QoS::AtMostOnce)],
            )),
        )
        .await;
        for p in publishes {
            send(&mut s, Packet::Publish(p)).await;
        }
        // Keep reading whatever the client sends (it must not publish).
        loop {
            let p = recv(&mut s, &mut buf).await;
            seen.lock().unwrap().after.push(p);
        }
    });
    port
}

fn timing() -> Timing {
    Timing {
        backoff_start: Duration::from_millis(50),
        backoff_max: Duration::from_millis(200),
        ping_every: Duration::from_millis(200),
        dead_after: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(2),
        ..Timing::default()
    }
}

async fn until(heard: &Heard, n: usize) -> Vec<Event> {
    for _ in 0..200 {
        let e = heard.0.lock().unwrap().clone();
        if e.len() >= n {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{:?}", heard.0.lock().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_signs_in_hears_its_topics_only_and_never_publishes() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let port = broker(
        vec![
            Publish::new(
                "lab/status/atlas",
                QoS::AtMostOnce,
                br#"{"state":"ok"}"#.to_vec(),
            ),
            // A topic the admin didn't allow: the broker sends it anyway; it never reaches the component.
            Publish::new("lab/secret/x", QoS::AtMostOnce, b"no".to_vec()),
            {
                let mut p = Publish::new(
                    "lab/status/birch",
                    QoS::AtLeastOnce,
                    br#"{"state":"warning"}"#.to_vec(),
                );
                p.pkid = 7;
                p
            },
        ],
        seen.clone(),
    )
    .await;
    let heard = Arc::new(Heard::default());
    let spec = Spec {
        client_id: "den-dash-test".into(),
        login: Some(("invented-user".into(), "invented-password".into())),
        filters: filters("lab/status/+").unwrap(),
        max_payload: MAX_PAYLOAD,
    };
    let conn = Connection::spawn(spec, Arc::new(Local(port)), heard.clone(), timing());
    let events = until(&heard, 3).await;
    assert!(conn.is_connected());
    assert_eq!(events[0], Event::Open);
    let topics: Vec<String> = events[1..]
        .iter()
        .map(|e| match e {
            Event::Message(t) => serde_json::from_str::<serde_json::Value>(t).unwrap()["topic"]
                .as_str()
                .unwrap()
                .to_string(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(topics, ["lab/status/atlas", "lab/status/birch"]);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let s = seen.lock().unwrap();
    assert_eq!(
        s.login,
        Some(("invented-user".into(), "invented-password".into()))
    );
    assert_eq!(s.filters, ["lab/status/+"]);
    // After subscribing the client sent only acknowledgements and pings, never a publish.
    assert!(
        s.after
            .iter()
            .all(|p| matches!(p, Packet::PubAck(_) | Packet::PingReq)),
        "{:?}",
        s.after
    );
    assert!(
        s.after.iter().any(|p| matches!(p, Packet::PubAck(_))),
        "QoS 1 is acknowledged"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_over_the_size_cap_drops_the_link() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let port = broker(
        vec![Publish::new(
            "lab/status/big",
            QoS::AtMostOnce,
            // Over the payload cap, though inside the packet cap's headroom.
            vec![b'x'; 1100],
        )],
        seen,
    )
    .await;
    let heard = Arc::new(Heard::default());
    let spec = Spec {
        client_id: "den-dash-test".into(),
        login: None,
        filters: filters("lab/status/+").unwrap(),
        max_payload: 1024,
    };
    let _conn = Connection::spawn(spec, Arc::new(Local(port)), heard.clone(), timing());
    let events = until(&heard, 2).await;
    assert_eq!(events[0], Event::Open);
    assert!(
        matches!(&events[1], Event::Closed(r) if r.contains("larger than allowed")),
        "{events:?}"
    );
}

#[test]
fn the_password_never_prints() {
    let spec = Spec {
        client_id: "den-dash-test".into(),
        login: Some(("dash".into(), "in-vented-password".into())),
        filters: vec!["lab/x".into()],
        max_payload: MAX_PAYLOAD,
    };
    let shown = format!("{spec:?}");
    assert!(
        shown.contains("dash") && !shown.contains("in-vented-password"),
        "{shown}"
    );
}

/// A component that takes its time over every message.
#[derive(Default)]
struct Slow(Heard);

impl Handler for Slow {
    fn on_event(&self, e: Event) -> Reply {
        if matches!(e, Event::Message(_)) {
            std::thread::sleep(Duration::from_millis(250));
        }
        self.0.on_event(e)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_component_with_retained_messages_is_not_the_broker_timing_out() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    // Four retained messages before the acknowledgement: a second of the component's time, twice
    // the time the broker has to answer.
    let retained = (0..4)
        .map(|i| Publish::new(format!("lab/status/n{i}"), QoS::AtMostOnce, b"ok".to_vec()))
        .collect();
    let port = broker_with(retained, vec![], seen).await;
    let slow = Arc::new(Slow::default());
    let spec = Spec {
        client_id: "den-dash-test".into(),
        login: None,
        filters: filters("lab/status/+").unwrap(),
        max_payload: MAX_PAYLOAD,
    };
    let t = Timing {
        connect_timeout: Duration::from_millis(500),
        ..timing()
    };
    let _conn = Connection::spawn(spec, Arc::new(Local(port)), slow.clone(), t);
    let events = until(&slow.0, 5).await;
    assert!(
        events[..4].iter().all(|e| matches!(e, Event::Message(_))),
        "{events:?}"
    );
    assert_eq!(events[4], Event::Open, "opened, not timed out: {events:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broker_that_publishes_forever_and_never_acknowledges_is_cut() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut buf = BytesMut::new();
        let _connect = recv(&mut s, &mut buf).await;
        send(
            &mut s,
            Packet::ConnAck(ConnAck::new(ConnectReturnCode::Success, false)),
        )
        .await;
        let _subscribe = recv(&mut s, &mut buf).await;
        // Retained-looking messages, forever, and never the acknowledgement.
        loop {
            let p = Publish::new("lab/status/n", QoS::AtMostOnce, b"ok".to_vec());
            let mut out = BytesMut::new();
            Packet::Publish(p).write(&mut out, usize::MAX).unwrap();
            if s.write_all(&out).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let slow = Arc::new(Slow::default());
    let spec = Spec {
        client_id: "den-dash-test".into(),
        login: None,
        filters: filters("lab/status/+").unwrap(),
        max_payload: MAX_PAYLOAD,
    };
    let t = Timing {
        connect_timeout: Duration::from_millis(300),
        backoff_start: Duration::from_secs(60),
        backoff_max: Duration::from_secs(60),
        ..timing()
    };
    let began = std::time::Instant::now();
    let conn = Connection::spawn(spec, Arc::new(Local(port)), slow.clone(), t);
    // Cut within the bound (300 ms, plus at most 4 x 300 ms of the component's time), never open.
    while began.elapsed() < Duration::from_secs(4) {
        let n = slow.0.0.lock().unwrap().len();
        tokio::time::sleep(Duration::from_millis(100)).await;
        if slow.0.0.lock().unwrap().len() == n && began.elapsed() > Duration::from_millis(1600) {
            break;
        }
    }
    let heard = slow.0.0.lock().unwrap().clone();
    assert!(!conn.is_connected());
    assert!(!heard.contains(&Event::Open), "{heard:?}");
    let n = heard.len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        slow.0.0.lock().unwrap().len(),
        n,
        "still being fed: not cut"
    );
}
