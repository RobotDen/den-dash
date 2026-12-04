//! Proofs for the approved-host list (the sandbox test's open cases): redirects, and approved names
//! that resolve to private addresses. A stub resolver stands in for DNS and a local server for
//! the remote hosts, so nothing here touches the network. They live inside the crate because the
//! switches they need (plain HTTP, an exempt local address) exist only in test builds.

use crate::egress::{self, Policy, Refused, Resolve};
use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// DNS for the tests: fixed answers per name, and a record of every lookup.
#[derive(Default)]
struct Stub {
    answers: HashMap<String, Vec<IpAddr>>,
    asked: Mutex<Vec<String>>,
}

impl Stub {
    fn with(answers: &[(&str, &[&str])]) -> Arc<Self> {
        Arc::new(Self {
            answers: answers
                .iter()
                .map(|(n, ips)| {
                    (
                        n.to_string(),
                        ips.iter().map(|i| i.parse().unwrap()).collect(),
                    )
                })
                .collect(),
            asked: Mutex::default(),
        })
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Resolve for Stub {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.asked.lock().unwrap().push(host.to_string());
        Ok(self
            .answers
            .get(host)
            .map(|ips| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
            .unwrap_or_default())
    }
}

/// A local server playing every remote host. It counts the requests that reach `/secret`.
async fn server() -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new()
        .route("/ok", get(|| async { "hello from an approved host" }))
        .route(
            "/to-unapproved",
            get(|| async { redirect("http://unapproved.example:PORT/secret") }),
        )
        .route("/to-approved", get(|| async { redirect("/ok") }))
        .route(
            "/to-ip",
            get(|| async { redirect("http://127.0.0.1:PORT/secret") }), // privacy-scan: allow-private-ip
        )
        .route("/loop", get(|| async { redirect("/loop") }))
        .route(
            "/to-relative",
            get(|| async { redirect("next?token=invented-token") }),
        )
        .route(
            "/auth",
            get(|h: axum::http::HeaderMap| async move {
                h.get("x-token")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("none")
                    .to_string()
            }),
        )
        .route(
            "/to-other-auth",
            get(|| async { redirect("http://also-approved.example:PORT/auth") }),
        )
        .route("/to-same-auth", get(|| async { redirect("/auth") }))
        .route("/big", get(|| async { "x".repeat(2 * 1024 * 1024) }))
        .route(
            "/secret",
            get(move || {
                h.fetch_add(1, Ordering::SeqCst);
                async { "the secret" }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); // privacy-scan: allow-private-ip
    let port = listener.local_addr().unwrap().port();
    let app = app.layer(axum::middleware::map_response(
        move |mut res: axum::response::Response| async move {
            if let Some(loc) = res.headers().get(header::LOCATION).cloned() {
                let fixed = loc.to_str().unwrap().replace("PORT", &port.to_string());
                res.headers_mut()
                    .insert(header::LOCATION, fixed.parse().unwrap());
            }
            res
        },
    ));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, hits)
}

fn redirect(to: &str) -> impl IntoResponse {
    (StatusCode::FOUND, [(header::LOCATION, to.to_string())])
}

const LOOPBACK: &str = "127.0.0.1"; // privacy-scan: allow-private-ip

/// The policy the tests use: approved.example only, plain HTTP and the local server's address
/// allowed, as only a test can.
fn policy() -> Policy {
    let mut p = Policy::new(&["approved.example", "also-approved.example"]);
    p.allow_plain_http = true;
    p.exempt_addresses = vec![LOOPBACK.parse().unwrap()];
    p
}

fn local_dns() -> Arc<Stub> {
    Stub::with(&[
        ("approved.example", &[LOOPBACK]),
        ("also-approved.example", &[LOOPBACK]),
        ("unapproved.example", &[LOOPBACK]),
    ])
}

#[tokio::test]
async fn an_approved_host_answers() {
    let (port, _) = server().await;
    let res = egress::get(
        &policy(),
        local_dns(),
        &format!("http://approved.example:{port}/ok"),
    )
    .await
    .unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(&res.body[..], b"hello from an approved host");
}

#[tokio::test]
async fn a_redirect_to_an_unapproved_host_is_refused_before_any_request_reaches_it() {
    let (port, hits) = server().await;
    let dns = local_dns();
    let err = egress::get(
        &policy(),
        dns.clone(),
        &format!("http://approved.example:{port}/to-unapproved"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Refused::NotApproved("unapproved.example".into()));
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "the unapproved host was never asked"
    );
    assert_eq!(dns.asked(), ["approved.example"], "nor even looked up");
}

#[tokio::test]
async fn a_redirect_to_an_ip_address_is_refused() {
    let (port, hits) = server().await;
    let err = egress::get(
        &policy(),
        local_dns(),
        &format!("http://approved.example:{port}/to-ip"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Refused::NotApproved(LOOPBACK.into()));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_redirect_within_approved_hosts_is_followed_and_loops_are_cut() {
    let (port, _) = server().await;
    let res = egress::get(
        &policy(),
        local_dns(),
        &format!("http://approved.example:{port}/to-approved"),
    )
    .await
    .unwrap();
    assert_eq!(&res.body[..], b"hello from an approved host");
    assert!(res.url.ends_with("/ok"), "{}", res.url);

    let err = egress::get(
        &policy(),
        local_dns(),
        &format!("http://approved.example:{port}/loop"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Refused::TooManyRedirects);
}

#[tokio::test]
async fn an_approved_name_that_resolves_to_a_private_address_is_refused_without_connecting() {
    let cases: &[&[&str]] = &[
        &["127.0.0.1"],       // privacy-scan: allow-private-ip
        &["10.0.0.5"],        // privacy-scan: allow-private-ip
        &["172.20.1.1"],      // privacy-scan: allow-private-ip
        &["192.168.0.10"],    // privacy-scan: allow-private-ip
        &["169.254.169.254"], // privacy-scan: allow-private-ip
        &["0.0.0.0"],
        &["::1"],
        &["fe80::1"],
        &["fd00::1"],          // privacy-scan: allow-private-ip
        &["::ffff:127.0.0.1"], // privacy-scan: allow-private-ip
        // One public and one private answer: refused, so a resolver can't slip one in.
        &["8.8.8.8", "192.168.0.10"], // privacy-scan: allow-private-ip
    ];
    let cgnat = std::net::Ipv4Addr::new(100, 96, 1, 2).to_string(); // carrier-grade NAT
    let cgnat_case: &[&str] = &[cgnat.as_str()];
    for ips in cases.iter().copied().chain([cgnat_case]) {
        let dns = Stub::with(&[("approved.example", ips)]);
        // Strict policy: no exemptions; https as in production.
        let p = Policy::new(&["approved.example"]);
        let err = egress::get(&p, dns, "https://approved.example/ok")
            .await
            .unwrap_err();
        match err {
            Refused::PrivateAddress(host, ip) => {
                assert_eq!(host, "approved.example");
                assert!(!egress::is_public(ip), "{ips:?}");
            }
            other => panic!("{ips:?}: expected a private-address refusal, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn unapproved_names_and_other_schemes_are_refused_before_lookup() {
    let dns = Stub::with(&[]);
    let p = Policy::new(&["approved.example"]);
    for (url, want) in [
        (
            "https://unapproved.example/",
            Refused::NotApproved("unapproved.example".into()),
        ),
        (
            "https://approved.example.evil.example/",
            Refused::NotApproved("approved.example.evil.example".into()),
        ),
        (
            "https://192.0.2.1/",
            Refused::NotApproved("192.0.2.1".into()),
        ),
        ("https://user:pw@approved.example/", Refused::Credentials),
        ("http://approved.example/", Refused::Scheme("http".into())),
        ("ftp://approved.example/", Refused::Scheme("ftp".into())),
    ] {
        assert_eq!(
            egress::get(&p, dns.clone(), url).await.unwrap_err(),
            want,
            "{url}"
        );
    }
    assert!(
        dns.asked().is_empty(),
        "nothing was looked up: {:?}",
        dns.asked()
    );
}

#[tokio::test]
async fn a_response_over_the_cap_is_refused() {
    let (port, _) = server().await;
    let err = egress::get(
        &policy(),
        local_dns(),
        &format!("http://approved.example:{port}/big"),
    )
    .await
    .unwrap_err();
    assert_eq!(err, Refused::BodyTooLarge);
}

// --- The admin-bound local endpoint --------------------------------------------------------------

use crate::egress::LocalEndpoint;
use std::net::{Ipv4Addr, Ipv6Addr};

/// A local server playing a music server on the house network. `/secret` counts its hits.
async fn house_server() -> (u16, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = Router::new()
        .route(
            "/api/players",
            get(|headers: axum::http::HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .map(|v| v.to_str().unwrap().to_string())
                    .unwrap_or_default();
                format!("players; auth={auth}")
            }),
        )
        .route("/moved", get(|| async { redirect("/api/players") }))
        .route(
            "/to-other-host",
            get(|| async { redirect("http://elsewhere.example:PORT/secret") }),
        )
        .route(
            "/to-other-port",
            get(|| async { redirect("http://music.example:1/secret") }),
        )
        .route("/big", get(|| async { "x".repeat(64 * 1024) }))
        .route(
            "/secret",
            get(move || {
                h.fetch_add(1, Ordering::SeqCst);
                async { "the secret" }
            }),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = app.layer(axum::middleware::map_response(
        move |mut res: axum::response::Response| async move {
            if let Some(loc) = res.headers().get(header::LOCATION).cloned() {
                let fixed = loc.to_str().unwrap().replace("PORT", &port.to_string());
                res.headers_mut()
                    .insert(header::LOCATION, fixed.parse().unwrap());
            }
            res
        },
    ));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (port, hits)
}

/// DNS in which the music server's name and every other name answer with this machine.
fn house_dns() -> Arc<Stub> {
    let lo = Ipv4Addr::LOCALHOST.to_string();
    Stub::with(&[
        ("music.example", &[lo.as_str()]),
        ("elsewhere.example", &[lo.as_str()]),
    ])
}

#[test]
fn a_local_endpoint_is_one_scheme_host_and_port() {
    let ep = LocalEndpoint::parse("http://Music.Example:8095/base/").unwrap();
    assert_eq!(
        (ep.host(), ep.port(), ep.tls()),
        ("music.example", 8095, false)
    );
    assert_eq!(
        ep.http_url("/api/players?limit=5").unwrap(),
        "http://music.example:8095/base/api/players?limit=5"
    );
    assert_eq!(
        ep.websocket_url("/ws").unwrap(),
        "ws://music.example:8095/base/ws"
    );
    assert_eq!(ep.http_url("").unwrap(), "http://music.example:8095/base");

    let tls = LocalEndpoint::parse("wss://music.example").unwrap();
    assert_eq!((tls.port(), tls.tls()), (443, true));
    assert_eq!(tls.http_url("/x").unwrap(), "https://music.example:443/x");

    // Private and loopback addresses are what this exists for, IPv6 included.
    let private_v4 = Ipv4Addr::new(10, 0, 0, 5);
    let ula = Ipv6Addr::new(0xfd12, 0x3456, 0, 0, 0, 0, 0, 1);
    for url in [
        format!("http://{private_v4}:8095"),
        format!("http://[{ula}]:8123/"),
        format!("ws://{}:8095", Ipv4Addr::LOCALHOST),
        // Loopback over IPv6, and an IPv4-compatible form of a private address.
        "http://[::1]:8095".to_string(),
        format!("http://[::{:x}:{:x}]", 0x0a00, 0x0005),
    ] {
        LocalEndpoint::parse(&url).unwrap_or_else(|e| panic!("{url}: {e}"));
    }
    let v6 = LocalEndpoint::parse(&format!("http://[{ula}]:8123")).unwrap();
    assert_eq!(v6.http_url("/a").unwrap(), format!("http://[{ula}]:8123/a"));
}

#[test]
fn a_bad_or_dangerous_local_address_is_refused() {
    let metadata = Ipv4Addr::new(169, 254, 169, 254);
    let link_local_v6 = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
    let mapped_metadata = metadata.to_ipv6_mapped();
    for url in [
        "ftp://music.example".to_string(),
        "file:///etc/passwd".into(),
        "music.example:8095".into(),
        "http://user:pass@music.example".into(),
        "http://music.example/?token=x".into(),
        "http://music.example/#x".into(),
        "http://music.example/a b".into(),
        "http://".into(),
        format!("http://{metadata}"),
        format!("http://[{link_local_v6}]:80"),
        format!("http://[{mapped_metadata}]"),
        format!("http://{}", Ipv4Addr::UNSPECIFIED),
        format!("http://{}", Ipv4Addr::BROADCAST),
        format!("http://{}", Ipv4Addr::new(224, 0, 0, 1)),
        format!("http://[{}]", Ipv6Addr::UNSPECIFIED),
        format!("http://{}", Ipv4Addr::new(0, 1, 2, 3)),
        // IPv6 forms that carry a metadata address: NAT64 and 6to4.
        "http://[64:ff9b::a9fe:a9fe]".to_string(),
        "http://[2002:a9fe:a9fe::1]".to_string(),
        // IPv4-compatible (::/96) and local-use NAT64 (64:ff9b:1::/48).
        "http://[::a9fe:a9fe]".to_string(),
        "http://[64:ff9b:1::a9fe:a9fe]".to_string(),
        "http://[64:ff9b:1::1]".to_string(),
    ] {
        assert!(LocalEndpoint::parse(&url).is_err(), "{url} must be refused");
    }
}

#[test]
fn a_path_cannot_leave_the_bound_address() {
    let ep = LocalEndpoint::parse("http://music.example:8095").unwrap();
    for path in [
        "//elsewhere.example/x",
        "http://elsewhere.example/x",
        "api/players",
        "@elsewhere.example",
        "/a b",
        "/a\\b",
        "/a#b",
        "/a\nb",
    ] {
        assert!(ep.http_url(path).is_err(), "{path:?} must be refused");
    }
    assert!(ep.admits("http://music.example:8095/anything"));
    assert!(ep.admits("http://music.example:8095/api?limit=5"));
    assert!(ep.admits("ws://MUSIC.example:8095/ws"));
    assert!(!ep.admits("http://music.example:8096/"));
    assert!(!ep.admits("http://music.example/"));
    assert!(!ep.admits("https://music.example:8095/"));
    assert!(!ep.admits("http://elsewhere.example:8095/"));
    assert!(!ep.admits("http://user@music.example:8095/"));
}

#[tokio::test]
async fn a_local_endpoint_answers_with_the_hosts_headers() {
    let (port, _) = house_server().await;
    let ep = LocalEndpoint::parse(&format!("http://music.example:{port}")).unwrap();
    let auth = [(
        header::AUTHORIZATION,
        axum::http::HeaderValue::from_static("Bearer invented-token"),
    )];
    let res = ep
        .get(house_dns(), "/api/players", &auth, LocalEndpoint::MAX_BODY)
        .await
        .unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(res.body, "players; auth=Bearer invented-token");

    // An IP literal works the same, without a lookup.
    let lit = LocalEndpoint::parse(&format!("http://{}:{port}", Ipv4Addr::LOCALHOST)).unwrap();
    let res = lit
        .get(
            Arc::new(egress::SystemResolver),
            "/api/players",
            &[],
            LocalEndpoint::MAX_BODY,
        )
        .await
        .unwrap();
    assert_eq!(res.body, "players; auth=");

    // A caller can't change the Host header.
    let host = [(
        header::HOST,
        axum::http::HeaderValue::from_static("elsewhere.example"),
    )];
    assert!(
        ep.get(house_dns(), "/api/players", &host, 1024)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn redirects_stay_on_the_bound_address() {
    let (port, hits) = house_server().await;
    let ep = LocalEndpoint::parse(&format!("http://music.example:{port}")).unwrap();
    let dns = house_dns();
    let res = ep.get(dns.clone(), "/moved", &[], 1024).await.unwrap();
    assert_eq!(res.body, "players; auth=");
    // A query rides along on the bound address.
    let res = ep
        .get(dns.clone(), "/api/players?limit=5", &[], 1024)
        .await
        .unwrap();
    assert_eq!(res.status, 200);

    for path in ["/to-other-host", "/to-other-port"] {
        let err = ep.get(dns.clone(), path, &[], 1024).await.unwrap_err();
        assert!(matches!(err, Refused::OffEndpoint(_)), "{path}: {err:?}");
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "nothing off the endpoint was reached"
    );

    // Errors name only where a redirect pointed, never its path or query.
    let err = ep
        .get(dns.clone(), "/to-other-host", &[], 1024)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("elsewhere.example") && !err.contains("secret"),
        "{err}"
    );
    let err = ep.http_url("/a b?token=invented").unwrap_err().to_string();
    assert!(!err.contains("invented"), "{err}");

    // A refused address never shows its user name, password, path or query either, even when
    // it fails before the credentials check.
    for bad in [
        "http://user:invented-pass@hub.example/a b",
        "http://user:invented-pass@hub.example/?q=invented",
        "http://hub.example/private path?token=invented",
        "nonsense invented-pass",
    ] {
        let err = LocalEndpoint::parse(bad).unwrap_err().to_string();
        assert!(
            !err.contains("invented") && !err.contains("user") && !err.contains("path"),
            "{bad}: {err}"
        );
    }
}

#[tokio::test]
async fn the_name_is_checked_again_before_every_connection() {
    let (port, _) = house_server().await;
    let ep = LocalEndpoint::parse(&format!("http://music.example:{port}")).unwrap();
    let dns = house_dns();
    ep.get(dns.clone(), "/moved", &[], 1024).await.unwrap();
    // One lookup for the request and one more for the redirect's connection.
    assert_eq!(dns.asked(), ["music.example", "music.example"]);

    // A name that resolves to an address Den Dash never contacts is refused at connect time.
    let metadata = Ipv4Addr::new(169, 254, 169, 254).to_string();
    let rebound = Stub::with(&[("music.example", &[metadata.as_str()])]);
    let err = ep
        .get(rebound, "/api/players", &[], 1024)
        .await
        .unwrap_err();
    assert!(matches!(err, Refused::NeverContacted(..)), "{err:?}");
}

#[tokio::test]
async fn a_local_response_is_capped() {
    let (port, _) = house_server().await;
    let ep = LocalEndpoint::parse(&format!("http://music.example:{port}")).unwrap();
    let err = ep.get(house_dns(), "/big", &[], 1024).await.unwrap_err();
    assert_eq!(err, Refused::BodyTooLarge);
}

#[test]
fn local_endpoints_poll_faster_than_public_ones_but_not_freely() {
    assert_eq!(egress::LOCAL_MIN_POLL_SECS, 15);
}

#[tokio::test]
async fn refused_public_urls_never_show_userinfo_path_or_query() {
    let (port, _) = server().await;
    for url in [
        "https://approved.example/a b?token=invented-token".to_string(),
        "https:///path?token=invented-token".to_string(),
        "approved.example/path?token=invented-token".to_string(),
        format!("http://approved.example:{port}/to-relative"),
    ] {
        let err = egress::get(&policy(), local_dns(), &url).await.unwrap_err();
        assert!(matches!(err, Refused::BadUrl(_)), "{url}: {err:?}");
        let text = err.to_string();
        assert!(
            !text.contains("invented") && !text.contains("/path") && !text.contains("next"),
            "{url}: {text}"
        );
    }
}

#[tokio::test]
async fn extra_headers_stay_with_the_host_they_were_meant_for() {
    let (port, _) = server().await;
    let token = [("x-token".to_string(), "sample-token".to_string())];
    let mut got = Vec::new();
    for path in ["/auth", "/to-same-auth", "/to-other-auth"] {
        let url = format!("http://approved.example:{port}{path}");
        let res = egress::get_with(&policy(), local_dns(), &url, &token)
            .await
            .unwrap();
        got.push(String::from_utf8_lossy(&res.body).to_string());
    }
    // Redirected to another approved host, the token is not sent there.
    assert_eq!(got, ["sample-token", "sample-token", "none"]);
}

#[test]
fn an_mqtt_broker_is_a_host_and_port_with_its_own_defaults() {
    let plain = LocalEndpoint::parse("mqtt://Broker.Example").unwrap();
    assert_eq!(
        (plain.host(), plain.port(), plain.tls(), plain.is_mqtt()),
        ("broker.example", 1883, false, true)
    );
    let tls = LocalEndpoint::parse("mqtts://broker.example").unwrap();
    assert_eq!((tls.port(), tls.tls()), (8883, true));
    let private = std::net::Ipv4Addr::new(10, 0, 0, 7);
    assert!(LocalEndpoint::parse(&format!("mqtt://{private}:1884")).is_ok());

    // No path, user name, query or fragment; the never-contacted addresses stay refused.
    let metadata = std::net::Ipv4Addr::new(169, 254, 169, 254);
    for bad in [
        "mqtt://broker.example/topic".to_string(),
        "mqtt://user:pass@broker.example".into(),
        "mqtt://broker.example?x=1".into(),
        "mqtt://broker.example#x".into(),
        format!("mqtt://{metadata}"),
        "mqtp://broker.example".into(),
    ] {
        assert!(LocalEndpoint::parse(&bad).is_err(), "{bad}");
    }

    // A broker makes no web addresses, and admits only its own scheme family, host and port.
    assert!(plain.http_url("/").is_err() && plain.websocket_url("/ws").is_err());
    assert!(plain.admits("mqtt://broker.example:1883"));
    assert!(!plain.admits("http://broker.example:1883/"));
    assert!(!plain.admits("mqtts://broker.example:1883"));
    assert!(!plain.admits("mqtt://broker.example:1884"));
    // And a web endpoint never admits an MQTT address on the same host and port.
    let web = LocalEndpoint::parse("http://broker.example:1883").unwrap();
    assert!(!web.is_mqtt() && !web.admits("mqtt://broker.example:1883"));
}
