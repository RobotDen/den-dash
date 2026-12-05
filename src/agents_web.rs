//! Agents and robots on the settings pages (D17, D18): an admin issues and revokes the tokens
//! service actors use to reach the MCP server (`/mcp`). Issuing and revoking are the core intents
//! `tokens.issue` and `tokens.revoke`: sensitive, so only an adult does them, here, on their own
//! device. A token is shown once, when it is issued; only its hash is kept.

use crate::settings;
use crate::store::StoreError;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

const PAGE: &str = "/settings/agents";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(agents_page))
        .route("/settings/agents/tokens", post(issue))
        .route("/settings/agents/tokens/{id}/revoke", post(revoke))
}

fn date(unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix)
        .map(|t| t.date().to_string())
        .unwrap_or_default()
}

async fn agents_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

fn render(st: &AppState, issued: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let people = st.store.people()?;
    let name = |id: &str| {
        people
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| format!("{id} (gone)"))
    };
    let mut body = String::from(
        "<h1>Agents and robots</h1><p><a href=\"/settings\">Capabilities</a> · \
         <a href=\"/settings/intents\">Intents and grants</a></p>\
         <p class=\"muted\">An agent or a robot is a service actor in the household. With a token it reaches \
         Den Dash's MCP server at <code>/mcp</code> and may do what its grants allow (set them on the intents \
         page). A token that acts for a person may do only what both may do. Sensitive intents are only \
         proposed, and wait for an adult on the intents page.</p>",
    );
    if let Some((label, token)) = issued {
        let _ = write!(
            body,
            "<div class=\"notice\"><p><strong>Token for {label}</strong>, shown this once: copy it now.</p>\
             <p><code>{token}</code></p><p class=\"muted\">The agent sends it as \
             <code>Authorization: Bearer &lt;token&gt;</code>.</p></div>",
            label = esc(label),
            token = esc(token),
        );
    }
    body.push_str("<h2>Tokens</h2>");
    let tokens = st.store.agent_tokens()?;
    if tokens.is_empty() {
        body.push_str("<p class=\"muted\">No tokens yet.</p>");
    } else {
        body.push_str("<ul>");
        for t in tokens {
            let for_whom = t
                .for_person
                .as_deref()
                .map(|f| format!(", for {}", esc(&name(f))))
                .unwrap_or_default();
            let state = match t.revoked_at {
                Some(at) => format!("<span class=\"muted\">revoked {}</span>", date(at)),
                None => format!(
                    "<form method=\"post\" action=\"/settings/agents/tokens/{id}/revoke\" style=\"display:inline\">\
                     <button>Revoke</button></form>",
                    id = esc(&t.id)
                ),
            };
            let _ = write!(
                body,
                "<li><strong>{label}</strong>: {who}{for_whom} <span class=\"muted\">issued {issued}</span> {state}</li>",
                label = esc(&t.label),
                who = esc(&name(&t.person)),
                issued = date(t.created_at),
            );
        }
        body.push_str("</ul>");
    }
    let services: Vec<_> = people.iter().filter(|p| p.role == "service").collect();
    body.push_str("<h2>Issue a token</h2>");
    if services.is_empty() {
        body.push_str(
            "<p class=\"muted\">There are no service actors: add one (role service) on the \
             <a href=\"/settings/household\">household page</a> first.</p>",
        );
    } else {
        body.push_str("<form method=\"post\" action=\"/settings/agents/tokens\"><label>For <select name=\"person\">");
        for p in &services {
            let _ = write!(
                body,
                "<option value=\"{id}\">{name}</option>",
                id = esc(&p.id),
                name = esc(&p.name)
            );
        }
        body.push_str("</select></label> <label>acting for <select name=\"for_person\"><option value=\"\">nobody</option>");
        for p in people.iter().filter(|p| p.role != "service") {
            let _ = write!(
                body,
                "<option value=\"{id}\">{name}</option>",
                id = esc(&p.id),
                name = esc(&p.name)
            );
        }
        body.push_str(
            "</select></label> <label>Label <input name=\"label\" required maxlength=\"80\" \
             placeholder=\"kitchen assistant\"></label> <button>Issue</button></form>",
        );
    }
    Ok(page(&reg, "Agents and robots", &body))
}

#[derive(Deserialize)]
struct IssueForm {
    person: String,
    #[serde(default)]
    for_person: String,
    label: String,
}

async fn issue(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<IssueForm>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    let label = f.label.trim();
    if label.is_empty() || label.chars().count() > 80 || label.contains(char::is_control) {
        return Ok((StatusCode::BAD_REQUEST, "a label of 1 to 80 characters\n").into_response());
    }
    let for_person = Some(f.for_person.trim()).filter(|s| !s.is_empty());
    let id = settings::new_token()[..12].to_string();
    let token = crate::mcp::new_token();
    match st
        .store
        .add_agent_token(&id, &token, &f.person, for_person, label, "admin")
    {
        Ok(()) => {}
        Err(StoreError::Invalid(e)) => {
            return Ok((StatusCode::BAD_REQUEST, format!("{e}\n")).into_response());
        }
        Err(e) => return Err(e.into()),
    }
    // The token is in this page: no cache may keep it.
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Html(render(&st, Some((label, &token)))?),
    )
        .into_response())
}

async fn revoke(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    st.store.revoke_agent_token(&id, "admin")?;
    Ok(Redirect::to(PAGE).into_response())
}
