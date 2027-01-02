//! The assistant (D18, D19): a conversation on a display. A message goes in; the reply streams
//! back as it is written; what the assistant proposed meanwhile is shown, waiting for an adult.
//!
//! - **One route**, `POST /api/v0/displays/{id}/assistant`, answered with server-sent events:
//!   `delta` (a piece of the reply), `proposed` (a sensitive action the assistant proposed
//!   during this turn), then `done`, or `error`.
//! - **The same checks as a display's actions, but no PIN:** a paired screen, from this site (in
//!   safe mode too: asking is not a tap that changes something), the intent `assistant.ask`
//!   granted to the display, and the assistant's binding one its audience may see. Asking is
//!   everyday; it can't be made sensitive, since a proposal can't stream. One question at a time
//!   per display.
//! - **The assistant acts with the display's audience** (`Asks`): while it answers, and for a
//!   while after, its service actor's MCP calls are held to what the display's audience may do
//!   and see. Hermes's answer is read to its end even if the display goes away.
//! - **Den Dash runs no model** (D18). An `openai-chat` binding (Hermes, D44) gets each turn over the
//!   OpenAI-compatible chat completions API, streamed, at the address the admin bound and nowhere
//!   else. Den Dash gives it no tools: the assistant acts through the MCP server with its own
//!   token, so its grants and the sensitivity rule apply, and sensitive actions wait for an adult.
//! - **Nothing of the conversation is kept.** The display holds it and sends the recent turns with
//!   each message; the event log records that a turn happened, its size and its outcome, not its
//!   words.
//! - The sample provider answers with a fixed reply, so a fresh install's chat card works.

use crate::capability::{Binding, Capability};
use crate::display_web::{Access, access};
use crate::intent::{self, Actor};
use crate::pack::IntegrationSource;
use crate::store::{Proposal, Store};
use crate::web::{AppError, AppState};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// The intent a display asks with.
pub const ASK: &str = "assistant.ask";

/// The asks being answered now: which service actor answers on which display. While one is open,
/// that service actor's MCP calls are held to what the display's audience may do and see (the
/// assistant acts with the display's audience, ruling 2026-12-07), on top of its own grants. Its
/// calls outside any ask are as before. Hermes reaches the MCP server with one token for every
/// conversation, so a call can't name its ask: every call made while any ask is open is held to
/// every open ask's display, which errs on the side of doing less.
#[derive(Default)]
pub struct Asks {
    open: std::sync::Mutex<Vec<OpenEntry>>,
    next: std::sync::atomic::AtomicU64,
    /// Tests shorten SETTLE and LINGER (in milliseconds; 0 keeps the default).
    grace_ms: std::sync::Mutex<(u64, u64)>,
}

struct OpenEntry {
    id: u64,
    /// The service actor answering, if any (the sample assistant has none).
    agent: Option<String>,
    display: String,
    /// The display's question is still being answered: no other from it until then. Once the
    /// answer has ended, the hold on the agent may linger (see `OpenAsk`) with the display free.
    answering: bool,
    /// Proposals made before this ask that the agent asked for again while answering it (the
    /// same one still waiting): the turn shows them as its own.
    again: Vec<String>,
    /// The photo the display showed when the question was asked (binding, photo): what "this
    /// picture" means for photos.hide, however the show has moved on since.
    showing: Option<(String, String)>,
}

impl Asks {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<OpenEntry>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Open an ask on `display`, answered by `agent` (a service actor's person id, if any), unless
    /// one is still being answered there: one question at a time per display, so a screen can't
    /// start one model turn after another without waiting for the answers. And one display at a
    /// time per agent (D46): Hermes calls Den Dash's MCP server with one token for every
    /// conversation, so a proposal can't say which turn it came from; while the agent answers one
    /// display, another waits, and a proposal made meanwhile belongs to that one display (its PIN
    /// pad shows there) rather than to nobody.
    fn try_open(
        &self,
        agent: Option<&str>,
        display: &str,
        showing: Option<(String, String)>,
    ) -> Result<u64, Busy> {
        let mut open = self.lock();
        if open.iter().any(|e| e.answering && e.display == display) {
            return Err(Busy::Here);
        }
        if let Some(other) = agent.and_then(|a| {
            open.iter()
                .find(|e| e.answering && e.agent.as_deref() == Some(a) && e.display != display)
        }) {
            return Err(Busy::Elsewhere(other.display.clone()));
        }
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        open.push(OpenEntry {
            id,
            agent: agent.map(str::to_string),
            display: display.to_string(),
            answering: true,
            again: Vec::new(),
            showing,
        });
        Ok(id)
    }

    /// `agent`, answering `display`, asked again for proposal `proposal`, already waiting.
    pub fn asked_again(&self, agent: &str, display: &str, proposal: &str) {
        for e in self
            .lock()
            .iter_mut()
            .filter(|e| e.answering && e.display == display && e.agent.as_deref() == Some(agent))
        {
            if !e.again.iter().any(|p| p == proposal) {
                e.again.push(proposal.to_string());
            }
        }
    }

    /// The proposals asked for again during ask `id`.
    fn again(&self, id: u64) -> Vec<String> {
        self.lock()
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.again.clone())
            .unwrap_or_default()
    }

    /// The answer has ended: the display may ask again; the hold on the agent stays until `close`.
    fn settle(&self, id: u64) {
        for e in self.lock().iter_mut().filter(|e| e.id == id) {
            e.answering = false;
        }
    }

    fn close(&self, id: u64) {
        self.lock().retain(|e| e.id != id);
    }

    /// For tests: how long the hold outlasts a normal end and an abnormal one, instead of
    /// SETTLE and LINGER (TURN from the start still applies to an abnormal end).
    #[doc(hidden)]
    pub fn set_grace(&self, settle: Duration, linger: Duration) {
        *self.grace_ms.lock().unwrap_or_else(|p| p.into_inner()) =
            (settle.as_millis() as u64, linger.as_millis() as u64);
    }

    fn grace(&self) -> (Duration, Duration) {
        let (s, l) = *self.grace_ms.lock().unwrap_or_else(|p| p.into_inner());
        (
            if s == 0 {
                SETTLE
            } else {
                Duration::from_millis(s)
            },
            if l == 0 {
                LINGER
            } else {
                Duration::from_millis(l)
            },
        )
    }

    /// The photo the display `agent` is answering on showed when the question was asked: the one
    /// it is answering now, else the latest it answered that is still held.
    pub fn showing_for(&self, agent: &str) -> Option<(String, String)> {
        let open = self.lock();
        let mine = || open.iter().filter(|e| e.agent.as_deref() == Some(agent));
        mine()
            .filter(|e| e.answering)
            .max_by_key(|e| e.id)
            .or_else(|| mine().max_by_key(|e| e.id))
            .and_then(|e| e.showing.clone())
    }

    /// The displays `agent` is held to now (answering, or still lingering), each once.
    pub fn displays_for(&self, agent: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in self.lock().iter() {
            if e.agent.as_deref() == Some(agent) && !out.contains(&e.display) {
                out.push(e.display.clone());
            }
        }
        out
    }
}

/// The refusals while an assistant is answering: this display's question, or another display's
/// (followed by that display's name). A voice turn says them aloud instead (`spoken_busy`).
const BUSY_HERE: &str = "this display's assistant is still answering: wait for its answer";
const BUSY_ELSEWHERE: &str = "the assistant is answering on ";

/// Why a display can't ask now.
#[derive(Debug, PartialEq, Eq)]
enum Busy {
    /// Its own question is still being answered.
    Here,
    /// Its assistant is answering another display's question (that display's id).
    Elsewhere(String),
}

/// How long the hold on the agent outlasts an answer that ended normally (Hermes sent `[DONE]`
/// or closed its stream), in case its last tool calls arrive a moment late; and the least it
/// outlasts one that ended any other way (an error, a timeout, the size cap), when Hermes may
/// still be acting: then it lasts until `TURN` from the question's start, and at least this.
const SETTLE: Duration = Duration::from_secs(5);
const LINGER: Duration = Duration::from_secs(60);

/// An open ask. When the turn ends, the display may ask again at once, but the hold on the agent
/// ends only after `linger`: when in doubt, the assistant stays held to the display.
struct OpenAsk {
    st: Arc<AppState>,
    id: u64,
    started: std::time::Instant,
    linger: Duration,
}

impl OpenAsk {
    /// How long to keep the hold after the turn, by how it ended.
    fn ended(&mut self, normally: bool) {
        let (settle, linger) = self.st.asks.grace();
        self.linger = if normally {
            settle
        } else {
            let left = TURN.saturating_sub(self.started.elapsed());
            // A test's short grace stands in for the whole wait.
            if linger < LINGER {
                linger
            } else {
                left.max(linger)
            }
        };
    }
}

impl Drop for OpenAsk {
    fn drop(&mut self) {
        self.st.asks.settle(self.id);
        let (st, id, linger) = (self.st.clone(), self.id, self.linger);
        match tokio::runtime::Handle::try_current() {
            Ok(rt) if !linger.is_zero() => {
                rt.spawn(async move {
                    tokio::time::sleep(linger).await;
                    st.asks.close(id);
                });
            }
            // No runtime to wait on (a test dropping it outside one): close now.
            _ => st.asks.close(id),
        }
    }
}
/// The longest message, in characters (the intent's `text` kind).
pub const MAX_MESSAGE: usize = 500;
/// How many earlier turns go with a message, and how long each may be.
pub const MAX_HISTORY: usize = 20;
pub const MAX_TURN: usize = 2000;
/// The most of a reply Den Dash reads, in bytes of the stream.
const MAX_REPLY_BYTES: usize = 256 * 1024;
/// Until the assistant's answer starts; between two pieces of it; and for the whole turn.
const CONNECT: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_secs(60);
const TURN: Duration = Duration::from_secs(300);

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/v1/chat/completions", post(voice_turn))
        .route("/v1/models", axum::routing::get(voice_models))
        .route("/api/v0/displays/{id}/assistant", post(ask))
}

/// One earlier turn of the conversation, as the display kept it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    /// `user` or `assistant`.
    pub role: String,
    pub text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AskBody {
    message: String,
    #[serde(default)]
    history: Vec<Turn>,
    #[serde(default)]
    binding: Option<String>,
}

fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, axum::Json(json!({ "error": msg }))).into_response()
}

/// One server-sent event.
fn sse(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!(
        "event: {event}
data: {data}

"
    ))
}

async fn ask(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    raw: Bytes,
) -> Result<Response, AppError> {
    if !crate::settings::same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    // Who may ask comes first, so a stranger learns nothing about which displays exist.
    let Some(Access::Device { .. }) = access(&st, &headers, &id)? else {
        if crate::api_caller::caller(&st, &headers)?.is_none() {
            return Ok(crate::api_caller::unauthorized());
        }
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "this browser is not one of this display's paired screens",
        ));
    };
    // Asking never needs the PIN, in safe mode or not (ruling 2026-12-07): safe mode protects a
    // direct tap that changes something, and what the assistant does meanwhile is held to this
    // display's audience (Asks).
    // Read only once the request may be made at all.
    let Ok(body) = serde_json::from_slice::<AskBody>(&raw) else {
        let reason = "send {\"message\", \"history\"?, \"binding\"?} as JSON";
        st.store.log(
            &Actor::Display(id.clone()).log_name(),
            "intent.denied",
            ASK,
            &json!({ "reason": reason }),
        )?;
        return Ok(json_error(StatusCode::BAD_REQUEST, reason));
    };
    let started = start_turn(
        &st,
        &id,
        TurnRequest {
            message: body.message,
            history: body.history,
            binding: body.binding,
            spoken: false,
        },
    )?;
    let rx = match started {
        Ok(s) => s.rx,
        Err((status, reason)) => return Ok(json_error(status, &reason)),
    };
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|b| (Ok::<Bytes, std::convert::Infallible>(b), rx))
    });
    let mut res = Body::from_stream(crate::web::until_shutdown(&st, stream)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}

// --- Voice (D46) ---------------------------------------------------------------------------------
//
// A voice system (a satellite's conversation agent) reaches a display's assistant through
// `POST /v1/chat/completions`, the OpenAI chat-completions shape such agents speak, with a voice
// key that names the display (made on Settings → Displays). The turn runs exactly as the display's
// chat card's would: the same assistant binding, service actor, audience and limits, plus "this
// is a spoken turn". The display's screens see it as it goes (crate::display_events), and a
// sensitive proposal it makes belongs to that display, so its PIN pad shows there.

/// What every voice key starts with, so one is recognisable in a config file.
pub const VOICE_KEY_PREFIX: &str = "dd_voice_";

/// A new voice key: shown once, kept by hash.
pub fn new_voice_key() -> String {
    format!("{VOICE_KEY_PREFIX}{}", crate::settings::new_token())
}

/// What the voice system hears when the assistant fails: a sentence, not an error to read out.
const VOICE_SORRY: &str = "Sorry, the assistant can't answer right now.";

#[derive(Deserialize)]
struct ChatRequest {
    #[serde(default)]
    messages: Vec<Value>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    model: Option<String>,
}

/// An error in the OpenAI shape, for a voice system to log.
fn openai_error(status: StatusCode, message: &str) -> Response {
    let kind = match status {
        StatusCode::UNAUTHORIZED => "invalid_api_key",
        StatusCode::TOO_MANY_REQUESTS => "rate_limit_exceeded",
        _ => "invalid_request_error",
    };
    let mut res = (
        status,
        axum::Json(json!({ "error": { "message": message, "type": kind } })),
    )
        .into_response();
    if status == StatusCode::UNAUTHORIZED {
        res.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"den-dash-voice\""),
        );
    }
    res
}

/// A message's text: a string, or the text parts of a list of parts.
fn message_text(m: &Value) -> Option<String> {
    match m.get("content")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// The turn a voice system sends: its last message (the user's words as heard) and the
/// conversation before it. Everything it sends is untrusted: only user and assistant messages
/// count, as conversation; a system, developer or tool message, and any tools, are dropped, so
/// nothing it says becomes an instruction to the assistant.
fn voice_messages(messages: &[Value]) -> Result<(String, Vec<Turn>), String> {
    let said: Vec<(String, String)> = messages
        .iter()
        .filter_map(|m| {
            let role = m.get("role").and_then(Value::as_str)?;
            matches!(role, "user" | "assistant")
                .then(|| (role.to_string(), message_text(m).unwrap_or_default()))
        })
        .collect();
    let Some((last_role, last)) = said.last() else {
        return Err("send the user's words as the last message".into());
    };
    if last_role != "user" {
        return Err("the last message must be the user's".into());
    }
    let heard: String = last
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_MESSAGE)
        .collect();
    if heard.is_empty() {
        return Err("the user's message is empty".into());
    }
    let before = &said[..said.len() - 1];
    let history = before[before.len().saturating_sub(MAX_HISTORY)..]
        .iter()
        .map(|(role, text)| Turn {
            role: role.clone(),
            text: text
                .chars()
                .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
                .take(MAX_TURN)
                .collect(),
        })
        .filter(|t| !t.text.trim().is_empty())
        .collect();
    Ok((heard, history))
}

/// The assistant binding display `display`'s chat card talks to (its own, or the default).
fn chat_binding(st: &AppState, display: &str) -> Result<Option<String>, AppError> {
    let Some(d) = st.store.display(display)? else {
        return Ok(None);
    };
    Ok(d.scenes
        .iter()
        .flat_map(|s| s.layout.cards.iter())
        .filter(|c| c.kind == "chat")
        .find_map(|c| {
            c.settings
                .get("binding")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        }))
}

/// The voice key a voice system presents, checked: the key, or the refusal to send (a page on
/// another site, no key, an unknown one, or a revoked one, logged). Its use is noted.
fn voice_caller(
    st: &AppState,
    headers: &HeaderMap,
) -> Result<Result<crate::store::VoiceKey, Response>, AppError> {
    // A page elsewhere must not reach this through a browser.
    if headers.contains_key(header::ORIGIN) && !crate::settings::same_origin(headers) {
        return Ok(Err(openai_error(
            StatusCode::FORBIDDEN,
            "cross-origin request refused",
        )));
    }
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|k| k.starts_with(VOICE_KEY_PREFIX));
    let Some(key) = key else {
        return Ok(Err(openai_error(
            StatusCode::UNAUTHORIZED,
            "send a display's voice key: Authorization: Bearer dd_voice_...",
        )));
    };
    let Some(k) = st.store.voice_key(key)? else {
        return Ok(Err(openai_error(
            StatusCode::UNAUTHORIZED,
            "unknown voice key",
        )));
    };
    if k.revoked_at.is_some() {
        st.store.log(
            &format!("display:{} (voice key {})", k.display, k.id),
            "voice.refused",
            &k.display,
            &json!({ "reason": "key revoked" }),
        )?;
        return Ok(Err(openai_error(
            StatusCode::UNAUTHORIZED,
            "voice key revoked",
        )));
    }
    // Bookkeeping only: a failed write never fails the request.
    if let Err(e) = st.store.used_voice_key(&k.id) {
        tracing::debug!("voice key {}: last use not written: {e}", k.id);
    }
    Ok(Ok(k))
}

/// The one model Den Dash offers a voice system (any `model` a chat request names is accepted).
const VOICE_MODEL: &str = "den-dash";

/// `GET /v1/models`: what an OpenAI client lists before it talks (Home Assistant's
/// OpenAI-compatible conversation integrations check it when they are set up, and on each start).
/// The same key as a turn; one model.
async fn voice_models(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(refused) = voice_caller(&st, &headers)? {
        return Ok(refused);
    }
    Ok(axum::Json(json!({
        "object": "list",
        "data": [{
            "id": VOICE_MODEL,
            "object": "model",
            "created": crate::store::now_unix(),
            "owned_by": VOICE_MODEL,
        }],
    }))
    .into_response())
}

async fn voice_turn(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Result<Response, AppError> {
    let k = match voice_caller(&st, &headers)? {
        Ok(k) => k,
        Err(refused) => return Ok(refused),
    };
    let Ok(req) = serde_json::from_slice::<ChatRequest>(&raw) else {
        return Ok(openai_error(
            StatusCode::BAD_REQUEST,
            "send a chat-completions request: {\"messages\": [...], \"stream\"?}",
        ));
    };
    let (heard, history) = match voice_messages(&req.messages) {
        Ok(t) => t,
        Err(e) => return Ok(openai_error(StatusCode::BAD_REQUEST, &e)),
    };
    let started = start_turn(
        &st,
        &k.display,
        TurnRequest {
            message: heard.clone(),
            history,
            binding: chat_binding(&st, &k.display)?,
            spoken: true,
        },
    )?;
    let s = match started {
        Ok(s) => s,
        // Busy: a voice system reads an answer out, not an error, so the busy one is said.
        Err((StatusCode::TOO_MANY_REQUESTS, reason)) => {
            let model = req.model.clone().unwrap_or_else(|| VOICE_MODEL.into());
            return Ok(spoken_answer(&spoken_busy(&reason), req.stream, &model));
        }
        Err((status, reason)) => return Ok(openai_error(status, &reason)),
    };
    let turn = crate::settings::new_token()[..16].to_string();
    // Busy for the updater (D66) from here until the answer has been said.
    let open = st.updates.voice_turn();
    st.display_events.publish(
        &k.display,
        "voice_started",
        &json!({ "id": turn, "heard": heard, "binding": s.binding }),
    );
    let relay = Relay {
        st: st.clone(),
        display: k.display.clone(),
        display_name: s.display_name.clone(),
        turn: turn.clone(),
        model: req.model.clone().unwrap_or_else(|| VOICE_MODEL.into()),
        created: crate::store::now_unix(),
        _open: open,
    };
    if req.stream {
        let (tx, rx) = mpsc::channel::<Bytes>(64);
        tokio::spawn(async move { relay.run(s.rx, Some(tx)).await });
        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv()
                .await
                .map(|b| (Ok::<Bytes, std::convert::Infallible>(b), rx))
        });
        let mut res = Body::from_stream(crate::web::until_shutdown(&st, stream)).into_response();
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        h.insert("x-accel-buffering", HeaderValue::from_static("no"));
        return Ok(res);
    }
    let model = relay.model.clone();
    let created = relay.created;
    let reply = relay.run(s.rx, None).await;
    Ok(axum::Json(json!({
        "id": format!("chatcmpl-{turn}"),
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": reply },
            "finish_reason": "stop",
        }],
    }))
    .into_response())
}

/// What a voice system says when the display's assistant is busy: a sentence to hear.
fn spoken_busy(reason: &str) -> String {
    match reason
        .strip_prefix(BUSY_ELSEWHERE)
        .and_then(|r| r.split_once(": "))
    {
        Some((name, _)) => format!(
            "Sorry, I'm answering on the {name} screen right now. Ask me again in a moment."
        ),
        None => "Sorry, I'm still answering the last question. Ask me again in a moment.".into(),
    }
}

/// One fixed answer in the chat-completions shape, streamed or not: for a voice system to say.
fn spoken_answer(text: &str, stream: bool, model: &str) -> Response {
    let id = format!("chatcmpl-{}", &crate::settings::new_token()[..16]);
    let created = crate::store::now_unix();
    if !stream {
        return axum::Json(json!({
            "id": id,
            "object": "chat.completion",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "stop",
            }],
        }))
        .into_response();
    }
    let chunk = |delta: Value, finish: Option<&str>| {
        let v = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        format!("data: {v}\n\n")
    };
    let body = [
        chunk(json!({ "role": "assistant", "content": "" }), None),
        chunk(json!({ "content": text }), None),
        chunk(json!({}), Some("stop")),
        "data: [DONE]\n\n".to_string(),
    ]
    .concat();
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// A voice turn's events, relayed: to the display's screens (voice_started went before), and to
/// the voice system in the chat-completions shape, streamed or as one answer.
struct Relay {
    st: Arc<AppState>,
    display: String,
    display_name: String,
    turn: String,
    model: String,
    created: i64,
    /// The turn counts as busy (D66) until the relay is done with it.
    _open: crate::updates::VoiceTurn,
}

impl Relay {
    /// One chat-completions chunk.
    fn chunk(&self, delta: Value, finish: Option<&str>) -> Bytes {
        let v = json!({
            "id": format!("chatcmpl-{}", self.turn),
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        Bytes::from(format!("data: {v}\n\n"))
    }

    /// Relay the turn's events; the whole reply as the voice system got it.
    async fn run(self, mut rx: mpsc::Receiver<Bytes>, out: Option<mpsc::Sender<Bytes>>) -> String {
        let send = |b: Bytes| {
            let out = out.clone();
            async move {
                if let Some(o) = out {
                    let _ = o.send(b).await;
                }
            }
        };
        send(self.chunk(json!({ "role": "assistant", "content": "" }), None)).await;
        let mut reply = String::new();
        let mut confirm_here = false;
        let mut proposed_any = false;
        let mut failed = None;
        while let Some(b) = rx.recv().await {
            let text = String::from_utf8_lossy(&b);
            let mut event = "";
            let mut data = "";
            for line in text.lines() {
                if let Some(e) = line.strip_prefix("event: ") {
                    event = e;
                } else if let Some(d) = line.strip_prefix("data: ") {
                    data = d;
                }
            }
            let d: Value = serde_json::from_str(data).unwrap_or(Value::Null);
            match event {
                "delta" => {
                    let mut piece = d["text"].as_str().unwrap_or_default().to_string();
                    // Nothing said yet: a model's leading blank lines and spaces aren't spoken (or
                    // shown); a piece that is only that is left out.
                    if reply.is_empty() {
                        piece = piece.trim_start().to_string();
                        if piece.is_empty() {
                            continue;
                        }
                    }
                    reply.push_str(&piece);
                    self.st.display_events.publish(
                        &self.display,
                        "voice_delta",
                        &json!({ "id": self.turn, "text": piece }),
                    );
                    send(self.chunk(json!({ "content": piece }), None)).await;
                }
                "proposed" => {
                    proposed_any = true;
                    confirm_here |= d["pin"] == true;
                    let mut p = d.clone();
                    p["turn"] = json!(self.turn);
                    self.st
                        .display_events
                        .publish(&self.display, "proposed", &p);
                }
                "error" => failed = Some(d["message"].as_str().unwrap_or_default().to_string()),
                _ => {}
            }
        }
        if let Some(why) = failed {
            self.st.display_events.publish(
                &self.display,
                "voice_error",
                &json!({ "id": self.turn, "message": why }),
            );
            let sorry = if reply.is_empty() {
                VOICE_SORRY.to_string()
            } else {
                format!(" {VOICE_SORRY}")
            };
            reply.push_str(&sorry);
            send(self.chunk(json!({ "content": sorry }), None)).await;
        } else {
            // Something waits for an adult: say where it is confirmed.
            if proposed_any {
                let tail = if confirm_here {
                    format!(
                        " To do it, confirm it on the {} screen with its PIN.",
                        self.display_name
                    )
                } else {
                    " An adult can confirm it in Den Dash's settings.".to_string()
                };
                // The first words said: no leading space.
                let tail = if reply.is_empty() {
                    tail.trim_start().to_string()
                } else {
                    tail
                };
                reply.push_str(&tail);
                send(self.chunk(json!({ "content": tail }), None)).await;
            }
            self.st.display_events.publish(
                &self.display,
                "voice_done",
                &json!({ "id": self.turn, "reply": reply.trim() }),
            );
        }
        send(self.chunk(json!({}), Some("stop"))).await;
        send(Bytes::from_static(b"data: [DONE]\n\n")).await;
        reply.trim().to_string()
    }
}

/// What a turn needs from whoever asks: a display's screen, or a voice system with its key.
struct TurnRequest {
    message: String,
    history: Vec<Turn>,
    binding: Option<String>,
    /// A spoken turn (D46): the assistant is asked for one or two short sentences.
    spoken: bool,
}

/// A turn under way: its events (`delta`, `proposed`, then `done` or `error`, as server-sent
/// events), the assistant binding it runs through, and the display's name.
struct Started {
    rx: mpsc::Receiver<Bytes>,
    binding: String,
    display_name: String,
}

/// Start display `id`'s assistant on a turn, with the checks a display's actions get (the intent
/// `assistant.ask` granted to its act roles, the binding one its audience may see, a service actor
/// named, one question at a time) and the message limits. A refusal comes back as its status and
/// reason, already logged.
fn start_turn(
    st: &Arc<AppState>,
    id: &str,
    req: TurnRequest,
) -> Result<Result<Started, (StatusCode, String)>, AppError> {
    let id = id.to_string();
    let Some(d) = st.store.display(&id)? else {
        return Ok(Err((StatusCode::NOT_FOUND, "no such display".into())));
    };
    let actor = Actor::Display(id.clone());
    let deny = |status: StatusCode,
                reason: &str|
     -> Result<Result<Started, (StatusCode, String)>, AppError> {
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            ASK,
            &json!({ "reason": reason }),
        )?;
        Ok(Err((status, reason.to_string())))
    };
    if !intent::allowed(&st.store, &actor, ASK)? {
        return deny(StatusCode::FORBIDDEN, "not granted");
    }
    let i = intent::find(ASK).expect("assistant.ask is an intent");
    if intent::is_sensitive(&st.store, &i)? {
        return deny(
            StatusCode::FORBIDDEN,
            "assistant.ask is set sensitive, and a conversation can't wait for an adult: set it back to everyday on the intents page",
        );
    }
    let message = req.message.trim();
    if message.is_empty()
        || message.chars().count() > MAX_MESSAGE
        || message.contains(char::is_control)
    {
        return deny(
            StatusCode::BAD_REQUEST,
            "a message is 1 to 500 characters on one line",
        );
    }
    if req.history.len() > MAX_HISTORY
        || req.history.iter().any(|t| {
            !matches!(t.role.as_str(), "user" | "assistant")
                || t.text.chars().count() > MAX_TURN
                || t.text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
        })
    {
        return deny(
            StatusCode::BAD_REQUEST,
            "the history is at most 20 turns, each user or assistant, of at most 2000 characters",
        );
    }
    let b = match req.binding.as_deref() {
        Some(b) => st
            .store
            .binding(b)?
            .filter(|b| b.capability == Capability::Assistant),
        None => st.store.default_binding(Capability::Assistant)?,
    };
    let Some(b) = b else {
        return deny(StatusCode::NOT_FOUND, "no assistant is connected");
    };
    if !crate::web::audience_may_see(&st.store, &d, &b)? {
        return deny(StatusCode::FORBIDDEN, "that is not shown on this display");
    }
    let reg = st.registry()?;
    let Some(source) = reg.integration(&b.provider).map(|i| i.entry.source) else {
        return deny(StatusCode::NOT_FOUND, "no assistant is connected");
    };
    // The service actor the assistant acts as on the MCP server: what it does while it answers is
    // held to this display's audience, so an assistant that reaches the house must name one.
    let agent = setting(&b, "agent").filter(|a| {
        st.store
            .person(a)
            .ok()
            .flatten()
            .is_some_and(|p| p.role == "service")
    });
    if source != IntegrationSource::Static && agent.is_none() {
        return deny(
            StatusCode::CONFLICT,
            "the assistant's binding names no service actor: set it under Assistant on the settings page",
        );
    }
    let place = st
        .store
        .places()?
        .into_iter()
        .find(|p| p.id == d.place)
        .map(|p| p.name)
        .unwrap_or_else(|| d.place.clone());
    let context = Context {
        display: d.name.clone(),
        place,
        time: crate::zone::agent_time_sentence(&crate::zone::household(&st.store)?, st.now()),
        spoken: req.spoken,
        audience: d
            .audience
            .see
            .iter()
            .map(|r| r.as_str().to_string())
            .collect(),
    };
    st.store.log(
        &actor.log_name(),
        "assistant.asked",
        &b.id,
        &json!({ "characters": message.chars().count(), "history": req.history.len(), "voice": req.spoken }),
    )?;
    let before: Vec<String> = st
        .store
        .waiting_proposals()?
        .into_iter()
        .map(|p| p.id)
        .collect();

    let ask_id = match st.asks.try_open(agent.as_deref(), &id, st.showing(&id)) {
        Ok(a) => a,
        Err(Busy::Here) => return deny(StatusCode::TOO_MANY_REQUESTS, BUSY_HERE),
        Err(Busy::Elsewhere(other)) => {
            let name = st.store.display(&other)?.map(|d| d.name).unwrap_or(other);
            return deny(
                StatusCode::TOO_MANY_REQUESTS,
                &format!("{BUSY_ELSEWHERE}{name}: ask again in a moment"),
            );
        }
    };
    let open = Some(OpenAsk {
        st: st.clone(),
        id: ask_id,
        started: std::time::Instant::now(),
        // Until the turn says how it ended, assume the worst.
        linger: LINGER,
    });
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let binding = b.id.clone();
    let display_name = d.name.clone();
    let turn = Turning {
        open,
        st: st.clone(),
        view: d,
        display: id,
        binding: b,
        source,
        context,
        message: message.to_string(),
        history: req.history,
        before,
        started: std::time::Instant::now(),
        first: std::sync::OnceLock::new(),
    };
    tokio::spawn(async move { turn.run(tx).await });
    Ok(Ok(Started {
        rx,
        binding,
        display_name,
    }))
}

/// Where the conversation is happening, for the assistant.
struct Context {
    display: String,
    place: String,
    audience: Vec<String>,
    /// The household's date, time and zone, in a sentence (zone::agent_time_sentence).
    time: String,
    /// A spoken turn (D46): one or two short sentences, nothing to read off a screen.
    spoken: bool,
}

/// One turn, carried out after the response has started.
struct Turning {
    /// The ask, open while the turn runs; dropped with it, after which its hold lingers.
    open: Option<OpenAsk>,
    st: Arc<AppState>,
    /// The display, for what its audience may see.
    view: crate::store::DisplayView,
    display: String,
    binding: Binding,
    source: IntegrationSource,
    context: Context,
    message: String,
    history: Vec<Turn>,
    /// The proposals already waiting when the turn began.
    before: Vec<String>,
    /// When the question was put, and when the first piece of the reply came: for the log's
    /// timings (`first_ms`, `total_ms`), never anything that was said.
    started: std::time::Instant,
    first: std::sync::OnceLock<std::time::Instant>,
}

impl Turning {
    /// The turn's timings for the log, in milliseconds: to the first piece of the reply (`null`
    /// when none came) and to its end.
    fn timings(&self) -> (Option<u128>, u128) {
        (
            self.first.get().map(|t| (*t - self.started).as_millis()),
            self.started.elapsed().as_millis(),
        )
    }

    /// Note that a piece of the reply has come (only the first one counts).
    fn piece(&self) {
        let _ = self.first.set(std::time::Instant::now());
    }

    async fn run(mut self, tx: mpsc::Sender<Bytes>) {
        let who = format!("display:{}", self.display);
        let result = tokio::time::timeout(TURN, self.reply(&tx))
            .await
            .unwrap_or(Err("the assistant took too long".into()));
        // How long the hold on the assistant outlasts the turn: briefly after a normal end, else
        // until Hermes may still be acting (OpenAsk).
        if let Some(o) = self.open.as_mut() {
            o.ended(result.is_ok());
        }
        let store = &self.st.store;
        match result {
            Ok(characters) => {
                let proposed = self.proposed(store).unwrap_or_default();
                // A proposal asked for on this display may be confirmed here with its PIN; the
                // words are Den Dash's own, from the intent and its stored parameters (never the
                // assistant's), and the digest binds the confirmation to exactly this proposal.
                let has_pin = store.display_pin(&self.display).ok().flatten().is_some();
                for p in &proposed {
                    let here = store.proposal_display(&p.id).ok().flatten().as_deref()
                        == Some(self.display.as_str());
                    let words =
                        intent::proposal_words(store, p).unwrap_or_else(|_| p.intent.clone());
                    let _ = tx
                        .send(sse(
                            "proposed",
                            &json!({
                                "id": p.id,
                                "intent": p.intent,
                                "expires_at": p.expires_at,
                                "words": words,
                                "digest": intent::proposal_digest(p),
                                "pin": here && has_pin,
                                "message": match (here, has_pin) {
                                    (true, true) => "waiting: enter this display's PIN to confirm it here, or an adult confirms or declines it in Settings".to_string(),
                                    // Asked here, but nothing to confirm it with here: say how to fix that.
                                    (true, false) => format!(
                                        "This screen has no PIN, so confirm it in Settings, or set a PIN for {} on Settings → Displays",
                                        self.context.display
                                    ),
                                    _ => "waiting for an adult to confirm or decline in Settings".to_string(),
                                },
                            }),
                        ))
                        .await;
                }
                let (first_ms, total_ms) = self.timings();
                let _ = store.log(
                    &who,
                    "assistant.replied",
                    &self.binding.id,
                    &json!({
                        "characters": characters,
                        "proposed": proposed.len(),
                        "first_ms": first_ms,
                        "total_ms": total_ms,
                    }),
                );
                let _ = tx.send(sse("done", &json!({}))).await;
            }
            Err(reason) => {
                let (first_ms, total_ms) = self.timings();
                let _ = store.log(
                    &who,
                    "assistant.failed",
                    &self.binding.id,
                    &json!({ "reason": reason, "first_ms": first_ms, "total_ms": total_ms }),
                );
                let _ = tx.send(sse("error", &json!({ "message": reason }))).await;
            }
        }
    }

    /// The proposals the assistant's service actor made while this turn ran (by its token: it may
    /// include another conversation's), that this display's audience may see (D37): on a binding
    /// the audience may see, or, for one without a binding (the ledger's), only on a display that
    /// shows to adults alone. Nothing if the `agent` setting doesn't name a service actor.
    fn proposed(&self, store: &Store) -> Result<Vec<Proposal>, crate::store::StoreError> {
        let Some(agent) = setting(&self.binding, "agent") else {
            return Ok(Vec::new());
        };
        if store.person(&agent)?.map(|p| p.role).as_deref() != Some("service") {
            return Ok(Vec::new());
        }
        let prefix = format!("person:{agent} (");
        let adults_only = !self.view.audience.see.is_empty()
            && self
                .view
                .audience
                .see
                .iter()
                .all(|r| *r == crate::fixture::Role::Adult);
        let again = self
            .open
            .as_ref()
            .map(|o| self.st.asks.again(o.id))
            .unwrap_or_default();
        let mut out = Vec::new();
        for p in store.waiting_proposals()? {
            if (self.before.contains(&p.id) && !again.contains(&p.id))
                || !p.proposed_by.starts_with(&prefix)
            {
                continue;
            }
            let shown = match &p.binding {
                Some(id) => match store.binding(id)? {
                    Some(b) => crate::web::audience_may_see(store, &self.view, &b)?,
                    None => false,
                },
                None => adults_only,
            };
            if shown {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// Stream the reply as `delta` events; the number of characters, or why it failed (a fixed
    /// message: never an address or what the assistant said).
    async fn reply(&self, tx: &mpsc::Sender<Bytes>) -> Result<usize, String> {
        match self.source {
            IntegrationSource::Static => {
                let text = format!(
                    "This is the sample assistant. Connect Hermes on the settings page to talk to a real one. You said: {}",
                    self.message
                );
                for piece in text.split_inclusive(' ') {
                    self.piece();
                    let _ = tx.send(sse("delta", &json!({ "text": piece }))).await;
                }
                Ok(text.chars().count())
            }
            IntegrationSource::OpenaiChat => self.openai_chat(tx).await,
            _ => Err("this provider can't hold a conversation".into()),
        }
    }

    async fn openai_chat(&self, tx: &mpsc::Sender<Bytes>) -> Result<usize, String> {
        let address = setting(&self.binding, "address").ok_or("the assistant has no address")?;
        let ep = crate::egress::LocalEndpoint::parse(&address)
            .map_err(|_| "the assistant's address can't be used".to_string())?;
        let mut headers = Vec::new();
        if let Some(key) = setting(&self.binding, "api_key") {
            let v = HeaderValue::from_str(&format!("Bearer {key}"))
                .map_err(|_| "the assistant's API key can't be sent".to_string())?;
            headers.push((header::AUTHORIZATION, v));
        }
        let body = request_body(
            &self.binding,
            &self.context,
            &self.history,
            &self.message,
            &self.display,
        );
        let mut res = ep
            .post_stream(
                self.st.integrations.resolver(),
                "/v1/chat/completions",
                &headers,
                Bytes::from(body.to_string()),
                CONNECT,
                MAX_REPLY_BYTES,
            )
            .await
            .map_err(|e| crate::integration_host::refused_message(&e))?;
        if res.status == 401 || res.status == 403 {
            return Err("the assistant refused the API key".into());
        }
        if res.status != 200 {
            return Err(format!("the assistant answered {}", res.status));
        }
        let mut parser = Events::default();
        let mut characters = 0;
        // The display may go away before the answer ends; Hermes may still be acting for it, so its
        // stream is read to the end anyway (and its words dropped), and the hold lasts until then.
        let mut gone = false;
        while let Some(chunk) = res.next(IDLE).await {
            let chunk = chunk.map_err(|e| crate::integration_host::refused_message(&e))?;
            for data in parser.push(&chunk) {
                if data == "[DONE]" {
                    return Ok(characters);
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                if let Some(text) = v["choices"][0]["delta"]["content"].as_str()
                    && !text.is_empty()
                {
                    characters += text.chars().count();
                    self.piece();
                    if !gone
                        && tx
                            .send(sse("delta", &json!({ "text": text })))
                            .await
                            .is_err()
                    {
                        gone = true;
                    }
                }
            }
        }
        Ok(characters)
    }
}

fn setting(b: &Binding, key: &str) -> Option<String> {
    b.settings
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// The chat completions request: who and where, the persona, the recent turns and the message.
fn request_body(b: &Binding, c: &Context, history: &[Turn], message: &str, display: &str) -> Value {
    let name = setting(b, "name").unwrap_or_else(|| b.label.clone());
    let mut system = format!(
        "You are {name}, a household's assistant, talking with whoever is at the display \"{}\" in the {}. \
         Who may be standing there: {}. To read or change anything in the home, use Den Dash's tools (its MCP \
         server); sensitive actions are only proposed there, and wait for an adult to confirm them in Den Dash's \
         settings, so say so when you propose one.",
        c.display,
        c.place,
        if c.audience.is_empty() {
            "anyone".to_string()
        } else {
            c.audience.join(", ")
        },
    );
    system.push(' ');
    system.push_str(&c.time);
    if c.spoken {
        system.push_str(
            " This is a spoken turn, heard through a voice satellite by the display: answer in one or two \
             short sentences, with no lists, no markdown and nothing that only reads well on a screen.",
        );
    }
    if let Some(p) = setting(b, "persona") {
        system.push_str("\n\n");
        system.push_str(&p);
    }
    let mut messages = vec![json!({ "role": "system", "content": system })];
    for t in history {
        messages.push(json!({ "role": t.role, "content": t.text }));
    }
    messages.push(json!({ "role": "user", "content": message }));
    json!({
        "model": setting(b, "model").unwrap_or_else(|| "default".into()),
        "stream": true,
        "messages": messages,
        "user": format!("den-dash display {display}"),
    })
}

/// Server-sent events from the assistant, split into their data as chunks arrive (a line may be
/// cut between chunks).
#[derive(Default)]
struct Events {
    buf: Vec<u8>,
    data: String,
}

impl Events {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(n) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=n).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_are_one_per_display_and_known_by_their_agent() {
        let a = Asks::default();
        let one = a.try_open(Some("helper"), "kitchen", None).unwrap();
        assert_eq!(a.try_open(Some("helper"), "kitchen", None), Err(Busy::Here));
        // One display at a time per agent: another display waits while it answers.
        assert_eq!(
            a.try_open(Some("helper"), "porch", None),
            Err(Busy::Elsewhere("kitchen".into()))
        );
        // Another agent, or none (the sample), isn't held up.
        let other = a.try_open(Some("other"), "porch", None).unwrap();
        let two = a.try_open(None, "hall", None).unwrap();
        assert_eq!(a.displays_for("helper"), vec!["kitchen".to_string()]);
        a.close(one);
        assert!(a.displays_for("helper").is_empty());
        let again = a.try_open(Some("helper"), "kitchen", None).unwrap();
        a.close(two);
        a.close(other);
        assert!(a.try_open(None, "hall", None).is_ok());
        // Settled: any display may ask again, but the hold stays until it is closed.
        a.settle(again);
        let three = a.try_open(Some("helper"), "porch", None).unwrap();
        assert_eq!(
            a.displays_for("helper"),
            vec!["kitchen".to_string(), "porch".to_string()]
        );
        a.settle(three);
        assert!(a.try_open(None, "porch", None).is_ok());
        a.close(three);
        assert_eq!(a.displays_for("helper"), vec!["kitchen".to_string()]);
    }

    #[test]
    fn events_are_split_however_the_chunks_fall() {
        let mut e = Events::default();
        assert!(e.push(b"data: {\"a\"").is_empty());
        assert_eq!(e.push(b":1}\n\ndata: [DO"), vec!["{\"a\":1}".to_string()]);
        assert_eq!(
            e.push(b"NE]\r\n\r\n: comment\n\n"),
            vec!["[DONE]".to_string()]
        );
    }

    #[test]
    fn the_request_says_who_and_where_and_carries_the_turns() {
        let b = Binding {
            id: "assistant-hermes".into(),
            capability: Capability::Assistant,
            provider: "hermes/assistant".into(),
            label: "Hermes".into(),
            settings: serde_json::from_value(
                json!({ "name": "Pat", "persona": "Be brief.", "api_key": "k" }),
            )
            .unwrap(),
            is_default: true,
            secret_keys: vec!["api_key".into()],
        };
        let c = Context {
            display: "Kitchen panel".into(),
            place: "Kitchen".into(),
            audience: vec!["adult".into(), "child".into()],
            time: "It is now Saturday 5 December 2026, 19:30.".into(),
            spoken: false,
        };
        let h = [Turn {
            role: "user".into(),
            text: "hi".into(),
        }];
        let v = request_body(&b, &c, &h, "add milk", "kitchen-panel");
        assert_eq!(v["stream"], true);
        let sys = v["messages"][0]["content"].as_str().unwrap();
        assert!(!sys.contains("spoken turn"), "{sys}");
        // A spoken turn (D46) asks for a short answer that reads well aloud.
        let spoken = Context {
            display: c.display.clone(),
            place: c.place.clone(),
            audience: c.audience.clone(),
            time: c.time.clone(),
            spoken: true,
        };
        let v2 = request_body(&b, &spoken, &h, "add milk", "kitchen-panel");
        let said = v2["messages"][0]["content"].as_str().unwrap();
        assert!(
            said.contains("spoken turn") && said.contains("no lists, no markdown"),
            "{said}"
        );
        assert!(
            sys.contains("You are Pat")
                && sys.contains("Kitchen panel")
                && sys.contains("adult, child")
                && sys.contains("It is now Saturday 5 December 2026, 19:30.")
        );
        assert!(sys.ends_with("Be brief."));
        assert_eq!(v["messages"][1]["content"], "hi");
        assert_eq!(
            v["messages"][2],
            json!({ "role": "user", "content": "add milk" })
        );
        assert!(
            !v.to_string().contains("\"k\""),
            "the key never goes in the body"
        );
    }
}
