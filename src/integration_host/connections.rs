//! Component integrations that hold a connection (`connection = { kind = "websocket", ... }`,
//! or `kind = "mqtt"` for a read-only broker subscription: see [`crate::integration_mqtt`]).
//!
//! The host opens the socket to the address the admin bound ([`LocalEndpoint`]), signs in with
//! the secret, and keeps it up ([`integration_socket`]). The component is called once per event,
//! as for polling, with the op `open`, `message` (with `text`) or `closed` (with `reason`), and
//! answers with `data` (for any of the capabilities it provides), `state` and `send` (frames to
//! write). Actions call it with the op `act` (with `intent` and `params`) and write what it sends.
//!
//! Bindings of the same integration with the same settings share one connection: a Home
//! Assistant bound for lights and for weather is one socket. While the socket is down, cards keep
//! the last data, marked stale.
//!
//! ```text
//! input:  { "op": "open" | "message" | "closed" | "act", "now", "settings", "state",
//!           "text"? , "reason"?, "intent"?, "params"? }
//! output: { "data"?: { "<capability id>": <its shape>, ... }, "state"?, "send"?: [text, ...],
//!           "error"? }
//! ```

use super::{Read, Runtime, now_rfc3339, refused};
use crate::capability::{Capability, Data};
use crate::component;
use crate::egress::{self, LocalEndpoint, Resolve};
use crate::integration_mqtt as mqtt;
use crate::integration_socket::{
    self as socket, BoxStream, Dial, Event, Handler, Reply, Spec, Timing,
};
use crate::pack::integration::{
    Connection, ConnectionKind, SECRET_PLACEHOLDER, allowed_action_frame, allowed_frame,
    allowed_waiting_frame, waits_for_reply,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// What a binding reads when its connection is up but nothing has come of it for
/// [`Timing::first_answer`]: fixed words (`plain` says them for people).
pub const NO_ANSWER: &str = "the service hasn't answered since connecting";

/// The largest frame accepted from a connected service. A large home's full state can run to
/// several megabytes.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// The most state a connection's component may keep between calls. More than a polling one's: a
/// large home's entities have to fit, and there is one connection per service.
pub const MAX_CONNECTION_STATE_BYTES: usize = 4 * 1024 * 1024;
/// The most frames one component call may ask to send.
const MAX_SEND_FRAMES: usize = 256;
/// The largest frame a component may ask to send.
const MAX_SEND_BYTES: usize = 64 * 1024;
/// How long an action that waits for the service's reply (a search) waits for it.
pub const REPLY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The largest reply an action may return (as JSON text).
const MAX_REPLY_BYTES: usize = 64 * 1024;
/// The most replies one component call may report.
const MAX_REPLIES: usize = 64;

/// What an action waiting for the service's reply gets: the component's result, or why not.
type ReplyResult = Result<Value, String>;

/// The actions waiting for the service's reply now, by the key each one's frame carries (see
/// [`crate::pack::integration::REPLY`]). Only a key the host gave out and still waits on counts: a
/// reply to anything else is dropped.
#[derive(Default)]
struct Waiting(Mutex<HashMap<String, std::sync::mpsc::SyncSender<ReplyResult>>>);

impl Waiting {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, std::sync::mpsc::SyncSender<ReplyResult>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Wait for `key`'s reply.
    fn register(&self, key: &str) -> std::sync::mpsc::Receiver<ReplyResult> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.lock().insert(key.to_string(), tx);
        rx
    }

    /// Stop waiting for `key` (it timed out, or its frame wasn't sent).
    fn forget(&self, key: &str) {
        self.lock().remove(key);
    }

    /// The reply to `key`: to the action waiting for it, once; whether one was.
    fn deliver(&self, key: &str, r: ReplyResult) -> bool {
        match self.lock().remove(key) {
            Some(tx) => {
                let _ = tx.try_send(r);
                true
            }
            None => false,
        }
    }

    /// Every waiting action fails with `why` (the connection dropped).
    fn fail_all(&self, why: &str) {
        for (_, tx) in self.lock().drain() {
            let _ = tx.try_send(Err(why.to_string()));
        }
    }
}

/// One held connection and what it has produced.
pub(super) struct Socket {
    /// `None` when the component could not be loaded (see `failed`).
    shared: Option<Arc<Shared>>,
    failed: Option<String>,
    /// `None` when the connection could not be set up.
    connection: Option<Link>,
}

/// The live link: a WebSocket, or a read-only MQTT subscription.
enum Link {
    Ws(socket::Connection),
    Mqtt(mqtt::Connection),
}

impl Link {
    fn is_connected(&self) -> bool {
        match self {
            Link::Ws(c) => c.is_connected(),
            Link::Mqtt(c) => c.is_connected(),
        }
    }

    /// Why the last attempt to connect failed (a fixed message), while it isn't connected.
    fn failure(&self) -> Option<String> {
        match self {
            Link::Ws(c) => c.failure(),
            Link::Mqtt(_) => None,
        }
    }
}

pub(super) struct Shared {
    runtime: Arc<Runtime>,
    loaded: Arc<component::Loaded>,
    /// The settings the component sees (no secrets).
    settings: Value,
    provides: Vec<Capability>,
    /// The binding's provider, for the log.
    provider: String,
    /// What the component may send when it hears from the service (the manifest's `on_events`).
    on_events: Vec<std::collections::BTreeMap<String, String>>,
    /// What each intent may send (the manifest's `on_act`).
    on_act: std::collections::BTreeMap<String, Vec<std::collections::BTreeMap<String, String>>>,
    /// One component call at a time, so each sees the state the last one left.
    calls: Mutex<()>,
    inner: Mutex<Inner>,
    /// How long a connection may be up with nothing to show before its read says the service
    /// hasn't answered ([`Timing::first_answer`]).
    first_answer: std::time::Duration,
    /// Where pictures the component names may be fetched: the connection's address and the
    /// manifest's media prefix. `None` when the manifest declares no media.
    media: Option<(LocalEndpoint, String)>,
    /// Bumped when this connection's voice data changes, or the link drops (crate::voice).
    voice_tick: Arc<tokio::sync::watch::Sender<u64>>,
    /// Actions waiting for the service's reply.
    waiting: Waiting,
}

#[derive(Default)]
struct Inner {
    state: Value,
    data: HashMap<Capability, Data>,
    updated: Option<String>,
    error: Option<String>,
    /// Set once the component tried to send something its manifest doesn't allow; it stays for
    /// the life of the connection, so a card keeps saying so.
    refused: Option<String>,
    open: bool,
    /// When the connection last came up (`None` while it's down).
    opened_at: Option<std::time::Instant>,
    /// Pictures the component named, by item (a player's id): the id the host gave the picture,
    /// and its path under the connection's address. Replaced whenever the component sends `media`.
    pictures: HashMap<String, (String, String)>,
}

impl Socket {
    /// Set up and start the connection for an integration's binding settings.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        runtime: Arc<Runtime>,
        loaded: Arc<component::Loaded>,
        conn: &Connection,
        media_prefix: Option<&str>,
        provider: &str,
        provides: Vec<Capability>,
        settings: &serde_json::Map<String, Value>,
        visible: Value,
        resolver: Arc<dyn Resolve>,
        timing: Timing,
        voice_tick: Arc<tokio::sync::watch::Sender<u64>>,
    ) -> Self {
        let media = media_prefix.and_then(|prefix| {
            let address = settings.get(&conn.setting).and_then(Value::as_str)?;
            let ep = LocalEndpoint::parse(address).ok()?;
            Some((ep, prefix.to_string()))
        });
        let shared = Arc::new(Shared {
            runtime,
            loaded,
            settings: visible,
            provides,
            provider: provider.to_string(),
            on_events: conn.on_events.clone(),
            on_act: conn.on_act.clone(),
            calls: Mutex::default(),
            inner: Mutex::default(),
            first_answer: timing.first_answer,
            media,
            voice_tick,
            waiting: Waiting::default(),
        });
        let handler = Arc::new(ComponentHandler(shared.clone()));
        let started = match conn.kind {
            ConnectionKind::Websocket => spec(conn, settings).map(|(mut spec, endpoint)| {
                spec.label = provider.to_string();
                Link::Ws(socket::Connection::spawn(
                    spec,
                    Arc::new(EndpointDial { endpoint, resolver }),
                    handler,
                    timing,
                ))
            }),
            ConnectionKind::Mqtt => mqtt_spec(conn, settings).map(|(spec, endpoint)| {
                Link::Mqtt(mqtt::Connection::spawn(
                    spec,
                    Arc::new(EndpointDial { endpoint, resolver }),
                    handler,
                    timing,
                ))
            }),
        };
        let connection = match started {
            Ok(link) => Some(link),
            Err(e) => {
                shared.lock().error = Some(e);
                None
            }
        };
        Self {
            shared: Some(shared),
            failed: None,
            connection,
        }
    }

    /// A socket that could not be set up, so reads say why.
    pub(super) fn failed(error: String) -> Self {
        Self {
            shared: None,
            failed: Some(error),
            connection: None,
        }
    }

    /// Where a connection that has produced nothing yet stands, in fixed words for the log and
    /// for [`super::STILL_WAITING`]: never an address or anything the service said.
    pub(super) fn stage(&self) -> &'static str {
        let Some(shared) = &self.shared else {
            return super::STAGE_NOT_STARTED;
        };
        let open = shared.lock().open;
        match &self.connection {
            None => super::STAGE_NOT_STARTED,
            Some(_) if open => super::STAGE_SILENT,
            Some(_) => super::STAGE_CONNECTING,
        }
    }

    /// The path of a picture this connection's component named, by the id the host gave it.
    pub(super) fn picture_path(&self, id: &str) -> Option<String> {
        let shared = self.shared.as_ref()?;
        let inner = shared.lock();
        inner
            .pictures
            .values()
            .find(|(pid, _)| pid == id)
            .map(|(_, path)| path.clone())
    }

    /// What a binding reads. `binding` is its id: each binding sharing the connection gets
    /// picture addresses of its own (`/media/<binding>/<id>`).
    pub(super) fn read(&self, cap: Capability, binding: &str) -> Read {
        let Some(shared) = &self.shared else {
            return Read {
                data: None,
                updated: None,
                error: self.failed.clone(),
                cause: None,
                note: None,
            };
        };
        let inner = shared.lock();
        let mut data = inner.data.get(&cap).cloned();
        if let Some(Data::MediaPlayer(m)) = data.as_mut() {
            // Art only from the pictures the host gave ids to; anything else the component put
            // there is dropped.
            for p in &mut m.players {
                p.art_url = inner
                    .pictures
                    .get(&p.id)
                    .map(|(id, _)| format!("/media/{binding}/{id}"));
            }
        }
        let error = self.error(shared, &inner, data.is_some());
        Read {
            data,
            updated: inner.updated.clone(),
            error,
            cause: None,
            note: None,
        }
    }

    /// Whether a binding of capability `cap` has data now, and its error, without copying the
    /// data: what [`Self::read`] would say, for the log.
    pub(super) fn health(&self, cap: Capability) -> (bool, Option<String>) {
        let Some(shared) = &self.shared else {
            return (false, self.failed.clone());
        };
        let inner = shared.lock();
        let has = inner.data.contains_key(&cap);
        (has, self.error(shared, &inner, has))
    }

    /// The error a binding reads, given whether it has data.
    fn error(&self, shared: &Shared, inner: &Inner, has_data: bool) -> Option<String> {
        inner
            .error
            .clone()
            .or_else(|| inner.refused.clone())
            .or_else(|| match (inner.open, has_data) {
                // Down: why the last attempt failed, or, with data already shown, that the link
                // dropped. Before any attempt has failed and with nothing shown yet, it's waiting
                // for its first answer, not failing.
                (false, _) if self.connection.is_some() => self
                    .connection
                    .as_ref()
                    .and_then(|c| c.failure())
                    .or_else(|| has_data.then(|| "not connected to the service right now".into())),
                // Up, but nothing at all from the service for too long: it took the connection and
                // then never answered (a sign-in it didn't reply to, say). Said, rather than waiting
                // for good; the connection stays, and data that arrives later clears it. Any
                // capability's data counts, so a binding to one the service simply has none of
                // (no timers in the house) isn't called silent.
                (true, false)
                    if inner.data.is_empty()
                        && inner
                            .opened_at
                            .is_some_and(|t| t.elapsed() >= shared.first_answer) =>
                {
                    Some(NO_ANSWER.into())
                }
                _ => None,
            })
    }

    /// Ask the component to turn an intent into frames, and write them.
    pub(super) fn act(
        &self,
        intent: &str,
        params: &serde_json::Map<String, Value>,
    ) -> Result<Value, String> {
        let conn = match self.connection.as_ref().filter(|c| c.is_connected()) {
            Some(Link::Ws(c)) => c,
            // Read-only: nothing an intent asks for is ever published to a broker.
            Some(Link::Mqtt(_)) => {
                return Err(format!(
                    "{intent}: an MQTT connection only reads; it takes no actions"
                ));
            }
            None => return Err("not connected to the service right now".into()),
        };
        let shared = self
            .shared
            .as_ref()
            .ok_or("not connected to the service right now")?;
        let patterns = shared.on_act.get(intent).map(Vec::as_slice).unwrap_or(&[]);
        // An action whose answer is the service's reply (a search): the host gives it a key, which
        // the frame must carry (`{reply}`), and the component reports the reply to that key when it
        // comes. Only this action's own frame can be answered for it.
        let key = waits_for_reply(patterns).then(|| crate::settings::new_token()[..24].to_string());
        let mut input = json!({ "op": "act", "intent": intent, "params": params });
        if let Some(k) = &key {
            input["reply"] = json!(k);
        }
        let out = shared.call(input, false);
        if let Some(e) = out.error {
            return Err(crate::plain::action(&shared.provider, &e));
        }
        // Only what the manifest lets this intent send, or nothing at all: a component can't turn
        // a granted intent into another call.
        let mut checked = Vec::with_capacity(out.send.len());
        for frame in &out.send {
            let allowed = match &key {
                Some(k) => allowed_waiting_frame(frame, patterns, params, k),
                None => allowed_action_frame(frame, patterns, params),
            };
            match allowed {
                Some(c) => checked.push(c),
                None => {
                    tracing::warn!(
                        "integration {}: refused an action ({intent}) that sent {}: not in its manifest's on_act",
                        shared.provider,
                        frame_type(frame)
                    );
                    shared.lock().refused = Some(
                        "the integration tried to send something an action doesn't allow; not sent"
                            .into(),
                    );
                    return Err(format!(
                        "{intent}: the integration tried to send something this action doesn't allow; nothing was sent"
                    ));
                }
            }
        }
        let n = checked.len();
        let Some(key) = key else {
            conn.send(checked)?;
            return Ok(json!({ "sent": n }));
        };
        if !checked.iter().any(|f| f.contains(key.as_str())) {
            return Err(format!(
                "{intent}: the integration sent nothing to answer; nothing was sent"
            ));
        }
        // Waiting before sending, so a quick reply isn't missed.
        let rx = shared.waiting.register(&key);
        if let Err(e) = conn.send(checked) {
            shared.waiting.forget(&key);
            return Err(e);
        }
        match rx.recv_timeout(REPLY_WAIT) {
            // Checked like data: only the shape this action returns (the component sees the key, so
            // the key binds a reply to this action, not to the service).
            Ok(Ok(result)) => crate::capability::model::checked_result(intent, result)
                .map(|result| json!({ "sent": n, "result": result })),
            Ok(Err(e)) => Err(crate::plain::action(&shared.provider, &e)),
            Err(_) => {
                shared.waiting.forget(&key);
                Err(format!(
                    "{intent}: the service didn't answer within {} seconds",
                    REPLY_WAIT.as_secs()
                ))
            }
        }
    }
}

/// The handshake URL and first frame for a binding's settings, and the endpoint to dial.
fn spec(
    conn: &Connection,
    settings: &serde_json::Map<String, Value>,
) -> Result<(Spec, LocalEndpoint), String> {
    let address = settings
        .get(&conn.setting)
        .and_then(Value::as_str)
        .ok_or("the service's address is not set")?;
    let endpoint = LocalEndpoint::parse(address).map_err(|e| refused(&e))?;
    let mut spec = Spec::new(
        endpoint
            .websocket_url(&conn.path)
            .map_err(|e| refused(&e))?,
    );
    spec.max_message = MAX_MESSAGE_BYTES;
    if let Some(a) = &conn.auth {
        let secret = settings
            .get(&a.setting)
            .and_then(Value::as_str)
            .ok_or("the sign-in secret is not set")?;
        // Escaped as JSON string text, so a secret can't change the frame's shape.
        let escaped = serde_json::to_string(secret).map_err(|e| e.to_string())?;
        let escaped = &escaped[1..escaped.len() - 1];
        spec.first_message = Some(a.first_message.replacen(SECRET_PLACEHOLDER, escaped, 1));
    }
    Ok((spec, endpoint))
}

/// The sign-in, topic filters and broker to dial for an mqtt binding's settings.
fn mqtt_spec(
    conn: &Connection,
    settings: &serde_json::Map<String, Value>,
) -> Result<(mqtt::Spec, LocalEndpoint), String> {
    let text = |key: &str| settings.get(key).and_then(Value::as_str);
    let address = text(&conn.setting).ok_or("the broker's address is not set")?;
    let endpoint = LocalEndpoint::parse(address).map_err(|e| refused(&e))?;
    if !endpoint.is_mqtt() {
        return Err("give the broker's mqtt:// or mqtts:// address".into());
    }
    let topics = conn.topics.as_deref().and_then(text).unwrap_or("");
    let filters = mqtt::filters(topics)?;
    let login = match &conn.login {
        None => None,
        Some(l) => match (text(&l.username), text(&l.password)) {
            (Some(u), Some(p)) => Some((u.to_string(), p.to_string())),
            (None, None) => None,
            _ => return Err("give both the broker's user name and password, or neither".into()),
        },
    };
    let spec = mqtt::Spec {
        client_id: client_id(),
        login,
        filters,
        max_payload: mqtt::MAX_PAYLOAD,
    };
    Ok((spec, endpoint))
}

/// A client id for one connection: unique, so two Den Dash links to one broker don't push each
/// other off, and telling the broker nothing about the house.
fn client_id() -> String {
    let mut b = [0u8; 6];
    if getrandom::fill(&mut b).is_err() {
        use std::hash::{BuildHasher, Hasher};
        let n = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        b.copy_from_slice(&n.to_le_bytes()[..6]);
    }
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("den-dash-{hex}")
}

/// The most pictures one component answer may name.
const MAX_PICTURES: usize = 256;

/// A picture the component named, as a path the host will fetch: a path, or an address on the
/// connection's own scheme, host and port (anything else, such as an image on the internet, is
/// dropped). The part before any `?` must be the manifest's prefix, or it followed by plain
/// `/`-separated levels, so no dot segment or encoding can climb out of it.
fn picture_path(ep: &LocalEndpoint, prefix: &str, raw: &str) -> Option<String> {
    if raw.len() > 2000
        || raw.contains(|c: char| c.is_whitespace() || c.is_control() || c == '#' || c == '\\')
    {
        return None;
    }
    let path = if raw.starts_with('/') && !raw.starts_with("//") {
        raw.to_string()
    } else {
        let u = url::Url::parse(raw).ok()?;
        let tls = match u.scheme() {
            "http" | "ws" => false,
            "https" | "wss" => true,
            _ => return None,
        };
        let same = tls == ep.tls()
            && u.username().is_empty()
            && u.password().is_none()
            && u.host_str().is_some_and(|h| same_host(h, ep.host()))
            && u.port_or_known_default() == Some(ep.port());
        if !same {
            return None;
        }
        match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_string(),
        }
    };
    let (before, _) = path.split_once('?').unwrap_or((&path, ""));
    let rest = before.strip_prefix(prefix)?;
    let plain = rest.is_empty()
        || (rest.starts_with('/')
            && rest[1..].split('/').all(|l| {
                !l.is_empty()
                    && l.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            }));
    plain.then_some(path)
}

/// Whether two host names or addresses are the same host: case and a trailing dot aside, and
/// addresses compared as addresses (`[2001:db8::10]` is `2001:db8:0:0:0:0:0:10`).
fn same_host(a: &str, b: &str) -> bool {
    let norm = |h: &str| {
        h.trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.')
            .to_ascii_lowercase()
    };
    let (a, b) = (norm(a), norm(b));
    match (a.parse::<std::net::IpAddr>(), b.parse::<std::net::IpAddr>()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// What one component call came to.
struct Outcome {
    send: Vec<String>,
    error: Option<String>,
    stop: bool,
    /// Replies the component reports to waiting actions, by key.
    replies: Vec<(String, ReplyResult)>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Call the component with `input` plus the common fields, and keep its state and data.
    /// `record_error`: whether an error it reports describes the connection (events) rather than
    /// one request (actions).
    fn call(&self, mut input: Value, record_error: bool) -> Outcome {
        let _one = self.calls.lock().unwrap_or_else(|p| p.into_inner());
        input["now"] = json!(now_rfc3339());
        input["settings"] = self.settings.clone();
        input["state"] = self.lock().state.clone();
        let text = input.to_string();
        let out = match self.runtime.host.render(&self.loaded, &text) {
            Ok(t) => interpret_all(&t, &self.provides),
            Err(e) => Answer {
                error: Some(e.to_string()),
                ..Answer::default()
            },
        };
        let mut inner = self.lock();
        if let Some(s) = out.state {
            inner.state = s;
        }
        if let Some(named) = out.media {
            inner.pictures = match &self.media {
                Some((ep, prefix)) => named
                    .into_iter()
                    .filter_map(|(item, raw)| {
                        let path = picture_path(ep, prefix, &raw)?;
                        let id = super::sha256_hex(path.as_bytes())[..24].to_string();
                        Some((item, (id, path)))
                    })
                    .collect(),
                None => HashMap::new(),
            };
        }
        // What a voice satellite is doing changes many times a minute: watchers hear of it
        // (crate::voice) only when it does change.
        let mut voice_changed = out
            .data
            .get(&Capability::Voice)
            .is_some_and(|v| inner.data.get(&Capability::Voice) != Some(v));
        if !out.data.is_empty() {
            inner.data.extend(out.data);
            inner.updated = Some(now_rfc3339());
        }
        // So is an error set or cleared with the same voice data: a satellite reads unavailable
        // while its connection fails, and comes back when it stops.
        if record_error && inner.error != out.error && inner.data.contains_key(&Capability::Voice) {
            voice_changed = true;
        }
        if record_error {
            inner.error = out.error.clone();
        }
        if voice_changed {
            self.voice_tick.send_modify(|n| *n = n.wrapping_add(1));
        }
        Outcome {
            send: out.send,
            error: out.error,
            stop: out.stop,
            replies: out.replies,
        }
    }
}

struct ComponentHandler(Arc<Shared>);

impl Handler for ComponentHandler {
    fn on_event(&self, event: Event) -> Reply {
        let input = match event {
            Event::Open => {
                let mut inner = self.0.lock();
                inner.open = true;
                inner.opened_at = Some(std::time::Instant::now());
                // Back after a drop: a satellite it holds reads again, so watchers look.
                let had_voice = inner.data.contains_key(&Capability::Voice);
                drop(inner);
                if had_voice {
                    self.0.voice_tick.send_modify(|n| *n = n.wrapping_add(1));
                }
                json!({ "op": "open" })
            }
            Event::Message(text) => json!({ "op": "message", "text": text }),
            Event::Messages(texts) => json!({ "op": "messages", "texts": texts }),
            Event::Closed(reason) => {
                let mut inner = self.0.lock();
                inner.open = false;
                inner.opened_at = None;
                // A satellite whose link is down reads unavailable: say so to watchers.
                let had_voice = inner.data.contains_key(&Capability::Voice);
                drop(inner);
                if had_voice {
                    self.0.voice_tick.send_modify(|n| *n = n.wrapping_add(1));
                }
                json!({ "op": "closed", "reason": reason })
            }
        };
        let closed = input["op"] == "closed";
        // Only what the service sent can answer a waiting action.
        let heard = input["op"] == "message" || input["op"] == "messages";
        let out = self.0.call(input, !closed);
        if heard {
            for (key, r) in out.replies {
                if !self.0.waiting.deliver(&key, r) {
                    tracing::debug!(
                        "integration {}: a reply nothing waits for (late, or not asked for); dropped",
                        self.0.provider
                    );
                }
            }
        }
        if closed {
            self.0
                .waiting
                .fail_all("the connection to the service dropped before it answered");
        }
        if closed {
            // The link is down: keep the data, marked stale. A reason the service gave (a refused
            // token, say) says more than "not connected", so it stays.
            self.0
                .lock()
                .error
                .get_or_insert_with(|| "not connected to the service right now".into());
        }
        if out.stop {
            // Not dialled again until the binding's settings change (a new connection).
            self.0
                .lock()
                .error
                .get_or_insert_with(|| "the integration stopped the connection".into());
        }
        // Only what the manifest lets it send on an event: a component can't make a service call
        // here that no intent asked for.
        let mut send = Vec::with_capacity(out.send.len());
        let mut refused = 0usize;
        for frame in out.send {
            if let Some(checked) = allowed_frame(&frame, &self.0.on_events) {
                send.push(checked);
            } else {
                refused += 1;
                tracing::warn!(
                    "integration {}: refused a frame sent on an event ({}): not in its manifest's on_events",
                    self.0.provider,
                    frame_type(&frame)
                );
            }
        }
        if refused > 0 {
            self.0.lock().refused = Some(format!(
                "the integration tried to send {refused} message{} it isn't allowed to; not sent",
                if refused == 1 { "" } else { "s" }
            ));
        }
        Reply {
            send,
            stop: out.stop,
        }
    }
}

/// A frame's `type` for the log, bounded and plain; never the frame itself, which can hold data.
fn frame_type(frame: &str) -> String {
    serde_json::from_str::<Value>(frame)
        .ok()
        .and_then(|v| v.get("type").and_then(Value::as_str).map(str::to_string))
        .map(|t| {
            t.chars()
                .filter(|c| c.is_ascii_alphanumeric() || "_/.-".contains(*c))
                .take(64)
                .collect()
        })
        .unwrap_or_else(|| "no type".into())
}

#[derive(Default)]
struct Answer {
    data: HashMap<Capability, Data>,
    state: Option<Value>,
    send: Vec<String>,
    error: Option<String>,
    /// End the connection and don't redial (a refused sign-in).
    stop: bool,
    /// Pictures named by item (`media`), unchecked: an address or path for each.
    media: Option<Vec<(String, String)>>,
    /// Replies to waiting actions (`replies`): each one's key and result, or why not.
    replies: Vec<(String, ReplyResult)>,
}

/// Read a connected component's answer: checked data for each capability it provides, new state,
/// frames to send and an error.
fn interpret_all(text: &str, provides: &[Capability]) -> Answer {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return Answer {
            error: Some("the component's answer is not JSON".into()),
            ..Answer::default()
        };
    };
    let mut a = Answer {
        stop: v.get("stop").and_then(Value::as_bool).unwrap_or(false),
        error: v
            .get("error")
            .and_then(Value::as_str)
            .map(|e| e.chars().take(300).collect()),
        ..Answer::default()
    };
    if let Some(s) = v.get("state") {
        if s.to_string().len() <= MAX_CONNECTION_STATE_BYTES {
            a.state = Some(s.clone());
        } else {
            a.error
                .get_or_insert_with(|| "the component's state is too large".into());
        }
    }
    if let Some(m) = v.get("media").and_then(Value::as_object) {
        a.media = Some(
            m.iter()
                .take(MAX_PICTURES)
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect(),
        );
    }
    for &cap in provides {
        if let Some(d) = v.get("data").and_then(|d| d.get(cap.id())) {
            match Data::parse(cap, d.clone()) {
                Ok(d) => {
                    a.data.insert(cap, d);
                }
                Err(e) => {
                    a.error.get_or_insert_with(|| {
                        format!(
                            "the component's {cap} data is not valid: {}",
                            e.chars().take(200).collect::<String>()
                        )
                    });
                }
            }
        }
    }
    match v.get("replies") {
        None | Some(Value::Null) => {}
        Some(Value::Array(rs)) if rs.len() <= MAX_REPLIES => {
            for r in rs {
                let Some(to) = r
                    .get("to")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty() && t.len() <= 128)
                else {
                    continue;
                };
                let result = match r.get("error").and_then(Value::as_str) {
                    Some(e) => Err(e.chars().take(300).collect()),
                    None => {
                        let v = r.get("result").cloned().unwrap_or(Value::Null);
                        if v.to_string().len() > MAX_REPLY_BYTES {
                            Err("the service's answer was too large".into())
                        } else {
                            Ok(v)
                        }
                    }
                };
                a.replies.push((to.to_string(), result));
            }
        }
        Some(_) => {
            a.error.get_or_insert_with(|| {
                format!("the component's replies must be a list of up to {MAX_REPLIES}")
            });
        }
    }
    match v.get("send") {
        None | Some(Value::Null) => {}
        Some(Value::Array(frames)) if frames.len() <= MAX_SEND_FRAMES => {
            for f in frames {
                let f = match f {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if f.len() > MAX_SEND_BYTES {
                    a.error
                        .get_or_insert_with(|| "the component asked to send too much".into());
                    a.send.clear();
                    break;
                }
                a.send.push(f);
            }
        }
        Some(_) => {
            a.error.get_or_insert_with(|| {
                format!("the component's send must be a list of up to {MAX_SEND_FRAMES} frames")
            });
        }
    }
    a
}

/// Dials the admin-bound address: resolved and checked before every connection, then TLS when
/// the address is `https` or `wss`.
struct EndpointDial {
    endpoint: LocalEndpoint,
    resolver: Arc<dyn Resolve>,
}

impl Dial for EndpointDial {
    fn dial(&self) -> Pin<Box<dyn Future<Output = Result<BoxStream, String>> + Send + '_>> {
        Box::pin(async move {
            let addr = self
                .endpoint
                .resolve(self.resolver.clone())
                .await
                .map_err(|e| refused(&e))?;
            let tcp = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|e| refused(&egress::connect_failure(&e)))?;
            if !self.endpoint.tls() {
                return Ok(Box::new(tcp) as BoxStream);
            }
            let tls = tokio_rustls::TlsConnector::from(egress::client_config()?);
            let name = rustls::pki_types::ServerName::try_from(self.endpoint.host().to_string())
                .map_err(|_| "not a usable address".to_string())?;
            let stream = tls
                .connect(name, tcp)
                .await
                .map_err(|e| refused(&egress::handshake_failure(&e)))?;
            Ok(Box::new(stream) as BoxStream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_are_read_bounded_and_only_ones_waited_for_are_delivered() {
        let big = "x".repeat(MAX_REPLY_BYTES + 1);
        let a = interpret_all(
            &json!({ "replies": [
                { "to": "k1", "result": { "items": [1, 2] } },
                { "to": "k2", "error": "no such thing" },
                { "to": "k3", "result": big },
                { "result": 1 },
            ] })
            .to_string(),
            &[],
        );
        assert_eq!(a.replies.len(), 3);
        assert_eq!(a.replies[0], ("k1".into(), Ok(json!({ "items": [1, 2] }))));
        assert_eq!(a.replies[1], ("k2".into(), Err("no such thing".into())));
        assert!(a.replies[2].1.as_ref().unwrap_err().contains("too large"));
        let bad = interpret_all(r#"{"replies":{"to":"k"}}"#, &[]);
        assert!(bad.replies.is_empty() && bad.error.is_some());

        let w = Waiting::default();
        let rx = w.register("k1");
        // A key nothing waits for: dropped.
        assert!(!w.deliver("other", Ok(json!(1))));
        assert!(w.deliver("k1", Ok(json!("found"))));
        assert_eq!(rx.recv().unwrap(), Ok(json!("found")));
        // Answered once: a second reply to the same key is dropped.
        assert!(!w.deliver("k1", Ok(json!("again"))));
        // A drop fails whoever still waits.
        let rx2 = w.register("k2");
        w.fail_all("dropped");
        assert_eq!(rx2.recv().unwrap(), Err("dropped".into()));
        // Forgotten (timed out): a late reply finds nobody.
        let _rx3 = w.register("k3");
        w.forget("k3");
        assert!(!w.deliver("k3", Ok(json!(1))));
    }

    #[test]
    fn answers_are_checked_per_capability() {
        let a = interpret_all(
            r#"{"data":{"presence":{"people":[]},"lights":{"bad":1}},"send":["x",{"id":1}],"state":{"n":1}}"#,
            &[Capability::Presence, Capability::Lights],
        );
        assert!(a.data.contains_key(&Capability::Presence));
        assert!(!a.data.contains_key(&Capability::Lights));
        assert!(a.error.unwrap().contains("lights"));
        assert_eq!(a.send, ["x", r#"{"id":1}"#]);
        assert_eq!(a.state, Some(json!({"n": 1})));
    }

    #[test]
    fn a_capability_it_does_not_provide_is_ignored() {
        let a = interpret_all(
            r#"{"data":{"presence":{"people":[]}}}"#,
            &[Capability::Lights],
        );
        assert!(a.data.is_empty() && a.error.is_none());
    }

    #[test]
    fn too_many_or_too_large_frames_are_refused() {
        let big = "x".repeat(MAX_SEND_BYTES + 1);
        let a = interpret_all(&json!({ "send": [big] }).to_string(), &[]);
        assert!(a.send.is_empty() && a.error.is_some());
        let a = interpret_all(r#"{"send":"not a list"}"#, &[]);
        assert!(a.send.is_empty() && a.error.is_some());
    }

    #[test]
    fn the_secret_is_escaped_into_the_first_frame() {
        let conn: Connection = toml::from_str(
            r#"
            kind = "websocket"
            setting = "address"
            path = "/api/websocket"
            auth = { setting = "token", first_message = '{"type":"auth","access_token":"{secret}"}' }
            "#,
        )
        .unwrap();
        let settings = json!({ "address": "http://hub.example:8123", "token": "in\"vented" });
        let (spec, _) = spec(&conn, settings.as_object().unwrap()).unwrap();
        assert_eq!(spec.url, "ws://hub.example:8123/api/websocket");
        let first: Value = serde_json::from_str(spec.first_message.as_deref().unwrap()).unwrap();
        assert_eq!(first["access_token"], "in\"vented");
        assert_eq!(first.as_object().unwrap().len(), 2);
    }

    #[test]
    fn a_bad_address_is_reported_without_echoing_it() {
        let conn: Connection = toml::from_str(
            r#"kind = "websocket"
setting = "address""#,
        )
        .unwrap();
        let settings = json!({ "address": "http://169.254.169.254/invented" });
        let err = spec(&conn, settings.as_object().unwrap()).unwrap_err();
        assert!(
            !err.contains("169.254") && !err.contains("invented"),
            "{err}"
        );
    }

    fn mqtt_conn(login: bool) -> Connection {
        let login = if login {
            r#"login = { username = "user", password = "password" }"#
        } else {
            ""
        };
        toml::from_str(&format!(
            "kind = \"mqtt\"\nsetting = \"broker\"\ntopics = \"topics\"\n{login}"
        ))
        .unwrap()
    }

    #[test]
    fn an_mqtt_binding_signs_in_and_subscribes_to_its_topics_only() {
        let conn = mqtt_conn(true);
        let settings = json!({ "broker": "mqtts://broker.example", "topics": "lab/status/+, lab/jobs/#",
                               "user": "dash", "password": "in\"vented" });
        let (spec, endpoint) = mqtt_spec(&conn, settings.as_object().unwrap()).unwrap();
        assert!(endpoint.tls() && endpoint.is_mqtt());
        assert_eq!(endpoint.port(), 8883);
        assert_eq!(spec.filters, ["lab/status/+", "lab/jobs/#"]);
        assert_eq!(spec.login, Some(("dash".into(), "in\"vented".into())));
        assert_eq!(spec.max_payload, mqtt::MAX_PAYLOAD);
        assert!(spec.client_id.starts_with("den-dash-"));
        // Unique per connection, so two links to one broker don't push each other off.
        let (again, _) = mqtt_spec(&conn, settings.as_object().unwrap()).unwrap();
        assert_ne!(spec.client_id, again.client_id);

        let half = json!({ "broker": "mqtt://broker.example", "topics": "lab/x", "user": "dash" });
        let err = mqtt_spec(&conn, half.as_object().unwrap()).unwrap_err();
        assert!(err.contains("neither"), "{err}");
        for (broker, topics) in [
            ("http://broker.example", "lab/x"),
            ("mqtt://broker.example", "#"),
        ] {
            let s = json!({ "broker": broker, "topics": topics });
            assert!(
                mqtt_spec(&mqtt_conn(false), s.as_object().unwrap()).is_err(),
                "{broker} {topics}"
            );
        }
    }

    #[test]
    fn a_picture_is_only_under_the_connection_s_address_and_prefix() {
        let ep = LocalEndpoint::parse("http://music.example:8095").unwrap();
        let ok = |raw: &str| picture_path(&ep, "/imageproxy", raw);
        assert_eq!(
            ok("http://music.example:8095/imageproxy?path=a%2Fb.jpg&size=512").as_deref(),
            Some("/imageproxy?path=a%2Fb.jpg&size=512")
        );
        assert_eq!(
            ok("http://MUSIC.example:8095/imageproxy").as_deref(),
            Some("/imageproxy")
        );
        assert_eq!(
            ok("/imageproxy/covers/x?s=1").as_deref(),
            Some("/imageproxy/covers/x?s=1")
        );
        assert_eq!(
            ok("ws://music.example:8095/imageproxy").as_deref(),
            Some("/imageproxy")
        );
        for bad in [
            "https://music.example:8095/imageproxy",
            "http://music.example:8096/imageproxy",
            "http://music.example/imageproxy",
            "http://other.example:8095/imageproxy",
            "http://u:p@music.example:8095/imageproxy",
            "https://cdn.example/cover.jpg",
            "//music.example:8095/imageproxy",
            "/imageproxyx",
            "/imageproxy/../api",
            "/imageproxy/%2e%2e/api",
            "/imageproxy/./x",
            "/imageproxy//x",
            "/api/imageproxy",
            "/imageproxy?x=1#frag",
            "/imageproxy?x=a b",
            "file:///imageproxy",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
        assert_eq!(ok(&format!("/imageproxy?p={}", "x".repeat(2000))), None);
        // The same host, written another way.
        assert!(ok("http://music.example.:8095/imageproxy").is_some());
        let v6 = LocalEndpoint::parse("http://[2001:db8:0:0:0:0:0:10]:8095").unwrap();
        assert!(
            picture_path(&v6, "/imageproxy", "http://[2001:DB8::10]:8095/imageproxy").is_some()
        );
        assert!(
            picture_path(&v6, "/imageproxy", "http://[2001:db8::11]:8095/imageproxy").is_none()
        );
    }
}
