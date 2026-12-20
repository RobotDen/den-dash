//! The ledger's report (D16) for the signed-in admin: balances per person, what waits for an
//! adult's approval, the latest postings, the rules that propose them and any of those that
//! couldn't be worked out for an event in the last day. `/ledger` is the page,
//! `/api/v0/ledger` the same as JSON. Approving happens where every sensitive intent is decided
//! (Settings, Intents), so there is one place to say yes or no. The page's **Give or take** form
//! lets the admin give or take coins directly (ADR 0005), posted at once as their approval.

use crate::settings::admin;
use crate::store::StoreError;
use crate::store::rewards::Refused;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::Value;
use std::fmt::Write as _;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ledger", get(ledger_page))
        .route("/ledger/unit-name", post(unit_name_submit))
        .route("/ledger/give-or-take", post(give_or_take_submit))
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

#[derive(Deserialize)]
struct UnitNameForm {
    unit: String,
    #[serde(default)]
    name: String,
}

/// POST /ledger/unit-name: a ledger unit's name, as the household calls it (D63). Empty, or the
/// pack's own name, gives back the pack's name.
async fn unit_name_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<UnitNameForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let Some((_, pack_name)) = reg.ledger_units().into_iter().find(|(u, _)| *u == f.unit) else {
        return Ok((StatusCode::NOT_FOUND, "no such unit\n").into_response());
    };
    let name = match crate::theme_web::own_word(&f.name) {
        Ok(n) => n.filter(|n| *n != pack_name),
        Err(e) => return Ok((StatusCode::BAD_REQUEST, format!("{e}\n")).into_response()),
    };
    st.store.set_unit_name(&f.unit, name.as_deref(), "admin")?;
    Ok(Redirect::to("/ledger").into_response())
}

/// A signed amount, as the report shows it: "+5", "-3".
fn signed(n: i64) -> String {
    if n > 0 {
        format!("+{n}")
    } else {
        n.to_string()
    }
}

#[derive(Deserialize)]
struct GiveOrTakeForm {
    #[serde(default)]
    person: String,
    #[serde(default)]
    unit: String,
    /// `give` or `take`.
    #[serde(default)]
    way: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    memo: String,
}

/// POST /ledger/give-or-take: an adult gives or takes coins directly (ADR 0005). It posts at
/// once, approved by `admin`: the adult's act is the approval. A take never takes held coins, nor
/// goes below zero; a refusal is a message on the form, and nothing is logged.
async fn give_or_take_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<GiveOrTakeForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let r = (|| {
        let invalid = |m: &str| Err(StoreError::Invalid(m.to_string()));
        if !reg.ledger_units().iter().any(|(u, _)| *u == f.unit) {
            return invalid("choose a unit a pack declares");
        }
        let person = st.store.person(&f.person)?.filter(|p| p.role != "service");
        let Some(person) = person else {
            return invalid("choose a person of the household");
        };
        let amount = f
            .amount
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|a| (1..=crate::pack::ledger::MAX_AMOUNT).contains(a));
        let Some(amount) = amount else {
            return Err(StoreError::Invalid(format!(
                "the amount is a whole number from 1 to {}",
                crate::pack::ledger::MAX_AMOUNT
            )));
        };
        let amount = match f.way.as_str() {
            "give" => amount,
            "take" => -amount,
            _ => return invalid("choose Give or Take"),
        };
        st.store
            .give_or_take(&person.id, &f.unit, amount, &f.memo, "admin")
    })();
    match r {
        Ok(_) => Ok(Redirect::to("/ledger").into_response()),
        Err(StoreError::Invalid(m)) | Err(StoreError::Refused(Refused { message: m, .. })) => Ok((
            StatusCode::BAD_REQUEST,
            Html(render(&st, Some(("error", &m)))?),
        )
            .into_response()),
        Err(e) => Err(e.into()),
    }
}

async fn ledger_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

/// The ledger page, with a note above the Give or take form when there is one.
fn render(st: &AppState, notice: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let r = crate::ledger::report(&st.store, &reg, 50)?;
    let mut body = String::from(
        "<h1>Ledger</h1><p><a href=\"/settings\">Settings</a> · \
         <a href=\"/settings/intents\">Approve or decline what waits</a> · \
         <a href=\"/settings/rewards\">Rewards</a></p>",
    );
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    let n = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);

    body.push_str("<h2>Balances</h2>");
    let balances = r["balances"].as_array().cloned().unwrap_or_default();
    if balances.is_empty() {
        body.push_str("<p class=\"muted\">No postings yet.</p>");
    } else {
        body.push_str(
            "<table><tr><th>Person</th><th>Unit</th><th>Balance</th><th>Held for requests</th>\
             <th>Free</th><th>Waiting for approval</th></tr>",
        );
        for b in &balances {
            // Held and free only where something is held: otherwise both are the balance.
            let (held, free) = if n(b, "held") == 0 {
                (String::new(), String::new())
            } else {
                (n(b, "held").to_string(), n(b, "available").to_string())
            };
            let _ = write!(
                body,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{held}</td><td>{free}</td><td>{}</td></tr>",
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
    give_or_take_form(&mut body, st, &r, notice)?;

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

    // Each unit's name, as the household calls it (D63): Coins can be the household's own word.
    let own = st.store.unit_names()?;
    let units = reg.ledger_units();
    if !units.is_empty() {
        body.push_str(
            "<h2>Unit names</h2><p class=\"muted\">What the household calls each unit, on the \
             wall and here. Empty gives back the pack's name.</p><ul>",
        );
        for (id, pack_name) in &units {
            let mine = own.get(id);
            let _ = write!(
                body,
                "<li><form method=\"post\" action=\"/ledger/unit-name\">\
                 <input type=\"hidden\" name=\"unit\" value=\"{id}\"><label>{pack} \
                 <span class=\"muted\">({id})</span> <input name=\"name\" value=\"{name}\" \
                 maxlength=\"{max}\"></label> <button type=\"submit\">Rename</button></form></li>",
                id = esc(id),
                pack = esc(pack_name),
                name = esc(mine.map(String::as_str).unwrap_or(pack_name)),
                max = crate::theme_web::OWN_WORD_MAX,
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
    Ok(page(&reg, "Ledger", &body))
}

/// The Give or take form: a person (not an agent or a robot), a unit, Give or Take, an amount and
/// a memo.
fn give_or_take_form(
    body: &mut String,
    st: &AppState,
    r: &Value,
    notice: Option<(&str, &str)>,
) -> Result<(), StoreError> {
    let units = r["units"].as_array().cloned().unwrap_or_default();
    body.push_str(
        "<h2>Give or take</h2><p class=\"muted\">Posted at once, as your approval: no rule, \
         nothing waits. A take never takes coins held for requests, nor goes below zero; a fine \
         below zero is a rule's, or a posting an adult confirms.</p>",
    );
    if let Some((class, msg)) = notice {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(msg));
    }
    if units.is_empty() {
        body.push_str("<p class=\"muted\">No pack declares a ledger unit.</p>");
        return Ok(());
    }
    body.push_str(
        "<form method=\"post\" action=\"/ledger/give-or-take\"><p><label>Person \
         <select name=\"person\">",
    );
    for p in st.store.people()?.iter().filter(|p| p.role != "service") {
        let _ = write!(
            body,
            "<option value=\"{}\">{}</option>",
            esc(&p.id),
            esc(&p.name)
        );
    }
    body.push_str("</select></label> <label>Unit <select name=\"unit\">");
    for u in &units {
        let _ = write!(
            body,
            "<option value=\"{}\">{}</option>",
            esc(u["id"].as_str().unwrap_or("")),
            esc(u["name"].as_str().unwrap_or(""))
        );
    }
    let _ = write!(
        body,
        "</select></label></p><p><label><input type=\"radio\" name=\"way\" value=\"give\" \
         checked> Give</label> <label><input type=\"radio\" name=\"way\" value=\"take\"> \
         Take</label> <label>Amount <input type=\"number\" name=\"amount\" min=\"1\" \
         max=\"{max}\" required></label></p><p><label>Memo <input name=\"memo\" \
         maxlength=\"{memo}\" required></label> <button type=\"submit\">Post</button></p></form>",
        max = crate::pack::ledger::MAX_AMOUNT,
        memo = crate::store::rewards::MAX_MEMO,
    );
    Ok(())
}
