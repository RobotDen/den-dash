//! The MCP server (D18, D39, D44): agents and robots (service actors, D17) reach Den Dash's
//! capabilities and intents over the Model Context Protocol's streamable HTTP transport.
//!
//! - **One endpoint**, `POST /mcp`: one JSON-RPC message per request, answered with one JSON
//!   response (the transport lets a server answer with plain JSON). No server-initiated stream and
//!   no sessions: `GET /mcp` is 405.
//! - **A token per agent.** `Authorization: Bearer <token>`. An admin issues and revokes tokens on
//!   `/settings/agents`. A token belongs to a service actor, and, when it acts for someone, to that
//!   person: it may then do only what both may do.
//! - **The same door as a finger.** Every intent goes through [`intent::request`]: the same grants,
//!   sensitivity rule and event log as a display or the admin. A sensitive intent becomes a
//!   proposal an adult confirms on the settings pages (or, for one an assistant proposed while
//!   answering a display, with that display's PIN); it is never executed through an agent. The
//!   core's own changes (settings, grants, people, plugins, tokens) are not on this surface at all.
//! - **D39.** `discover` answers who the agent is, where it (or the person it acts for) is, and the
//!   state it may see, in one call. Each intent's tool names its siblings and the read tool, and
//!   says when not to call it. No action needs more than one lookup first.

use crate::capability::Capability;
use crate::intent::{self, Actor, Intent, Outcome, Request};
use crate::store::{Store, StoreError};
use crate::web::{AppError, AppState};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// The protocol versions this server speaks, newest first.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

/// What every token starts with, so a leaked one is easy to recognise.
pub const TOKEN_PREFIX: &str = "dd_agent_";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/mcp", post(handle).get(no_stream).delete(no_stream))
}

/// A new token: the prefix and 32 random bytes in hex.
pub fn new_token() -> String {
    format!("{TOKEN_PREFIX}{}", crate::settings::new_token())
}

async fn no_stream() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        "this server sends no stream: POST one JSON-RPC message\n",
    )
        .into_response()
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    let mut r = (status, Json(json!({ "error": msg }))).into_response();
    if status == StatusCode::UNAUTHORIZED {
        r.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer realm=\"den-dash\""),
        );
    }
    r
}

/// The actor a request's bearer token stands for, or the response refusing it.
pub(crate) fn authenticate(
    st: &AppState,
    headers: &HeaderMap,
) -> Result<Result<Actor, Response>, StoreError> {
    let token = crate::api_caller::agent_token(headers);
    let Some(token) = token else {
        return Ok(Err(refuse(
            StatusCode::UNAUTHORIZED,
            "send an agent token: Authorization: Bearer dd_agent_...",
        )));
    };
    let Some(t) = st.store.agent_token(token)? else {
        return Ok(Err(refuse(StatusCode::UNAUTHORIZED, "unknown token")));
    };
    if t.revoked_at.is_some() {
        st.store.log(
            &format!("person:{} (token {})", t.person, t.id),
            "agent.refused",
            &t.id,
            &json!({ "reason": "token revoked" }),
        )?;
        return Ok(Err(refuse(StatusCode::UNAUTHORIZED, "token revoked")));
    }
    let actor = Actor::Service {
        person: t.person,
        token: t.id,
        for_person: t.for_person,
    };
    Ok(Ok(actor))
}

async fn handle(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    // DNS rebinding: a browser page elsewhere must not reach this server through the browser.
    if headers.contains_key(header::ORIGIN) && !crate::settings::same_origin(&headers) {
        return Ok(refuse(
            StatusCode::FORBIDDEN,
            "cross-origin request refused",
        ));
    }
    let actor = match authenticate(&st, &headers)? {
        Ok(a) => a,
        Err(r) => return Ok(r),
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return Ok(rpc_error(Value::Null, -32700, "not JSON")),
    };
    if msg.is_array() {
        return Ok(rpc_error(
            Value::Null,
            -32600,
            "send one message per request (no batches)",
        ));
    }
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        // A response or something else a client may send: nothing to answer.
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    let Some(id) = msg.get("id").cloned() else {
        // A notification (such as notifications/initialized): accepted, no answer.
        return Ok(StatusCode::ACCEPTED.into_response());
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => list_tools(&st, &actor).map(|tools| json!({ "tools": tools })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = match params.get("arguments") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(m)) => m.clone(),
                Some(_) => return Ok(rpc_error(id, -32602, "arguments must be an object")),
            };
            match call_tool(&st, &actor, name, args)? {
                Some(r) => Ok(r),
                None => {
                    return Ok(rpc_error(
                        id,
                        -32602,
                        &format!("unknown tool {}", bounded(name)),
                    ));
                }
            }
        }
        _ => {
            return Ok(rpc_error(
                id,
                -32601,
                &format!("no method {}", bounded(method)),
            ));
        }
    };
    Ok(Json(json!({ "jsonrpc": "2.0", "id": id, "result": result? })).into_response())
}

fn bounded(s: &str) -> String {
    s.chars().take(100).collect()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
        .into_response()
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| VERSIONS.contains(v))
        .unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "den-dash", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Den Dash runs a home's displays. Call discover first: it says who you are, \
            where you are, what you may see right now and which tools you may call. Read state with \
            read. Each intent tool carries out one action; a sensitive one is only proposed, and \
            waits for an adult to confirm it in Den Dash's settings or, when it was proposed while \
            answering a question on a display, with that display's PIN (check it with proposal).",
    })
}

/// An intent's tool name: its name with the dots made underscores (`lights.turn_on` is
/// `lights_turn_on`), as some agent frameworks allow no dots in tool names.
pub fn tool_name(intent: &str) -> String {
    intent.replace('.', "_")
}

/// The capability intents an agent could ever call (the core's are made on the settings pages).
/// Not the assistant's: an assistant is itself an agent, and a conversation streams on a display's
/// own route.
fn agent_intents() -> Vec<Intent> {
    intent::all()
        .into_iter()
        .filter(|i| intent::agent_callable(i) && i.capability != Some(Capability::Assistant))
        .collect()
}

fn param_schema(kind: &str) -> Value {
    match kind.trim_end_matches('?') {
        "when" => json!({
            "type": "string", "minLength": 10, "maxLength": 40,
            "description": "A day (2026-12-07), or a time: with no offset (2026-12-07T21:30) it is the household's time, as discover's time gives it; with one (RFC 3339) as it says.",
        }),
        "id" => json!({ "type": "string", "minLength": 1, "maxLength": 200 }),
        "text" => json!({ "type": "string", "minLength": 1, "maxLength": 500 }),
        "item" => json!({ "type": "string", "minLength": 1, "maxLength": 500 }),
        "number" => json!({ "type": "number", "minimum": 0 }),
        "0-100" => json!({ "type": "integer", "minimum": 0, "maximum": 100 }),
        "yes or no" => json!({ "type": "string", "enum": ["yes", "no"] }),
        "monthday" => json!({
            "oneOf": [
                { "type": "integer", "minimum": 1, "maximum": 31 },
                { "type": "string", "enum": ["last"] },
            ],
        }),
        "integer" => json!({
            "type": "integer",
            "minimum": -crate::pack::ledger::MAX_AMOUNT,
            "maximum": crate::pack::ledger::MAX_AMOUNT,
            "not": { "const": 0 },
        }),
        _ => json!({}),
    }
}

/// The tools this actor may call: the three lookups, then every intent it is granted.
pub fn list_tools(st: &AppState, actor: &Actor) -> Result<Vec<Value>, StoreError> {
    let store = &st.store;
    let displays = asking(st, actor)?;
    let mut granted = Vec::new();
    for i in agent_intents() {
        // A person's ask at the wall (ADR 0005) is never an agent's, whatever it is granted.
        if intent::at_the_wall(&i.name) {
            continue;
        }
        if intent::allowed(store, actor, &i.name)? && held_by_ask(st, &displays, &i.name)?.is_none()
        {
            let sensitive = intent::is_sensitive_for(store, &i, actor)?;
            granted.push((i, sensitive));
        }
    }
    let caps: Vec<&str> = Capability::ALL.iter().map(|c| c.id()).collect();
    let mut tools = vec![
        json!({
            "name": "discover",
            "title": "Who and where I am, and what I may see and do",
            "description": "Call this first, once. Returns you (the agent or robot), the person you act \
                for if any, the place you (or they) are in, the current state of every capability you \
                may see, and the intent tools you may call, each marked sensitive or not. Don't call \
                it again to refresh one capability: use read.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        }),
        json!({
            "name": "read",
            "title": "Read one capability's current state",
            "description": "The current state of one capability (lights, tasks, timers, ...), from its \
                default binding or the one named. Use this to check state before or after an action; \
                don't call an intent tool to find something out.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "capability": { "type": "string", "enum": caps },
                    "binding": { "type": "string", "description": "a binding id; the capability's default if left out" },
                },
                "required": ["capability"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        }),
        json!({
            "name": "proposal",
            "title": "What became of a proposal",
            "description": "The state of a sensitive intent you proposed: proposed (waiting for an adult), \
                confirmed, declined or expired. Only your own proposals. Don't propose the same thing \
                again while one is waiting.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": true, "openWorldHint": false },
        }),
    ];
    for (i, sensitive) in &granted {
        // Related: the same capability's intents, or for one the core carries out (the ledger's),
        // the others in its group.
        let group = |n: &str| n.split('.').next().unwrap_or("").to_string();
        let siblings: Vec<String> = granted
            .iter()
            .filter(|(o, _)| {
                o.name != i.name
                    && match i.capability {
                        Some(c) => o.capability == Some(c),
                        None => o.capability.is_none() && group(&o.name) == group(&i.name),
                    }
            })
            .map(|(o, _)| tool_name(&o.name))
            .collect();
        // A task list is named as `read` shows it, or by id, and may be left out when there is
        // only one (resolve_task_list).
        let task_list = |p: &str| i.capability == Some(Capability::Tasks) && p == "list";
        // A media player is named by id or by its name as `read` shows it (resolve_player).
        let player = |p: &str| {
            i.capability == Some(Capability::MediaPlayer) && (p == "player" || p == "leader")
        };
        let mut props = Map::new();
        for (p, kind) in &i.params {
            // A new event's calendar: the one the household picked, which Den Dash fills when it
            // is left out, or, while answering on a display, its dinner card's (D51).
            if i.name == crate::intent::ADD_EVENT && p == "calendar" {
                props.insert(
                    p.clone(),
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 200,
                        "description": "Leave it out: the event goes to the calendar the household picked for new events. Name a calendar only to add a dinner (\"dinner tonight is soup\") while answering a question on a display: the calendar that display's dinner card shows (its id, as read shows it under calendar.calendars). Any other calendar is refused.",
                    }),
                );
                continue;
            }
            // An event to remove is named by its id; Den Dash takes the calendar and uid from it.
            if i.name == crate::intent::REMOVE_EVENT && (p == "calendar" || p == "uid") {
                continue;
            }
            props.insert(
                p.clone(),
                if task_list(p) {
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 200,
                        "description": "The list: its name as read shows it (any case), or its id. Leave it out when there is only one list.",
                    })
                } else if i.name == crate::intent::REMOVE_EVENT && p == "event" {
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 200,
                        "description": "The event's id, as read shows it under calendar.events (like calendar.family/abc123). Only events on the calendar picked for new events can be removed, and not repeating ones.",
                    })
                } else if i.name == crate::intent::HIDE_PHOTO && p == "photo" {
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 200,
                        "description": "The photo's id, as read shows it. Leave it out to hide the picture the display you are answering on is showing now (\"never show this picture again\").",
                    })
                } else if i.name == "media_player.play_item" && p == "item" {
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 500,
                        "description": "What to play: an item's id from read's library or a search (like library://playlist/12), or a name. A name the library has (any case) plays that item; any other name is searched for and the best match is played (an item called exactly that, an artist first; else one called that with a version, like 'Sample Song - Remastered', a track first; else the search's first result), and the answer's `played` says what it was (kind, name, id). Only items from the library or a search are ever played, never a web address.",
                    })
                } else if let Some(about) = crate::chores::param_about(&i.name, p) {
                    let mut schema = param_schema(kind);
                    schema["description"] = about.into();
                    schema
                } else if player(p) {
                    json!({
                        "type": "string", "minLength": 1, "maxLength": 200,
                        "description": "The player: its id from read, or its name as read shows it (any case).",
                    })
                } else {
                    param_schema(kind)
                },
            );
        }
        if i.capability.is_some() {
            props.insert(
                "binding".into(),
                json!({ "type": "string", "description": "a binding id; the capability's default if left out" }),
            );
        }
        let required: Vec<&str> = i
            .params
            .iter()
            .filter(|(p, kind)| !kind.ends_with('?') && !task_list(p))
            .filter(|(p, _)| !(i.name == crate::intent::ADD_EVENT && p == "calendar"))
            .filter(|(p, _)| {
                !(i.name == crate::intent::REMOVE_EVENT && (p == "calendar" || p == "uid"))
            })
            .map(|(p, _)| p.as_str())
            .collect();
        let what = if *sensitive {
            "Sensitive: this only proposes it. Nothing happens until an adult confirms it in Den Dash's \
             settings, or, when you propose it while answering a question on a display, with that \
             display's PIN there; the answer is a proposal id to check with proposal."
        } else if i.name == crate::intent::ADD_EVENT {
            "Add an event to the family calendar (the one the household picked for new events), \
             or, answering on a display, a dinner to its dinner calendar (name that calendar). \
             start is a day (2026-12-07: all day) or a time (2026-12-07T19:30, the household's time \
             unless it has an offset); end is optional (an all-day event ends the next day, a timed \
             one an hour later). Carried out at once. Den Dash doesn't undo it by itself: to take a \
             wrong one back, propose calendar_remove_event for it, which an adult confirms."
        } else if i.name == crate::intent::HIDE_PHOTO {
            "Hide the picture a display is showing now (leave photo out while you answer on that \
             display), or a photo by its id: no display shows it again. Nothing changes in the photo \
             service; an adult can show it again in Den Dash's settings. Carried out at once."
        } else if i.name == "media_player.play_item" {
            "Play an item on a player, in one call: by its id, or by a name (\"play Sample Band\"). A \
             name not in the library is searched for and the best match played (the exact name, an \
             artist first; else the name with a version, a track first; else the search's first); the \
             answer's played says what it was, to say back. Only \
             items from the library or a search are played. Carried out at once."
        } else {
            "Carried out at once."
        };
        // What a chores.* intent does, before whether it only proposes it.
        let what = match crate::chores::intent_about(&i.name)
            .or_else(|| crate::sprint::intent_about(&i.name))
        {
            Some(about) => format!("{about} {what}"),
            None => what.to_string(),
        };
        let siblings = if siblings.is_empty() {
            String::new()
        } else {
            format!(" Related: {}.", siblings.join(", "))
        };
        tools.push(json!({
            "name": tool_name(&i.name),
            "title": i.name,
            "description": match i.capability {
                Some(cap) => format!(
                    "The intent {name} ({cap}). {what}{siblings} To see the current {cap} state, call read \
                     with capability \"{cap}\"; don't call this to find something out.",
                    name = i.name,
                    cap = cap.id(),
                ),
                None => format!(
                    "The intent {name}, which Den Dash carries out itself. {what}{siblings} Don't call this \
                     to find something out.",
                    name = i.name,
                ),
            },
            "inputSchema": {
                "type": "object",
                "properties": props,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": false,
                "destructiveHint": *sensitive,
                "openWorldHint": false,
            },
            "_meta": { "den-dash/intent": i.name, "den-dash/sensitive": *sensitive },
        }));
    }
    Ok(tools)
}

/// A tool result: the value as text and as structured content.
fn tool_result(v: Value, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": v.to_string() }],
        "structuredContent": v,
        "isError": is_error,
    })
}

/// The roles whose audience rules apply to what this actor reads: its own (service) and, when it
/// acts for someone, theirs too.
fn reader_roles(store: &Store, actor: &Actor) -> Result<Vec<crate::fixture::Role>, StoreError> {
    let mut out = vec![crate::fixture::Role::Service];
    if let Actor::Service {
        for_person: Some(f),
        ..
    } = actor
    {
        let role = store.person(f)?.map(|p| p.role);
        match role.as_deref() {
            Some("adult") => out.push(crate::fixture::Role::Adult),
            Some("child") => out.push(crate::fixture::Role::Child),
            Some("guest") => out.push(crate::fixture::Role::Guest),
            // Gone, or not a person any more: see nothing beyond what any service actor may.
            _ => out.push(crate::fixture::Role::Guest),
        }
    }
    Ok(out)
}

/// The displays this actor (an assistant's service actor) is answering an ask on right now, or
/// `None` for one that has since gone. While there are any, what it may do and see is held to
/// every one of those displays' audiences as well as to its own grants (crate::assistant::Asks).
fn asking(
    st: &AppState,
    actor: &Actor,
) -> Result<Vec<Option<crate::store::DisplayView>>, StoreError> {
    let Actor::Service { person, .. } = actor else {
        return Ok(Vec::new());
    };
    st.asks
        .displays_for(person)
        .iter()
        .map(|d| st.store.display(d))
        .collect()
}

/// Why an asking display doesn't let the assistant do `intent` now, if it doesn't: one the
/// display's audience may not act with, or a display that has gone.
fn held_by_ask(
    st: &AppState,
    displays: &[Option<crate::store::DisplayView>],
    intent: &str,
) -> Result<Option<String>, StoreError> {
    for d in displays {
        let Some(d) = d else {
            return Ok(Some("the display it is answering on has gone".into()));
        };
        if !intent::allowed(&st.store, &Actor::Display(d.id.clone()), intent)? {
            return Ok(Some(format!(
                "while it answers on {}, the assistant may do only what that display's audience may",
                d.name
            )));
        }
    }
    Ok(None)
}

/// Whether this actor may see a binding (D37): every reader role must be in its audience, or the
/// capability's default audience; and while it answers an ask, every asking display's audience
/// must be allowed to see it too. The same rule bounds what it may act on.
fn may_see(
    st: &AppState,
    actor: &Actor,
    b: &crate::capability::Binding,
) -> Result<bool, StoreError> {
    for d in asking(st, actor)? {
        match d {
            Some(d) if crate::web::audience_may_see(&st.store, &d, b)? => {}
            _ => return Ok(false),
        }
    }
    let audience = match st.store.binding_audience(&b.id)? {
        Some(roles) => Some(roles),
        None => crate::web::default_audience(b.capability),
    };
    let roles = reader_roles(&st.store, actor)?;
    Ok(match audience {
        None => true,
        Some(allowed) => roles.iter().all(|r| allowed.contains(r)),
    })
}

/// One capability's data for this actor, or why not.
fn read_capability(
    st: &AppState,
    reg: &crate::pack::Registry,
    actor: &Actor,
    cap: Capability,
    binding: Option<&str>,
) -> Result<Result<Value, String>, StoreError> {
    let b = match binding {
        Some(id) => st.store.binding(id)?.filter(|b| b.capability == cap),
        None => st.store.default_binding(cap)?,
    };
    let now = st.now();
    let today = now.to_zoned(crate::zone::household(&st.store)?.tz).date();
    let Some(b) = b else {
        // Den Dash keeps timers and chores itself (crate::timers, crate::chores): they read
        // with no provider bound.
        let own = match cap {
            Capability::Timers => true,
            Capability::Tasks => st.store.has_chores()?,
            _ => false,
        };
        if own && binding.is_none() {
            let data = crate::web::capability_data(
                &st.store,
                reg,
                &st.integrations,
                cap,
                &json!({}),
                None,
                today,
                now,
            )?;
            return Ok(data.ok_or_else(|| format!("{} are not shown to you", cap.id())));
        }
        return Ok(Err(match binding {
            Some(id) => format!("no {} binding {}", cap.id(), bounded(id)),
            None => format!("nothing provides {} on this install", cap.id()),
        }));
    };
    if !may_see(st, actor, &b)? {
        return Ok(Err(format!("{} is not shown to you", b.id)));
    }
    let data = crate::web::capability_data(
        &st.store,
        reg,
        &st.integrations,
        cap,
        &json!({ "binding": b.id }),
        None,
        today,
        now,
    )?;
    Ok(data.ok_or_else(|| format!("{} is not shown to you", b.id)))
}

/// Where the actor is: its own presence if a provider places it (a robot), else the person's it
/// acts for.
fn place(st: &AppState, reg: &crate::pack::Registry, actor: &Actor) -> Result<Value, StoreError> {
    let Actor::Service {
        person, for_person, ..
    } = actor
    else {
        return Ok(Value::Null);
    };
    let presence = match read_capability(st, reg, actor, Capability::Presence, None)? {
        Ok(v) => v,
        Err(_) => return Ok(json!({ "place": null, "why": "no presence you may see" })),
    };
    let people = presence["presence"]["people"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let places = st.store.places()?;
    for (who, whose) in [
        (Some(person), "yours"),
        (for_person.as_ref(), "of the person you act for"),
    ] {
        let Some(who) = who else { continue };
        if let Some(p) = people.iter().find(|p| p["person"] == json!(who)) {
            let place = p["place"].as_str().map(|id| {
                let name = places
                    .iter()
                    .find(|pl| pl.id == id)
                    .map(|pl| pl.name.clone());
                json!({ "id": id, "name": name })
            });
            return Ok(
                json!({ "place": place, "state": p["state"], "from": format!("presence, {whose}") }),
            );
        }
    }
    Ok(json!({ "place": null, "why": "presence places neither you nor the person you act for" }))
}

fn discover(st: &AppState, actor: &Actor) -> Result<Value, StoreError> {
    let reg = st.registry()?;
    let Actor::Service {
        person,
        token,
        for_person,
    } = actor
    else {
        return Ok(json!({}));
    };
    let me = st.store.person(person)?;
    let acting_for = match for_person {
        Some(f) => st
            .store
            .person(f)?
            .map(|p| json!({ "id": p.id, "name": p.name, "role": p.role })),
        None => None,
    };
    let mut state = Map::new();
    for cap in Capability::ALL {
        // Pictures are large and not state: read them with read when wanted.
        if cap == Capability::Photos {
            continue;
        }
        if let Ok(v) = read_capability(st, &reg, actor, cap, None)? {
            state.insert(cap.id().into(), v);
        }
    }
    let tools: Vec<Value> = list_tools(st, actor)?
        .into_iter()
        .filter_map(|t| {
            let meta = t.get("_meta")?;
            Some(json!({
                "tool": t["name"],
                "intent": meta["den-dash/intent"],
                "sensitive": meta["den-dash/sensitive"],
            }))
        })
        .collect();
    let waiting: Vec<Value> = st
        .store
        .waiting_proposals()?
        .into_iter()
        .filter(|p| p.proposed_by == actor.log_name())
        .map(|p| json!({ "id": p.id, "intent": p.intent, "expires_at": p.expires_at }))
        .collect();
    Ok(json!({
        "you": me.map(|p| json!({ "id": p.id, "name": p.name, "kind": p.kind, "token": token })),
        "acting_for": acting_for,
        "context": place(st, &reg, actor)?,
        // The household's date and time: what "today" is here (docs/mcp.md, "Dates and times").
        "time": crate::zone::agent_time(&crate::zone::household(&st.store)?, st.now()),
        "state": state,
        "tools": tools,
        "waiting_proposals": waiting,
        "not_for_agents": "Settings, grants, people, plugins and tokens are changed only on Den Dash's \
            settings pages, by an adult.",
    }))
}

/// Make a tasks intent's `list` the list's id: an id as it is, else a name as `read` shows it,
/// matched without regard to case or surrounding spaces; with none given, the only list there is.
/// An agent sees lists by name, and the provider wants ids (Home Assistant's `todo.reminders` for
/// "Reminders"). When nothing matches, why, with the lists there are, so the agent can try again
/// once. When the lists can't be read, a given list goes to the provider as it is.
fn resolve_task_list(
    st: &AppState,
    actor: &Actor,
    binding: Option<&str>,
    args: &mut Map<String, Value>,
) -> Result<Result<(), String>, StoreError> {
    let reg = st.registry()?;
    let mut lists: Vec<(String, String)> =
        match read_capability(st, &reg, actor, Capability::Tasks, binding)? {
            Ok(v) => v["tasks"]["lists"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|l| {
                            Some((
                                l["id"].as_str()?.to_string(),
                                l["name"].as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
    // Den Dash's own chores list (crate::chores, added last to every read) takes only Done and
    // Undo on one of its chores' days; anything else goes to the bound provider, so its lists are
    // the ones to choose from.
    let ours = args
        .get("item")
        .and_then(Value::as_str)
        .is_some_and(|i| crate::store::chores::parse_task_id(i).is_some());
    if !ours
        && st.store.has_chores()?
        && let Some(at) = lists.iter().rposition(|(id, _)| id == crate::chores::LIST)
    {
        lists.remove(at);
    }
    let known = || {
        lists
            .iter()
            .map(|(id, name)| format!("{} ({id})", bounded(name)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let given = match args.get("list") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.trim().to_string()),
        // Not a string: check_params says what is wrong.
        Some(_) => return Ok(Ok(())),
    };
    let Some(given) = given else {
        return Ok(match lists.as_slice() {
            [(id, _)] => {
                args.insert("list".into(), id.clone().into());
                Ok(())
            }
            [] => Err("name a list (list): none can be read here".into()),
            _ => Err(format!("name a list (list); the lists are: {}", known())),
        });
    };
    if lists.is_empty() || lists.iter().any(|(id, _)| *id == given) {
        args.insert("list".into(), given.into());
        return Ok(Ok(()));
    }
    let wanted = given.to_lowercase();
    let named: Vec<&(String, String)> = lists
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == wanted)
        .collect();
    Ok(match named.as_slice() {
        [(id, _)] => {
            args.insert("list".into(), id.clone().into());
            Ok(())
        }
        [] => Err(format!(
            "no list is called {}; the lists are: {}",
            bounded(&given),
            known()
        )),
        _ => Err(format!(
            "more than one list is called {}: name it by its id; the lists are: {}",
            bounded(&given),
            known()
        )),
    })
}

/// A media intent's `player` and, for `play_item`, its `item`, made into ids (resolve_player,
/// resolve_item); why not, when one can't be. For an item named rather than given by id, what it
/// is (kind, name, id), for the agent to say.
fn resolve_media(
    st: &AppState,
    actor: &Actor,
    binding: Option<&str>,
    args: &mut Map<String, Value>,
) -> Result<Result<Option<Value>, String>, StoreError> {
    if let Err(e) = resolve_player(st, actor, binding, args)? {
        return Ok(Err(e));
    }
    resolve_item(st, actor, binding, args)
}

/// Make `play_item`'s `item` the item's id: an id the provider gives (a library item's or a search
/// result's, `<catalog>://<kind>/<id>`: model::is_item_id) as it is, an address refused, else a
/// name as `read` shows it in the library, in any case. A name no library item has is searched
/// for (`media_player.search`, as this actor, so its grant applies) and the best match played
/// (best_found: the exact name, else the name with a version, else the search's first), so "play
/// Sample Band" is one call. A name more than one library item has is refused
/// with the choices (at most 20 listed), so the agent can try again once; so is a name the search
/// finds nothing for. Without an `item`, nothing to do. Only ever an item id is played: a search
/// gives only those (the host checks its answer).
fn resolve_item(
    st: &AppState,
    actor: &Actor,
    binding: Option<&str>,
    args: &mut Map<String, Value>,
) -> Result<Result<Option<Value>, String>, StoreError> {
    let Some(Value::String(given)) = args.get("item") else {
        return Ok(Ok(None));
    };
    let given = given.trim().to_string();
    if given.contains("://") {
        // An id, as it is; an address (a URL) is never something to play (D47).
        if !crate::capability::model::is_item_id(&given) {
            return Ok(Err(
                "give an item's id from read's library or a search (like library://playlist/12), \
                 or its name; an address is not something to play"
                    .into(),
            ));
        }
        args.insert("item".into(), given.into());
        return Ok(Ok(None));
    }
    let reg = st.registry()?;
    let library: Vec<(String, String, String)> =
        match read_capability(st, &reg, actor, Capability::MediaPlayer, binding)? {
            Ok(v) => v["media_player"]["library"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|it| {
                            Some((
                                it["id"].as_str()?.to_string(),
                                it["name"].as_str()?.to_string(),
                                it["kind"].as_str().unwrap_or("").to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
    let wanted = given.to_lowercase();
    let in_library = library
        .iter()
        .filter(|(_, name, _)| name.trim().to_lowercase() == wanted)
        .count();
    if in_library > 0 {
        let items: Vec<(String, String)> = library
            .iter()
            .map(|(id, name, _)| (id.clone(), name.clone()))
            .collect();
        return Ok(match_item(&items, &given).map(|id| {
            let (_, name, kind) = library.iter().find(|(i, _, _)| *i == id).unwrap();
            args.insert("item".into(), id.clone().into());
            Some(json!({ "kind": kind, "name": name, "id": id }))
        }));
    }
    // Not in the library: what a search finds, if this actor may search.
    let not_here = || {
        let items: Vec<(String, String)> = library
            .iter()
            .map(|(id, name, _)| (id.clone(), name.clone()))
            .collect();
        match_item(&items, &given).err().unwrap_or_default()
    };
    if !intent::allowed(&st.store, actor, "media_player.search")? {
        return Ok(Err(format!(
            "{}; searching isn't granted to you, so give an item's id",
            not_here()
        )));
    }
    let outcome = intent::request_on(
        &st.store,
        &reg,
        st.executor.as_ref(),
        Request {
            actor,
            intent: "media_player.search",
            binding,
            params: json!({ "query": given })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        },
        None,
    )?;
    let found = match outcome {
        Outcome::Executed { result } => {
            match serde_json::from_value::<crate::capability::model::Found>(result) {
                Ok(f) => f.items,
                Err(_) => {
                    return Ok(Err(format!(
                        "{}; and the search's answer couldn't be read",
                        not_here()
                    )));
                }
            }
        }
        Outcome::Denied { reason } => {
            return Ok(Err(format!(
                "{}; and the search was refused: {reason}",
                not_here()
            )));
        }
        Outcome::Failed { error } => {
            return Ok(Err(format!(
                "{}; and the search failed: {error}",
                not_here()
            )));
        }
        Outcome::Proposed { .. } => {
            return Ok(Err(format!(
                "{}; and the search waits for an adult to confirm it",
                not_here()
            )));
        }
    };
    Ok(match best_found(&found, &given) {
        Some(f) => {
            args.insert("item".into(), f.id.clone().into());
            let mut played = json!({ "kind": f.kind, "name": f.name, "id": f.id });
            if let Some(by) = &f.by {
                played["by"] = json!(by);
            }
            Ok(Some(played))
        }
        None => Err(format!("{}; and a search found nothing for it", not_here())),
    })
}

/// The search result to play for a name, in three tiers:
/// 1. one called exactly that (any case): an artist before an album, a playlist, a track, then a
///    radio station ("Sample Band" is the band, not its album of the same name);
/// 2. else one whose name is that and then a version ("Sample Song - Remastered 2015", "Sample Song
///    (Live)", "[Deluxe]"): a track before an album, a playlist, an artist, then a radio station,
///    as a decorated name is nearly always a song's or an album's;
/// 3. else the search's own first result, its best guess.
///
/// Within a tier and kind, the search's own order (its best first). Catalogs decorate names, so
/// tier 2 is the usual case for songs; ranking every result by kind there would let an unrelated
/// artist the search also found win.
fn best_found<'a>(
    found: &'a [crate::capability::model::FoundItem],
    given: &str,
) -> Option<&'a crate::capability::model::FoundItem> {
    use crate::capability::model::{FoundItem, FoundKind};
    let wanted = given.trim().to_lowercase();
    let name = |f: &FoundItem| f.name.trim().to_lowercase();
    // min_by_key keeps the first of equals: the search's order within a kind.
    let exact = found
        .iter()
        .filter(|f| name(f) == wanted)
        .min_by_key(|f| match f.kind {
            FoundKind::Artist => 0,
            FoundKind::Album => 1,
            FoundKind::Playlist => 2,
            FoundKind::Track => 3,
            FoundKind::Radio => 4,
        });
    let versioned = || {
        found
            .iter()
            .filter(|f| {
                name(f)
                    .strip_prefix(wanted.as_str())
                    .is_some_and(|rest| [" - ", " (", " ["].iter().any(|sep| rest.starts_with(sep)))
            })
            .min_by_key(|f| match f.kind {
                FoundKind::Track => 0,
                FoundKind::Album => 1,
                FoundKind::Playlist => 2,
                FoundKind::Artist => 3,
                FoundKind::Radio => 4,
            })
    };
    exact.or_else(versioned).or_else(|| found.first())
}

/// The id of the library item `given` names among `items` (id, name), in any case; refused, with
/// the choices, when none or more than one is called so.
fn match_item(items: &[(String, String)], given: &str) -> Result<String, String> {
    const LISTED: usize = 20;
    let known = |of: &[&(String, String)]| {
        let mut s = of
            .iter()
            .take(LISTED)
            .map(|(id, name)| format!("{} ({id})", bounded(name)))
            .collect::<Vec<_>>()
            .join(", ");
        if of.len() > LISTED {
            s.push_str(&format!(", and {} more", of.len() - LISTED));
        }
        s
    };
    if items.is_empty() {
        return Err(format!(
            "nothing in the library is called {}, and it is empty: give an item's id",
            bounded(given)
        ));
    }
    let wanted = given.to_lowercase();
    let named: Vec<&(String, String)> = items
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == wanted)
        .collect();
    let all: Vec<&(String, String)> = items.iter().collect();
    match named.as_slice() {
        [(id, _)] => Ok(id.clone()),
        [] => Err(format!(
            "nothing in the library is called {}; it has: {}",
            bounded(given),
            known(&all)
        )),
        _ => Err(format!(
            "more than one item is called {}: name it by its id; those are: {}",
            bounded(given),
            known(&named)
        )),
    }
}

/// Make a media intent's `player` (and `join`'s `leader`) the player's id: an id as it is, else a name as `read` shows
/// it, matched without regard to case or surrounding spaces. An agent sees players by name, and an
/// id can look like a placeholder (a player that reports no hardware address has one of zeros).
/// A name more than one player has, or none, is refused with the players there are, so the agent
/// can try again once. When the players can't be read, the player goes to the provider as it is.
fn resolve_player(
    st: &AppState,
    actor: &Actor,
    binding: Option<&str>,
    args: &mut Map<String, Value>,
) -> Result<Result<(), String>, StoreError> {
    // The player, and for `join` the player it plays along with (`leader`): each named alike.
    let keys: Vec<&str> = ["player", "leader"]
        .into_iter()
        .filter(|k| matches!(args.get(*k), Some(Value::String(_))))
        .collect();
    if keys.is_empty() {
        // Missing, or not a string: check_params says what is wrong.
        return Ok(Ok(()));
    }
    let reg = st.registry()?;
    let players: Vec<(String, String)> =
        match read_capability(st, &reg, actor, Capability::MediaPlayer, binding)? {
            Ok(v) => v["media_player"]["players"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| {
                            Some((
                                p["id"].as_str()?.to_string(),
                                p["name"].as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
    for key in keys {
        let given = args[key].as_str().unwrap_or_default().trim().to_string();
        if players.is_empty() {
            args.insert(key.into(), given.into());
            continue;
        }
        match match_player(&players, &given) {
            Ok(id) => {
                args.insert(key.into(), id.into());
            }
            Err(e) => return Ok(Err(e)),
        }
    }
    Ok(Ok(()))
}

/// The id of the player `given` names among `players` (id, name): its id as it is, else its name
/// in any case; refused, with the players to choose from, when none or more than one is called so.
fn match_player(players: &[(String, String)], given: &str) -> Result<String, String> {
    if players.iter().any(|(id, _)| id == given) {
        return Ok(given.to_string());
    }
    let known = |of: &[&(String, String)]| {
        of.iter()
            .map(|(id, name)| format!("{} ({id})", bounded(name)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let all: Vec<&(String, String)> = players.iter().collect();
    let wanted = given.to_lowercase();
    let named: Vec<&(String, String)> = players
        .iter()
        .filter(|(_, name)| name.trim().to_lowercase() == wanted)
        .collect();
    match named.as_slice() {
        [(id, _)] => Ok(id.clone()),
        [] => Err(format!(
            "no player is called {}; the players are: {}",
            bounded(given),
            known(&all)
        )),
        _ => Err(format!(
            "more than one player is called {}: name it by its id; those are: {}",
            bounded(given),
            known(&named)
        )),
    }
}

/// Run a tool: `None` for a name that is no tool at all.
fn call_tool(
    st: &AppState,
    actor: &Actor,
    name: &str,
    mut args: Map<String, Value>,
) -> Result<Option<Value>, StoreError> {
    match name {
        "discover" => return Ok(Some(tool_result(discover(st, actor)?, false))),
        "read" => {
            let reg = st.registry()?;
            let cap = args
                .get("capability")
                .and_then(Value::as_str)
                .and_then(|c| Capability::ALL.iter().copied().find(|x| x.id() == c));
            let Some(cap) = cap else {
                return Ok(Some(tool_result(
                    json!({ "error": "name a capability" }),
                    true,
                )));
            };
            let binding = args.get("binding").and_then(Value::as_str);
            return Ok(Some(
                match read_capability(st, &reg, actor, cap, binding)? {
                    Ok(mut v) => {
                        // Times to place: say what "now" and "today" are in the household.
                        if matches!(cap, Capability::Calendar | Capability::Timers)
                            && let Some(o) = v.as_object_mut()
                        {
                            o.insert(
                                "time".into(),
                                crate::zone::agent_time(
                                    &crate::zone::household(&st.store)?,
                                    st.now(),
                                ),
                            );
                        }
                        tool_result(v, false)
                    }
                    Err(e) => tool_result(json!({ "error": e }), true),
                },
            ));
        }
        "proposal" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            let p = st
                .store
                .proposal(id)?
                .filter(|p| p.proposed_by == actor.log_name());
            return Ok(Some(match p {
                Some(p) => tool_result(
                    json!({ "id": p.id, "intent": p.intent, "status": p.status, "expires_at": p.expires_at }),
                    false,
                ),
                None => tool_result(
                    json!({ "error": "no proposal of yours with that id" }),
                    true,
                ),
            }));
        }
        _ => {}
    }
    let Some(i) = agent_intents()
        .into_iter()
        .find(|i| tool_name(&i.name) == name)
    else {
        return Ok(None);
    };
    // Not listed, but called anyway: a person's ask at the wall (ADR 0005). The intent path
    // refuses it by the kind of actor, and logs only that code.
    if intent::at_the_wall(&i.name) {
        let reg = st.registry()?;
        let outcome = intent::request(
            &st.store,
            &reg,
            st.executor.as_ref(),
            Request {
                actor,
                intent: &i.name,
                binding: None,
                params: args,
            },
        )?;
        let reason = match outcome {
            Outcome::Denied { reason } => reason,
            _ => "only a person at the wall asks for a reward".into(),
        };
        return Ok(Some(tool_result(
            json!({ "status": "denied", "intent": i.name, "reason": reason }),
            true,
        )));
    }
    let mut binding = match args.remove("binding") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s),
        Some(_) => {
            return Ok(Some(tool_result(
                json!({ "error": "binding must be a string" }),
                true,
            )));
        }
    };
    // "Hide this picture": with no photo named, the one the display this actor is answering on
    // showed when the question was asked (its page reports it; crate::assistant::Asks).
    if i.name == crate::intent::HIDE_PHOTO && !args.contains_key("photo") {
        let shown = match actor {
            Actor::Service { person, .. } => st.asks.showing_for(person),
            // Only an assistant's service actor answers an ask on a display.
            Actor::Person(_) | Actor::Admin | Actor::Display(_) | Actor::AtDisplay { .. } => None,
        };
        match shown {
            Some((b, photo)) if binding.as_deref().is_none_or(|n| n == b) => {
                binding = Some(b);
                args.insert("photo".into(), photo.into());
            }
            _ => {
                return Ok(Some(tool_result(
                    json!({ "status": "denied", "intent": i.name,
                        "reason": "no picture to hide: give a photo's id (read photos), or ask while answering on a display that shows one" }),
                    true,
                )));
            }
        }
    }
    // An agent acts only on what it may see, as a display does (D37): the binding named, or the
    // capability's default, checked before the request. Den Dash's own chores have no binding
    // (crate::chores).
    let target = match binding.as_deref() {
        _ if crate::chores::runs_here(&i.name, &args) => None,
        Some(id) => st.store.binding(id)?,
        None => match i.capability {
            Some(cap) => st.store.default_binding(cap)?,
            None => None,
        },
    };
    if let Some(b) = target
        && !may_see(st, actor, &b)?
    {
        let reason = format!("{} is not shown to you", b.id);
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            &i.name,
            &json!({ "reason": reason }),
        )?;
        return Ok(Some(tool_result(
            json!({ "status": "denied", "intent": i.name, "reason": reason }),
            true,
        )));
    }
    // A task list by the name `read` shows (any case) or by id; left out when there is only one.
    if i.capability == Some(Capability::Tasks)
        && let Err(reason) = resolve_task_list(st, actor, binding.as_deref(), &mut args)?
    {
        // The log gets a fixed reason; the lists there are go to the agent only.
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            &i.name,
            &json!({ "reason": "no such task list, or none named" }),
        )?;
        return Ok(Some(tool_result(
            json!({ "status": "denied", "intent": i.name, "reason": reason }),
            true,
        )));
    }
    // While it answers an ask on a display, only what that display's audience may do.
    if let Some(reason) = held_by_ask(st, &asking(st, actor)?, &i.name)? {
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            &i.name,
            &json!({ "reason": reason }),
        )?;
        return Ok(Some(tool_result(
            json!({ "status": "denied", "intent": i.name, "reason": reason }),
            true,
        )));
    }
    // A media player by id or by the name `read` shows (any case), and an item to play by its id
    // or its library name (D47); only for an intent this actor may call, so an ungranted one is
    // refused as "not granted", and after the hold above, so a held one says why.
    let mut played: Option<Value> = None;
    if i.capability == Some(Capability::MediaPlayer)
        && crate::intent::allowed(&st.store, actor, &i.name)?
    {
        match resolve_media(st, actor, binding.as_deref(), &mut args)? {
            Ok(p) => played = p,
            Err(reason) => {
                // The log gets a fixed reason; the players there are go to the agent only.
                st.store.log(
                    &actor.log_name(),
                    "intent.denied",
                    &i.name,
                    &json!({ "reason": "no such player or item, or more than one with that name" }),
                )?;
                return Ok(Some(tool_result(
                    json!({ "status": "denied", "intent": i.name, "reason": reason }),
                    true,
                )));
            }
        }
    }
    let reg = st.registry()?;
    // Asked for while it answered one display's question: that display may confirm it with its
    // PIN. With several asks open, nobody can say whose it is: Settings only.
    let display = match asking(st, actor)?.as_slice() {
        [Some(d)] => Some(d.id.clone()),
        _ => None,
    };
    let outcome = intent::request_on(
        &st.store,
        &reg,
        st.executor.as_ref(),
        Request {
            actor,
            intent: &i.name,
            binding: binding.as_deref(),
            params: args,
        },
        display.as_deref(),
    )?;
    Ok(Some(match outcome {
        Outcome::Executed { result } => {
            let mut v = json!({ "status": "executed", "intent": i.name, "result": result });
            // An item played by its name: what it was, so the agent can say it.
            if let Some(p) = played {
                v["played"] = p;
            }
            tool_result(v, false)
        }
        Outcome::Proposed {
            id,
            expires_at,
            already,
        } => {
            // The same one, asked for again while answering a display: that turn shows it too.
            if already && let (Some(d), Actor::Service { person, .. }) = (display.as_deref(), actor)
            {
                st.asks.asked_again(person, d, &id);
            }
            tool_result(
                json!({
                    "status": "proposed",
                    "already_waiting": already,
                    "message": if already {
                        "already proposed, and still waiting: this is that same proposal. Don't propose it \
                         again; an adult confirms or declines it in Den Dash's settings, or confirms it with \
                         the PIN on the display it was asked for on"
                    } else {
                        "proposed, awaiting confirmation: an adult confirms or declines it in Den \
                        Dash's settings, or confirms it with the PIN on the display it was asked for on; \
                        nothing happens until then"
                    },
                    "intent": i.name,
                    "proposal": id,
                    "expires_at": expires_at,
                    "check_with": "proposal",
                }),
                false,
            )
        }
        Outcome::Denied { reason } => tool_result(
            json!({ "status": "denied", "intent": i.name, "reason": reason }),
            true,
        ),
        Outcome::Failed { error } => tool_result(
            json!({ "status": "failed", "intent": i.name, "error": error }),
            true,
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_is_named_by_id_or_by_its_name_in_any_case() {
        let players = vec![
            ("00:00:00:00:00:00".to_string(), "Kitchen Panel".to_string()),
            ("den".to_string(), "Den".to_string()),
            ("hall-1".to_string(), "Hall".to_string()),
            ("hall-2".to_string(), " hall ".to_string()),
        ];
        // An id, even one that looks like a placeholder, is taken as it is.
        assert_eq!(
            match_player(&players, "00:00:00:00:00:00").unwrap(),
            "00:00:00:00:00:00"
        );
        // A name, in another case.
        assert_eq!(
            match_player(&players, "kitchen panel").unwrap(),
            "00:00:00:00:00:00"
        );
        assert_eq!(match_player(&players, "DEN").unwrap(), "den");
        // Two players called so: refused, naming both with their ids, and only them.
        let e = match_player(&players, "Hall").unwrap_err();
        assert!(e.contains("more than one player is called Hall"), "{e}");
        assert!(e.contains("(hall-1)") && e.contains("(hall-2)"), "{e}");
        assert!(!e.contains("Den (den)"), "{e}");
        // None called so: refused, with every player to choose from.
        let e = match_player(&players, "Attic").unwrap_err();
        assert!(e.contains("no player is called Attic"), "{e}");
        assert!(
            e.contains("Kitchen Panel (00:00:00:00:00:00)") && e.contains("Den (den)"),
            "{e}"
        );
    }

    #[test]
    fn tool_names_are_unique_and_map_back() {
        let names: Vec<String> = agent_intents().iter().map(|i| tool_name(&i.name)).collect();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
        for n in &names {
            assert!(!["discover", "read", "proposal"].contains(&n.as_str()));
            assert!(
                n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "{n}"
            );
        }
    }

    #[test]
    fn no_settings_change_is_a_tool_but_the_ledger_is() {
        let names: Vec<String> = agent_intents().into_iter().map(|i| i.name).collect();
        for i in intent::all().into_iter().filter(|i| i.capability.is_none()) {
            assert_eq!(
                names.contains(&i.name),
                intent::agent_callable(&i),
                "{}",
                i.name
            );
        }
        assert!(names.contains(&"ledger.post".to_string()));
        // A reward's decision is an adult's: never a tool, not even to propose.
        assert!(!names.contains(&crate::intent::REWARDS_DECIDE.to_string()));
        assert!(
            !names
                .iter()
                .any(|n| n.starts_with("settings.") || n.starts_with("tokens."))
        );
    }

    #[test]
    fn tokens_are_recognisable_and_random() {
        let (a, b) = (new_token(), new_token());
        assert!(a.starts_with(TOKEN_PREFIX) && a.len() == TOKEN_PREFIX.len() + 64);
        assert_ne!(a, b);
    }
}
