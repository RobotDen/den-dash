//! The integration plugin kind (D2, D14): a plugin that provides capabilities.
//!
//! A manifest lists integrations under `[[integrations]]`, each with the capabilities it provides,
//! the settings an admin fills in when binding it, and where its data comes from:
//!
//! - `source = "static"`: data in a file of the pack, checked against each capability's shape.
//!   Nothing runs, so this fits the pack tier; the sample household's data comes this way.
//! - `source = "component"`: a WebAssembly component (`component = "…wasm"`) with the network hosts
//!   it may reach (`hosts`, its permission list, D4). Runs in the component host from milestone 1
//!   step 5 on.
//! - `source = "connector"`: a program outside the portal that pushes data with a token. Comes with
//!   the API for it.
//!
//! Until their steps land, the portal reads and checks component and connector entries but does
//! not install or run them.

use crate::capability::{Capability, Data};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationEntry {
    pub id: String,
    pub name: String,
    /// The capabilities this integration provides.
    pub provides: Vec<Capability>,
    pub source: IntegrationSource,
    /// `static`: the data file, relative to the pack's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// `component`: the component file, relative to the pack's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// `component`: the host names it may reach, exactly (D4). Shown to the admin before install.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// What an admin fills in when binding this integration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingField>,
    /// `component`: the component's SHA-256, lower-case hex (D5: prebuilt, pinned by hash). The
    /// host refuses a component whose bytes don't match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_sha256: Option<String>,
    /// `component`: what the host fetches for it, and how often (see `crate::integration_host`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// `component`: secret settings the component may see. By default it sees none: the host
    /// uses secrets (fetch addresses, `auth`) on its behalf.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expose_secrets: Vec<String>,
    /// `component`: a secret setting the host sends as a request header with every fetch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    /// `component`: a connection the host keeps open for it (see `crate::integration_socket`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<Connection>,
    /// `connector`: the secret setting a program pushing data proves it knows
    /// (see `crate::push`). A connector without one can't be pushed to; other sources can't have
    /// one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_secret: Option<String>,
    /// `component`: pictures the portal serves for it (see [`Media`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    /// `static`: the day its data's dates are written for (YYYY-MM-DD). When set, every date and
    /// time in the data moves by whole days so that this day is today in the household's time
    /// zone: a sample that never goes stale (see `crate::today::shift_dates`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dates_from: Option<String>,
}

/// The fewest characters a connector's push secret may have: long enough that guessing it is
/// hopeless, whether it is sent as a token or used as a signing key.
pub const MIN_PUSH_SECRET: usize = 32;

/// What the host polls for a component integration: every address in the named settings (each
/// holds one or more https addresses, separated by spaces), every `every_secs` seconds.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Poll {
    pub settings: Vec<String>,
    pub every_secs: u64,
    /// For a polled `local_url` setting: the paths under that address to fetch (the address
    /// itself when empty). Other settings hold the full addresses they fetch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

/// Pictures a component integration lists, served by the portal at `/media/<binding>/<id>`: the
/// host fetches `path` (with `{id}` and `{size}` filled in) under the `local_url` setting's
/// address, and passes on only raster images (`crate::art`).
///
/// For an integration that holds a connection, `path` is instead the prefix of the paths its
/// component names for pictures (a player's art): the component answers with `media`, a path for
/// each item, the host gives each path an id of its own, and serves only those, under the
/// connection's address.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    pub setting: String,
    pub path: String,
    /// The sizes a card may ask for (`?size=`); the first is the default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sizes: Vec<String>,
    /// The size an enlarged picture asks for once it is zoomed (`?size=large`). A service may not
    /// have it for every picture: the enlarged picture then stays at the size it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub large: Option<String>,
    /// Where a clip streams from (D52), with `{id}` once: the service's playback stream (its
    /// transcoded copy, never an original). Served at `/media/<binding>/<id>/clip`, for an id the
    /// component listed as a clip. Polled integrations only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
}

/// A path under an admin-bound address that a pack may name: starts with one `/`, at most 200
/// plain characters, no fragment, backslash, whitespace or control characters.
pub fn plain_path(p: &str) -> bool {
    p.starts_with('/')
        && !p.starts_with("//")
        && p.len() <= 200
        && !p.contains(|c: char| c.is_whitespace() || c.is_control() || c == '#' || c == '\\')
}

/// A picture id a component may name, safe to put in a path: 1 to 100 of A-Z, a-z, 0-9, - and _.
pub fn media_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A header the host adds to a component integration's fetches, from a secret setting.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Auth {
    pub setting: String,
    pub header: String,
    #[serde(default)]
    pub prefix: String,
}

/// A connection the host holds for a component integration, to the address an admin bound in a
/// `local_url` setting. The component hears what arrives and says what to send; it never holds
/// the socket, the address or the secret.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub kind: ConnectionKind,
    /// The `local_url` setting that holds the service's address.
    pub setting: String,
    /// The path under that address, like `/api/websocket`.
    #[serde(default)]
    pub path: String,
    /// How the host signs in, before the component hears of the connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<ConnectionAuth>,
    /// The frames the component may send when it hears from the service (open, message, closed),
    /// as patterns: a frame must be a JSON object whose fields equal every field of one pattern,
    /// like `{ type = "call_service", domain = "todo", service = "get_items" }`. Anything else is
    /// refused. Empty, nothing may be sent on an event. Frames that carry out an intent (op
    /// `act`) are held to `on_act` instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_events: Vec<BTreeMap<String, String>>,
    /// The frames each intent may send (op `act`), as patterns like `on_events`'s, by intent
    /// name: `"lights.turn_on" = [{ type = "call_service", domain = "light", service = "turn_on" }]`.
    /// An action whose frames don't all match its intent's patterns is refused and nothing is
    /// sent; an intent not listed can't send anything.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub on_act: BTreeMap<String, Vec<BTreeMap<String, String>>>,
    /// `mqtt`: the text setting holding the topic filters the admin allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topics: Option<String>,
    /// `mqtt`: the settings for the broker's sign-in, if it asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<MqttLogin>,
}

/// At most [`MAX_EVENT_PATTERNS`] patterns, each 1 to 8 fields of plain names and text.
/// At most [`MAX_EVENT_PATTERNS`] patterns, each 1 to 8 fields. A field's key is a name, or a
/// dotted path into nested objects (`target.entity_id`), of up to 4 names. A value is plain text,
/// or, where `params` is given (`on_act`), `{params.<name>}` for one of the intent's parameters.
fn check_patterns(
    patterns: &[BTreeMap<String, String>],
    params: Option<&[String]>,
) -> Result<(), String> {
    if patterns.len() > MAX_EVENT_PATTERNS {
        return Err(format!("more than {MAX_EVENT_PATTERNS} patterns"));
    }
    let name_ok = |n: &str| {
        !n.is_empty()
            && n.len() <= 64
            && n.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    };
    for p in patterns {
        let ok = !p.is_empty()
            && p.len() <= 8
            && p.iter().all(|(k, v)| {
                k.split('.').count() <= 4
                    && k.split('.').all(name_ok)
                    && !v.is_empty()
                    && v.len() <= 128
                    && !v.contains(char::is_control)
            });
        if !ok {
            return Err("each pattern is 1 to 8 fields of plain names and text".into());
        }
        for v in p.values() {
            if v == ANY && params.is_none() {
                return Err(format!("{v}: only actions' patterns can use {ANY}"));
            }
            if v == REPLY && params.is_none() {
                return Err(format!("{v}: only actions' patterns can use {REPLY}"));
            }
            if let Some(name) = param_ref(v) {
                match params {
                    None => return Err(format!("{v}: only actions' patterns can name parameters")),
                    Some(known) if !known.iter().any(|k| k == name) => {
                        return Err(format!("{v}: the action has no parameter {name}"));
                    }
                    Some(_) => {}
                }
            } else if v.starts_with("{params.") {
                return Err(format!("{v}: a parameter is written {{params.<name>}}"));
            }
        }
    }
    Ok(())
}

/// The parameter a pattern value names, for `{params.<name>}`.
fn param_ref(v: &str) -> Option<&str> {
    v.strip_prefix("{params.")?
        .strip_suffix('}')
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

/// The most patterns a connection may declare in `on_events`, or per intent in `on_act`.
pub const MAX_EVENT_PATTERNS: usize = 32;

/// The frame to send for one a component sent on an event, if it matches one of the declared
/// patterns: the object that was checked, written out again, never the component's own text. A
/// text with a key twice could otherwise be checked by its last value and read by a receiver
/// that takes the first. Event patterns are open: a frame may carry fields they don't name.
pub fn allowed_frame(frame: &str, patterns: &[BTreeMap<String, String>]) -> Option<String> {
    matches(frame, patterns, None, false, None)
}

/// Like [`allowed_frame`], for a frame an action sends, with two differences:
/// - A pattern value `{params.<name>}` must equal the intent's own (already checked) parameter
///   `<name>`, and `{any}` takes any text or number, so the call goes to the thing the intent
///   names.
/// - The pattern is closed: every field the frame carries (but its top-level `id`) must be one the
///   pattern names. A second target (`target.area_id` next to a pinned `target.entity_id`) or an
///   extra change (a new name on an item being completed) can't ride along.
pub fn allowed_action_frame(
    frame: &str,
    patterns: &[BTreeMap<String, String>],
    params: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    matches(frame, patterns, Some(params), true, None)
}

/// Like [`allowed_action_frame`], for an action that waits for the service's reply: a pattern
/// value `{reply}` must equal `key`, the one the host gave this action, so only the frame this
/// action sent can be answered for it.
pub fn allowed_waiting_frame(
    frame: &str,
    patterns: &[BTreeMap<String, String>],
    params: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<String> {
    matches(frame, patterns, Some(params), true, Some(key))
}

/// Whether an intent's action patterns wait for the service's reply (one names `{reply}`).
pub fn waits_for_reply(patterns: &[BTreeMap<String, String>]) -> bool {
    patterns.iter().any(|p| p.values().any(|v| v == REPLY))
}

/// The placeholder an action pattern uses for "any text or number here".
pub const ANY: &str = "{any}";

/// The placeholder an action pattern uses for the key of the reply the action waits for: the
/// field (a request's message id, say) must carry the key the host gave the action.
pub const REPLY: &str = "{reply}";

fn matches(
    frame: &str,
    patterns: &[BTreeMap<String, String>],
    params: Option<&serde_json::Map<String, serde_json::Value>>,
    closed: bool,
    reply: Option<&str>,
) -> Option<String> {
    let Ok(f @ serde_json::Value::Object(_)) = serde_json::from_str::<serde_json::Value>(frame)
    else {
        return None;
    };
    // A field's text: a string, or a number by its text. Anything else matches nothing.
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let field = |path: &str| {
        path.split('.').try_fold(&f, |v, k| v.get(k)).and_then(|v| {
            if closed {
                text(v)
            } else {
                v.as_str().map(str::to_string)
            }
        })
    };
    let leaves = closed.then(|| {
        let mut out = Vec::new();
        leaf_paths(&f, String::new(), &mut out);
        out
    });
    // A key with a dot in it would read like a path ("target.entity_id" next to a real
    // target.entity_id): an action's frame may have none.
    if closed && has_dotted_key(&f) {
        return None;
    }
    let ok = patterns.iter().any(|p| {
        let fields_match = !p.is_empty()
            && p.iter().all(|(k, v)| {
                let Some(got) = field(k) else {
                    return false;
                };
                if closed && v == ANY {
                    return true;
                }
                if v == REPLY {
                    return closed && reply.is_some_and(|k| k == got);
                }
                match param_ref(v) {
                    Some(name) => params
                        .and_then(|ps| ps.get(name))
                        .and_then(text)
                        .is_some_and(|w| w == got),
                    None => *v == got,
                }
            });
        let nothing_else = leaves
            .as_ref()
            .is_none_or(|ls| ls.iter().all(|l| l == "id" || p.contains_key(l)));
        fields_match && nothing_else
    });
    ok.then(|| f.to_string())
}

/// Whether any key, at any depth (lists included), contains a dot.
fn has_dotted_key(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(m) => m.iter().any(|(k, c)| k.contains('.') || has_dotted_key(c)),
        serde_json::Value::Array(a) => a.iter().any(has_dotted_key),
        _ => false,
    }
}

/// Every field path in a JSON object that isn't itself an object (strings, numbers, lists, ...).
fn leaf_paths(v: &serde_json::Value, prefix: String, out: &mut Vec<String>) {
    match v {
        serde_json::Value::Object(m) => {
            for (k, child) in m {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                leaf_paths(child, path, out);
            }
        }
        _ => out.push(prefix),
    }
}

/// The parameter names an intent declares.
fn intent_params(intent: &str) -> Vec<String> {
    crate::intent::carried_out(intent)
        .map(|i| i.params.into_iter().map(|(n, _)| n).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionKind {
    Websocket,
    /// A read-only MQTT subscription (see `crate::integration_mqtt`): no path, auth or patterns;
    /// `topics` names the setting with the admin's topic filters.
    Mqtt,
}

/// An MQTT connection's sign-in: the settings holding the user name (text) and password (secret).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MqttLogin {
    pub username: String,
    pub password: String,
}

/// The first frame the host writes on a new connection: `first_message`, with
/// [`SECRET_PLACEHOLDER`] replaced by the secret setting's value (escaped as JSON string text).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionAuth {
    pub setting: String,
    pub first_message: String,
}

/// What a connection's `first_message` holds where the secret goes.
pub const SECRET_PLACEHOLDER: &str = "{secret}";

/// The most addresses one polled setting may hold.
pub const MAX_POLL_URLS: usize = 10;
/// Polling more often than this is refused.
pub const MIN_POLL_SECS: u64 = 60;
/// Polling less often than this is refused.
pub const MAX_POLL_SECS: u64 = 24 * 3600;

/// Whether a polled setting's value is one or more https addresses with host names, and no more
/// than [`MAX_POLL_URLS`]. The value may be a secret, so callers never echo it.
pub fn poll_urls_ok(v: &str) -> bool {
    let urls: Vec<&str> = v.split_whitespace().collect();
    !urls.is_empty()
        && urls.len() <= MAX_POLL_URLS
        && urls.iter().all(|u| {
            u.len() <= 2048
                && url::Url::parse(u).is_ok_and(|p| {
                    p.scheme() == "https"
                        && matches!(p.host(), Some(url::Host::Domain(_)))
                        && p.username().is_empty()
                        && p.password().is_none()
                })
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IntegrationSource {
    Static,
    Component,
    Connector,
    /// An assistant (D18) Den Dash talks to itself over the OpenAI-compatible chat API (streamed),
    /// at an admin-bound address on the house network. Hermes is the first (D44). Nothing runs
    /// in Den Dash but the request; the assistant acts back through the MCP server with its own
    /// token.
    #[serde(rename = "openai-chat")]
    OpenaiChat,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettingField {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    #[serde(default)]
    pub required: bool,
    /// `choice`: the allowed values.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingKind {
    Text,
    /// An http or https address.
    Url,
    /// The address of a service on the house network, bound by the admin: the one setting whose
    /// host may be private. The host reaches exactly its scheme, host and port
    /// ([`crate::egress::LocalEndpoint`]); `http`, `https`, `ws` or `wss`.
    #[serde(rename = "local_url")]
    LocalUrl,
    Number,
    /// A token or password: stored, never shown again.
    Secret,
    Choice,
}

/// A loaded integration. Static data is parsed and checked at load.
#[derive(Debug, Clone)]
pub struct Integration {
    pub entry: IntegrationEntry,
    pub static_data: BTreeMap<Capability, Data>,
}

fn is_setting_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// An exact host name: lower-case labels of letters, digits and hyphens. No wildcards, ports or
/// IP addresses.
fn is_host(s: &str) -> bool {
    s.len() <= 253
        && s.contains('.')
        && s.parse::<std::net::IpAddr>().is_err()
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// A component file: a relative path of plain names ending in `.wasm`.
fn check_component_path(p: &str) -> Result<(), String> {
    let toml = format!("{}.toml", p.strip_suffix(".wasm").unwrap_or("not-wasm/.."));
    super::check_file_path(&toml)
        .map_err(|_| format!("{p:?}: a component is a relative path of names ending in .wasm"))
}

impl IntegrationEntry {
    pub fn validate(&self) -> Result<(), String> {
        let id = &self.id;
        if !super::is_id(id) {
            return Err(format!("integration id {id:?}: a-z, 0-9 and -"));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 80 {
            return Err(format!("integration {id}: name must be 1 to 80 characters"));
        }
        if self.provides.is_empty() {
            return Err(format!("integration {id}: provides no capability"));
        }
        let mut caps = HashSet::new();
        for c in &self.provides {
            if !caps.insert(c) {
                return Err(format!("integration {id}: {c} appears twice in provides"));
            }
        }
        match self.source {
            IntegrationSource::Static => {
                let Some(d) = &self.data else {
                    return Err(format!(
                        "integration {id}: a static integration names its data file"
                    ));
                };
                super::check_file_path(d).map_err(|e| format!("integration {id}: data: {e}"))?;
                if self.component.is_some()
                    || !self.hosts.is_empty()
                    || self.component_sha256.is_some()
                    || self.poll.is_some()
                    || !self.expose_secrets.is_empty()
                    || self.auth.is_some()
                    || self.connection.is_some()
                    || self.media.is_some()
                {
                    return Err(format!(
                        "integration {id}: a static integration has no component and reaches no hosts"
                    ));
                }
            }
            IntegrationSource::Component => {
                let Some(c) = &self.component else {
                    return Err(format!(
                        "integration {id}: a component integration names its component"
                    ));
                };
                check_component_path(c).map_err(|e| format!("integration {id}: {e}"))?;
                if self.data.is_some() {
                    return Err(format!(
                        "integration {id}: only a static integration has a data file"
                    ));
                }
                for h in &self.hosts {
                    if !is_host(h) {
                        return Err(format!(
                            "integration {id}: host {h:?} must be an exact lower-case host name"
                        ));
                    }
                }
                let hash_ok = self.component_sha256.as_deref().is_some_and(|h| {
                    h.len() == 64
                        && h.chars()
                            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
                });
                if !hash_ok {
                    return Err(format!(
                        "integration {id}: component_sha256 must be the component's SHA-256 (64 lower-case hex digits)"
                    ));
                }
                self.validate_runtime()?;
            }
            IntegrationSource::Connector => {
                if self.data.is_some()
                    || self.component.is_some()
                    || !self.hosts.is_empty()
                    || self.component_sha256.is_some()
                    || self.poll.is_some()
                    || !self.expose_secrets.is_empty()
                    || self.auth.is_some()
                    || self.connection.is_some()
                    || self.media.is_some()
                {
                    return Err(format!(
                        "integration {id}: a connector runs elsewhere: no data, component or hosts"
                    ));
                }
                if let Some(secret) = &self.push_secret
                    && self.setting(secret).map(|f| f.kind) != Some(SettingKind::Secret)
                {
                    return Err(format!(
                        "integration {id}: push_secret must name a declared secret setting"
                    ));
                }
            }
            IntegrationSource::OpenaiChat => {}
        }
        if self.source == IntegrationSource::OpenaiChat {
            self.validate_openai_chat(id)?;
        }
        if self.source != IntegrationSource::Connector && self.push_secret.is_some() {
            return Err(format!(
                "integration {id}: only a connector has a push_secret"
            ));
        }
        if let Some(d) = &self.dates_from {
            if self.source != IntegrationSource::Static {
                return Err(format!(
                    "integration {id}: only a static integration has dates_from"
                ));
            }
            if d.len() != 10 || d.parse::<jiff::civil::Date>().is_err() {
                return Err(format!(
                    "integration {id}: dates_from is a date, YYYY-MM-DD"
                ));
            }
        }
        let mut keys = HashSet::new();
        for f in &self.settings {
            if !is_setting_key(&f.key) {
                return Err(format!(
                    "integration {id}: setting key {:?}: a-z, 0-9 and _",
                    f.key
                ));
            }
            if !keys.insert(f.key.as_str()) {
                return Err(format!("integration {id}: setting {} appears twice", f.key));
            }
            if f.label.trim().is_empty() || f.label.chars().count() > 80 {
                return Err(format!(
                    "integration {id}: setting {}: label must be 1 to 80 characters",
                    f.key
                ));
            }
            if (f.kind == SettingKind::Choice) == f.choices.is_empty() {
                return Err(format!(
                    "integration {id}: setting {}: choices go with kind = \"choice\", and only there",
                    f.key
                ));
            }
        }
        Ok(())
    }

    fn setting(&self, key: &str) -> Option<&SettingField> {
        self.settings.iter().find(|f| f.key == key)
    }

    /// The runtime fields of a component integration: what it polls, which secrets it sees, and
    /// the header the host adds. Each names declared settings of the right kind.
    fn validate_runtime(&self) -> Result<(), String> {
        let id = &self.id;
        if let Some(p) = &self.poll {
            if p.settings.is_empty() {
                return Err(format!("integration {id}: poll names no settings"));
            }
            let mut local = false;
            for k in &p.settings {
                match self.setting(k).map(|f| f.kind) {
                    Some(SettingKind::Url | SettingKind::Secret) => {}
                    Some(SettingKind::LocalUrl) => local = true,
                    _ => {
                        return Err(format!(
                            "integration {id}: poll setting {k:?} must be a declared url, secret or local_url setting"
                        ));
                    }
                }
            }
            let all_local = p
                .settings
                .iter()
                .all(|k| self.setting(k).map(|f| f.kind) == Some(SettingKind::LocalUrl));
            let min = if all_local {
                crate::egress::LOCAL_MIN_POLL_SECS
            } else {
                MIN_POLL_SECS
            };
            if !(min..=MAX_POLL_SECS).contains(&p.every_secs) {
                return Err(format!(
                    "integration {id}: poll every_secs must be {min} to {MAX_POLL_SECS}"
                ));
            }
            if !p.paths.is_empty() && !local {
                return Err(format!(
                    "integration {id}: poll paths go with a local_url setting"
                ));
            }
            if p.paths.len() > 8 || !p.paths.iter().all(|x| plain_path(x)) {
                return Err(format!(
                    "integration {id}: poll paths: at most 8, each a plain path starting with /"
                ));
            }
        }
        if let Some(m) = &self.media {
            if self.setting(&m.setting).map(|f| f.kind) != Some(SettingKind::LocalUrl) {
                return Err(format!(
                    "integration {id}: media setting {:?} must be a declared local_url setting",
                    m.setting
                ));
            }
            if let Some(c) = &self.connection {
                // A prefix: a plain path, nothing to fill in, under the connection's own address.
                let ok = plain_path(&m.path)
                    && m.path.len() > 1
                    && !m.path.contains(['{', '}', '?', '%', '.'])
                    && m.sizes.is_empty()
                    && m.large.is_none()
                    && m.clip.is_none()
                    && m.setting == c.setting
                    && c.kind == ConnectionKind::Websocket;
                if !ok {
                    return Err(format!(
                        "integration {id}: a connection's media path is the plain prefix its pictures' paths start with (a named path, no {{id}}, sizes, ? or dots), under the connection's websocket address"
                    ));
                }
            } else {
                Self::validate_media_template(id, m)?;
            }
        }
        for k in &self.expose_secrets {
            if self.setting(k).map(|f| f.kind) != Some(SettingKind::Secret) {
                return Err(format!(
                    "integration {id}: expose_secrets names {k:?}, which is not a secret setting"
                ));
            }
        }
        if let Some(a) = &self.auth {
            if self.setting(&a.setting).map(|f| f.kind) != Some(SettingKind::Secret) {
                return Err(format!(
                    "integration {id}: auth setting {:?} must be a secret setting",
                    a.setting
                ));
            }
            let h = a.header.to_ascii_lowercase();
            let token = !h.is_empty()
                && h.len() <= 64
                && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !token
                || [
                    "host",
                    "content-length",
                    "transfer-encoding",
                    "connection",
                    "cookie",
                ]
                .contains(&h.as_str())
            {
                return Err(format!(
                    "integration {id}: auth header {:?} is not allowed",
                    a.header
                ));
            }
            if a.prefix.len() > 32 || a.prefix.contains(char::is_control) {
                return Err(format!(
                    "integration {id}: auth prefix must be up to 32 plain characters"
                ));
            }
        }
        if let Some(c) = &self.connection {
            self.validate_connection(c)?;
        }
        Ok(())
    }

    /// A polled integration's media path: a template with `{id}` once and `{size}` with sizes.
    fn validate_media_template(id: &str, m: &Media) -> Result<(), String> {
        let sizes_ok = m.sizes.len() <= 8
            && m.sizes.iter().chain(&m.large).all(|s| {
                !s.is_empty()
                    && s.len() <= 32
                    && s.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'
                    })
            });
        let uses_size = m.path.matches("{size}").count();
        if !plain_path(&m.path)
            || m.path.matches("{id}").count() != 1
            || uses_size > 1
            || (uses_size == 1) == m.sizes.is_empty()
            || (m.large.is_some() && uses_size == 0)
            || !sizes_ok
        {
            return Err(format!(
                "integration {id}: media path must be a plain path with {{id}} once, and {{size}} at most once with sizes (a-z, 0-9, - and _) to fill it"
            ));
        }
        if let Some(c) = &m.clip
            && (!plain_path(c) || c.matches("{id}").count() != 1 || c.contains("{size}"))
        {
            return Err(format!(
                "integration {id}: media clip must be a plain path with {{id}} once"
            ));
        }
        Ok(())
    }

    /// A connection names a declared `local_url` setting, a plain path, and, to sign in, a secret
    /// setting and a first frame that uses it once.
    fn validate_connection(&self, c: &Connection) -> Result<(), String> {
        let id = &self.id;
        if self.poll.is_some() {
            return Err(format!(
                "integration {id}: an integration either polls or holds a connection, not both"
            ));
        }
        if self.setting(&c.setting).map(|f| f.kind) != Some(SettingKind::LocalUrl) {
            return Err(format!(
                "integration {id}: connection setting {:?} must be a declared local_url setting",
                c.setting
            ));
        }
        let kind_of = |k: &str| self.setting(k).map(|f| f.kind);
        match c.kind {
            ConnectionKind::Mqtt => {
                let read_only = c.path.is_empty()
                    && c.auth.is_none()
                    && c.on_events.is_empty()
                    && c.on_act.is_empty();
                if !read_only {
                    return Err(format!(
                        "integration {id}: an mqtt connection only reads: no path, auth, on_events or on_act"
                    ));
                }
                if c.topics.as_deref().map(kind_of) != Some(Some(SettingKind::Text)) {
                    return Err(format!(
                        "integration {id}: an mqtt connection's topics must name a declared text setting"
                    ));
                }
                if let Some(l) = &c.login
                    && (kind_of(&l.username) != Some(SettingKind::Text)
                        || kind_of(&l.password) != Some(SettingKind::Secret))
                {
                    return Err(format!(
                        "integration {id}: an mqtt login names a text username and a secret password setting"
                    ));
                }
                return Ok(());
            }
            ConnectionKind::Websocket => {
                if c.topics.is_some() || c.login.is_some() {
                    return Err(format!(
                        "integration {id}: topics and login go with an mqtt connection"
                    ));
                }
            }
        }
        let path_ok = (c.path.is_empty() || (c.path.starts_with('/') && !c.path.starts_with("//")))
            && c.path.len() <= 200
            && c.path
                .chars()
                .all(|ch| ch.is_ascii_graphic() && !"\\#?".contains(ch));
        if !path_ok {
            return Err(format!(
                "integration {id}: connection path must be empty or a plain path starting with /"
            ));
        }
        if let Some(a) = &c.auth {
            if self.setting(&a.setting).map(|f| f.kind) != Some(SettingKind::Secret) {
                return Err(format!(
                    "integration {id}: connection auth setting {:?} must be a secret setting",
                    a.setting
                ));
            }
            if a.first_message.len() > 1024
                || a.first_message.matches(SECRET_PLACEHOLDER).count() != 1
            {
                return Err(format!(
                    "integration {id}: connection first_message must be up to 1024 bytes and hold {SECRET_PLACEHOLDER} once"
                ));
            }
        }
        check_patterns(&c.on_events, None)
            .map_err(|e| format!("integration {id}: connection on_events: {e}"))?;
        for (intent, patterns) in &c.on_act {
            let known = crate::intent::carried_out(intent)
                .and_then(|i| i.capability)
                .is_some_and(|cap| self.provides.contains(&cap));
            if !known {
                return Err(format!(
                    "integration {id}: connection on_act names {intent:?}, which is not an action of a capability it provides"
                ));
            }
            if patterns.is_empty() {
                return Err(format!(
                    "integration {id}: connection on_act {intent:?} lists no patterns"
                ));
            }
            check_patterns(patterns, Some(&intent_params(intent)))
                .map_err(|e| format!("integration {id}: connection on_act {intent:?}: {e}"))?;
        }
        Ok(())
    }

    /// Whether setting `key` is an mqtt connection's broker address (else a `local_url` there is a
    /// web service's).
    fn mqtt_address(&self, key: &str) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.kind == ConnectionKind::Mqtt && c.setting == key)
    }

    /// Whether setting `key` holds an mqtt connection's topic filters.
    fn mqtt_topics(&self, key: &str) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.kind == ConnectionKind::Mqtt && c.topics.as_deref() == Some(key))
    }

    /// Check settings an admin gave for a binding, and return them normalized: only declared
    /// keys, required ones present, each value of its kind.
    pub fn check_settings(
        &self,
        given: &BTreeMap<String, String>,
    ) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        for k in given.keys() {
            if !self.settings.iter().any(|f| &f.key == k) {
                return Err(format!("{} has no setting {k}", self.name));
            }
        }
        let mut out = serde_json::Map::new();
        for f in &self.settings {
            let v = given.get(&f.key).map(|s| s.trim()).unwrap_or("");
            if v.is_empty() {
                if f.required {
                    return Err(format!("{} is required", f.label));
                }
                continue;
            }
            let ok = match f.kind {
                SettingKind::Text => v.chars().count() <= 500 && !v.contains(char::is_control),
                SettingKind::Url => {
                    v.len() <= 500
                        && (v.starts_with("https://") || v.starts_with("http://"))
                        && !v.contains(char::is_whitespace)
                }
                // A broker for an mqtt connection's address, a web service for every other one
                // (checked when the admin binds, not first when it connects).
                SettingKind::LocalUrl => crate::egress::LocalEndpoint::parse(v)
                    .is_ok_and(|ep| ep.is_mqtt() == self.mqtt_address(&f.key)),
                SettingKind::Number => v.parse::<f64>().is_ok_and(f64::is_finite),
                SettingKind::Secret => {
                    v.len() <= 4096
                        && !v.contains(char::is_control)
                        && (self.push_secret.as_deref() != Some(f.key.as_str())
                            || v.chars().count() >= MIN_PUSH_SECRET)
                }
                SettingKind::Choice => f.choices.iter().any(|c| c == v),
            };
            if !ok {
                if f.kind == SettingKind::LocalUrl {
                    return Err(match crate::egress::LocalEndpoint::parse(v) {
                        // No scheme, or not one Den Dash speaks: say what an address looks like.
                        Err(
                            crate::egress::Refused::BadUrl(_) | crate::egress::Refused::Scheme(_),
                        ) if !self.mqtt_address(&f.key) => format!(
                            "{}: write the whole address, starting with http:// (or https://), then the host and the port, like http://192.0.2.10:8123",
                            f.label
                        ),
                        // Said without the address: it can carry a secret, and the admin has it.
                        Err(crate::egress::Refused::Credentials) => format!(
                            "{}: take the user name and password out of the address; a token or key goes in its own field",
                            f.label
                        ),
                        Err(crate::egress::Refused::NeverContacted(..)) => format!(
                            "{}: that address is one Den Dash never contacts (link-local, multicast or broadcast); use the service's own address on the house network",
                            f.label
                        ),
                        Err(_) if self.mqtt_address(&f.key) => {
                            format!("{}: give the broker's mqtt:// or mqtts:// address", f.label)
                        }
                        Err(_) => format!(
                            "{}: write the whole address, starting with http:// (or https://), then the host and the port, like http://192.0.2.10:8123",
                            f.label
                        ),
                        Ok(_) if self.mqtt_address(&f.key) => {
                            format!("{}: give the broker's mqtt:// or mqtts:// address", f.label)
                        }
                        Ok(_) => format!(
                            "{}: give the service's http:// or https:// address (mqtt:// is for a broker)",
                            f.label
                        ),
                    });
                }
                if self.push_secret.as_deref() == Some(f.key.as_str()) {
                    // Never echo it: it is a secret.
                    return Err(format!(
                        "{}: use at least {MIN_PUSH_SECRET} characters (a long random string)",
                        f.label
                    ));
                }
                if f.kind == SettingKind::Url {
                    return Err(format!(
                        "{}: write the whole address, starting with https://, with no spaces",
                        f.label
                    ));
                }
                return Err(format!("{}: not a valid {:?} value", f.label, f.kind).to_lowercase());
            }
            if self.mqtt_topics(&f.key)
                && let Err(e) = crate::integration_mqtt::filters(v)
            {
                // Topic filters aren't secret: the admin sees which one is wrong.
                return Err(format!("{}: {e}", f.label));
            }
            // A polled local_url (Immich's address, say) was checked above as an address on the
            // house network, often plain http; the https-and-public rule is for polled feeds.
            let polled = f.kind != SettingKind::LocalUrl
                && self
                    .poll
                    .as_ref()
                    .is_some_and(|p| p.settings.contains(&f.key));
            if polled && !poll_urls_ok(v) {
                // The value may be a secret (a private calendar address): never echo it.
                if v.split_whitespace().any(|u| {
                    u.get(..9)
                        .is_some_and(|s| s.eq_ignore_ascii_case("webcal://"))
                }) {
                    return Err(format!(
                        "{}: a webcal:// address is an https:// address with another name: write https:// in place of webcal://",
                        f.label
                    ));
                }
                return Err(format!(
                    "{}: give one or more https:// addresses with host names, separated by spaces (at most {MAX_POLL_URLS})",
                    f.label
                ));
            }
            let value = match f.kind {
                SettingKind::Number => serde_json::json!(v.parse::<f64>().unwrap_or_default()),
                _ => serde_json::Value::String(v.to_string()),
            };
            out.insert(f.key.clone(), value);
        }
        Ok(out)
    }

    /// The setting keys that are secret in this manifest.
    /// The settings an `openai-chat` assistant reads; `address` is the only one required.
    pub const OPENAI_CHAT_SETTINGS: &'static [(&'static str, SettingKind)] = &[
        ("address", SettingKind::LocalUrl),
        ("api_key", SettingKind::Secret),
        ("model", SettingKind::Text),
        ("name", SettingKind::Text),
        ("greeting", SettingKind::Text),
        ("persona", SettingKind::Text),
        ("agent", SettingKind::Text),
    ];

    /// An `openai-chat` integration provides the assistant only, runs nothing, reaches nothing but
    /// its admin-bound `address` (http or https), and declares only settings Den Dash reads.
    fn validate_openai_chat(&self, id: &str) -> Result<(), String> {
        if self.provides != [crate::capability::Capability::Assistant] {
            return Err(format!(
                "integration {id}: an openai-chat integration provides the assistant only"
            ));
        }
        if self.data.is_some()
            || self.component.is_some()
            || !self.hosts.is_empty()
            || self.component_sha256.is_some()
            || self.poll.is_some()
            || !self.expose_secrets.is_empty()
            || self.auth.is_some()
            || self.connection.is_some()
            || self.media.is_some()
            || self.push_secret.is_some()
        {
            return Err(format!(
                "integration {id}: an openai-chat integration has no data, component, hosts or connection: Den Dash talks to its address itself"
            ));
        }
        for f in &self.settings {
            match Self::OPENAI_CHAT_SETTINGS.iter().find(|(k, _)| *k == f.key) {
                Some((_, kind)) if *kind == f.kind => {}
                _ => {
                    return Err(format!(
                        "integration {id}: setting {}: an openai-chat integration takes address (local_url), api_key (secret), model, name, greeting, persona and agent (text)",
                        f.key
                    ));
                }
            }
        }
        if !self
            .settings
            .iter()
            .any(|f| f.key == "address" && f.required)
        {
            return Err(format!(
                "integration {id}: an openai-chat integration needs a required address setting"
            ));
        }
        Ok(())
    }

    pub fn secret_keys(&self) -> impl Iterator<Item = &str> {
        self.settings
            .iter()
            .filter(|f| f.kind == SettingKind::Secret)
            .map(|f| f.key.as_str())
    }

    /// The settings with secrets replaced by a marker, for showing. A key is secret if this
    /// manifest says so, or if it was saved as one (`saved_secret`).
    pub fn redact(
        &self,
        settings: &serde_json::Map<String, serde_json::Value>,
        saved_secret: &[String],
    ) -> serde_json::Map<String, serde_json::Value> {
        settings
            .iter()
            .map(|(k, v)| {
                let secret = saved_secret.contains(k)
                    || self
                        .settings
                        .iter()
                        .any(|f| &f.key == k && f.kind == SettingKind::Secret);
                (
                    k.clone(),
                    if secret {
                        serde_json::Value::String("(set)".into())
                    } else {
                        v.clone()
                    },
                )
            })
            .collect()
    }
}

impl Integration {
    /// Load an integration; a static one's data file is parsed and checked against each
    /// capability it provides, and must provide exactly those.
    pub fn load(
        entry: &IntegrationEntry,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let mut static_data = BTreeMap::new();
        if entry.source == IntegrationSource::Static {
            let path = entry.data.as_deref().unwrap_or_default();
            let text = read(path).ok_or(format!("{path} is missing"))?;
            let table: BTreeMap<String, toml::Value> =
                toml::from_str(&text).map_err(|e| format!("{path}: {}", e.message()))?;
            for key in table.keys() {
                let known = Capability::from_id(key).is_some_and(|c| entry.provides.contains(&c));
                if !known {
                    return Err(format!(
                        "{path}: [{key}] is not a capability integration {} provides",
                        entry.id
                    ));
                }
            }
            for cap in &entry.provides {
                let raw = table
                    .get(cap.id())
                    .ok_or(format!("{path}: there is no [{}] table", cap.id()))?;
                let json = serde_json::to_value(raw).map_err(|e| e.to_string())?;
                let data = Data::parse(*cap, json).map_err(|e| format!("{path}: {e}"))?;
                static_data.insert(*cap, data);
            }
        }
        Ok(Self {
            entry: entry.clone(),
            static_data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(toml_text: &str) -> Result<IntegrationEntry, String> {
        let e: IntegrationEntry = toml::from_str(toml_text).map_err(|e| e.message().to_string())?;
        e.validate()?;
        Ok(e)
    }

    #[test]
    fn event_frames_must_match_a_declared_pattern_exactly() {
        let p = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let allowed = [
            p(&[("type", "get_states")]),
            p(&[
                ("type", "call_service"),
                ("domain", "todo"),
                ("service", "get_items"),
            ]),
        ];
        let ok = |f: &str| allowed_frame(f, &allowed).is_some();
        assert!(ok(r#"{"id":1,"type":"get_states"}"#));
        assert!(ok(
            r#"{"id":2,"type":"call_service","domain":"todo","service":"get_items","target":{}}"#
        ));
        // Another service, a missing field, another type, not an object, not JSON: refused.
        assert!(!ok(
            r#"{"type":"call_service","domain":"lock","service":"unlock"}"#
        ));
        assert!(!ok(r#"{"type":"call_service","domain":"todo"}"#));
        assert!(!ok(
            r#"{"type":"call_service","domain":"todo","service":"remove_item"}"#
        ));
        assert!(!ok(r#"{"type":1}"#));
        assert!(!ok(r#"["get_states"]"#));
        assert!(!ok("get_states"));
        // No patterns: nothing at all; an empty pattern matches nothing either.
        assert!(allowed_frame(r#"{"type":"get_states"}"#, &[]).is_none());
        assert!(allowed_frame(r#"{"type":"get_states"}"#, &[BTreeMap::new()]).is_none());
        // A key twice: what goes out is the object that was checked, one value per key, so a
        // receiver that reads the first value sees what the check saw.
        let dup = r#"{"type":"call_service","domain":"lock","service":"unlock","domain":"todo","service":"get_items"}"#;
        let sent = allowed_frame(dup, &allowed).unwrap();
        assert!(!sent.contains("lock"), "{sent}");
        let v: serde_json::Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(v["domain"], "todo");
        assert_eq!(sent.matches("\"domain\"").count(), 1);
    }

    #[test]
    fn an_action_frame_must_name_what_its_intent_names() {
        let p: BTreeMap<String, String> = [
            ("type", "call_service"),
            ("domain", "scene"),
            ("service", "turn_on"),
            ("target.entity_id", "{params.scene}"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let params = |scene: &str| {
            let mut m = serde_json::Map::new();
            m.insert("scene".into(), scene.into());
            m
        };
        let frame = |entity: &str| {
            serde_json::json!({
                "id": 7, "type": "call_service", "domain": "scene", "service": "turn_on",
                "target": { "entity_id": entity },
            })
            .to_string()
        };
        let pats = std::slice::from_ref(&p);
        // The scene the intent named: allowed. Another scene, a missing target, or no params: not.
        assert!(
            allowed_action_frame(&frame("scene.movie"), pats, &params("scene.movie")).is_some()
        );
        assert!(
            allowed_action_frame(&frame("scene.alarm_off"), pats, &params("scene.movie")).is_none()
        );
        let no_target = r#"{"type":"call_service","domain":"scene","service":"turn_on"}"#;
        assert!(allowed_action_frame(no_target, pats, &params("scene.movie")).is_none());
        assert!(allowed_frame(&frame("scene.movie"), pats).is_none());
        // A nested key given twice: the checked object, one value, is what goes out.
        let dup = r#"{"type":"call_service","domain":"scene","service":"turn_on","target":{"entity_id":"scene.alarm_off","entity_id":"scene.movie"}}"#;
        let sent = allowed_action_frame(dup, pats, &params("scene.movie")).unwrap();
        assert!(!sent.contains("alarm_off"), "{sent}");
        // Closed: a second target, or anything else the pattern doesn't name, is refused (probes
        // from the #33 review). Only the top-level id may be there unnamed.
        for extra in [
            r#""target":{"entity_id":"scene.movie","area_id":"hall"}"#,
            r#""target":{"entity_id":"scene.movie","label_id":"all"}"#,
            r#""target":{"entity_id":"scene.movie"},"service_data":{"entity_id":"scene.alarm_off"}"#,
            r#""target":{"entity_id":["scene.movie","scene.alarm_off"]}"#,
            // A literal dotted key that reads like the pinned path (#33 r2 probe).
            r#""target.entity_id":"scene.alarm_off","target":{"entity_id":"scene.movie"}"#,
            r#""target":{"entity_id":"scene.movie","x":[{"a.b":1}]}"#,
        ] {
            let f = format!(
                r#"{{"id":3,"type":"call_service","domain":"scene","service":"turn_on",{extra}}}"#
            );
            assert!(
                allowed_action_frame(&f, pats, &params("scene.movie")).is_none(),
                "{extra}"
            );
        }
        // An item being completed can't also be renamed; numbers match by their text; {any}
        // takes any text or number.
        let complete: BTreeMap<String, String> = [
            ("type", "call_service"),
            ("domain", "todo"),
            ("service", "update_item"),
            ("target.entity_id", "{params.list}"),
            ("service_data.item", "{params.item}"),
            ("service_data.status", "completed"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut ps = serde_json::Map::new();
        ps.insert("list".into(), "todo.shopping".into());
        ps.insert("item".into(), "a1".into());
        let done = r#"{"id":4,"type":"call_service","domain":"todo","service":"update_item","target":{"entity_id":"todo.shopping"},"service_data":{"item":"a1","status":"completed"}}"#;
        assert!(allowed_action_frame(done, std::slice::from_ref(&complete), &ps).is_some());
        let renamed = r#"{"id":4,"type":"call_service","domain":"todo","service":"update_item","target":{"entity_id":"todo.shopping"},"service_data":{"item":"a1","status":"completed","rename":"Pay rent"}}"#;
        assert!(allowed_action_frame(renamed, std::slice::from_ref(&complete), &ps).is_none());
        let bright: BTreeMap<String, String> = [
            ("service_data.brightness_pct", "{params.brightness}"),
            ("target.entity_id", "{any}"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let mut bp = serde_json::Map::new();
        bp.insert("brightness".into(), 30.into());
        let ok = r#"{"target":{"entity_id":"light.x"},"service_data":{"brightness_pct":30}}"#;
        let other = r#"{"target":{"entity_id":"light.x"},"service_data":{"brightness_pct":31}}"#;
        assert!(allowed_action_frame(ok, std::slice::from_ref(&bright), &bp).is_some());
        assert!(allowed_action_frame(other, std::slice::from_ref(&bright), &bp).is_none());
    }

    #[test]
    fn a_waiting_action_s_frame_must_carry_the_key_the_host_gave_it() {
        let search: BTreeMap<String, String> = [
            ("message_id", REPLY),
            ("command", "music/search"),
            ("args.search_query", "{params.query}"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let pats = std::slice::from_ref(&search);
        assert!(waits_for_reply(pats));
        let mut ps = serde_json::Map::new();
        ps.insert("query".into(), serde_json::json!("jazz"));
        let f = |id: &str| {
            format!(
                r#"{{"message_id":"{id}","command":"music/search","args":{{"search_query":"jazz"}}}}"#
            )
        };
        assert!(allowed_waiting_frame(&f("k1"), pats, &ps, "k1").is_some());
        // Another key (an answer meant for something else), or none at all: refused.
        assert!(allowed_waiting_frame(&f("k2"), pats, &ps, "k1").is_none());
        assert!(allowed_action_frame(&f("k1"), pats, &ps).is_none());
        // Only actions may wait.
        assert!(check_patterns(pats, None).is_err());
        assert!(!waits_for_reply(&[[(
            "command".to_string(),
            "x".to_string()
        )]
        .into()]));
    }

    #[test]
    fn a_connection_names_a_local_address_and_signs_in_with_a_secret() {
        let comp = |conn: &str| {
            format!(
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\ncomponent_sha256 = \"{}\"\n{conn}\n\
                 [[settings]]\nkey = \"address\"\nlabel = \"Address\"\nkind = \"local_url\"\n\
                 [[settings]]\nkey = \"token\"\nlabel = \"Token\"\nkind = \"secret\"\n\
                 [[settings]]\nkey = \"site\"\nlabel = \"Site\"\nkind = \"url\"\n",
                "0".repeat(64)
            )
        };
        let auth = r#"auth = { setting = "token", first_message = '{"type":"auth","access_token":"{secret}"}' }"#;
        assert!(
            entry(&comp(&format!(
                "connection = {{ kind = \"websocket\", setting = \"address\", path = \"/api/websocket\", {auth} }}"
            )))
            .is_ok()
        );
        assert!(
            entry(&comp(
                "connection = { kind = \"websocket\", setting = \"address\" }"
            ))
            .is_ok()
        );
        for (conn, needle) in [
            (
                "connection = { kind = \"websocket\", setting = \"site\" }",
                "local_url",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", path = \"//elsewhere.example\" }",
                "path",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", path = \"/a?b\" }",
                "path",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", auth = { setting = \"site\", first_message = \"{secret}\" } }",
                "secret setting",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", auth = { setting = \"token\", first_message = \"no placeholder\" } }",
                "{secret} once",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", auth = { setting = \"token\", first_message = \"{secret}{secret}\" } }",
                "{secret} once",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\" }\npoll = { settings = [\"token\"], every_secs = 900 }",
                "not both",
            ),
            (
                "connection = { kind = \"tcp\", setting = \"address\" }",
                "unknown variant",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_events = [{}] }",
                "on_events",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_act = { \"lights.nope\" = [{ type = \"x\" }] } }",
                "not an action",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_act = { \"tasks.add_item\" = [{ type = \"x\" }] } }",
                "not an action",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_act = { \"lights.turn_on\" = [] } }",
                "no patterns",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_act = { \"lights.turn_on\" = [{ \"target.entity_id\" = \"{params.scene}\" }] } }",
                "no parameter scene",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_events = [{ \"target.entity_id\" = \"{params.light}\" }] }",
                "only actions",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_events = [{ type = \"{any}\" }] }",
                "only actions",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_events = [{ \"a.b.c.d.e\" = \"x\" }] }",
                "plain names",
            ),
            (
                "connection = { kind = \"websocket\", setting = \"address\", on_events = [{ \"bad key\" = \"x\" }] }",
                "on_events",
            ),
        ] {
            let e = entry(&comp(conn)).unwrap_err();
            assert!(e.contains(needle), "{conn}: {e}");
        }
    }

    #[test]
    fn local_polls_and_media_name_a_local_address_and_plain_paths() {
        let comp = |extra: &str| {
            format!(
                "id = \"photos\"\nname = \"Photos\"\nprovides = [\"photos\"]\nsource = \"component\"\ncomponent = \"p.wasm\"\ncomponent_sha256 = \"{}\"\n{extra}\n\
                 [[settings]]\nkey = \"address\"\nlabel = \"Address\"\nkind = \"local_url\"\n\
                 [[settings]]\nkey = \"feed\"\nlabel = \"Feed\"\nkind = \"url\"\n",
                "0".repeat(64)
            )
        };
        let media = r#"media = { setting = "address", path = "/api/assets/{id}/thumbnail?size={size}", sizes = ["preview", "thumbnail"] }"#;
        assert!(entry(&comp(&format!("poll = {{ settings = [\"address\"], paths = [\"/api/albums\"], every_secs = 15 }}\n{media}"))).is_ok());
        for (extra, needle) in [
            (
                "poll = { settings = [\"address\"], paths = [\"/api/albums\"], every_secs = 5 }",
                "every_secs must be 15",
            ),
            (
                "poll = { settings = [\"feed\"], every_secs = 15 }",
                "every_secs must be 60",
            ),
            (
                "poll = { settings = [\"feed\"], paths = [\"/x\"], every_secs = 900 }",
                "go with a local_url",
            ),
            (
                "poll = { settings = [\"address\"], paths = [\"//elsewhere.example/x\"], every_secs = 900 }",
                "plain path",
            ),
            (
                "poll = { settings = [\"address\"], paths = [\"/a b\"], every_secs = 900 }",
                "plain path",
            ),
            (
                "media = { setting = \"feed\", path = \"/{id}\" }",
                "local_url",
            ),
            (
                "media = { setting = \"address\", path = \"/x\" }",
                "{id} once",
            ),
            (
                "media = { setting = \"address\", path = \"/{id}/{id}\" }",
                "{id} once",
            ),
            (
                "media = { setting = \"address\", path = \"/{id}?size={size}\" }",
                "{id} once",
            ),
            (
                "media = { setting = \"address\", path = \"/{id}\", sizes = [\"a\"] }",
                "{id} once",
            ),
            (
                "media = { setting = \"address\", path = \"/{id}?s={size}\", sizes = [\"Big One\"] }",
                "{id} once",
            ),
        ] {
            let e = entry(&comp(extra)).unwrap_err();
            assert!(e.contains(needle), "{extra}: {e}");
        }
        assert!(
            media_id_ok("a1b2c3d4-0000-4000-8000-000000000001")
                && !media_id_ok("../x")
                && !media_id_ok("")
        );
    }

    #[test]
    fn integration_entries_are_checked() {
        const SHA: &str = "component_sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\n";
        let comp = |extra: &str| {
            format!(
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\n{SHA}{extra}"
            )
        };
        assert!(entry(&comp("hosts = [\"hub.example\"]\n")).is_ok());
        let secret = "[[settings]]\nkey = \"feeds\"\nlabel = \"Feeds\"\nkind = \"secret\"\n[[settings]]\nkey = \"zone\"\nlabel = \"Zone\"\nkind = \"text\"\n";
        assert!(entry(&comp(&format!("poll = {{ settings = [\"feeds\"], every_secs = 900 }}\nexpose_secrets = [\"feeds\"]\nauth = {{ setting = \"feeds\", header = \"Authorization\", prefix = \"Bearer \" }}\n{secret}"))).is_ok());
        for (extra, needle) in [
            (
                "poll = { settings = [\"zone\"], every_secs = 900 }\n",
                "url, secret or local_url",
            ),
            (
                "poll = { settings = [\"missing\"], every_secs = 900 }\n",
                "url, secret or local_url",
            ),
            (
                "poll = { settings = [], every_secs = 900 }\n",
                "names no settings",
            ),
            (
                "poll = { settings = [\"feeds\"], every_secs = 5 }\n",
                "every_secs",
            ),
            ("expose_secrets = [\"zone\"]\n", "not a secret"),
            (
                "auth = { setting = \"zone\", header = \"X-Token\" }\n",
                "must be a secret",
            ),
            (
                "auth = { setting = \"feeds\", header = \"Host\" }\n",
                "not allowed",
            ),
            (
                "auth = { setting = \"feeds\", header = \"X Token\" }\n",
                "not allowed",
            ),
        ] {
            let e = entry(&comp(&format!("{extra}{secret}"))).unwrap_err();
            assert!(e.contains(needle), "{extra}: {e}");
        }
        let unpinned = "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\n";
        assert!(entry(unpinned).unwrap_err().contains("component_sha256"));
        assert!(
            entry(&format!("{unpinned}component_sha256 = \"ABC\"\n"))
                .unwrap_err()
                .contains("component_sha256")
        );
        let static_poll = "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"static\"\ndata = \"d.toml\"\npoll = { settings = [\"a\"], every_secs = 900 }\n";
        assert!(entry(static_poll).unwrap_err().contains("reaches no hosts"));
        for (text, needle) in [
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = []\nsource = \"connector\"\n",
                "provides no capability",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"cameras\"]\nsource = \"connector\"\n",
                "unknown variant",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"static\"\n",
                "names its data file",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"static\"\ndata = \"d.toml\"\nhosts = [\"hub.example\"]\n",
                "reaches no hosts",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"../hub.wasm\"\n",
                "ending in .wasm",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\nhosts = [\"*.example.com\"]\n",
                "exact lower-case host",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\nhosts = [\"192.0.2.1\"]\n",
                "exact lower-case host",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"connector\"\nhosts = [\"hub.example\"]\n",
                "runs elsewhere",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"connector\"\n[[settings]]\nkey = \"Address\"\nlabel = \"A\"\nkind = \"url\"\n",
                "setting key",
            ),
            (
                "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"connector\"\n[[settings]]\nkey = \"mode\"\nlabel = \"Mode\"\nkind = \"text\"\nchoices = [\"a\"]\n",
                "choices go with",
            ),
        ] {
            let e = entry(text).expect_err(text);
            assert!(e.contains(needle), "{text}: {e}");
        }
    }

    #[test]
    fn binding_settings_are_checked_and_secrets_redacted() {
        let e = entry(
            "id = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"connector\"\n\
             [[settings]]\nkey = \"address\"\nlabel = \"Address\"\nkind = \"url\"\nrequired = true\n\
             [[settings]]\nkey = \"token\"\nlabel = \"Token\"\nkind = \"secret\"\n\
             [[settings]]\nkey = \"poll\"\nlabel = \"Poll seconds\"\nkind = \"number\"\n\
             [[settings]]\nkey = \"unit\"\nlabel = \"Unit\"\nkind = \"choice\"\nchoices = [\"c\", \"f\"]\n",
        )
        .unwrap();
        let s = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let ok = e
            .check_settings(&s(&[
                ("address", "https://hub.example"),
                ("token", "t0k3n"),
                ("poll", "30"),
                ("unit", "c"),
            ]))
            .unwrap();
        assert_eq!(ok["poll"], 30.0);
        assert_eq!(e.redact(&ok, &[])["token"], "(set)");
        assert_eq!(e.redact(&ok, &[])["address"], "https://hub.example");
        // A key saved as a secret stays hidden even if the manifest no longer says so.
        assert_eq!(e.redact(&ok, &["address".into()])["address"], "(set)");
        assert!(e.check_settings(&s(&[])).unwrap_err().contains("required"));
        assert!(
            e.check_settings(&s(&[("address", "ftp://hub.example")]))
                .is_err()
        );
        assert!(
            e.check_settings(&s(&[("address", "https://hub.example"), ("unit", "k")]))
                .is_err()
        );
        assert!(
            e.check_settings(&s(&[("address", "https://hub.example"), ("poll", "soon")]))
                .is_err()
        );
        assert!(
            e.check_settings(&s(&[("address", "https://hub.example"), ("extra", "x")]))
                .unwrap_err()
                .contains("no setting")
        );
    }

    #[test]
    fn a_local_url_setting_takes_a_house_address_but_nothing_dangerous() {
        let e = entry(
            "id = \"music\"\nname = \"Music\"\nprovides = [\"media_player\"]\nsource = \"connector\"\n\
             [[settings]]\nkey = \"server\"\nlabel = \"Server\"\nkind = \"local_url\"\nrequired = true\n",
        )
        .unwrap();
        assert_eq!(e.settings[0].kind, SettingKind::LocalUrl);
        let s = |v: &str| BTreeMap::from([("server".to_string(), v.to_string())]);
        let private = std::net::Ipv4Addr::new(10, 0, 0, 5);
        for ok in [
            format!("http://{private}:8095"),
            "ws://music.example:8095/ws".into(),
            "https://music.example".into(),
        ] {
            assert_eq!(e.check_settings(&s(&ok)).unwrap()["server"], ok.as_str());
        }
        let metadata = std::net::Ipv4Addr::new(169, 254, 169, 254);
        let err = e
            .check_settings(&s(&format!("http://{metadata}")))
            .unwrap_err();
        assert!(err.contains("never contacts"), "{err}");
        for bad in [
            "ftp://music.example",
            "http://u:p@music.example",
            "music.example",
        ] {
            assert!(e.check_settings(&s(bad)).is_err(), "{bad}");
        }
    }

    fn mqtt_entry(conn: &str) -> Result<IntegrationEntry, String> {
        entry(&format!(
            "id = \"lab\"\nname = \"Lab\"\nprovides = [\"status\"]\nsource = \"component\"\ncomponent = \"lab.wasm\"\ncomponent_sha256 = \"{}\"\n{conn}\n\
             [[settings]]\nkey = \"broker\"\nlabel = \"Broker\"\nkind = \"local_url\"\nrequired = true\n\
             [[settings]]\nkey = \"topics\"\nlabel = \"Topics\"\nkind = \"text\"\nrequired = true\n\
             [[settings]]\nkey = \"user\"\nlabel = \"User\"\nkind = \"text\"\n\
             [[settings]]\nkey = \"password\"\nlabel = \"Password\"\nkind = \"secret\"\n\
             [[settings]]\nkey = \"web\"\nlabel = \"Web\"\nkind = \"local_url\"\n",
            "0".repeat(64)
        ))
    }

    #[test]
    fn an_mqtt_connection_only_reads_its_admin_s_topics() {
        let base = "kind = \"mqtt\", setting = \"broker\", topics = \"topics\"";
        assert!(mqtt_entry(&format!("connection = {{ {base} }}")).is_ok());
        assert!(
            mqtt_entry(&format!(
                "connection = {{ {base}, login = {{ username = \"user\", password = \"password\" }} }}"
            ))
            .is_ok()
        );
        for (conn, needle) in [
            ("kind = \"mqtt\", setting = \"broker\"", "topics"),
            (
                "kind = \"mqtt\", setting = \"broker\", topics = \"user2\"",
                "topics",
            ),
            (
                "kind = \"mqtt\", setting = \"broker\", topics = \"password\"",
                "topics",
            ),
            (&format!("{base}, path = \"/x\""), "only reads"),
            (
                &format!("{base}, on_events = [{{ type = \"x\" }}]"),
                "only reads",
            ),
            (
                &format!("{base}, on_act = {{ \"media.play\" = [{{ type = \"x\" }}] }}"),
                "only reads",
            ),
            (
                &format!("{base}, login = {{ username = \"user\", password = \"user\" }}"),
                "secret password",
            ),
            (
                "kind = \"websocket\", setting = \"web\", topics = \"topics\"",
                "go with an mqtt",
            ),
        ] {
            let err = mqtt_entry(&format!("connection = {{ {conn} }}")).unwrap_err();
            assert!(err.contains(needle), "{conn}: {err}");
        }
    }

    #[test]
    fn a_broker_address_and_a_web_address_are_told_apart_when_bound() {
        let e = mqtt_entry(
            "connection = { kind = \"mqtt\", setting = \"broker\", topics = \"topics\" }",
        )
        .unwrap();
        let s = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>()
        };
        let ok = e
            .check_settings(&s(&[
                ("broker", "mqtts://broker.example"),
                ("topics", "lab/status/+ lab/jobs/#"),
                ("web", "http://lab.example:8080"),
            ]))
            .unwrap();
        assert_eq!(ok["broker"], "mqtts://broker.example");
        for (given, needle) in [
            (
                [
                    ("broker", "http://broker.example"),
                    ("topics", "lab/x"),
                    ("web", ""),
                ],
                "mqtt://",
            ),
            (
                [
                    ("broker", "mqtt://broker.example"),
                    ("topics", "lab/x"),
                    ("web", "mqtt://lab.example"),
                ],
                "https://",
            ),
            (
                [
                    ("broker", "mqtt://broker.example"),
                    ("topics", "#"),
                    ("web", ""),
                ],
                "\"#\"",
            ),
            (
                [
                    ("broker", "mqtt://broker.example"),
                    ("topics", "$SYS/load"),
                    ("web", ""),
                ],
                "not a topic",
            ),
        ] {
            let err = e.check_settings(&s(&given)).unwrap_err();
            assert!(err.contains(needle), "{given:?}: {err}");
        }
    }

    #[test]
    fn a_connection_s_media_is_a_plain_prefix_under_its_own_address() {
        let comp = |media: &str| {
            entry(&format!(
                "id = \"m\"\nname = \"M\"\nprovides = [\"media_player\"]\nsource = \"component\"\ncomponent = \"m.wasm\"\ncomponent_sha256 = \"{}\"\n{media}\n\
                 connection = {{ kind = \"websocket\", setting = \"address\", path = \"/ws\" }}\n\
                 [[settings]]\nkey = \"address\"\nlabel = \"A\"\nkind = \"local_url\"\n\
                 [[settings]]\nkey = \"other\"\nlabel = \"O\"\nkind = \"local_url\"\n",
                "0".repeat(64)
            ))
        };
        assert!(comp(r#"media = { setting = "address", path = "/imageproxy" }"#).is_ok());
        for bad in [
            r#"media = { setting = "address", path = "/{id}" }"#,
            r#"media = { setting = "address", path = "/imageproxy?x=1" }"#,
            r#"media = { setting = "address", path = "/a/../b" }"#,
            r#"media = { setting = "address", path = "/a", sizes = ["s"] }"#,
            r#"media = { setting = "other", path = "/imageproxy" }"#,
            // The whole server is not a prefix.
            r#"media = { setting = "address", path = "/" }"#,
        ] {
            let err = comp(bad).unwrap_err();
            assert!(err.contains("media"), "{bad}: {err}");
        }
    }
}
