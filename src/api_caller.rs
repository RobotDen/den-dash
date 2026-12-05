//! Who is asking the JSON API (`/api/v0/...`). Every read there needs a caller:
//!
//! - **the signed-in admin** (the `dd_admin` session cookie);
//! - **an agent or robot** with its token (`Authorization: Bearer dd_agent_...`, issued on
//!   Settings → Agents and robots), held to what it may see;
//! - **a paired screen** (the `dd_display` device cookie), held to its display's audience (D37).
//!
//! Anyone else gets 401 with no data, and the same answer whether or not what they asked for
//! exists. A request that presents a bearer token is an agent's: refused if the token is unknown or
//! revoked, even with a cookie beside it, on every route that answers callers (the display routes
//! and pictures too, through [`presents_bearer`]). Other `Authorization` schemes, such as a
//! reverse proxy's Basic credentials, aren't Den Dash's and are ignored.

use crate::fixture::Role;
use crate::intent::Actor;
use crate::store::{DisplayView, StoreError};
use crate::web::AppState;
use axum::Json;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// The caller of a JSON API request.
pub enum Caller {
    Admin,
    /// A service actor, by its token.
    Agent(Actor),
    /// A screen paired with this display.
    Display(DisplayView),
}

/// The agent token a request presents, if any: `Authorization: Bearer dd_agent_...`, the scheme in
/// any case. That is an agent's way in and nobody else's, and a cookie beside it never counts.
/// Anything else in `Authorization` (a reverse proxy's Basic credentials, or its own bearer token)
/// isn't Den Dash's and is ignored.
pub fn agent_token(headers: &HeaderMap) -> Option<&str> {
    headers.get_all(header::AUTHORIZATION).iter().find_map(|v| {
        let v = v.to_str().ok()?;
        let (scheme, rest) = v.split_once(' ')?;
        let token = rest.trim();
        (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(crate::mcp::TOKEN_PREFIX))
            .then_some(token)
    })
}

/// Whether the request presents an agent token (see [`agent_token`]).
pub fn presents_bearer(headers: &HeaderMap) -> bool {
    agent_token(headers).is_some()
}

/// Who is asking, or `None` for nobody Den Dash knows.
pub fn caller(st: &AppState, headers: &HeaderMap) -> Result<Option<Caller>, StoreError> {
    if presents_bearer(headers) {
        return Ok(crate::mcp::authenticate(st, headers)?
            .ok()
            .map(Caller::Agent));
    }
    if crate::settings::signed_in(st, headers)? {
        return Ok(Some(Caller::Admin));
    }
    Ok(crate::display_web::paired_display(st, headers)?.map(Caller::Display))
}

/// The answer to a request with no caller: 401, nothing about what exists.
pub fn unauthorized() -> Response {
    let mut r = (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({
            "error": "sign in, use a paired screen, or send an agent token"
        })),
    )
        .into_response();
    r.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer realm=\"den-dash\""),
    );
    r
}

/// The answer to a caller who may not have this at all (only the admin may).
pub fn forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": "only the signed-in admin may read this" })),
    )
        .into_response()
}

/// For what only the admin may read or do through the API: `None` for the admin, else the
/// answer to send (401 for nobody, 403 for an agent or a screen).
pub fn admin_only(st: &AppState, headers: &HeaderMap) -> Result<Option<Response>, StoreError> {
    Ok(match caller(st, headers)? {
        Some(Caller::Admin) => None,
        Some(_) => Some(forbidden()),
        None => Some(unauthorized()),
    })
}

/// Whether a display's audience includes a person with this role.
pub fn audience_sees_role(d: &DisplayView, role: &str) -> bool {
    d.audience.see.iter().any(|r: &Role| r.as_str() == role)
}
