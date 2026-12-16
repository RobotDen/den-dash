//! The ledger's report (D16) for the signed-in admin: balances per person, what waits for an
//! adult's approval, the latest postings, the rules that propose them and any of those that
//! couldn't be worked out for an event in the last day. `/ledger` is the page,
//! `/api/v0/ledger` the same as JSON. Approving happens where every sensitive intent is decided
//! (Settings, Intents), so there is one place to say yes or no.

use crate::settings::admin;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::Value;
use std::fmt::Write as _;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ledger", get(ledger_page))
        .route("/api/v0/ledger", get(ledger_api))
}

async fn ledger_api(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(r) = crate::api_caller::admin_only(&st, &headers)? {
        return Ok(r);
    }
    let reg = st.registry()?;
    let mut report = crate::ledger::report(&st.store, &reg, 50)?;
    report["rules"] = rules(&reg);
    Ok(Json(report).into_response())
}

fn rules(reg: &crate::pack::Registry) -> Value {
    Value::Array(
        reg.ledger_rules()
            .into_iter()
            .map(|(id, unit, r)| {
                serde_json::json!({
                    "id": id, "name": r.entry.name, "unit": unit, "amount": r.entry.amount,
                    "when": r.entry.when,
                })
            })
            .collect(),
    )
}

/// A signed amount, as the report shows it: "+5", "-3".
fn signed(n: i64) -> String {
    if n > 0 {
        format!("+{n}")
    } else {
        n.to_string()
    }
}

async fn ledger_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let r = crate::ledger::report(&st.store, &reg, 50)?;
    let mut body = String::from(
        "<h1>Ledger</h1><p><a href=\"/settings\">Settings</a> · \
         <a href=\"/settings/intents\">Approve or decline what waits</a></p>",
    );
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let n = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);

    body.push_str("<h2>Balances</h2>");
    let balances = r["balances"].as_array().cloned().unwrap_or_default();
    if balances.is_empty() {
        body.push_str("<p class=\"muted\">No postings yet.</p>");
    } else {
        body.push_str("<table><tr><th>Person</th><th>Unit</th><th>Balance</th><th>Waiting for approval</th></tr>");
        for b in &balances {
            let _ = write!(
                body,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&s(b, "name")),
                esc(&s(b, "unit_name")),
                n(b, "balance"),
                if n(b, "pending") == 0 {
                    String::new()
                } else {
                    signed(n(b, "pending"))
                }
            );
        }
        body.push_str("</table>");
    }

    body.push_str("<h2>Latest postings</h2>");
    let recent = r["recent"].as_array().cloned().unwrap_or_default();
    if recent.is_empty() {
        body.push_str("<p class=\"muted\">None yet.</p>");
    } else {
        body.push_str("<ul>");
        for p in &recent {
            let _ = write!(
                body,
                "<li>{} {} {}: {} <span class=\"muted\">{}</span></li>",
                esc(&s(p, "name")),
                signed(n(p, "amount")),
                esc(&s(p, "unit_name")),
                esc(&s(p, "memo")),
                esc(&s(p, "at")),
            );
        }
        body.push_str("</ul>");
    }

    let withdrawn = r["withdrawn"].as_array().cloned().unwrap_or_default();
    if !withdrawn.is_empty() {
        body.push_str(
            "<h2>Withdrawn</h2><p class=\"muted\">Coins proposed for a chore that was then undone on the \
             display, in the last day. They never waited for an adult again.</p><ul>",
        );
        for w in &withdrawn {
            let _ = write!(
                body,
                "<li>{} {} {}: {}, withdrawn (undone on the display {}) <span class=\"muted\">{}</span></li>",
                esc(&s(w, "name")),
                signed(n(w, "amount")),
                esc(&s(w, "unit_name")),
                esc(&s(w, "memo")),
                esc(&s(w, "display")),
                esc(&s(w, "at")),
            );
        }
        body.push_str("</ul>");
    }

    let failed = r["failed"].as_array().cloned().unwrap_or_default();
    if !failed.is_empty() {
        body.push_str(
            "<h2>Rules that failed</h2><p class=\"muted\">In the last day. A rule couldn't be worked \
             out for an event (it ran out of time, or met a value it didn't expect), so its posting \
             wasn't proposed. It isn't tried again for that event; check the rule in its pack.</p><ul>",
        );
        for f in &failed {
            let _ = write!(
                body,
                "<li>A rule couldn't be worked out for event {}; its posting wasn't proposed: \
                 <strong>{}</strong> <span class=\"muted\">({}) {}</span></li>",
                n(f, "event"),
                esc(&s(f, "name")),
                esc(&s(f, "rule")),
                esc(&s(f, "at")),
            );
        }
        body.push_str("</ul>");
    }

    body.push_str("<h2>Rules</h2><p class=\"muted\">From packs. A rule proposes a posting when a logged event matches; an adult approves it before it lands.</p>");
    let rs = rules(&reg);
    let rs = rs.as_array().cloned().unwrap_or_default();
    if rs.is_empty() {
        body.push_str("<p class=\"muted\">No pack brings ledger rules.</p>");
    } else {
        body.push_str("<ul>");
        for x in &rs {
            let _ = write!(
                body,
                "<li><strong>{}</strong> <span class=\"muted\">({})</span>: {} {}</li>",
                esc(&s(x, "name")),
                esc(&s(x, "id")),
                signed(n(x, "amount")),
                esc(&s(x, "unit")),
            );
        }
        body.push_str("</ul>");
    }
    Ok(Html(page(&reg, "Ledger", &body)).into_response())
}
