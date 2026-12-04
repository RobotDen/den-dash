//! Proofs for the approved-host list (the sandbox test's open cases): redirects, and approved names
//! that resolve to private addresses. A stub resolver stands in for DNS and a local server for
//! the remote hosts, so nothing here touches the network. They live inside the crate because the
//! switches they need (plain HTTP, an exempt local address) exist only in test builds.

use super::{self as egress, Policy, Refused, Resolve};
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
