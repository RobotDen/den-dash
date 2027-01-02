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
//! input:  { "op": "fetched", "capability": <the binding's capability id>, "round": 1 to 4,
//!           "now": RFC 3339, "settings": {...},
//!           "state": <last state or null>,
//!           "responses": [ { "setting", "index"?, "path"?, "status", "body" }
//!                        | { "setting", "index"?, "path"?, "error" } ] }
//! output: { "data"?: { "<capability id>": <its shape> }, "state"?: <opaque JSON>, "error"?: text,
//!           "fetch"?: [ { "setting", "path" } ] (local_url settings only; rounds 2 to 4) }
//! \`\`\`

mod connections;
pub use connections::NO_ANSWER;

pub use connections::{MAX_CONNECTION_STATE_BYTES, MAX_MESSAGE_BYTES};

use crate::capability::{Binding, Capability, Data};
use crate::component::{self, Limits};
use crate::egress::{self, Policy, Refused, Resolve};
use crate::pack::{self, IntegrationEntry, IntegrationSource, Registry, SettingKind};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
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
/// How many more rounds of fetches a component may ask for after a poll (a photos component
/// checks its clips' details in the last: D52).
pub const MAX_FETCH_ROUNDS: usize = 3;
/// The most fetches a component may ask for in one round.
pub const MAX_ASKED_FETCHES: usize = 32;

/// The most bindings polled at the same time.
pub const MAX_CONCURRENT_POLLS: usize = 4;

/// A binding being polled: it is taken off [`Integrations::polling`] when the poll ends, however
/// it ends.
struct Polling(Arc<Integrations>, String);

impl Drop for Polling {
    fn drop(&mut self) {
        self.0.polling().remove(&self.1);
    }
}

/// What a polling or connected component binding reads when nothing at all, neither data nor an
/// error, has come of it for [`STILL_WAITING_AFTER`] with its current settings: these words, `: `
/// and where it is stuck (one of the `STAGE_` words). Fixed words only (`plain` says them for
/// people), so Settings says why rather than "waiting" for good.
pub const STILL_WAITING: &str = "nothing has come from the service yet";
/// How long a binding may have nothing to show before it reads [`STILL_WAITING`].
pub const STILL_WAITING_AFTER: Duration = Duration::from_secs(60);
/// The connection is being dialled, or it is dialled and the handshake or sign-in hasn't finished.
pub const STAGE_CONNECTING: &str = "still connecting";
/// Connected, and nothing at all has come since.
pub const STAGE_SILENT: &str = "connected, nothing received";
/// The connection was never started (its setup failed).
pub const STAGE_NOT_STARTED: &str = "its connection was not started";
/// A binding that holds a connection, with none held for it.
pub const STAGE_NO_CONNECTION: &str = "no connection is held for it";
/// A polling binding not yet polled with its current settings.
pub const STAGE_NOT_POLLED: &str = "not polled yet";
/// A polling binding whose first poll is still running.
pub const STAGE_POLLING: &str = "its first poll hasn't finished";
/// A polling binding polled, with neither data nor an error from it.
pub const STAGE_POLLED_EMPTY: &str = "polled, but nothing came back";
/// The server's integrations loop (every 5 s) hasn't run for [`LOOP_STALLED_AFTER`].
pub const STAGE_STALLED: &str = "the integrations loop has stopped";
/// How long without a round of the integrations loop before a waiting binding blames it.
const LOOP_STALLED_AFTER: Duration = Duration::from_secs(30);

/// A component binding that hasn't shown anything yet, from when it was first seen with its
/// current settings.
struct Waiting {
    fingerprint: u64,
    since: Instant,
    /// Whether it holds a connection (otherwise it polls).
    connects: bool,
    /// Data or an error has come since: it isn't waiting any more.
    answered: bool,
    /// The log has had its one line about it.
    warned: bool,
}

/// What the log last said about a binding, with the settings it was said for.
struct Logged {
    fingerprint: u64,
    last: Said,
}

impl Logged {
    /// The error just said, if it is failing.
    fn last_said(&self) -> Option<String> {
        match &self.last {
            Said::Failing(e) => Some(e.clone()),
            _ => None,
        }
    }
}

#[derive(PartialEq)]
enum Said {
    /// Nothing yet with these settings.
    Nothing,
    Working,
    /// Not working, with the error said.
    Failing(String),
}

/// The most of an error's text the log repeats.
const LOGGED_ERROR_CHARS: usize = 200;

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
pub fn min_poll_secs(entry: &IntegrationEntry) -> u64 {
    let local = entry.poll.as_ref().is_some_and(|p| {
        p.settings
            .iter()
            .all(|k| setting_kind(entry, k) == Some(SettingKind::LocalUrl))
    });
    if local {
        egress::LOCAL_MIN_POLL_SECS
    } else {
        pack::integration::MIN_POLL_SECS
    }
}

fn setting_kind(entry: &IntegrationEntry, key: &str) -> Option<SettingKind> {
    entry.settings.iter().find(|f| f.key == key).map(|f| f.kind)
}

/// The fetches a component asks for: `"fetch": [{ "setting", "path" }]`, at most
/// [`MAX_ASKED_FETCHES`], each a plain path.
fn asked_fetches(text: &str) -> Result<Vec<(String, String)>, String> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Ok(vec![]);
    };
    match v.get("fetch") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) if a.len() <= MAX_ASKED_FETCHES => a
            .iter()
            .map(|f| {
                let setting = f.get("setting").and_then(Value::as_str);
                let path = f.get("path").and_then(Value::as_str);
                match (setting, path) {
                    (Some(s), Some(p)) if asked_path_ok(p) => Ok((s.to_string(), p.to_string())),
                    _ => Err(
                        "the component asked for a fetch that isn't a setting and a plain path"
                            .to_string(),
                    ),
                }
            })
            .collect(),
        Some(_) => Err(format!(
            "the component may ask for at most {MAX_ASKED_FETCHES} fetches at a time"
        )),
    }
}

/// A path a component may ask for under a local_url address: one leading `/`, at most 2000
/// bytes, and nothing that could leave the path (whitespace, control characters, `#`, `\\`).
fn asked_path_ok(p: &str) -> bool {
    p.starts_with('/')
        && !p.starts_with("//")
        && p.len() <= 2000
        && !p.contains(|c: char| c.is_whitespace() || c.is_control() || c == '#' || c == '\\')
}

/// Host-added headers in the form egress takes; ones that aren't valid are left out.
pub fn header_pairs(
    headers: &[(String, String)],
) -> Vec<(hyper::header::HeaderName, hyper::header::HeaderValue)> {
    headers
        .iter()
        .filter_map(|(k, v)| {
            Some((
                hyper::header::HeaderName::from_bytes(k.as_bytes()).ok()?,
                hyper::header::HeaderValue::from_str(v).ok()?,
            ))
        })
        .collect()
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
/// A refusal as a fixed message for people: never the address it concerns.
pub fn refused_message(e: &Refused) -> String {
    refused(e)
}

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
        Refused::ConnectionRefused => "it refused the connection",
        Refused::Certificate => "its certificate is not trusted",
        Refused::Connection(_) => "could not connect",
        Refused::OffEndpoint(_) => "it redirected off the bound address",
        Refused::NeverContacted(..) => "its host is an address that is never contacted",
    }
    .to_string()
}

/// A component that couldn't be loaded, as a fixed message for its cards and Settings
/// (`could not start: <reason>`, which `plain` words for people). What failed, in full (it can
/// name files on this machine), goes to the journal only.
pub(crate) fn start_failure(provider: &str, e: &str) -> String {
    tracing::warn!("integration {provider}: could not start: {e}");
    let [hash, not_allowed, not_installed, not_running, refused] = START_REASONS;
    let reason = if e.contains("pinned hash") {
        hash
    } else if e.contains("only built-in packs") {
        not_allowed
    } else if e.contains("pack is not installed") {
        not_installed
    } else if e.contains("integrations are not running") {
        not_running
    } else {
        refused
    };
    format!("{START_FAILED} {reason}")
}

/// How every message from [`start_failure`] begins.
pub const START_FAILED: &str = "could not start:";

/// Every reason [`start_failure`] gives, and the only ones repeated to people: a component's own
/// error could begin with [`START_FAILED`] too, and is never repeated.
pub const START_REASONS: [&str; 5] = [
    "its code doesn't match the copy this release was built with",
    "its pack isn't allowed to run code",
    "its pack isn't installed",
    "integrations aren't running on this server",
    "this machine refused to run its code",
];

/// The first thing that went wrong on the wire among a round's answers: the host's own fixed
/// refusal message, or `HTTP <status>` for an answer of 400 or more. Never a body or an address.
fn wire_cause(responses: &[Value]) -> Option<String> {
    responses
        .iter()
        .find_map(|r| match (r["status"].as_u64(), r["error"].as_str()) {
            (Some(status), _) if status >= 400 => Some(format!("HTTP {status}")),
            (None, Some(e)) => Some(e.to_string()),
            _ => None,
        })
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
    /// What the host saw go wrong on the wire in the last poll, if anything: one of the fixed
    /// refusal messages, or `HTTP <status>` for an answer of 400 or more. The settings page says
    /// this rather than the component's own words when both are there.
    pub cause: Option<String>,
    /// A note from a working binding's last answer: something it couldn't do that doesn't stop it
    /// working (Immich's memories, say). The component's own short words; Settings shows only
    /// the notes it knows (`plain::note`), never this text.
    pub note: Option<String>,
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
    /// Held while a component is compiled, so bindings polled at the same time don't compile the
    /// same one twice over each other's files.
    installing: Mutex<()>,
}

/// The integrations host: holds every component binding's cache, polls the ones that are due and
/// keeps the connections of the ones that hold one.
pub struct Integrations {
    runtime: Option<Arc<Runtime>>,
    fetch: Arc<dyn Fetch>,
    live: Mutex<HashMap<String, Live>>,
    /// The bindings being polled right now (see [`Self::poll_due`]).
    polling: Mutex<HashSet<String>>,
    /// Resolves the admin-bound (local_url) addresses: connections, local polls and media.
    resolver: Arc<dyn Resolve>,
    socket_timing: crate::integration_socket::Timing,
    /// Held connections, by [`socket_key`]: bindings with the same provider and settings share one.
    sockets: Mutex<HashMap<String, Held>>,
    /// Bumped whenever a connection's voice data changes, or its link drops (crate::voice).
    voice_tick: Arc<tokio::sync::watch::Sender<u64>>,
    /// Polling and connected bindings, by id, until they first show something (see
    /// [`STILL_WAITING`]).
    waiting: Mutex<HashMap<String, Waiting>>,
    /// What the log last said about each polling or connected binding (see
    /// [`Self::log_changes`]).
    logged: Mutex<HashMap<String, Logged>>,
    /// How long a binding may wait before it reads [`STILL_WAITING`] (tests shorten it).
    still_waiting: Duration,
    /// When the integrations loop last held the connections ([`Self::hold_connections`]).
    last_round: Mutex<Option<Instant>>,
    /// The household's time zone ([`crate::zone`]): what a component's empty `time_zone` setting
    /// means.
    zone: Mutex<String>,
    /// The sample lists' items ticked off since this process started, by binding: (list, item). The
    /// sample serves fixed data; this lets "Done" work on a sample install, until a restart.
    sample_done: Mutex<HashMap<String, HashSet<(String, String)>>>,
    /// Pictures the service didn't give when a display asked (`crate::media`), by binding,
    /// settings and picture: left out of the binding's photos while they back off, so a card shows
    /// the next one, and asked for again only once that's over.
    missed: Mutex<HashMap<String, PictureMiss>>,
}

/// A picture that couldn't be fetched: how many times in a row, and until when it's left alone.
#[derive(Debug, Clone, Copy)]
struct PictureMiss {
    strikes: u32,
    until: Instant,
}

/// How long a picture that couldn't be fetched is left alone the first time; each miss after
/// doubles it, up to [`PICTURE_MISS_MAX`].
pub const PICTURE_MISS_FIRST: Duration = Duration::from_secs(5 * 60);
/// The longest a missed picture is left alone.
pub const PICTURE_MISS_MAX: Duration = Duration::from_secs(60 * 60);
/// The most missed pictures remembered; past that, the ones whose wait is over first are dropped.
const MAX_PICTURE_MISSES: usize = 1000;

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
            polling: Mutex::default(),
            resolver: Arc::new(egress::SystemResolver),
            socket_timing: Default::default(),
            sockets: Mutex::default(),
            voice_tick: Arc::new(tokio::sync::watch::channel(0).0),
            waiting: Mutex::default(),
            logged: Mutex::default(),
            still_waiting: STILL_WAITING_AFTER,
            last_round: Mutex::default(),
            zone: Mutex::new("UTC".into()),
            sample_done: Mutex::default(),
            missed: Mutex::default(),
        }
    }

    /// A host that compiles components into \`cache_dir\` (with \`compiler\`, the den-dash binary)
    /// and fetches with \`fetch\`.
    pub fn new(cache_dir: &Path, compiler: &Path, fetch: Arc<dyn Fetch>) -> anyhow::Result<Self> {
        Ok(Self {
            runtime: Some(Arc::new(Runtime {
                host: component::Host::new(cache_dir, compiler, limits())?,
                loaded: Mutex::default(),
                installing: Mutex::default(),
            })),
            fetch,
            live: Mutex::default(),
            polling: Mutex::default(),
            resolver: Arc::new(egress::SystemResolver),
            socket_timing: Default::default(),
            sockets: Mutex::default(),
            voice_tick: Arc::new(tokio::sync::watch::channel(0).0),
            waiting: Mutex::default(),
            logged: Mutex::default(),
            still_waiting: STILL_WAITING_AFTER,
            last_round: Mutex::default(),
            zone: Mutex::new("UTC".into()),
            sample_done: Mutex::default(),
            missed: Mutex::default(),
        })
    }

    /// Whether `b` is served by the sample data pack: fixed data, with list items ticked off in
    /// memory.
    pub fn is_sample(b: &Binding) -> bool {
        b.provider.starts_with("sample-data/")
    }

    /// Tick off item `item` of list `list` on a sample binding, until this process ends. The item
    /// must be in the sample's data (`data`, as read).
    pub fn tick_sample(
        &self,
        b: &Binding,
        data: &Data,
        list: &str,
        item: &str,
    ) -> Result<Value, String> {
        let Data::Tasks(t) = data else {
            return Err(format!("{} has no to-do lists", b.provider));
        };
        if !t
            .lists
            .iter()
            .any(|l| l.id == list && l.items.iter().any(|i| i.id == item))
        {
            return Err("no such item on that list".into());
        }
        self.sample_done
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(b.id.clone())
            .or_default()
            .insert((list.to_string(), item.to_string()));
        Ok(json!({ "done": true }))
    }

    /// Open item `item` of list `list` on a sample binding again (the undo of a tick).
    pub fn untick_sample(&self, b: &Binding, list: &str, item: &str) -> Result<Value, String> {
        let removed = self
            .sample_done
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(&b.id)
            .is_some_and(|done| done.remove(&(list.to_string(), item.to_string())));
        if !removed {
            return Err("that item isn't ticked off".into());
        }
        Ok(json!({ "done": false }))
    }

    /// A sample binding's data with the items ticked off since start marked done.
    pub fn with_sample_ticks(&self, b: &Binding, mut data: Data) -> Data {
        if let Data::Tasks(t) = &mut data
            && let Some(done) = self
                .sample_done
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&b.id)
        {
            for l in &mut t.lists {
                for i in &mut l.items {
                    if done.contains(&(l.id.clone(), i.id.clone())) {
                        i.done = true;
                    }
                }
            }
        }
        data
    }

    /// Resolve connection addresses with `resolver` (tests point names at a local server).
    /// Say what the household's time zone is (an IANA name). A binding whose integration has a
    /// `time_zone` setting the admin left empty is handed this one.
    pub fn set_household_zone(&self, name: &str) {
        *self.zone.lock().unwrap_or_else(|p| p.into_inner()) = name.to_string();
    }

    fn household_zone(&self) -> String {
        self.zone.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn with_resolver(mut self, resolver: Arc<dyn Resolve>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Reconnect and keep-alive timings for held connections (tests shorten them).
    pub fn with_socket_timing(mut self, timing: crate::integration_socket::Timing) -> Self {
        self.socket_timing = timing;
        self
    }

    /// How long a binding may have nothing to show before it reads [`STILL_WAITING`] (tests
    /// shorten it).
    pub fn with_still_waiting(mut self, after: Duration) -> Self {
        self.still_waiting = after;
        self
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waiting>> {
        self.waiting.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Watch for changes to what the voice satellites are doing (crate::voice): the value is a
    /// counter, bumped on each change.
    pub fn voice_ticks(&self) -> tokio::sync::watch::Receiver<u64> {
        self.voice_tick.subscribe()
    }

    /// Say that something about voice changed (a display's ear chosen on Settings, say), so its
    /// watchers look again.
    pub fn voice_tick(&self) {
        self.voice_tick.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Close every held connection: the server is stopping. Each one's task ends with it.
    pub fn close_all(&self) {
        let held: Vec<Held> = self.sockets().drain().map(|(_, h)| h).collect();
        drop(held);
    }

    fn sockets(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.sockets.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The resolver for admin-bound addresses (the media route uses it too).
    pub fn resolver(&self) -> Arc<dyn Resolve> {
        self.resolver.clone()
    }

    /// GET `path` under a local_url setting's address, as a response for the component. The
    /// address itself is not echoed; the path is (the pack or the component chose it).
    async fn fetch_local(
        &self,
        key: &str,
        address: &str,
        index: Option<usize>,
        path: &str,
        headers: &[(String, String)],
        size: &mut usize,
    ) -> Value {
        let mut r = json!({ "setting": key, "path": path });
        if let Some(i) = index {
            r["index"] = json!(i);
        }
        let got = match egress::LocalEndpoint::parse(address) {
            Ok(ep) => ep
                .get(
                    self.resolver.clone(),
                    path,
                    &header_pairs(headers),
                    MAX_FETCH_BYTES,
                )
                .await
                .map_err(|e| refused(&e)),
            Err(e) => Err(refused(&e)),
        };
        match got {
            Ok(res) if *size + res.body.len() > MAX_INPUT_BYTES => {
                r["error"] = json!("too much to read at once");
            }
            Ok(res) => {
                *size += res.body.len();
                r["status"] = json!(res.status);
                r["body"] = json!(String::from_utf8_lossy(&res.body));
            }
            Err(e) => r["error"] = json!(e),
        }
        r
    }

    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<String, Live>> {
        self.live.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The cached data for a component binding, if it has been polled with its current settings.
    /// A polling or connected binding with nothing at all to show for [`STILL_WAITING_AFTER`]
    /// reads [`STILL_WAITING`] and where it is stuck, and the log says so once.
    pub fn read(&self, b: &Binding) -> Option<Read> {
        let mut read = self.cached(b);
        // Home Assistant's notify service names (usually people's phones) are for Den Dash's own
        // update.notify and its Settings picker only (D66): never in what agents and cards read.
        if let Some(Data::Voice(v)) = read.as_mut().and_then(|r| r.data.as_mut()) {
            v.notify.clear();
        }
        self.unless_still_waiting(b, read)
    }

    /// The notify services binding `b`'s provider lists now, by name (D66): for `update.notify`
    /// and Settings -> Updates only. Nothing else reads them ([`Self::read`] leaves them out).
    pub fn notify_services(&self, b: &Binding) -> Vec<String> {
        match self.cached(b).and_then(|r| r.data) {
            Some(Data::Voice(v)) => v.notify,
            _ => Vec::new(),
        }
    }

    fn cached(&self, b: &Binding) -> Option<Read> {
        if let Some(h) = self.sockets().get(&socket_key(b)) {
            return Some(h.socket.read(b.capability, &b.id));
        }
        let mut read = {
            let live = self.live();
            let l = live.get(&b.id)?;
            (l.fingerprint == fingerprint(b)).then(|| l.read.clone())?
        };
        // A picture the service didn't give is left out while it backs off: a card shows the next.
        if let Some(Data::Photos(p)) = read.data.as_mut() {
            for photo in &mut p.photos {
                if photo.url.is_some() && self.picture_missed(b, &photo.id) {
                    photo.url = None;
                }
            }
        }
        Some(read)
    }

    fn misses(&self) -> std::sync::MutexGuard<'_, HashMap<String, PictureMiss>> {
        self.missed.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn miss_key(b: &Binding, id: &str) -> String {
        format!("{}\n{:x}\n{id}", b.id, fingerprint(b))
    }

    /// Whether a picture of this binding is backing off after the service didn't give it.
    pub fn picture_missed(&self, b: &Binding, id: &str) -> bool {
        self.misses()
            .get(&Self::miss_key(b, id))
            .is_some_and(|m| m.until > Instant::now())
    }

    /// The service didn't give a picture: leave it alone for a while, longer each time it misses
    /// again. True for its first miss, the one worth a line in the log.
    pub fn note_picture_miss(&self, b: &Binding, id: &str) -> bool {
        let now = Instant::now();
        let mut m = self.misses();
        if m.len() >= MAX_PICTURE_MISSES {
            m.retain(|_, x| x.until > now);
            if m.len() >= MAX_PICTURE_MISSES {
                let oldest = m
                    .iter()
                    .min_by_key(|(_, x)| x.until)
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    m.remove(&k);
                }
            }
        }
        let e = m.entry(Self::miss_key(b, id)).or_insert(PictureMiss {
            strikes: 0,
            until: now,
        });
        e.strikes = e.strikes.saturating_add(1);
        let wait = PICTURE_MISS_FIRST
            .saturating_mul(1u32 << (e.strikes - 1).min(4))
            .min(PICTURE_MISS_MAX);
        e.until = now + wait;
        e.strikes == 1
    }

    /// The service gave a picture: it's no longer missed.
    pub fn note_picture_ok(&self, b: &Binding, id: &str) {
        self.misses().remove(&Self::miss_key(b, id));
    }

    /// `read`, or [`STILL_WAITING`] when it has had nothing to show for too long.
    fn unless_still_waiting(&self, b: &Binding, read: Option<Read>) -> Option<Read> {
        let answered = read
            .as_ref()
            .is_some_and(|r| r.data.is_some() || r.error.is_some());
        let (connects, warn, waited) = {
            let mut waiting = self.waiting();
            let Some(w) = waiting
                .get_mut(&b.id)
                .filter(|w| w.fingerprint == fingerprint(b))
            else {
                return read;
            };
            if answered {
                w.answered = true;
            }
            if w.answered || w.since.elapsed() < self.still_waiting {
                return read;
            }
            let warn = !w.warned;
            w.warned = true;
            (w.connects, warn, w.since.elapsed())
        };
        let stage = self.stage(b, connects);
        if warn {
            // One line per binding and settings: the provider and the binding's own id, never an
            // address or a secret.
            tracing::warn!(
                "integration {}: binding {} has had no answer and no error for {} s: {stage}",
                b.provider,
                b.id,
                waited.as_secs()
            );
        }
        let mut r = read.unwrap_or(Read {
            data: None,
            updated: None,
            error: None,
            cause: None,
            note: None,
        });
        r.error = Some(format!("{STILL_WAITING}: {stage}"));
        Some(r)
    }

    /// Log each polling or connected binding's changes, once each: the first time it works with
    /// its current settings (INFO), each time it stops working or its error changes (WARN), and
    /// when it works again (INFO). Named by provider and binding id; the error is the binding's
    /// own (fixed or component-made words, never an address or a secret), cut short. Nothing is
    /// copied but the error. [`Self::poll_due`] calls it every round, after
    /// [`Self::hold_connections`] (which notes the bindings it watches).
    pub fn log_changes(&self, bindings: &[Binding]) {
        let watched: Vec<&Binding> = {
            let waiting = self.waiting();
            bindings
                .iter()
                .filter(|b| waiting.contains_key(&b.id))
                .collect()
        };
        let mut changes = Vec::new();
        {
            let mut logged = self.logged.lock().unwrap_or_else(|p| p.into_inner());
            logged.retain(|id, _| watched.iter().any(|b| &b.id == id));
            for b in watched {
                let (has_data, error) = self.health(b);
                let now = match error {
                    Some(e) => Said::Failing(
                        e.chars()
                            .filter(|c| !c.is_control())
                            .take(LOGGED_ERROR_CHARS)
                            .collect(),
                    ),
                    None if has_data => Said::Working,
                    None => continue,
                };
                let fp = fingerprint(b);
                let entry = logged.entry(b.id.clone()).or_insert(Logged {
                    fingerprint: fp,
                    last: Said::Nothing,
                });
                if entry.fingerprint != fp {
                    // New settings (a token saved, say): its first success is news again.
                    *entry = Logged {
                        fingerprint: fp,
                        last: Said::Nothing,
                    };
                }
                if entry.last != now {
                    let before = std::mem::replace(&mut entry.last, now);
                    changes.push((b, before, entry.last_said()));
                }
            }
        }
        for (b, before, now) in changes {
            match now {
                Some(e) => tracing::warn!(
                    "integration {}: binding {} is not working: {e}",
                    b.provider,
                    b.id
                ),
                None if before == Said::Nothing => {
                    tracing::info!("integration {}: binding {} is working", b.provider, b.id)
                }
                None => tracing::info!(
                    "integration {}: binding {} is working again",
                    b.provider,
                    b.id
                ),
            }
        }
    }

    /// Whether a binding has data now, and its error, without copying the data.
    fn health(&self, b: &Binding) -> (bool, Option<String>) {
        if let Some(h) = self.sockets().get(&socket_key(b)) {
            return h.socket.health(b.capability);
        }
        let live = self.live();
        match live.get(&b.id) {
            Some(l) if l.fingerprint == fingerprint(b) => {
                (l.read.data.is_some(), l.read.error.clone())
            }
            _ => (false, None),
        }
    }

    /// Where a binding that has shown nothing yet is stuck: one of the `STAGE_` words.
    fn stage(&self, b: &Binding, connects: bool) -> &'static str {
        let last_round = *self.last_round.lock().unwrap_or_else(|p| p.into_inner());
        if last_round.is_some_and(|t| t.elapsed() >= LOOP_STALLED_AFTER) {
            return STAGE_STALLED;
        }
        if connects {
            return match self.sockets().get(&socket_key(b)) {
                Some(h) => h.socket.stage(),
                None => STAGE_NO_CONNECTION,
            };
        }
        if self.polling().contains(&b.id) {
            return STAGE_POLLING;
        }
        let polled = self
            .live()
            .get(&b.id)
            .is_some_and(|l| l.fingerprint == fingerprint(b));
        if polled {
            STAGE_POLLED_EMPTY
        } else {
            STAGE_NOT_POLLED
        }
    }

    /// Note the polling and connected component bindings, from when each was first seen with its
    /// current settings, so one that shows nothing for too long says so ([`STILL_WAITING`]). A
    /// binding that only takes pushes isn't noted: waiting for a push is its normal state.
    fn note_waiting(&self, reg: &Registry, bindings: &[Binding]) {
        let now = Instant::now();
        *self.last_round.lock().unwrap_or_else(|p| p.into_inner()) = Some(now);
        let mut waiting = self.waiting();
        waiting.retain(|id, _| bindings.iter().any(|b| &b.id == id));
        for b in bindings {
            let Some(i) = reg.integration(&b.provider) else {
                continue;
            };
            let e = &i.entry;
            if e.source != IntegrationSource::Component
                || (e.connection.is_none() && e.poll.is_none())
            {
                waiting.remove(&b.id);
                continue;
            }
            let fp = fingerprint(b);
            if waiting.get(&b.id).is_none_or(|w| w.fingerprint != fp) {
                waiting.insert(
                    b.id.clone(),
                    Waiting {
                        fingerprint: fp,
                        since: now,
                        connects: e.connection.is_some(),
                        answered: false,
                        warned: false,
                    },
                );
            }
        }
    }

    /// The bindings waiting past their time and not yet in the log: read, so the log has its line
    /// even when nobody looks at Settings or a card.
    fn log_still_waiting(&self, bindings: &[Binding]) {
        let due: Vec<&Binding> = {
            let waiting = self.waiting();
            bindings
                .iter()
                .filter(|b| {
                    waiting.get(&b.id).is_some_and(|w| {
                        !w.answered && !w.warned && w.since.elapsed() >= self.still_waiting
                    })
                })
                .collect()
        };
        for b in due {
            self.read(b);
        }
    }

    /// The path of a picture a connection's component named for a binding, by the id the host
    /// gave it (served at `/media/<binding>/<id>`). `None` for any other id.
    pub fn picture_path(&self, b: &Binding, id: &str) -> Option<String> {
        let socket = self
            .sockets()
            .get(&socket_key(b))
            .map(|h| h.socket.clone())?;
        socket.picture_path(id)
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
                    cause: None,
                    note: None,
                },
            },
        );
    }

    /// Start polling the component bindings that are due, each in its own task, at most
    /// [`MAX_CONCURRENT_POLLS`] at once, longest waiting first, and return how many were started
    /// without waiting for them: a slow service delays only its own binding. A binding still being
    /// polled isn't started again, and each keeps its own interval. The server calls this every
    /// few seconds.
    pub fn poll_due(self: &Arc<Self>, reg: &Arc<Registry>, bindings: &[Binding]) -> usize {
        self.hold_connections(reg, bindings);
        self.log_still_waiting(bindings);
        self.log_changes(bindings);
        // A deleted binding's cache goes with it.
        self.live()
            .retain(|id, _| bindings.iter().any(|b| &b.id == id));
        let now = Instant::now();
        // Due bindings, longest waiting first: never polled (or with new settings), then by when
        // they were due.
        let mut due: Vec<(Option<Instant>, &Binding)> = {
            let live = self.live();
            bindings
                .iter()
                .filter(|b| {
                    reg.integration(&b.provider).is_some_and(|i| {
                        i.entry.source == IntegrationSource::Component && i.entry.poll.is_some()
                    })
                })
                .filter_map(|b| match live.get(&b.id) {
                    Some(l) if l.fingerprint == fingerprint(b) => {
                        (l.next <= now).then_some((Some(l.next), b))
                    }
                    _ => Some((None, b)),
                })
                .collect()
        };
        due.sort_by_key(|(next, _)| *next);
        let mut started = 0;
        for (_, b) in due {
            {
                let mut polling = self.polling();
                if polling.len() >= MAX_CONCURRENT_POLLS {
                    break;
                }
                if !polling.insert(b.id.clone()) {
                    continue;
                }
            }
            let done = Polling(self.clone(), b.id.clone());
            let (reg, b) = (reg.clone(), b.clone());
            tokio::spawn(async move {
                if let Err(e) = done.0.poll(&reg, &b).await {
                    tracing::warn!("binding {}: {e}", b.id);
                }
                drop(done);
            });
            started += 1;
        }
        started
    }

    fn polling(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.polling.lock().unwrap_or_else(|p| p.into_inner())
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
                    cause: None,
                    note: None,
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
                        cause: None,
                        note: None,
                    },
                };
            }
            l.next = Instant::now() + RETRY_AFTER.min(every);
            l.state.clone()
        };
        let loaded = match self.load(reg, b, entry) {
            Ok(l) => l,
            Err(e) => {
                // Kept on the binding so its cards and Settings say it can't start, not that
                // nothing is connected. The full error goes to the journal only.
                let shown = start_failure(&b.provider, &e);
                let mut live = self.live();
                if let Some(l) = live.get_mut(&b.id).filter(|l| l.fingerprint == fp) {
                    l.read.error = Some(shown);
                    l.read.cause = None;
                }
                return Err(e);
            }
        };

        let headers = auth_headers(entry, b);
        let mut size = 0usize;
        let mut responses = Vec::new();
        for key in &poll.settings {
            let value = b.settings.get(key).and_then(Value::as_str).unwrap_or("");
            if setting_kind(entry, key) == Some(SettingKind::LocalUrl) {
                // An admin-bound address on the house network: the manifest's paths under it.
                let paths: Vec<&str> = if poll.paths.is_empty() {
                    vec![""]
                } else {
                    poll.paths.iter().map(String::as_str).collect()
                };
                for (index, path) in paths.into_iter().enumerate() {
                    responses.push(
                        self.fetch_local(key, value, Some(index), path, &headers, &mut size)
                            .await,
                    );
                }
                continue;
            }
            for (index, url) in value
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
        let runtime = self.runtime.clone().ok_or("integrations are not running")?;
        let visible = visible_settings(entry, b, &self.household_zone());
        let mut state = state;
        let (mut data, mut new_state, mut error) = (None, None, None);
        let mut cause: Option<String> = None;
        let mut note: Option<String> = None;
        // The component may ask for more under a local_url address (paths it only knows once it
        // has read the first answers): a few more rounds, each bounded.
        for round in 1..=1 + MAX_FETCH_ROUNDS {
            if cause.is_none() {
                cause = wire_cause(&responses);
            }
            let input = json!({
                "op": "fetched",
                "capability": b.capability.id(),
                "round": round,
                "now": now_rfc3339(),
                "settings": visible,
                "state": state,
                "responses": responses,
            })
            .to_string();
            let (rt, ld) = (runtime.clone(), loaded.clone());
            let out = tokio::task::spawn_blocking(move || rt.host.render(&ld, &input))
                .await
                .map_err(|e| format!("the component call failed: {e}"))?
                .map_err(|e| e.to_string());
            let text = match out {
                Ok(t) => t,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            };
            let (d, s, e) = interpret(&text, b.capability);
            note = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v["note"].as_str().map(|n| n.chars().take(100).collect()));
            if d.is_some() {
                data = d;
            }
            if let Some(s) = s {
                state = s.clone();
                new_state = Some(s);
            }
            error = e;
            let asked = match asked_fetches(&text) {
                Ok(a) => a,
                Err(e) => {
                    error.get_or_insert(e);
                    break;
                }
            };
            if asked.is_empty() || error.is_some() {
                break;
            }
            if round > MAX_FETCH_ROUNDS {
                error = Some("the component asked for more fetches than allowed".into());
                break;
            }
            responses = Vec::new();
            for (key, path) in asked {
                if setting_kind(entry, &key) != Some(SettingKind::LocalUrl) {
                    responses.push(json!({ "setting": key, "path": path,
                        "error": "only a local_url setting's address can be fetched on request" }));
                    continue;
                }
                let value = b.settings.get(&key).and_then(Value::as_str).unwrap_or("");
                responses.push(
                    self.fetch_local(&key, value, None, &path, &headers, &mut size)
                        .await,
                );
            }
        }
        // Pictures are served by the portal: each listed photo gets its address there, and a clip
        // (D52) its stream's. A clip of no length, or longer than the longest shown, is left out
        // altogether, its still too, whatever the component said.
        if let (Some(_), Some(Data::Photos(p))) = (&entry.media, data.as_mut()) {
            p.photos.retain(|ph| {
                ph.clip.as_ref().is_none_or(|c| {
                    c.seconds > 0 && c.seconds <= crate::capability::model::MAX_CLIP_SECONDS
                })
            });
            for ph in &mut p.photos {
                let ok = pack::integration::media_id_ok(&ph.id);
                ph.url = ok.then(|| format!("/media/{}/{}", b.id, ph.id));
                ph.clip = ph
                    .clip
                    .take()
                    .filter(|_| ok)
                    .map(|c| crate::capability::model::Clip {
                        seconds: c.seconds,
                        url: Some(format!("/media/{}/{}/clip", b.id, ph.id)),
                    });
            }
        }
        let state = new_state;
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
        l.read.cause = error.as_ref().and(cause);
        l.read.note = if error.is_none() { note } else { None };
        l.next = Instant::now() + every;
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Load (compiling once, in its own process) the component a binding's integration names,
    /// after checking its bytes against the manifest's hash.
    ///
    /// Call it from an async task or plain sync code, never from inside `spawn_blocking` or a
    /// `LocalSet`: a first compile runs under `block_in_place`, which panics there.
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
        // connection component load without all three checks in `connections`: frames on events
        // held to `on_events`, frames from actions held to `on_act`, and action targets pinned to
        // the intent's own parameters with `{params.<name>}` (docs/capabilities.md).
        // An mqtt connection has none of the three by construction, and needs none: it sends
        // nothing a component writes (ComponentHandler holds sends to its empty `on_events`, and
        // `integration_mqtt` drops them), and its topic allow-list is the admin's.
        // And before installed packs run any component, the paths it may ask the host to fetch
        // (with the host's auth header) need a declared limit too.
        .ok_or_else(|| format!("{}: only built-in packs run components so far", b.provider))?;
        let want = entry.component_sha256.as_deref().unwrap_or("");
        let have = sha256_hex(bytes);
        if have != want {
            return Err(format!(
                "{}: the component does not match its pinned hash",
                b.provider
            ));
        }
        let cached = |have: &str| {
            runtime
                .loaded
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(have)
                .cloned()
        };
        if let Some(l) = cached(&have) {
            return Ok(l);
        }
        // Compiling (in a separate process) and loading block. Off the async workers, so the
        // first poll after an install or an upgrade can't stall every request; one at a time, so
        // two bindings don't compile the same component over each other's files.
        let compile = || {
            let _installing = runtime.installing.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(l) = cached(&have) {
                return Ok(l);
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
                .insert(have.clone(), loaded.clone());
            Ok(loaded)
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) if rt.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(compile)
            }
            _ => compile(),
        }
    }

    /// Open the connections that bindings now need, and close the ones none needs any more.
    /// Bindings with the same provider and settings share one. The server calls this with
    /// [`Self::poll_due`]; it also notes which bindings are still waiting for a first answer.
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
                        entry.media.as_ref().map(|m| m.path.as_str()),
                        &b.provider,
                        entry.provides.clone(),
                        &b.settings,
                        visible_settings(entry, b, &self.household_zone()),
                        self.resolver.clone(),
                        self.socket_timing,
                        self.voice_tick.clone(),
                    )),
                    retry: None,
                },
                (Err(e), _) => Held {
                    socket: Arc::new(connections::Socket::failed(start_failure(&b.provider, &e))),
                    retry: Some(now + RETRY_AFTER),
                },
                (_, None) => Held {
                    socket: Arc::new(connections::Socket::failed(start_failure(
                        &b.provider,
                        "integrations are not running",
                    ))),
                    retry: Some(now + RETRY_AFTER),
                },
            };
            sockets.insert(key, held);
        }
        drop(sockets);
        // After the connections are started: the wait counts the service's time, not the
        // component's first compile.
        self.note_waiting(reg, bindings);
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
fn visible_settings(entry: &IntegrationEntry, b: &Binding, zone: &str) -> Value {
    let secret = |k: &str| {
        b.secret_keys.iter().any(|s| s == k)
            || entry
                .settings
                .iter()
                .any(|f| f.key == k && f.kind == SettingKind::Secret)
    };
    let mut visible: serde_json::Map<String, Value> = b
        .settings
        .iter()
        .filter(|(k, _)| !secret(k) || entry.expose_secrets.contains(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    // A time zone the admin left empty is the household's.
    let declares_zone = entry
        .settings
        .iter()
        .any(|f| f.key == "time_zone" && f.kind == SettingKind::Text);
    let empty = visible
        .get("time_zone")
        .and_then(Value::as_str)
        .is_none_or(|v| v.trim().is_empty());
    if declares_zone && empty {
        visible.insert("time_zone".into(), zone.into());
    }
    Value::Object(visible)
}

/// The headers the host adds for a binding's integration (its `auth`), for other host-side
/// fetches such as pictures.
pub fn auth_headers_for(entry: &IntegrationEntry, b: &Binding) -> Vec<(String, String)> {
    auth_headers(entry, b)
}

/// The header an integration's `auth` asks for, filled from the binding's secret. When the setting
/// is absent (an optional token the admin left empty: `check_settings` drops empty values), there
/// is no header at all, never an empty one.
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
pub(crate) fn fingerprint(b: &Binding) -> u64 {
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
    fn an_optional_auth_setting_left_empty_sends_no_header() {
        let reg = crate::pack::Registry::builtin_only();
        let entry = &reg.integration("json-feed/public").unwrap().entry;
        let given = |token: &str| {
            std::collections::BTreeMap::from([
                (
                    "url".to_string(),
                    "https://status.example/x.json".to_string(),
                ),
                ("token".to_string(), token.to_string()),
            ])
        };
        let bind = |settings| Binding {
            id: "b".into(),
            capability: Capability::Status,
            provider: "json-feed/public".into(),
            label: "B".into(),
            settings,
            is_default: true,
            secret_keys: vec![],
        };
        // Left empty: check_settings drops it, and there is no header at all.
        let empty = entry.check_settings(&given("  ")).unwrap();
        assert!(!empty.contains_key("token"));
        assert!(auth_headers(entry, &bind(empty)).is_empty());
        // Given: one header, with the prefix.
        let set = entry.check_settings(&given("invented-token")).unwrap();
        assert_eq!(
            auth_headers(entry, &bind(set)),
            [(
                "authorization".to_string(),
                "Bearer invented-token".to_string()
            )]
        );
    }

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
    fn a_component_asks_only_for_plain_paths_and_not_too_many() {
        let ok = asked_fetches(
            r#"{"fetch":[{"setting":"address","path":"/api/albums/a-1?withoutAssets=false"}]}"#,
        )
        .unwrap();
        assert_eq!(
            ok,
            [(
                "address".to_string(),
                "/api/albums/a-1?withoutAssets=false".to_string()
            )]
        );
        assert!(asked_fetches(r#"{"data":{}}"#).unwrap().is_empty());
        for bad in [
            r#"{"fetch":[{"setting":"address","path":"//elsewhere.example/x"}]}"#,
            r#"{"fetch":[{"setting":"address","path":"http://elsewhere.example/x"}]}"#,
            r#"{"fetch":[{"setting":"address","path":"/a b"}]}"#,
            r#"{"fetch":[{"setting":"address"}]}"#,
            r#"{"fetch":"all"}"#,
        ] {
            assert!(asked_fetches(bad).is_err(), "{bad}");
        }
        let many = serde_json::json!({ "fetch": vec![serde_json::json!({"setting":"a","path":"/x"}); MAX_ASKED_FETCHES + 1] });
        assert!(asked_fetches(&many.to_string()).is_err());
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

    #[test]
    fn an_empty_component_time_zone_is_the_household_s() {
        let reg = Registry::builtin_only();
        let entry = &reg.integration("ical/feeds").unwrap().entry;
        let b = |zone: Option<&str>| Binding {
            id: "family".into(),
            capability: Capability::Calendar,
            provider: "ical/feeds".into(),
            label: "Family".into(),
            settings: zone
                .map(|z| {
                    let mut m = serde_json::Map::new();
                    m.insert("time_zone".into(), z.into());
                    m
                })
                .unwrap_or_default(),
            is_default: true,
            secret_keys: vec![],
        };
        for empty in [None, Some(""), Some("  ")] {
            assert_eq!(
                visible_settings(entry, &b(empty), "Pacific/Auckland")["time_zone"],
                "Pacific/Auckland",
                "{empty:?}"
            );
        }
        // One the admin chose for this calendar stays.
        assert_eq!(
            visible_settings(entry, &b(Some("Asia/Kolkata")), "Pacific/Auckland")["time_zone"],
            "Asia/Kolkata"
        );
        // An integration without a time_zone setting gets none.
        let feed = &reg.integration("json-feed/public").unwrap().entry;
        let mut fb = b(None);
        fb.provider = "json-feed/public".into();
        assert!(
            visible_settings(feed, &fb, "Pacific/Auckland")
                .get("time_zone")
                .is_none()
        );
    }
}
