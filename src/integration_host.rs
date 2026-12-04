//! Running component integrations (D1, D3, D14): the host side of a sandboxed integration.
//!
//! A component integration never reaches the network, files or secrets itself. The host does:
//!
//! - **Fetch.** Every address in the settings its manifest's [\`poll\`] names is fetched through
//!   [\`crate::egress\`]: https only, that address's own host and nothing else (no redirect off it),
//!   public addresses only, with a size cap and a time limit. A secret named by [\`auth\`] goes in
//!   a request header, host-side. An address may itself be a secret (a calendar's private
//!   address), so neither addresses nor anything derived from them are logged or shown: a failed
//!   fetch is reported with a fixed message, naming the feed by setting and position.
//! - **Call.** The fetched bodies go to the component's \`render\` (JSON in, JSON out) with the op
//!   \`fetched\`, the binding's settings minus its secrets (unless the manifest lists them in
//!   \`expose_secrets\`), and the opaque \`state\` the component returned last time.
//! - **Check and cache.** Whatever \`data\` the component returns is checked against the
//!   capability's shape ([\`Data::parse\`]) and cached per binding. Cards read the cache and never
//!   wait on the sandbox. A failed poll keeps the last good data and marks it stale.
//!
//! [\`poll\`]: crate::pack::integration::Poll
//! [\`auth\`]: crate::pack::integration::Auth
//!
//! The contract a component sees (shared with the WebSocket transport and with actions):
//!
//! \`\`\`text
//! input:  { "op": "fetched", "now": RFC 3339, "settings": {...}, "state": <last state or null>,
//!           "responses": [ { "setting", "index", "status", "body" } | { "setting", "index", "error" } ] }
//! output: { "data"?: { "<capability id>": <its shape> }, "state"?: <opaque JSON>, "error"?: text }
//! \`\`\`

mod connections;

pub use connections::{MAX_CONNECTION_STATE_BYTES, MAX_MESSAGE_BYTES};

use crate::capability::{Binding, Capability, Data};
use crate::component::{self, Limits};
use crate::egress::{self, Policy, Refused, Resolve};
use crate::pack::{self, IntegrationEntry, IntegrationSource, Registry, SettingKind};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most one fetched address may return.
pub const MAX_FETCH_BYTES: usize = 8 * 1024 * 1024;
/// How long one fetch may take, redirects included.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
/// The most a component's input may hold, every fetched body together.
pub const MAX_INPUT_BYTES: usize = 24 * 1024 * 1024;
/// The most state a component may keep between calls.
pub const MAX_STATE_BYTES: usize = 256 * 1024;
/// How long to wait before polling again after a poll that failed to run at all.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The limits for an integration call: more room than a card's, since one call may parse several
/// megabytes of feeds.
pub fn limits() -> Limits {
    Limits {
        time: Duration::from_secs(5),
        memory: 256 * 1024 * 1024,
        output: 4 * 1024 * 1024,
        stack: 1024 * 1024,
    }
}

/// The shortest poll interval an integration may use: its manifest's, but never under
/// [\`pack::integration::MIN_POLL_SECS\`]. (The local-endpoint exception lowers this for
/// admin-bound local addresses.)
pub fn min_poll_secs(_entry: &IntegrationEntry) -> u64 {
    pack::integration::MIN_POLL_SECS
}

/// A fetched address: its status and body.
pub struct Fetched {
    pub status: u16,
    pub body: Vec<u8>,
}

type FetchFuture<'a> = Pin<Box<dyn Future<Output = Result<Fetched, String>> + Send + 'a>>;

/// How the host fetches. The server uses [\`Egress\`]; tests serve fixture feeds instead.
pub trait Fetch: Send + Sync {
    /// GET \`url\` with \`headers\`. An error is a fixed message that never contains the address.
    fn get<'a>(&'a self, url: &'a str, headers: &'a [(String, String)]) -> FetchFuture<'a>;
}

/// Fetching through the egress layer, held to [\`policy_for\`].
pub struct Egress {
    pub resolver: Arc<dyn Resolve>,
}

impl Fetch for Egress {
    fn get<'a>(&'a self, url: &'a str, headers: &'a [(String, String)]) -> FetchFuture<'a> {
        Box::pin(async move {
            let policy = policy_for(url)?;
            egress::get_with(&policy, self.resolver.clone(), url, headers)
                .await
                .map(|r| Fetched {
                    status: r.status,
                    body: r.body.to_vec(),
                })
                .map_err(|e| refused(&e))
        })
    }
}

/// The policy for one admin-given address: https, exactly that address's host (so redirects stay
/// on it), public addresses only, [\`MAX_FETCH_BYTES\`] and [\`FETCH_TIMEOUT\`]. An address whose
/// host is an IP address, in any spelling, is refused: an admin names a host.
pub fn policy_for(url: &str) -> Result<Policy, String> {
    let parsed = url::Url::parse(url).map_err(|_| "not a usable address".to_string())?;
    if parsed.scheme() != "https" {
        return Err("only https addresses are fetched".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("addresses with a user name or password are refused".into());
    }
    let host = match parsed.host() {
        Some(url::Host::Domain(h)) => h.to_string(),
        _ => return Err("the address must name a host, not an IP address".into()),
    };
    let mut p = Policy::new(&[host.as_str()]);
    p.max_body = MAX_FETCH_BYTES;
    p.timeout = FETCH_TIMEOUT;
    Ok(p)
}

/// A refusal as a fixed message: egress errors can carry the address, which may be a secret.
fn refused(e: &Refused) -> String {
    match e {
        Refused::BadUrl(_) => "not a usable address",
        Refused::Scheme(_) => "only https addresses are fetched",
        Refused::Credentials => "addresses with a user name or password are refused",
        Refused::NotApproved(_) => "it redirected to another host",
        Refused::PrivateAddress(..) => "its host is not on the public internet",
        Refused::Resolve(_) => "its host could not be found",
        Refused::TooManyRedirects => "too many redirects",
        Refused::BodyTooLarge => "the answer is larger than 8 MiB",
        Refused::Timeout => "it took too long to answer",
        Refused::Connection(_) => "could not connect",
        Refused::OffEndpoint(_) => "it redirected off the bound address",
        Refused::NeverContacted(..) => "its host is an address that is never contacted",
    }
    .to_string()
}

/// What a card gets from a component binding.
#[derive(Debug, Clone)]
pub struct Read {
    /// The last good data, if any.
    pub data: Option<Data>,
    /// When that data was fetched (RFC 3339).
    pub updated: Option<String>,
    /// Why the last poll failed, if it did: a fixed or component-made message, never an address.
    pub error: Option<String>,
}

struct Live {
    fingerprint: u64,
    next: Instant,
    state: Value,
    read: Read,
}

struct Runtime {
    host: component::Host,
    loaded: Mutex<HashMap<String, Arc<component::Loaded>>>,
}

/// The integrations host: holds every component binding's cache, polls the ones that are due and
/// keeps the connections of the ones that hold one.
pub struct Integrations {
    runtime: Option<Arc<Runtime>>,
    fetch: Arc<dyn Fetch>,
    live: Mutex<HashMap<String, Live>>,
    /// Resolves the admin-bound addresses connections dial.
    resolver: Arc<dyn Resolve>,
    socket_timing: crate::integration_socket::Timing,
    /// Held connections, by [`socket_key`]: bindings with the same provider and settings share one.
    sockets: Mutex<HashMap<String, Held>>,
}

struct Held {
    socket: Arc<connections::Socket>,
    /// When a failed setup may be tried again.
    retry: Option<Instant>,
}

impl Integrations {
    /// A host that runs nothing: component bindings read as not available. For tools and tests
    /// that don't poll.
    pub fn inert() -> Self {
        Self {
            runtime: None,
            fetch: Arc::new(Egress {
                resolver: Arc::new(egress::SystemResolver),
            }),
            live: Mutex::default(),
            resolver: Arc::new(egress::SystemResolver),
            socket_timing: Default::default(),
            sockets: Mutex::default(),
        }
    }

    /// A host that compiles components into \`cache_dir\` (with \`compiler\`, the den-dash binary)
    /// and fetches with \`fetch\`.
    pub fn new(cache_dir: &Path, compiler: &Path, fetch: Arc<dyn Fetch>) -> anyhow::Result<Self> {
        Ok(Self {
            runtime: Some(Arc::new(Runtime {
                host: component::Host::new(cache_dir, compiler, limits())?,
                loaded: Mutex::default(),
            })),
            fetch,
            live: Mutex::default(),
            resolver: Arc::new(egress::SystemResolver),
            socket_timing: Default::default(),
            sockets: Mutex::default(),
        })
    }

    /// Resolve connection addresses with `resolver` (tests point names at a local server).
    pub fn with_resolver(mut self, resolver: Arc<dyn Resolve>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Reconnect and keep-alive timings for held connections (tests shorten them).
    pub fn with_socket_timing(mut self, timing: crate::integration_socket::Timing) -> Self {
        self.socket_timing = timing;
        self
    }

    fn sockets(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.sockets.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Live>> {
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The cached data for a component binding, if it has been polled with its current settings.
    pub fn read(&self, b: &Binding) -> Option<Read> {
        if let Some(h) = self.sockets().get(&socket_key(b)) {
            return Some(h.socket.read(b.capability));
        }
        let live = self.live();
        let l = live.get(&b.id)?;
        (l.fingerprint == fingerprint(b)).then(|| l.read.clone())
    }

    /// Keep data a connector pushed for a binding (see [`crate::push`]): already checked against
    /// the binding's capability. It is held in memory with the binding's settings, like polled
    /// data, so changing the push secret drops it; a restart starts empty until the next push.
    pub fn accept_push(&self, b: &Binding, data: Data) {
        self.live().insert(
            b.id.clone(),
            Live {
                fingerprint: fingerprint(b),
                next: Instant::now(),
                state: Value::Null,
                read: Read {
                    data: Some(data),
                    updated: Some(now_rfc3339()),
                    error: None,
                },
            },
        );
    }

    /// Poll every component binding that is due. The server calls this every few seconds.
    pub async fn poll_due(&self, reg: &Registry, bindings: &[Binding]) {
        self.hold_connections(reg, bindings);
        // A deleted binding's cache goes with it.
        self.live()
            .retain(|id, _| bindings.iter().any(|b| &b.id == id));
        let now = Instant::now();
        for b in bindings {
            let Some(i) = reg.integration(&b.provider) else {
                continue;
            };
            if i.entry.source != IntegrationSource::Component || i.entry.poll.is_none() {
                continue;
            }
            let due = {
                let live = self.live();
                live.get(&b.id)
                    .is_none_or(|l| l.fingerprint != fingerprint(b) || l.next <= now)
            };
            if due && let Err(e) = self.poll(reg, b).await {
                tracing::warn!("binding {}: {e}", b.id);
            }
        }
    }

    /// Poll one binding now: fetch, call the component, check and cache what it returns.
    pub async fn poll(&self, reg: &Registry, b: &Binding) -> Result<(), String> {
        let i = reg
            .integration(&b.provider)
            .ok_or_else(|| format!("provider {} is not installed", b.provider))?;
        let entry = &i.entry;
        let poll = entry
            .poll
            .as_ref()
            .ok_or_else(|| format!("{} does not poll", b.provider))?;
        let every = Duration::from_secs(poll.every_secs.max(min_poll_secs(entry)));
        let fp = fingerprint(b);
        // Whatever happens below, don't come back before the next interval (or a short retry).
        let state = {
            let mut live = self.live();
            let l = live.entry(b.id.clone()).or_insert_with(|| Live {
                fingerprint: fp,
                next: Instant::now(),
                state: Value::Null,
                read: Read {
                    data: None,
                    updated: None,
                    error: None,
                },
            });
            if l.fingerprint != fp {
                *l = Live {
                    fingerprint: fp,
                    next: Instant::now(),
                    state: Value::Null,
                    read: Read {
                        data: None,
                        updated: None,
                        error: None,
                    },
                };
            }
            l.next = Instant::now() + RETRY_AFTER.min(every);
            l.state.clone()
        };
        let loaded = self.load(reg, b, entry)?;

        let headers = auth_headers(entry, b);
        let mut responses = Vec::new();
        let mut size = 0usize;
        for key in &poll.settings {
            let urls = b.settings.get(key).and_then(Value::as_str).unwrap_or("");
            for (index, url) in urls
                .split_whitespace()
                .take(pack::integration::MAX_POLL_URLS)
                .enumerate()
            {
                let r = match self.fetch.get(url, &headers).await {
                    Ok(f) if size + f.body.len() > MAX_INPUT_BYTES => {
                        json!({ "setting": key, "index": index, "error": "too much to read at once" })
                    }
                    Ok(f) => {
                        size += f.body.len();
                        json!({ "setting": key, "index": index, "status": f.status,
                                "body": String::from_utf8_lossy(&f.body) })
                    }
                    Err(e) => json!({ "setting": key, "index": index, "error": e }),
                };
                responses.push(r);
            }
        }
        let input = json!({
            "op": "fetched",
            "now": now_rfc3339(),
            "settings": visible_settings(entry, b),
            "state": state,
            "responses": responses,
        })
        .to_string();
        let runtime = self.runtime.clone().ok_or("integrations are not running")?;
        let out = tokio::task::spawn_blocking(move || runtime.host.render(&loaded, &input))
            .await
            .map_err(|e| format!("the component call failed: {e}"))?
            .map_err(|e| e.to_string());
        let (data, state, error) = match out {
            Ok(text) => interpret(&text, b.capability),
            Err(e) => (None, None, Some(e)),
        };
        let mut live = self.live();
        let l = live.get_mut(&b.id).expect("inserted above");
        if l.fingerprint != fp {
            return Ok(()); // the settings changed while this poll ran: its answer is for the old ones
        }
        if let Some(d) = data {
            l.read.data = Some(d);
            l.read.updated = Some(now_rfc3339());
        }
        if let Some(s) = state {
            l.state = s;
        }
        l.read.error = error.clone();
        l.next = Instant::now() + every;
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Load (compiling once, in its own process) the component a binding's integration names,
    /// after checking its bytes against the manifest's hash.
    fn load(
        &self,
        reg: &Registry,
        b: &Binding,
        entry: &IntegrationEntry,
    ) -> Result<Arc<component::Loaded>, String> {
        let runtime = self
            .runtime
            .as_ref()
            .ok_or("integrations are not running")?;
        let pack_id = b.provider.split_once('/').map(|(p, _)| p).unwrap_or("");
        let pack = reg.pack(pack_id).ok_or("its pack is not installed")?;
        let path = entry.component.as_deref().unwrap_or("");
        let bytes = match pack.source {
            pack::Source::Builtin => pack::builtin_component(pack_id, path),
            _ => None,
        }
        // HARD GATE: only built-in packs run components. Nothing may let an installed pack's
        // connection component load until all three are in place: frames on events held to
        // `on_events`, frames from actions held to `on_act` (both in `connections`), and action
        // frames tied to the intent's own parameters, such as its target (docs/capabilities.md).
        .ok_or_else(|| format!("{}: only built-in packs run components so far", b.provider))?;
        let want = entry.component_sha256.as_deref().unwrap_or("");
        let have = sha256_hex(bytes);
        if have != want {
            return Err(format!(
                "{}: the component does not match its pinned hash",
                b.provider
            ));
        }
        if let Some(l) = runtime
            .loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&have)
        {
            return Ok(l.clone());
        }
        let installed = runtime
            .host
            .install(bytes)
            .map_err(|e| format!("{}: {e:#}", b.provider))?;
        let loaded = Arc::new(
            runtime
                .host
                .load(&installed.key)
                .map_err(|e| format!("{}: {e:#}", b.provider))?,
        );
        runtime
            .loaded
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(have, loaded.clone());
        Ok(loaded)
    }

    /// Open the connections that bindings now need, and close the ones none needs any more.
    /// Bindings with the same provider and settings share one. The server calls this with
    /// [`Self::poll_due`].
    pub fn hold_connections(&self, reg: &Registry, bindings: &[Binding]) {
        let mut wanted: HashMap<String, (&Binding, &IntegrationEntry)> = HashMap::new();
        for b in bindings {
            if let Some(i) = reg.integration(&b.provider)
                && i.entry.source == IntegrationSource::Component
                && i.entry.connection.is_some()
            {
                wanted.entry(socket_key(b)).or_insert((b, &i.entry));
            }
        }
        let now = Instant::now();
        let mut sockets = self.sockets();
        sockets.retain(|k, h| wanted.contains_key(k) && h.retry.is_none_or(|t| t > now));
        for (key, (b, entry)) in wanted {
            if sockets.contains_key(&key) {
                continue;
            }
            let held = match (self.load(reg, b, entry), &self.runtime) {
                (Ok(loaded), Some(runtime)) => Held {
                    socket: Arc::new(connections::Socket::start(
                        runtime.clone(),
                        loaded,
                        entry.connection.as_ref().expect("checked above"),
                        &b.provider,
                        entry.provides.clone(),
                        &b.settings,
                        visible_settings(entry, b),
                        self.resolver.clone(),
                        self.socket_timing,
                    )),
                    retry: None,
                },
                (Err(e), _) => Held {
                    socket: Arc::new(connections::Socket::failed(e)),
                    retry: Some(now + RETRY_AFTER),
                },
                (_, None) => Held {
                    socket: Arc::new(connections::Socket::failed(
                        "integrations are not running".into(),
                    )),
                    retry: Some(now + RETRY_AFTER),
                },
            };
            sockets.insert(key, held);
        }
    }

    /// Carry out an action through a component binding that holds a connection: the component
    /// turns the intent into frames (op `act`), and the host writes them. The component may
    /// refuse; while the connection is down, actions fail rather than wait.
    ///
    /// Synchronous, since intents are: the component call is short, and runs off the async
    /// workers when the runtime allows it.
    pub fn act(
        &self,
        b: &Binding,
        intent: &str,
        params: &serde_json::Map<String, Value>,
    ) -> Result<Value, String> {
        let Some(socket) = self.sockets().get(&socket_key(b)).map(|h| h.socket.clone()) else {
            return Err(format!("{} takes no actions ({intent})", b.provider));
        };
        let run = || socket.act(intent, params);
        match tokio::runtime::Handle::try_current() {
            Ok(rt) if rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(run)
            }
            _ => run(),
        }
    }
}

/// Which held connection a binding uses: its provider and settings.
fn socket_key(b: &Binding) -> String {
    format!("{}#{:016x}", b.provider, fingerprint(b))
}

/// Read a component's answer: checked data for the binding's capability, new state, an error.
fn interpret(text: &str, cap: Capability) -> (Option<Data>, Option<Value>, Option<String>) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return (
            None,
            None,
            Some("the component's answer is not JSON".into()),
        );
    };
    let mut error = v
        .get("error")
        .and_then(Value::as_str)
        .map(|e| e.chars().take(300).collect::<String>());
    let state = v.get("state").cloned().filter(|s| {
        let ok = s.to_string().len() <= MAX_STATE_BYTES;
        if !ok {
            error.get_or_insert_with(|| "the component's state is too large".into());
        }
        ok
    });
    let data = match v.get("data").and_then(|d| d.get(cap.id())) {
        Some(d) => match Data::parse(cap, d.clone()) {
            Ok(d) => Some(d),
            Err(e) => {
                error.get_or_insert_with(|| {
                    format!(
                        "the component's {cap} data is not valid: {}",
                        e.chars().take(200).collect::<String>()
                    )
                });
                None
            }
        },
        None => None,
    };
    (data, state, error)
}

/// The settings a component sees: everything but secrets, plus the secrets it is allowed.
fn visible_settings(entry: &IntegrationEntry, b: &Binding) -> Value {
    let secret = |k: &str| {
        b.secret_keys.iter().any(|s| s == k)
            || entry
                .settings
                .iter()
                .any(|f| f.key == k && f.kind == SettingKind::Secret)
    };
    Value::Object(
        b.settings
            .iter()
            .filter(|(k, _)| !secret(k) || entry.expose_secrets.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

fn auth_headers(entry: &IntegrationEntry, b: &Binding) -> Vec<(String, String)> {
    entry
        .auth
        .as_ref()
        .and_then(|a| {
            let v = b.settings.get(&a.setting)?.as_str()?;
            Some(vec![(
                a.header.to_ascii_lowercase(),
                format!("{}{v}", a.prefix),
            )])
        })
        .unwrap_or_default()
}

/// What makes a binding's cache valid: its provider and settings.
fn fingerprint(b: &Binding) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.provider.hash(&mut h);
    Value::Object(b.settings.clone()).to_string().hash(&mut h);
    h.finish()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fetch_policy_names_exactly_the_addresss_host() {
        let p = policy_for("https://calendar.example.com/private/abc/basic.ics").unwrap();
        assert_eq!(p.approved, vec!["calendar.example.com".to_string()]);
        assert_eq!(p.max_body, MAX_FETCH_BYTES);
        for bad in [
            "http://calendar.example.com/x.ics",
            "https://user:pw@calendar.example.com/x.ics",
            "https://192.0.2.10/x.ics",
            "https://0xc0.0.2.10/x.ics",
            "https://[2001:db8::1]/x.ics",
            "webcal://calendar.example.com/x.ics",
            "not a url",
        ] {
            assert!(policy_for(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_never_carry_the_address() {
        let secret = "https://calendar.example.com/private-token-123/basic.ics";
        for e in [
            Refused::BadUrl(secret.into()),
            Refused::NotApproved("calendar.example.com".into()),
            Refused::Connection(format!("error sending to {secret}")),
            Refused::Resolve(secret.into()),
        ] {
            let m = refused(&e);
            assert!(!m.contains("token") && !m.contains("example"), "{m}");
        }
    }

    #[test]
    fn answers_are_checked_against_the_capability() {
        let good = r#"{"data":{"calendar":{"calendars":[{"id":"c","name":"C"}],"events":[]}},"state":{"n":1}}"#;
        let (d, s, e) = interpret(good, Capability::Calendar);
        assert!(d.is_some() && s.is_some() && e.is_none());
        let wrong = r#"{"data":{"calendar":{"events":[{"id":"e","calendar":"nope","title":"T","start":"x","end":"y"}]}}}"#;
        let (d, _, e) = interpret(wrong, Capability::Calendar);
        assert!(d.is_none() && e.unwrap().contains("not valid"));
        let big = format!(r#"{{"state":"{}"}}"#, "x".repeat(MAX_STATE_BYTES + 1));
        let (_, s, e) = interpret(&big, Capability::Calendar);
        assert!(s.is_none() && e.unwrap().contains("too large"));
        assert!(interpret("nope", Capability::Calendar).2.is_some());
    }
}
