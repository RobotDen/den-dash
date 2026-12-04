//! Outbound HTTP for plugins, held to an approved-host list (D4, section 5: a component talks to
//! the network hosts it declared and nothing else).
//!
//! The sandbox test showed the list holding for direct requests. This module closes the two cases
//! it left open:
//!
//! - **Redirects.** A redirect is followed only to another approved host, and every hop goes
//!   through every check again (scheme, approval, address). A redirect never widens the list.
//! - **Names that resolve to private addresses.** An approved name is resolved by the host, and
//!   every address it returns must be public: loopback, private, link-local, carrier-grade NAT,
//!   unique-local, documentation, multicast and other special ranges are refused, as are IPv4
//!   addresses embedded in IPv6 forms. The connection then goes to the address that was checked,
//!   not to a fresh lookup, so the answer can't change between the check and the connect (DNS
//!   rebinding).
//!
//! Requests are `GET` only for now, over HTTPS (TLS with the system's certificate store, the
//! approved name as the server name), with a time limit and a response size cap. A component
//! reaches this through the host in milestone 1; the policy is the same.

use http_body_util::{BodyExt, Empty, Limited};
use hyper::body::Bytes;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Policy {
    /// Host names a plugin may reach, matched exactly (case-insensitively, ignoring a trailing
    /// dot). No wildcards; an IP address is never approved by a name.
    pub approved: Vec<String>,
    pub max_redirects: usize,
    pub max_body: usize,
    pub timeout: Duration,
    /// Test builds only: accept `http://`, for a plain local server. Absent from every other build.
    #[cfg(test)]
    pub(crate) allow_plain_http: bool,
    /// Test builds only: addresses exempt from the public-address rule, for a local server.
    #[cfg(test)]
    pub(crate) exempt_addresses: Vec<IpAddr>,
}

impl Policy {
    pub fn new(approved: &[&str]) -> Self {
        Self {
            approved: approved.iter().map(|h| normalize(h)).collect(),
            max_redirects: 5,
            max_body: 1024 * 1024,
            timeout: Duration::from_secs(10),
            #[cfg(test)]
            allow_plain_http: false,
            #[cfg(test)]
            exempt_addresses: vec![],
        }
    }

    fn plain_http_allowed(&self) -> bool {
        #[cfg(test)]
        return self.allow_plain_http;
        #[cfg(not(test))]
        false
    }

    fn exempt(&self, _ip: IpAddr) -> bool {
        #[cfg(test)]
        return self.exempt_addresses.contains(&_ip);
        #[cfg(not(test))]
        false
    }

    fn approves(&self, host: &str) -> bool {
        let host = normalize(host);
        host.parse::<IpAddr>().is_err() && !host.starts_with('[') && self.approved.contains(&host)
    }
}

fn normalize(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Looks up a host's addresses. The host resolves names itself so it can check the answer.
pub trait Resolve: Send + Sync {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>>;
}

/// The operating system's resolver.
pub struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        use std::net::ToSocketAddrs;
        Ok((host, port).to_socket_addrs()?.collect())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    BadUrl(String),
    /// Not https (or, in tests, http).
    Scheme(String),
    /// The URL carries a user name or password.
    Credentials,
    NotApproved(String),
    /// An approved name resolved to an address that isn't public.
    PrivateAddress(String, IpAddr),
    Resolve(String),
    TooManyRedirects,
    BodyTooLarge,
    Timeout,
    Connection(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::BadUrl(u) => write!(f, "not a usable URL: {u}"),
            Refused::Scheme(s) => write!(f, "only https is allowed, not {s}"),
            Refused::Credentials => write!(f, "URLs with credentials are refused"),
            Refused::NotApproved(h) => write!(f, "{h} is not an approved host"),
            Refused::PrivateAddress(h, ip) => {
                write!(f, "{h} resolves to {ip}, which is not public")
            }
            Refused::Resolve(e) => write!(f, "could not resolve: {e}"),
            Refused::TooManyRedirects => write!(f, "too many redirects"),
            Refused::BodyTooLarge => write!(f, "the response is larger than the cap"),
            Refused::Timeout => write!(f, "the request took too long"),
            Refused::Connection(e) => write!(f, "connection failed: {e}"),
        }
    }
}

impl std::error::Error for Refused {}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Bytes,
    /// The URL that answered, after any redirects.
    pub url: String,
}

/// `GET` a URL under the policy.
pub async fn get(
    policy: &Policy,
    resolver: Arc<dyn Resolve>,
    url: &str,
) -> Result<Response, Refused> {
    tokio::time::timeout(policy.timeout, follow(policy, resolver, url))
        .await
        .unwrap_or(Err(Refused::Timeout))
}

async fn follow(
    policy: &Policy,
    resolver: Arc<dyn Resolve>,
    url: &str,
) -> Result<Response, Refused> {
    let mut url = url.to_string();
    for _ in 0..=policy.max_redirects {
        let target = Target::check(policy, &url)?;
        let addr = vet(policy, resolver.clone(), &target).await?;
        let (status, location, body) = fetch(policy, &target, addr).await?;
        match location {
            Some(next) if (300..400).contains(&status) => url = target.join(&next)?,
            _ => {
                return Ok(Response { status, body, url });
            }
        }
    }
    Err(Refused::TooManyRedirects)
}

struct Target {
    https: bool,
    hostname: String,
    port: u16,
    path: String,
}

impl Target {
    fn check(policy: &Policy, url: &str) -> Result<Self, Refused> {
        let uri: hyper::Uri = url.parse().map_err(|_| Refused::BadUrl(url.into()))?;
        let https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") if policy.plain_http_allowed() => false,
            Some(s) => return Err(Refused::Scheme(s.into())),
            None => return Err(Refused::BadUrl(url.into())),
        };
        let authority = uri.authority().ok_or_else(|| Refused::BadUrl(url.into()))?;
        if authority.as_str().contains('@') {
            return Err(Refused::Credentials);
        }
        let host = authority.host().to_string();
        if !policy.approves(&host) {
            return Err(Refused::NotApproved(host));
        }
        Ok(Self {
            https,
            port: authority.port_u16().unwrap_or(if https { 443 } else { 80 }),
            path: uri
                .path_and_query()
                .map(|p| p.as_str().to_string())
                .unwrap_or_else(|| "/".into()),
            hostname: normalize(&host),
        })
    }

    /// Resolve a redirect's Location against this target. Absolute URLs and absolute paths are
    /// accepted; anything else is refused rather than guessed at.
    fn join(&self, location: &str) -> Result<String, Refused> {
        if location.starts_with("//") {
            let scheme = if self.https { "https" } else { "http" };
            Ok(format!("{scheme}:{location}"))
        } else if location.starts_with('/') {
            let scheme = if self.https { "https" } else { "http" };
            Ok(format!(
                "{scheme}://{}:{}{location}",
                self.hostname, self.port
            ))
        } else if location.contains("://") {
            Ok(location.to_string())
        } else {
            Err(Refused::BadUrl(location.into()))
        }
    }
}

/// Resolve the target and pick an address, refusing the whole answer if any address isn't public.
async fn vet(
    policy: &Policy,
    resolver: Arc<dyn Resolve>,
    t: &Target,
) -> Result<SocketAddr, Refused> {
    let (host, port) = (t.hostname.clone(), t.port);
    let addrs = tokio::task::spawn_blocking(move || resolver.resolve(&host, port))
        .await
        .map_err(|e| Refused::Resolve(e.to_string()))?
        .map_err(|e| Refused::Resolve(e.to_string()))?;
    if addrs.is_empty() {
        return Err(Refused::Resolve(format!("{} has no addresses", t.hostname)));
    }
    for a in &addrs {
        if !is_public(a.ip()) && !policy.exempt(a.ip()) {
            return Err(Refused::PrivateAddress(t.hostname.clone(), a.ip()));
        }
    }
    Ok(addrs[0])
}

/// Whether an address is on the public internet. Everything else is refused: a plugin must not
/// reach the home network, the machine itself or cloud metadata services.
///
/// IPv6 is an allow-list: only global unicast (2000::/3) counts, minus the special-purpose blocks
/// inside it (IANA's IPv6 special-purpose registry), and forms that embed an IPv4 address are
/// judged by that address. IPv4 refuses every special-purpose block that isn't globally reachable.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = v6.segments();
            let embedded = |a: u16, b: u16| Ipv4Addr::from(((a as u32) << 16) | b as u32);
            // The well-known NAT64 prefix (64:ff9b::/96) carries a public IPv4 address. The
            // local-use NAT64 prefix (64:ff9b:1::/48) is not global and falls to the rule below.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_public_v4(embedded(s[6], s[7]));
            }
            // 6to4 (2002::/16) carries an IPv4 address.
            if s[0] == 0x2002 {
                return is_public_v4(embedded(s[1], s[2]));
            }
            let global_unicast = (s[0] & 0xe000) == 0x2000; // 2000::/3
            let special = (s[0] == 0x2001 && s[1] < 0x0200) // 2001::/23, IETF protocol assignments
                || (s[0] == 0x2001 && s[1] == 0x0db8) // 2001:db8::/32, documentation
                || (s[0] & 0xfff0) == 0x3ff0; // 3fff::/20, documentation
            global_unicast && !special
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || o[0] == 0 // "this network"
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // carrier-grade NAT, 100.64.0.0/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 192 && o[1] == 88 && o[2] == 99) // deprecated 6to4 relay anycast
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking, 198.18.0.0/15
        || o[0] >= 240) // reserved
}

async fn fetch(
    policy: &Policy,
    t: &Target,
    addr: SocketAddr,
) -> Result<(u16, Option<String>, Bytes), Refused> {
    let conn = |e: &dyn std::fmt::Display| Refused::Connection(e.to_string());
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| conn(&e))?;
    let host_header = if (t.https && t.port == 443) || (!t.https && t.port == 80) {
        t.hostname.clone()
    } else {
        format!("{}:{}", t.hostname, t.port)
    };
    let req = hyper::Request::get(t.path.as_str())
        .header(hyper::header::HOST, host_header)
        .header(hyper::header::USER_AGENT, "den-dash")
        .body(Empty::<Bytes>::new())
        .map_err(|e| conn(&e))?;
    let res = if t.https {
        let tls = tls_connector()?;
        let name =
            rustls::pki_types::ServerName::try_from(t.hostname.clone()).map_err(|e| conn(&e))?;
        let stream = tls.connect(name, tcp).await.map_err(|e| conn(&e))?;
        send(hyper_util::rt::TokioIo::new(stream), req).await?
    } else {
        send(hyper_util::rt::TokioIo::new(tcp), req).await?
    };
    let status = res.status().as_u16();
    let location = res
        .headers()
        .get(hyper::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = Limited::new(res.into_body(), policy.max_body)
        .collect()
        .await
        .map_err(|e| {
            if e.downcast_ref::<http_body_util::LengthLimitError>()
                .is_some()
            {
                Refused::BodyTooLarge
            } else {
                Refused::Connection(e.to_string())
            }
        })?
        .to_bytes();
    Ok((status, location, body))
}

async fn send<S>(
    io: hyper_util::rt::TokioIo<S>,
    req: hyper::Request<Empty<Bytes>>,
) -> Result<hyper::Response<hyper::body::Incoming>, Refused>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| Refused::Connection(e.to_string()))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender
        .send_request(req)
        .await
        .map_err(|e| Refused::Connection(e.to_string()))
}

fn tls_connector() -> Result<tokio_rustls::TlsConnector, Refused> {
    client_config()
        .map(tokio_rustls::TlsConnector::from)
        .map_err(Refused::Connection)
}

/// The TLS client configuration for outbound connections: the system's certificates and the ring
/// provider. Shared with the pack installer's Git fetch.
pub(crate) fn client_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static CONFIG: std::sync::OnceLock<Result<Arc<rustls::ClientConfig>, String>> =
        std::sync::OnceLock::new();
    let config = CONFIG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        let found = rustls_native_certs::load_native_certs();
        for cert in found.certs {
            let _ = roots.add(cert);
        }
        if roots.is_empty() {
            return Err("no trusted certificates found on this machine".to_string());
        }
        // The ring provider builds everywhere the release does (no cmake, musl cross builds).
        // rustls deprecates it for lacking post-quantum key exchange; moving to aws-lc-rs waits
        // until the release build is shown to handle that crate.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
            .map_err(|e| e.to_string())
    });
    config.clone()
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn special_addresses_are_not_public() {
        for a in [
            "127.0.0.1",       // privacy-scan: allow-private-ip
            "10.1.2.3",        // privacy-scan: allow-private-ip
            "172.31.250.9",    // privacy-scan: allow-private-ip
            "192.168.1.10",    // privacy-scan: allow-private-ip
            "169.254.169.254", // privacy-scan: allow-private-ip
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "192.0.2.10",
            "198.51.100.7",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",      // privacy-scan: allow-private-ip
            "fd12:3456::1", // privacy-scan: allow-private-ip
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1", // privacy-scan: allow-private-ip
            "::ffff:10.0.0.1",  // privacy-scan: allow-private-ip
            "64:ff9b::a00:1",
            "2002:c0a8:0101::1",
            "64:ff9b:1::a00:1", // local-use NAT64
            "100::1",           // discard-only
            "2001:2::1",        // benchmarking
            "2001:20::1",       // ORCHIDv2
            "3fff::1",          // documentation
            "fec0::1",          // deprecated site-local
            "4000::1",          // outside global unicast
            "192.88.99.1",
        ] {
            assert!(
                !is_public(a.parse().unwrap()),
                "{a} must not count as public"
            );
        }
        // Carrier-grade NAT (100.64.0.0/10), both ends of the range, and just past it.
        for cgnat in [
            Ipv4Addr::new(100, 64, 0, 1),
            Ipv4Addr::new(100, 127, 255, 254),
        ] {
            assert!(
                !is_public(IpAddr::V4(cgnat)),
                "{cgnat} must not count as public"
            );
        }
        assert!(is_public(IpAddr::V4(Ipv4Addr::new(100, 128, 0, 1))));
        for a in [
            "8.8.8.8",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert!(is_public(a.parse().unwrap()), "{a} is public");
        }
    }

    #[test]
    fn approval_is_by_exact_name() {
        let p = Policy::new(&["api.example.com"]);
        assert!(p.approves("api.example.com"));
        assert!(p.approves("API.Example.com."));
        assert!(!p.approves("example.com"));
        assert!(!p.approves("evil.api.example.com"));
        assert!(!p.approves("api.example.com.evil.example"));
        assert!(!p.approves("192.0.2.1"));
    }
}

#[cfg(test)]
mod tests;
