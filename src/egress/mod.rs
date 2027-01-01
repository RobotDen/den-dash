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
//! Requests are `GET` only, over HTTPS (TLS with the system's certificate store, the
//! approved name as the server name), with a time limit and a response size cap. A component
//! reaches this through the host in milestone 1; the policy is the same.
//!
//! **The one exception: an admin-bound local endpoint.** A service on the house network (a music
//! server, a home-automation hub, a photo library) usually sits at a private address. An admin
//! binds its address in a `local_url` setting, and [`LocalEndpoint`] lets the host reach exactly
//! that scheme, host and port, private or not, and nothing else: no redirects off it, and the name
//! is resolved and checked again before every connection. Plain `http`/`ws` are allowed only
//! there. Everything else, pack fetches included, stays public-only https. The one request with a
//! body, an assistant's conversation turn ([`LocalEndpoint::post_stream`]), goes only to such an
//! address and follows no redirect.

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
    /// A local endpoint redirected (or a caller pointed) somewhere other than the bound address.
    OffEndpoint(String),
    /// An address Den Dash never contacts, even when an admin binds it: unspecified, multicast,
    /// broadcast or link-local (which includes cloud metadata services).
    NeverContacted(String, IpAddr),
    BodyTooLarge,
    Timeout,
    /// Nothing listens there: the host answered and turned the connection away.
    ConnectionRefused,
    /// The TLS handshake failed on the server's certificate: self-signed, expired, for another
    /// name, or from an authority this machine doesn't trust. Never skipped.
    Certificate,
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
            Refused::OffEndpoint(h) => write!(f, "{h} is not the bound local address"),
            Refused::NeverContacted(h, ip) => {
                write!(f, "{h} is {ip}, an address Den Dash never contacts")
            }
            Refused::BodyTooLarge => write!(f, "the response is larger than the cap"),
            Refused::Timeout => write!(f, "the request took too long"),
            Refused::ConnectionRefused => write!(f, "the connection was refused"),
            Refused::Certificate => write!(f, "the server's certificate is not trusted"),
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
    get_with(policy, resolver, url, &[]).await
}

/// `GET` a URL under the policy, with extra request headers (a token, say). The headers go only
/// to the host the request started at: a redirect to any other approved host drops them.
pub async fn get_with(
    policy: &Policy,
    resolver: Arc<dyn Resolve>,
    url: &str,
    headers: &[(String, String)],
) -> Result<Response, Refused> {
    tokio::time::timeout(policy.timeout, follow(policy, resolver, url, headers))
        .await
        .unwrap_or(Err(Refused::Timeout))
}

async fn follow(
    policy: &Policy,
    resolver: Arc<dyn Resolve>,
    url: &str,
    headers: &[(String, String)],
) -> Result<Response, Refused> {
    // Parsed once; a header that isn't valid is refused without echoing it (it may be a token).
    let mut parsed = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        let name = hyper::header::HeaderName::from_bytes(k.as_bytes())
            .map_err(|_| Refused::Connection("a request header name is not valid".into()))?;
        let value = hyper::header::HeaderValue::from_str(v)
            .map_err(|_| Refused::Connection("a request header value is not valid".into()))?;
        parsed.push((name, value));
    }
    let mut url = url.to_string();
    // Headers stay with the exact origin they were given for: scheme, host and port.
    let mut first_origin: Option<(bool, String, u16)> = None;
    for _ in 0..=policy.max_redirects {
        let target = Target::check(policy, &url)?;
        let here = (target.https, target.hostname.clone(), target.port);
        let first_origin = first_origin.get_or_insert_with(|| here.clone());
        let extra: &[(hyper::header::HeaderName, hyper::header::HeaderValue)] =
            if *first_origin == here { &parsed } else { &[] };
        let addr = vet(policy, resolver.clone(), &target).await?;
        let (status, location, body) = fetch(policy.max_body, &target, addr, extra).await?;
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
        let uri: hyper::Uri = url.parse().map_err(|_| Refused::BadUrl(origin(url)))?;
        let https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") if policy.plain_http_allowed() => false,
            Some(s) => return Err(Refused::Scheme(s.into())),
            None => return Err(Refused::BadUrl(origin(url))),
        };
        let authority = uri
            .authority()
            .ok_or_else(|| Refused::BadUrl(origin(url)))?;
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
                "{scheme}://{}{location}",
                authority(&self.hostname, self.port)
            ))
        } else if location.contains("://") {
            Ok(location.to_string())
        } else {
            Err(Refused::BadUrl("a redirect to a relative path".into()))
        }
    }
}

/// A host for a URL or a Host header: IPv6 literals in brackets.
fn bracketed(host: &str) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn authority(host: &str, port: u16) -> String {
    format!("{}:{port}", bracketed(host))
}

/// The shortest interval at which the host polls a `local_url` endpoint, in seconds. Public
/// endpoints poll no faster than once a minute; a service on the house network may be asked
/// more often.
pub const LOCAL_MIN_POLL_SECS: u64 = 15;

/// An admin-bound service on the house network: the one place the host may connect to a private
/// address. It is exactly one scheme, host and port, taken from a `local_url` setting, with an
/// optional base path. The admin chose it, so a pack can only choose paths under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEndpoint {
    tls: bool,
    /// An MQTT broker (`mqtt`/`mqtts`) rather than a web service (`http(s)`/`ws(s)`).
    mqtt: bool,
    /// A name or an IP literal (IPv6 without brackets), lower-case.
    hostname: String,
    port: u16,
    /// The bound path without a trailing slash; empty for the root.
    base_path: String,
}

impl LocalEndpoint {
    /// The largest response [`LocalEndpoint::get`] accepts unless the caller asks for less.
    pub const MAX_BODY: usize = 1024 * 1024;
    const TIMEOUT: Duration = Duration::from_secs(10);
    const MAX_REDIRECTS: usize = 5;

    /// Parse the address an admin bound: `http`, `https`, `ws` or `wss` (a web service) or
    /// `mqtt` or `mqtts` (an MQTT broker, no path), a host and an optional port and base path. No
    /// user name or password, query or fragment. An IP literal is checked here; a name is checked
    /// each time it is resolved.
    pub fn parse(url: &str) -> Result<Self, Refused> {
        let bad = || Refused::BadUrl(origin(url));
        if url.len() > 500 || url.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Err(bad());
        }
        let uri: hyper::Uri = url.parse().map_err(|_| bad())?;
        let (tls, mqtt) = match (uri.scheme_str(), local_scheme(uri.scheme_str())) {
            (_, Some(k)) => k,
            (Some(s), None) => return Err(Refused::Scheme(s.into())),
            (None, None) => return Err(bad()),
        };
        let authority = uri.authority().ok_or_else(bad)?;
        if authority.as_str().contains('@') {
            return Err(Refused::Credentials);
        }
        if uri.query().is_some() || url.contains('#') {
            return Err(bad());
        }
        let host = normalize(
            authority
                .host()
                .trim_start_matches('[')
                .trim_end_matches(']'),
        );
        if host.is_empty() {
            return Err(bad());
        }
        if let Ok(ip) = host.parse::<IpAddr>()
            && !contactable(ip)
        {
            return Err(Refused::NeverContacted(host, ip));
        }
        let base_path = uri.path().trim_end_matches('/').to_string();
        if mqtt && !base_path.is_empty() {
            // A broker is a host and a port; a path would mean nothing.
            return Err(bad());
        }
        Ok(Self {
            tls,
            mqtt,
            port: authority.port_u16().unwrap_or(default_port(tls, mqtt)),
            base_path,
            hostname: host,
        })
    }

    pub fn host(&self) -> &str {
        &self.hostname
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether connections use TLS (`https`/`wss`/`mqtts`).
    pub fn tls(&self) -> bool {
        self.tls
    }

    /// Whether this is an MQTT broker (`mqtt`/`mqtts`): no http or ws URLs are made for it.
    pub fn is_mqtt(&self) -> bool {
        self.mqtt
    }

    /// The `http(s)` URL for `path` under the bound address. `path` is empty or starts with one
    /// `/`, and may carry a query; it can't name another scheme or host.
    pub fn http_url(&self, path: &str) -> Result<String, Refused> {
        self.url(if self.tls { "https" } else { "http" }, path)
    }

    /// The `ws(s)` URL for `path` under the bound address, for a WebSocket transport.
    pub fn websocket_url(&self, path: &str) -> Result<String, Refused> {
        self.url(if self.tls { "wss" } else { "ws" }, path)
    }

    fn url(&self, scheme: &str, path: &str) -> Result<String, Refused> {
        if self.mqtt {
            let _ = scheme;
            return Err(Refused::BadUrl("an MQTT broker has no web address".into()));
        }
        let ok = (path.is_empty() || (path.starts_with('/') && !path.starts_with("//")))
            && path.len() <= 2000
            && !path
                .contains(|c: char| c.is_whitespace() || c.is_control() || c == '\\' || c == '#');
        if !ok {
            return Err(Refused::BadUrl(
                "a path that isn't under the bound address".into(),
            ));
        }
        Ok(format!(
            "{scheme}://{}{}{path}",
            authority(&self.hostname, self.port),
            self.base_path
        ))
    }

    /// Whether `url` points at the bound scheme, host and port (any path). `http` and `ws` are
    /// the same scheme here, as are `https` and `wss`; an MQTT broker admits only `mqtt(s)`.
    pub fn admits(&self, url: &str) -> bool {
        let Ok(uri) = url.parse::<hyper::Uri>() else {
            return false;
        };
        let Some((tls, mqtt)) = local_scheme(uri.scheme_str()) else {
            return false;
        };
        let Some(authority) = uri.authority() else {
            return false;
        };
        let host = normalize(
            authority
                .host()
                .trim_start_matches('[')
                .trim_end_matches(']'),
        );
        !authority.as_str().contains('@')
            && tls == self.tls
            && mqtt == self.mqtt
            && host == self.hostname
            && authority.port_u16().unwrap_or(default_port(tls, mqtt)) == self.port
    }

    /// Resolve the bound host now and check every address it returns. Call this before every
    /// connection and connect to the address it returns, so a name that later resolves
    /// elsewhere is checked again. Private, loopback and public addresses are all allowed; the
    /// ones Den Dash never contacts are refused.
    pub async fn resolve(&self, resolver: Arc<dyn Resolve>) -> Result<SocketAddr, Refused> {
        let (host, port) = (self.hostname.clone(), self.port);
        let addrs = tokio::task::spawn_blocking(move || resolver.resolve(&host, port))
            .await
            .map_err(|e| Refused::Resolve(e.to_string()))?
            .map_err(|e| Refused::Resolve(e.to_string()))?;
        let first = *addrs
            .first()
            .ok_or_else(|| Refused::Resolve(format!("{} has no addresses", self.hostname)))?;
        if let Some(a) = addrs.iter().find(|a| !contactable(a.ip())) {
            return Err(Refused::NeverContacted(self.hostname.clone(), a.ip()));
        }
        Ok(first)
    }

    /// `GET` `path` under the bound address, with headers the host adds (an access token, say;
    /// they are marked sensitive and never logged). Redirects are followed only within the bound
    /// scheme, host and port. The response is capped at `max_body` bytes.
    pub async fn get(
        &self,
        resolver: Arc<dyn Resolve>,
        path: &str,
        headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
        max_body: usize,
    ) -> Result<Response, Refused> {
        if headers.iter().any(|(n, _)| *n == hyper::header::HOST) {
            return Err(Refused::BadUrl("a Host header".into()));
        }
        let url = self.http_url(path)?;
        tokio::time::timeout(Self::TIMEOUT, self.follow(resolver, url, headers, max_body))
            .await
            .unwrap_or(Err(Refused::Timeout))
    }

    /// `GET` an absolute URL the service itself handed out (an album cover, say), which must be on
    /// the bound scheme, host and port; otherwise as [`LocalEndpoint::get`].
    pub async fn get_url(
        &self,
        resolver: Arc<dyn Resolve>,
        url: &str,
        headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
        max_body: usize,
    ) -> Result<Response, Refused> {
        if headers.iter().any(|(n, _)| *n == hyper::header::HOST) {
            return Err(Refused::BadUrl("a Host header".into()));
        }
        if !self.admits(url) {
            return Err(Refused::OffEndpoint(origin(url)));
        }
        let url = url
            .replacen("ws://", "http://", 1)
            .replacen("wss://", "https://", 1);
        tokio::time::timeout(Self::TIMEOUT, self.follow(resolver, url, headers, max_body))
            .await
            .unwrap_or(Err(Refused::Timeout))
    }

    async fn follow(
        &self,
        resolver: Arc<dyn Resolve>,
        mut url: String,
        headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
        max_body: usize,
    ) -> Result<Response, Refused> {
        for _ in 0..=Self::MAX_REDIRECTS {
            if !self.admits(&url) {
                return Err(Refused::OffEndpoint(origin(&url)));
            }
            let uri: hyper::Uri = url.parse().map_err(|_| Refused::BadUrl(origin(&url)))?;
            let target = Target {
                https: self.tls,
                hostname: self.hostname.clone(),
                port: self.port,
                path: uri
                    .path_and_query()
                    .map(|p| p.as_str().to_string())
                    .unwrap_or_else(|| "/".into()),
            };
            let addr = self.resolve(resolver.clone()).await?;
            let (status, location, body) = fetch(max_body, &target, addr, headers).await?;
            match location {
                Some(next) if (300..400).contains(&status) => url = target.join(&next)?,
                _ => return Ok(Response { status, body, url }),
            }
        }
        Err(Refused::TooManyRedirects)
    }
}

/// A response read as it arrives (an assistant's streamed reply): the status, then the body chunk
/// by chunk, each within a time limit and all of it within a size cap.
pub struct Streaming {
    pub status: u16,
    body: hyper::body::Incoming,
    read: usize,
    max_body: usize,
}

impl Streaming {
    /// The next chunk of the body; `None` at its end. A chunk that takes longer than `idle` is
    /// `Timeout`; more than the cap in all is `BodyTooLarge`.
    pub async fn next(&mut self, idle: Duration) -> Option<Result<Bytes, Refused>> {
        loop {
            let frame = match tokio::time::timeout(idle, self.body.frame()).await {
                Err(_) => return Some(Err(Refused::Timeout)),
                Ok(None) => return None,
                Ok(Some(Err(e))) => return Some(Err(Refused::Connection(e.to_string()))),
                Ok(Some(Ok(f))) => f,
            };
            if let Ok(data) = frame.into_data() {
                self.read += data.len();
                if self.read > self.max_body {
                    return Some(Err(Refused::BodyTooLarge));
                }
                return Some(Ok(data));
            }
            // Trailers: nothing for the caller.
        }
    }
}

impl LocalEndpoint {
    /// `POST` a JSON body to `path` under the bound address and read the answer as it arrives
    /// ([`Streaming`]). Redirects are not followed: a request with a body goes to the bound
    /// address only, and a 3xx answer is returned as it is. `connect` limits the time to the
    /// response's head; the body's chunks have their own limit and a total cap.
    pub async fn post_stream(
        &self,
        resolver: Arc<dyn Resolve>,
        path: &str,
        headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
        body: Bytes,
        connect: Duration,
        max_body: usize,
    ) -> Result<Streaming, Refused> {
        if headers.iter().any(|(n, _)| *n == hyper::header::HOST) {
            return Err(Refused::BadUrl("a Host header".into()));
        }
        if self.mqtt {
            return Err(Refused::Scheme("mqtt".into()));
        }
        let url = self.http_url(path)?;
        if !self.admits(&url) {
            return Err(Refused::OffEndpoint(origin(&url)));
        }
        let uri: hyper::Uri = url.parse().map_err(|_| Refused::BadUrl(origin(&url)))?;
        let target = Target {
            https: self.tls,
            hostname: self.hostname.clone(),
            port: self.port,
            path: uri
                .path_and_query()
                .map(|p| p.as_str().to_string())
                .unwrap_or_else(|| "/".into()),
        };
        tokio::time::timeout(connect, async {
            let addr = self.resolve(resolver).await?;
            let res = open(&target, addr, hyper::Method::POST, headers, Some(body)).await?;
            Ok(Streaming {
                status: res.status().as_u16(),
                body: res.into_body(),
                read: 0,
                max_body,
            })
        })
        .await
        .unwrap_or(Err(Refused::Timeout))
    }
}

impl LocalEndpoint {
    /// `GET` `path` under the bound address and read the answer as it arrives (a clip's stream,
    /// D52): its status and headers, then the body chunk by chunk ([`Streaming`]). Redirects are not
    /// followed: a 3xx answer is returned as it is, so nothing is fetched from anywhere but the
    /// bound address. `connect` limits the time to the response's head.
    pub async fn get_stream(
        &self,
        resolver: Arc<dyn Resolve>,
        path: &str,
        headers: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
        connect: Duration,
        max_body: usize,
    ) -> Result<(hyper::HeaderMap, Streaming), Refused> {
        if headers.iter().any(|(n, _)| *n == hyper::header::HOST) {
            return Err(Refused::BadUrl("a Host header".into()));
        }
        if self.mqtt {
            return Err(Refused::Scheme("mqtt".into()));
        }
        let url = self.http_url(path)?;
        if !self.admits(&url) {
            return Err(Refused::OffEndpoint(origin(&url)));
        }
        let uri: hyper::Uri = url.parse().map_err(|_| Refused::BadUrl(origin(&url)))?;
        let target = Target {
            https: self.tls,
            hostname: self.hostname.clone(),
            port: self.port,
            path: uri
                .path_and_query()
                .map(|p| p.as_str().to_string())
                .unwrap_or_else(|| "/".into()),
        };
        tokio::time::timeout(connect, async {
            let addr = self.resolve(resolver).await?;
            let res = open(&target, addr, hyper::Method::GET, headers, None).await?;
            let (head, body) = res.into_parts();
            Ok((
                head.headers,
                Streaming {
                    status: head.status.as_u16(),
                    body,
                    read: 0,
                    max_body,
                },
            ))
        })
        .await
        .unwrap_or(Err(Refused::Timeout))
    }
}

/// Connect to the checked address and send one request, with a JSON body or none, returning the
/// response head. Like [`fetch`]'s connection, for requests whose answer is read as it arrives.
async fn open(
    t: &Target,
    addr: SocketAddr,
    method: hyper::Method,
    extra: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
    body: Option<Bytes>,
) -> Result<hyper::Response<hyper::body::Incoming>, Refused> {
    let conn = |e: &dyn std::fmt::Display| Refused::Connection(e.to_string());
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| connect_failure(&e))?;
    let host_header = if (t.https && t.port == 443) || (!t.https && t.port == 80) {
        bracketed(&t.hostname)
    } else {
        authority(&t.hostname, t.port)
    };
    let mut builder = hyper::Request::builder()
        .method(method)
        .uri(t.path.as_str())
        .header(hyper::header::HOST, host_header)
        .header(hyper::header::USER_AGENT, "den-dash");
    if body.is_some() {
        builder = builder.header(hyper::header::CONTENT_TYPE, "application/json");
    }
    let mut req = builder
        .body(http_body_util::Full::new(body.unwrap_or_default()))
        .map_err(|e| conn(&e))?;
    for (name, value) in extra {
        let mut value = value.clone();
        value.set_sensitive(true);
        req.headers_mut().insert(name.clone(), value);
    }
    if t.https {
        let tls = tls_connector()?;
        let name =
            rustls::pki_types::ServerName::try_from(t.hostname.clone()).map_err(|e| conn(&e))?;
        let stream = tls
            .connect(name, tcp)
            .await
            .map_err(|e| handshake_failure(&e))?;
        send(hyper_util::rt::TokioIo::new(stream), req).await
    } else {
        send(hyper_util::rt::TokioIo::new(tcp), req).await
    }
}

/// A local endpoint's scheme: (TLS, MQTT), or `None` for any other scheme.
fn local_scheme(s: Option<&str>) -> Option<(bool, bool)> {
    match s {
        Some("https" | "wss") => Some((true, false)),
        Some("http" | "ws") => Some((false, false)),
        Some("mqtts") => Some((true, true)),
        Some("mqtt") => Some((false, true)),
        _ => None,
    }
}

/// The default port for a local endpoint's scheme.
fn default_port(tls: bool, mqtt: bool) -> u16 {
    match (tls, mqtt) {
        (true, false) => 443,
        (false, false) => 80,
        (true, true) => 8883,
        (false, true) => 1883,
    }
}

/// Whether Den Dash may ever connect to `ip`, for a local endpoint. Private, loopback and public
/// addresses are fine; unspecified, multicast, broadcast and link-local ones (cloud metadata
/// services live there) are not, nor are IPv6 forms of them.
fn contactable(ip: IpAddr) -> bool {
    let v4 = |v4: Ipv4Addr| {
        !(v4.octets()[0] == 0 // "this network", 0.0.0.0/8
            || v4.is_multicast()
            || v4.is_broadcast()
            || v4.is_link_local())
    };
    match ip {
        IpAddr::V4(a) => v4(a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return v4(m);
            }
            let s = a.segments();
            let embedded = |hi: u16, lo: u16| Ipv4Addr::from(((hi as u32) << 16) | lo as u32);
            // Forms that carry an IPv4 address are judged by it, as is_public does: the
            // well-known NAT64 prefix (64:ff9b::/96) and 6to4 (2002::/16).
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return v4(embedded(s[6], s[7]));
            }
            if s[0] == 0x2002 {
                return v4(embedded(s[1], s[2]));
            }
            // Local-use NAT64 (64:ff9b:1::/48): where the IPv4 address sits depends on a prefix
            // length we can't know, so it is refused outright.
            if s[..3] == [0x64, 0xff9b, 1] {
                return false;
            }
            // IPv4-compatible (::/96, deprecated), apart from :: and ::1, which are judged below.
            if s[..6] == [0; 6] && !(s[6] == 0 && s[7] <= 1) {
                return v4(embedded(s[6], s[7]));
            }
            !(a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xffc0) == 0xfe80 // link-local, fe80::/10
                || s == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254]) // a cloud metadata service
        }
    }
}

/// Only the scheme, host and port of a URL, for an error message: never a user name, password,
/// path or query, where a token can ride.
fn origin(url: &str) -> String {
    url.parse::<hyper::Uri>()
        .ok()
        .and_then(|u| {
            Some(format!(
                "{}://{}",
                u.scheme_str()?,
                u.authority()?.as_str().rsplit('@').next()?
            ))
        })
        .unwrap_or_else(|| "an address".into())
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
    max_body: usize,
    t: &Target,
    addr: SocketAddr,
    extra: &[(hyper::header::HeaderName, hyper::header::HeaderValue)],
) -> Result<(u16, Option<String>, Bytes), Refused> {
    let conn = |e: &dyn std::fmt::Display| Refused::Connection(e.to_string());
    let tcp = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(|e| connect_failure(&e))?;
    let host_header = if (t.https && t.port == 443) || (!t.https && t.port == 80) {
        bracketed(&t.hostname)
    } else {
        authority(&t.hostname, t.port)
    };
    let mut req = hyper::Request::get(t.path.as_str())
        .header(hyper::header::HOST, host_header)
        .header(hyper::header::USER_AGENT, "den-dash")
        .body(Empty::<Bytes>::new())
        .map_err(|e| conn(&e))?;
    for (name, value) in extra {
        let mut value = value.clone();
        // Headers a caller adds carry tokens: keep them out of any debug output.
        value.set_sensitive(true);
        req.headers_mut().insert(name.clone(), value);
    }
    let res = if t.https {
        let tls = tls_connector()?;
        let name =
            rustls::pki_types::ServerName::try_from(t.hostname.clone()).map_err(|e| conn(&e))?;
        let stream = tls
            .connect(name, tcp)
            .await
            .map_err(|e| handshake_failure(&e))?;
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
    let body = Limited::new(res.into_body(), max_body)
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

async fn send<S, B>(
    io: hyper_util::rt::TokioIo<S>,
    req: hyper::Request<B>,
) -> Result<hyper::Response<hyper::body::Incoming>, Refused>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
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

/// A TCP connect that failed, by what a person can do about it: nothing listening there, or
/// anything else (no route, reset, ...).
pub(crate) fn connect_failure(e: &std::io::Error) -> Refused {
    if e.kind() == std::io::ErrorKind::ConnectionRefused {
        Refused::ConnectionRefused
    } else {
        Refused::Connection(e.to_string())
    }
}

/// A TLS handshake that failed: on the server's certificate, or otherwise. Only what the error
/// is, never what it says (it can name the host).
pub(crate) fn handshake_failure(e: &std::io::Error) -> Refused {
    let certificate = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
        .is_some_and(|r| {
            matches!(
                r,
                rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented
            )
        });
    if certificate {
        Refused::Certificate
    } else {
        Refused::Connection(e.to_string())
    }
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
