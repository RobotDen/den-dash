//! The updater's one way out (ADR 0009, "Checking and downloading"): HTTPS to a list of hosts
//! compiled into the binary, and no others. A redirect is followed only to another host on the list,
//! only over HTTPS, at most five times. Each answer is read up to a cap. Names resolve through the
//! system resolver (no netlink), and an answer with any address that isn't public is refused.
//!
//! [`Source`] is what the fetch step reads through, so its logic is tested without a network.

use std::io::Read as _;
use std::time::Duration;

/// Where the updater may go: GitHub's releases list and attestations, its download links and where
/// it redirects them, and Sigstore's TUF repository. No setting changes it.
pub const HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "tuf-repo-cdn.sigstore.dev",
];
/// How long one request may take, all of it: small files.
const TIMEOUT: Duration = Duration::from_secs(120);
/// A large download's whole time (the tarball): about 20 MB at 200 kbit/s, and inside the fetch
/// unit's 30 minutes.
const LARGE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Above this cap a request is a large download.
const LARGE: usize = 4 * 1024 * 1024;
/// How long connecting may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most redirects followed for one request.
const MAX_REDIRECTS: usize = 5;

/// Whether the updater may fetch `url`: HTTPS, on the default port, to a host on [`HOSTS`], with no
/// user name or password in it.
pub fn allowed(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host(), Some(url::Host::Domain(h)) if HOSTS.contains(&h))
}

/// What a request gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
    /// 304: what was asked with `If-None-Match` hasn't changed.
    NotModified,
    /// 404.
    NotFound,
}

/// Why a request didn't give anything: the host, the network, or the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    /// Not a URL the updater may fetch.
    NotAllowed(String),
    /// More than the cap for this file.
    TooLarge,
    /// The network, the host, or an answer other than 200, 304 or 404.
    Failed(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::NotAllowed(u) => write!(f, "{u} isn't a host the updater may reach"),
            NetError::TooLarge => write!(f, "the answer was larger than expected"),
            NetError::Failed(w) => write!(f, "{w}"),
        }
    }
}

/// Something that fetches: the real network, or a test's files.
pub trait Source {
    /// GET `url`, at most `max` bytes, with `If-None-Match: etag` when given.
    fn get(&self, url: &str, max: usize, etag: Option<&str>) -> Result<Got, NetError>;
}

/// The network.
pub struct Https {
    client: reqwest::blocking::Client,
    #[cfg(feature = "updater-test-hooks")]
    test: Option<test_hooks::Test>,
}

impl Https {
    pub fn new() -> Result<Self, String> {
        #[cfg(feature = "updater-test-hooks")]
        let test = test_hooks::from_env()?;
        #[cfg(feature = "updater-test-hooks")]
        let tls = match &test {
            Some(t) => t.tls.clone(),
            None => crate::egress::client_config()?,
        };
        #[cfg(not(feature = "updater-test-hooks"))]
        let tls = crate::egress::client_config()?;
        // Redirects are followed in `get`, each one checked against the list first.
        let policy = reqwest::redirect::Policy::none();
        let client = reqwest::blocking::Client::builder()
            .dns_resolver(std::sync::Arc::new(crate::pack::install::PublicOnly))
            .tls_backend_preconfigured((*tls).clone())
            .https_only(true)
            .no_proxy()
            .redirect(policy)
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(concat!("den-dash-updater/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            client,
            #[cfg(feature = "updater-test-hooks")]
            test,
        })
    }

    /// One request for `url`, which is on the list.
    fn request(&self, url: &url::Url) -> reqwest::blocking::RequestBuilder {
        #[cfg(feature = "updater-test-hooks")]
        if let Some(t) = &self.test {
            return self
                .client
                .get(t.target(url))
                .header("X-Den-Dash-Host", url.host_str().unwrap_or_default());
        }
        self.client.get(url.clone())
    }
}

impl Source for Https {
    fn get(&self, url: &str, max: usize, etag: Option<&str>) -> Result<Got, NetError> {
        let mut at = url::Url::parse(url).map_err(|_| NetError::NotAllowed(url.into()))?;
        let mut hops = 0;
        let res = loop {
            if !allowed(&at) {
                return Err(NetError::NotAllowed(at.to_string()));
            }
            let mut req = self.request(&at);
            if max > LARGE {
                req = req.timeout(LARGE_TIMEOUT);
            }
            if let Some(e) = etag.filter(|_| hops == 0) {
                req = req.header(reqwest::header::IF_NONE_MATCH, e);
            }
            if at.host_str() == Some("api.github.com") {
                req = req.header(reqwest::header::ACCEPT, "application/vnd.github+json");
            }
            let res = req
                .send()
                .map_err(|e| NetError::Failed(crate::pack::install::chain_error(&e)))?;
            if !matches!(res.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                break res;
            }
            hops += 1;
            if hops > MAX_REDIRECTS {
                return Err(NetError::Failed("too many redirects".into()));
            }
            let location = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| NetError::Failed("a redirect to nowhere".into()))?;
            at = at
                .join(location)
                .map_err(|_| NetError::NotAllowed(location.into()))?;
        };
        match res.status().as_u16() {
            304 => return Ok(Got::NotModified),
            404 => return Ok(Got::NotFound),
            200 => {}
            s => return Err(NetError::Failed(format!("the server answered {s}"))),
        }
        if res.content_length().is_some_and(|l| l > max as u64) {
            return Err(NetError::TooLarge);
        }
        let etag = res
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= 200)
            .map(str::to_string);
        let mut bytes = Vec::new();
        res.take(max as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| NetError::Failed(e.to_string()))?;
        if bytes.len() > max {
            return Err(NetError::TooLarge);
        }
        Ok(Got::Body { bytes, etag })
    }
}

/// For the updater's CI harness only, and compiled only with the `updater-test-hooks` feature,
/// which no release build has (the release workflow checks its binaries for these names). Set in
/// the fetch unit through a drop-in:
/// - `DEN_DASH_UPDATE_TEST_ORIGIN`: `https://<loopback address>:<port>`. Every request, still
///   checked against [`HOSTS`] first (redirects too), goes there instead, path and query kept, with
///   the host it was for in `X-Den-Dash-Host`.
/// - `DEN_DASH_UPDATE_TEST_CA`: the PEM certificate that server's is issued by, the only one trusted.
/// - `DEN_DASH_UPDATE_TEST_TRUST`: a directory whose `root.json` and `trusted_root.json` stand in
///   for the compiled-in TUF root and Sigstore trusted root.
#[cfg(feature = "updater-test-hooks")]
pub(crate) mod test_hooks {
    use std::sync::Arc;

    pub(crate) struct Test {
        origin: url::Url,
        pub(crate) tls: Arc<rustls::ClientConfig>,
    }

    impl Test {
        pub(crate) fn target(&self, url: &url::Url) -> url::Url {
            let mut t = self.origin.clone();
            t.set_path(url.path());
            t.set_query(url.query());
            t
        }
    }

    pub(crate) fn from_env() -> Result<Option<Test>, String> {
        let Some(o) = std::env::var_os("DEN_DASH_UPDATE_TEST_ORIGIN") else {
            return Ok(None);
        };
        let origin = url::Url::parse(&o.to_string_lossy()).map_err(|e| e.to_string())?;
        let loopback = match origin.host() {
            Some(url::Host::Ipv4(a)) => a.is_loopback(),
            Some(url::Host::Ipv6(a)) => a.is_loopback(),
            _ => false,
        };
        if origin.scheme() != "https"
            || !loopback
            || origin.port().is_none()
            || origin.path() != "/"
        {
            return Err("DEN_DASH_UPDATE_TEST_ORIGIN is https://<loopback address>:<port>".into());
        }
        let ca = std::env::var_os("DEN_DASH_UPDATE_TEST_CA")
            .ok_or("DEN_DASH_UPDATE_TEST_ORIGIN needs DEN_DASH_UPDATE_TEST_CA")?;
        let pem = std::fs::read_to_string(&ca).map_err(|e| e.to_string())?;
        let der = crate::update::verify::pem_der(&pem, "CERTIFICATE")
            .ok_or("DEN_DASH_UPDATE_TEST_CA isn't a PEM certificate")?;
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(der))
            .map_err(|e| e.to_string())?;
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Some(Test {
            origin,
            tls: Arc::new(tls),
        }))
    }

    /// The harness's stand-in for a compiled-in trust file, when it gives one.
    pub(crate) fn trust(name: &str) -> Option<Vec<u8>> {
        let dir = std::env::var_os("DEN_DASH_UPDATE_TEST_TRUST")?;
        std::fs::read(std::path::Path::new(&dir).join(name)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_to_the_listed_hosts() {
        for ok in [
            "https://api.github.com/repos/RobotDen/den-dash/releases?per_page=20",
            "https://github.com/RobotDen/den-dash/releases/download/v0.1.0/SHA256SUMS",
            "https://objects.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com/x",
            "https://tuf-repo-cdn.sigstore.dev/16.root.json",
        ] {
            assert!(allowed(&url::Url::parse(ok).unwrap()), "{ok}");
        }
        for no in [
            "http://api.github.com/x",
            "https://api.github.com:8443/x",
            "https://user@api.github.com/x",
            "https://api.github.com.example/x",
            "https://evil.example/api.github.com",
            "https://gist.github.com/x",
            "https://140.82.112.5/x",
            "https://[::1]/x",
            "file:///etc/passwd",
            "https://tuf-repo-cdn.sigstore.dev.example/x",
        ] {
            assert!(!allowed(&url::Url::parse(no).unwrap()), "{no}");
        }
    }
}
