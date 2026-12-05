//! Intents over HTTP: the list, requests, and the admin's page for proposals, sensitivity and
//! grants.
//!
//! People sign in on their own devices and on paired displays in milestone 1 step 10. Until then
//! the only actor reaching intents over HTTP is the signed-in admin (an adult on their own
//! device). Every request still goes through the same grant check, sensitivity rule and log as any
//! other actor's, and a sensitive intent the admin requests still waits for a confirmation in a
//! separate request.

use crate::intent::{self, Actor, Outcome, Request};
use crate::settings;
use crate::store::StoreError;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v0/intents", get(api_list).post(api_request))
        .route("/settings/intents", get(intents_page))
        .route("/settings/proposals/{id}/{answer}", post(answer_proposal))
        .route("/settings/intents/sensitivity", post(set_sensitivity))
        .route("/settings/grants", post(set_grants))
}

/// The intents and whether each is sensitive now: public, as it says nothing about the house.
async fn api_list(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if crate::api_caller::caller(&st, &headers)?.is_none() {
        return Ok(crate::api_caller::unauthorized());
    }
    let mut out = Vec::new();
    for i in intent::all() {
        out.push(serde_json::json!({
            "name": i.name,
            "capability": i.capability,
            "params": i.params.iter().map(|(p, k)| serde_json::json!({ "name": p, "kind": k })).collect::<Vec<_>>(),
            "sensitive": intent::is_sensitive(&st.store, &i)?,
            "default_sensitive": i.default_sensitive,
        }));
    }
    Ok(Json(out).into_response())
}

#[derive(Deserialize)]
struct IntentBody {
    intent: String,
    #[serde(default)]
    binding: Option<String>,
    #[serde(default)]
    params: serde_json::Map<String, serde_json::Value>,
}

fn outcome_response(o: Outcome) -> Response {
    let status = match &o {
        Outcome::Executed { .. } => StatusCode::OK,
        Outcome::Proposed { .. } => StatusCode::ACCEPTED,
        Outcome::Failed { .. } => StatusCode::BAD_GATEWAY,
        Outcome::Denied { .. } => StatusCode::FORBIDDEN,
    };
    (status, Json(o)).into_response()
}

async fn api_request(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<IntentBody>,
) -> Result<Response, AppError> {
    // Nobody: 401. Another caller (an agent, a screen) has its own way in, and is refused here;
    // the admin's request still has to come from a page of this install.
    if let Some(r) = crate::api_caller::admin_only(&st, &headers)? {
        return Ok(r);
    }
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let o = intent::request(
        &st.store,
        &reg,
        st.executor.as_ref(),
        Request {
            actor: &Actor::Admin,
            intent: &body.intent,
            binding: body.binding.as_deref(),
            params: body.params,
        },
    )?;
    Ok(outcome_response(o))
}

async fn answer_proposal(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, answer)): Path<(String, String)>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    let confirm = match answer.as_str() {
        "confirm" => true,
        "decline" => false,
        _ => return Ok((StatusCode::NOT_FOUND, "no such answer\n").into_response()),
    };
    let reg = st.registry()?;
    let o = intent::decide(
        &st.store,
        &reg,
        st.executor.as_ref(),
        &Actor::Admin,
        &id,
        confirm,
    )?;
    if let Outcome::Denied { reason } = &o
        && reason != "declined"
    {
        return Ok(outcome_response(o));
    }
    Ok(Redirect::to("/settings/intents").into_response())
}

#[derive(Deserialize)]
struct SensitivityForm {
    intent: String,
    /// "sensitive", "everyday" or "default".
    value: String,
}

async fn set_sensitivity(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<SensitivityForm>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    if intent::find(&f.intent).is_none() {
        return Ok((StatusCode::BAD_REQUEST, "unknown intent\n").into_response());
    }
    let value = match f.value.as_str() {
        "sensitive" => Some(true),
        "everyday" => Some(false),
        "default" => None,
        _ => return Ok((StatusCode::BAD_REQUEST, "unknown value\n").into_response()),
    };
    st.store.set_intent_sensitivity(&f.intent, value, "admin")?;
    Ok(Redirect::to("/settings/intents").into_response())
}

/// The subjects whose grants an admin sets here: each role, and each person.
fn subject_ok(st: &AppState, subject: &str) -> Result<bool, StoreError> {
    Ok(match subject.split_once(':') {
        Some(("role", r)) => ["adult", "child", "guest", "service"].contains(&r),
        Some(("person", id)) => st.store.person(id)?.is_some(),
        _ => false,
    })
}

async fn set_grants(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    let subject = f.get("subject").map(String::as_str).unwrap_or("");
    if !subject_ok(&st, subject)? {
        return Ok((StatusCode::BAD_REQUEST, "unknown role or person\n").into_response());
    }
    let mut patterns: Vec<String> = f
        .get("patterns")
        .map(String::as_str)
        .unwrap_or("")
        .split([',', ' ', '\n', '\r'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    patterns.sort();
    patterns.dedup();
    if let Some(bad) = patterns.iter().find(|p| !intent::valid_pattern(p)) {
        return Ok((
            StatusCode::BAD_REQUEST,
            format!("{bad} is not an intent, an intent group (like lights.*) or *\n"),
        )
            .into_response());
    }
    st.store.set_grants(subject, &patterns, "admin")?;
    Ok(Redirect::to("/settings/intents").into_response())
}

async fn intents_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, false) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let mut body = String::from(
        "<h1>Intents</h1><p><a href=\"/settings\">Capabilities</a> · <a href=\"/settings/agents\">Agents and robots</a></p>\
         <h2>Waiting for an adult</h2>",
    );
    let waiting = st.store.waiting_proposals()?;
    if waiting.is_empty() {
        body.push_str("<p class=\"muted\">Nothing is waiting.</p>");
    } else {
        body.push_str("<ul>");
        for p in waiting {
            let _ = write!(
                body,
                "<li><strong>{intent}</strong> {params} <span class=\"muted\">from {who}</span> \
                 <form method=\"post\" action=\"/settings/proposals/{id}/confirm\" style=\"display:inline\"><button>Confirm</button></form> \
                 <form method=\"post\" action=\"/settings/proposals/{id}/decline\" style=\"display:inline\"><button>Decline</button></form></li>",
                intent = esc(&p.intent),
                params = esc(&serde_json::Value::Object(p.params).to_string()),
                who = esc(&p.proposed_by),
                id = esc(&p.id),
            );
        }
        body.push_str("</ul>");
    }

    body.push_str(
        "<h2>Grants</h2><p class=\"muted\">Who may ask for what: intents, groups like <code>lights.*</code>, \
         or <code>*</code>. Setting a role's grants replaces its defaults; a person's add to their role's. \
         Sensitive intents still wait for an adult.</p>",
    );
    let mut subjects: Vec<(String, String)> = ["adult", "child", "guest", "service"]
        .iter()
        .map(|r| (format!("role:{r}"), format!("Role: {r}")))
        .collect();
    for p in st.store.people()? {
        subjects.push((
            format!("person:{}", p.id),
            format!("{} ({})", p.name, p.role),
        ));
    }
    for (subject, label) in subjects {
        let stored = st.store.grants(&subject)?;
        let current = match subject.strip_prefix("role:") {
            Some(role) if stored.is_empty() && !st.store.role_grants_set(role)? => {
                intent::default_grants(role).join(" ")
            }
            _ => stored.join(" "),
        };
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/grants\"><input type=\"hidden\" name=\"subject\" value=\"{s}\">\
             <label>{label} <input name=\"patterns\" value=\"{cur}\" size=\"60\"></label> <button>Save</button></form>",
            s = esc(&subject),
            label = esc(&label),
            cur = esc(&current),
        );
    }

    body.push_str("<h2>Sensitivity</h2><ul>");
    for i in intent::all() {
        let now = intent::is_sensitive(&st.store, &i)?;
        let _ = write!(
            body,
            "<li>{name} <span class=\"badge\">{state}</span>{changed} \
             <form method=\"post\" action=\"/settings/intents/sensitivity\" style=\"display:inline\">\
             <input type=\"hidden\" name=\"intent\" value=\"{name}\">\
             <select name=\"value\"><option value=\"default\">default ({def})</option>\
             <option value=\"sensitive\">sensitive</option><option value=\"everyday\">everyday</option></select> \
             <button>Set</button></form></li>",
            name = esc(&i.name),
            state = if now { "sensitive" } else { "everyday" },
            changed = if now != i.default_sensitive {
                " <span class=\"muted\">(changed)</span>"
            } else {
                ""
            },
            def = if i.default_sensitive {
                "sensitive"
            } else {
                "everyday"
            },
        );
    }
    body.push_str("</ul>");
    Ok(Html(page(&reg, "Intents", &body)).into_response())
}
