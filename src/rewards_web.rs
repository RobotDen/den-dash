//! Settings → Rewards (D50, ADR 0005): the rewards coins can buy, for the signed-in admin.
//!
//! The page lists the rewards (name, unit and price) and changes them directly: add, change the
//! name and price (the unit is fixed: remove the reward and add another), and remove. Its
//! **Waiting** list has every request still waiting, each with **Yes** and **No**: a yes spends
//! the price, a no releases it.
//!
//! Like the other settings pages, every change is a same-origin form `POST` behind the admin
//! session, made as the signed-in admin, and the store logs each with ids and numbers only. A
//! decision that is refused (the person's free coins no longer cover the price, or the request no
//! longer waits) shows why on the page, and logs `intent.denied` of `rewards.decide` with only the
//! fixed reason code.

use crate::settings::admin;
use crate::store::StoreError;
use crate::store::rewards::{MAX_NAME, RewardRequest};
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/rewards";
/// The intent a decision is, as the log names it when one is refused.
pub const DECIDE: &str = crate::intent::REWARDS_DECIDE;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(rewards_page).post(reward_add))
        .route("/settings/rewards/{id}", post(reward_change))
        .route("/settings/rewards/{id}/remove", post(reward_remove))
        .route("/settings/rewards/requests/{id}", post(request_decide))
}

/// When, in the household's time zone: "2026-12-20 16:05".
fn when(tz: &jiff::tz::TimeZone, secs: i64) -> String {
    jiff::Timestamp::from_second(secs)
        .map(|t| {
            t.to_zoned(tz.clone())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn render(st: &AppState, notice: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let units = crate::ledger::unit_names(&st.store, &reg)?;
    let unit_name = |u: &str| {
        units
            .iter()
            .find(|(id, _)| id == u)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| u.to_string())
    };
    let people = st.store.people()?;
    let person_name = |id: &str| {
        people
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let tz = crate::zone::household(&st.store)?.tz;
    let mut body = String::from(
        "<h1>Rewards</h1><p><a href=\"/settings\">Settings</a> · <a href=\"/ledger\">Ledger</a></p>\
         <p class=\"muted\">What coins can buy. A person asks for a reward at the wall, and the ask \
         holds its price until an adult says yes (the coins are spent) or no (they are free again). \
         A request not answered in 7 days is released. Each change is made as the signed-in admin \
         and written to the event log, with ids and numbers only.</p>",
    );
    if let Some((class, msg)) = notice {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(msg));
    }

    body.push_str("<h2>Waiting</h2>");
    let waiting: Vec<RewardRequest> = st.store.waiting_requests()?;
    if waiting.is_empty() {
        body.push_str("<p class=\"muted\">No request waits for an answer.</p>");
    } else {
        body.push_str("<ul>");
        for q in &waiting {
            let a = st.store.account(&q.person, &q.unit)?;
            let _ = write!(
                body,
                "<li><strong>{who}</strong>: {name}, {price} {unit} \
                 <span class=\"muted\">(asked {asked}; {free} free besides what is held)</span> \
                 <form method=\"post\" action=\"/settings/rewards/requests/{id}\" class=\"inline\">\
                 <button name=\"answer\" value=\"yes\">Yes</button> \
                 <button name=\"answer\" value=\"no\">No</button></form></li>",
                who = esc(&person_name(&q.person)),
                name = esc(&q.name),
                price = q.price,
                unit = esc(&unit_name(&q.unit)),
                asked = esc(&when(&tz, q.asked_at)),
                free = a.available,
                id = q.id,
            );
        }
        body.push_str("</ul>");
    }

    body.push_str("<h2>Rewards</h2>");
    let rewards = st.store.rewards()?;
    if rewards.is_empty() {
        body.push_str("<p class=\"muted\">No rewards yet: add one below.</p>");
    }
    for r in &rewards {
        let _ = write!(
            body,
            "<section><form method=\"post\" action=\"/settings/rewards/{id}\">\
             <label>Name <input name=\"name\" value=\"{name}\" maxlength=\"{MAX_NAME}\" required>\
             </label> <label>Price <input type=\"number\" name=\"price\" value=\"{price}\" min=\"1\" \
             max=\"{max}\" required></label> {unit} <button type=\"submit\">Change</button></form>\
             <form method=\"post\" action=\"/settings/rewards/{id}/remove\">\
             <button type=\"submit\">Remove</button> <span class=\"muted\">(its waiting requests \
             are released)</span></form></section>",
            id = r.id,
            name = esc(&r.name),
            price = r.price,
            max = crate::pack::ledger::MAX_AMOUNT,
            unit = esc(&unit_name(&r.unit)),
        );
    }

    body.push_str("<h2>Add a reward</h2>");
    if units.is_empty() {
        body.push_str(
            "<p class=\"muted\">No ledger unit is declared, so there is nothing to price a reward \
             in (the Chore coins pack declares one).</p>",
        );
    } else {
        let _ = write!(
            body,
            "<form method=\"post\" action=\"{PAGE}\"><p><label>Name <input name=\"name\" \
             maxlength=\"{MAX_NAME}\" required></label> <label>Price <input type=\"number\" \
             name=\"price\" min=\"1\" max=\"{max}\" required></label> <label>Unit \
             <select name=\"unit\">",
            max = crate::pack::ledger::MAX_AMOUNT,
        );
        for (id, name) in &units {
            let _ = write!(body, "<option value=\"{}\">{}</option>", esc(id), esc(name));
        }
        body.push_str(
            "</select></label> <button type=\"submit\">Add</button></p>\
             <p class=\"muted\">The unit can't be changed later.</p></form>",
        );
    }
    Ok(page(&reg, "Rewards", &body))
}

async fn rewards_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

/// After a change: back to the page, or the page with the reason it was refused.
fn done<T>(st: &AppState, r: Result<T, StoreError>) -> Result<Response, AppError> {
    match r {
        Ok(_) => Ok(Redirect::to(PAGE).into_response()),
        Err(StoreError::Invalid(m))
        | Err(StoreError::Refused(crate::store::rewards::Refused { message: m, .. })) => Ok((
            StatusCode::BAD_REQUEST,
            Html(render(st, Some(("error", &m)))?),
        )
            .into_response()),
        Err(e) => Err(e.into()),
    }
}

macro_rules! change {
    ($st:expr, $headers:expr) => {
        if let Err(r) = admin(&$st, &$headers, true) {
            return Ok(r);
        }
    };
}

#[derive(Deserialize)]
struct RewardForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    price: String,
    #[serde(default)]
    unit: String,
}

fn price(f: &RewardForm) -> Result<i64, StoreError> {
    f.price
        .trim()
        .parse::<i64>()
        .map_err(|_| StoreError::Invalid("a price is a whole number".into()))
        .and_then(crate::store::rewards::check_price)
}

/// A reward's id from the path: a number.
fn id_of(s: &str) -> Result<i64, StoreError> {
    s.parse()
        .map_err(|_| StoreError::Invalid("no such reward".into()))
}

async fn reward_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<RewardForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let reg = st.registry()?;
    let units: Vec<String> = reg.ledger_units().into_iter().map(|(u, _)| u).collect();
    let r = price(&f).and_then(|p| st.store.add_reward(&f.name, &f.unit, p, &units, ACTOR));
    done(&st, r)
}

async fn reward_change(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<RewardForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = id_of(&id)
        .and_then(|id| price(&f).and_then(|p| st.store.change_reward(id, &f.name, p, ACTOR)));
    done(&st, r)
}

async fn reward_remove(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = id_of(&id).and_then(|id| st.store.remove_reward(id, ACTOR));
    done(&st, r)
}

#[derive(Deserialize)]
struct DecideForm {
    /// `yes` or `no`.
    #[serde(default)]
    answer: String,
}

/// POST /settings/rewards/requests/{id}: an adult's yes or no. A refusal is said on the page, and
/// logged as `intent.denied` of [`DECIDE`] with the fixed reason code and the request's id only.
async fn request_decide(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<DecideForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let yes = match f.answer.as_str() {
        "yes" => true,
        "no" => false,
        _ => return done::<()>(&st, Err(StoreError::Invalid("answer yes or no".into()))),
    };
    let Ok(id) = id.parse::<i64>() else {
        return done::<()>(&st, Err(StoreError::Invalid("no such request".into())));
    };
    let r = st.store.decide_request(id, yes, ACTOR);
    if let Err(StoreError::Refused(x)) = &r {
        crate::intent::log_refusal(
            &st.store,
            ACTOR,
            DECIDE,
            None,
            x,
            serde_json::json!({ "request": id }),
        )?;
    }
    done(&st, r)
}
