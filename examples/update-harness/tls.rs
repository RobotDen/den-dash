//! The fake release server's TLS certificate: a test CA (what the updater is told to trust with
//! `DEN_DASH_UPDATE_TEST_CA`, in a test build only) and a server certificate for loopback.

use super::keys::Key;
use std::net::{IpAddr, Ipv4Addr};

/// The CA's certificate (PEM), the server's certificate (PEM) and its key (PKCS#8 PEM).
pub struct Tls {
    pub ca_pem: String,
    pub server_pem: String,
    pub server_key_pem: String,
}

fn offset(t: i64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t).expect("a time in range")
}

/// A new test CA and a server certificate for 127.0.0.1 (and `localhost`), valid from `since` for
/// a day.
pub fn make(since: i64) -> Tls {
    let ca = Key::new();
    let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name.push(
        rcgen::DnType::CommonName,
        "den-dash updater harness test CA",
    );
    p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
    p.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
    p.not_before = offset(since);
    p.not_after = offset(since + 86_400);
    let ca_key = ca.rcgen();
    let ca_cert = p.self_signed(&ca_key).expect("the test CA");

    let server = Key::new();
    let mut p = rcgen::CertificateParams::new(vec!["localhost".to_string()]).expect("params");
    p.subject_alt_names
        .push(rcgen::SanType::IpAddress(IpAddr::V4(Ipv4Addr::new(
            127, 0, 0, 1,
        ))));
    p.distinguished_name = rcgen::DistinguishedName::new();
    p.distinguished_name
        .push(rcgen::DnType::CommonName, "den-dash updater harness");
    p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    p.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    p.not_before = offset(since);
    p.not_after = offset(since + 86_400);
    let server_cert = p
        .signed_by(&server.rcgen(), &ca_cert, &ca_key)
        .expect("the server certificate");
    Tls {
        ca_pem: ca_cert.pem(),
        server_pem: server_cert.pem(),
        server_key_pem: server.pkcs8_pem(),
    }
}
