//! The household settings page: add, change and remove people, places and lists after setup.
//!
//! Changing who is in the household and what they may do are D44's sensitive "people, roles,
//! grants" changes. Like grants and intent sensitivity, they are made on the settings pages only:
//! the signed-in admin is the adult who confirms them, and each one is written to the event log
//! (`people.added`, `places.removed`, `lists.changed`, ...). A person's grants are on the intents
//! page. Displays show people by role (each display's audience), so a person's role decides which
//! displays show them and what they may do there.
//!
//! Replacing the whole household from a file is `den-dash admin household replace` (see
//! `docs/household.md`).

use crate::fixture::{Role, ServiceKind};
use crate::settings::admin;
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

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/household";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(household_page))
        .route("/settings/household/people", post(person_add))
        .route("/settings/household/people/{id}", post(person_save))
        .route(
            "/settings/household/people/{id}/delete",
            post(person_delete),
        )
        .route("/settings/household/people/{id}/pin", post(person_pin))
        .route("/settings/household/places", post(place_add))
        .route("/settings/household/places/{id}", post(place_save))
        .route("/settings/household/places/{id}/delete", post(place_delete))
        .route("/settings/household/lists", post(list_add))
        .route("/settings/household/lists/{id}", post(list_save))
        .route("/settings/household/lists/{id}/delete", post(list_delete))
}

/// The role choices: a service actor's kind rides along (`service:robot`).
const ROLES: [(&str, &str); 6] = [
    ("adult", "Adult"),
    ("child", "Child"),
    ("guest", "Guest"),
    ("service:agent", "Service: agent"),
    ("service:robot", "Service: robot"),
    ("service", "Service"),
];

fn parse_role(v: &str) -> Option<(Role, Option<ServiceKind>)> {
    Some(match v {
        "adult" => (Role::Adult, None),
        "child" => (Role::Child, None),
        "guest" => (Role::Guest, None),
        "service:agent" => (Role::Service, Some(ServiceKind::Agent)),
        "service:robot" => (Role::Service, Some(ServiceKind::Robot)),
        _ => return None,
    })
}

fn role_select(current: &str) -> String {
    let mut out = String::from("<select name=\"role\">");
    for (v, label) in ROLES {
        // A bare "service" is only how a stored row without a kind would read; it isn't offered.
        if v == "service" && current != "service" {
            continue;
        }
        let _ = write!(
            out,
            "<option value=\"{v}\"{}>{label}</option>",
            if v == current { " selected" } else { "" }
        );
    }
    out.push_str("</select>");
    out
}

fn household_html(st: &AppState, notice: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let mut body = String::from(
        "<h1>Household</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">Who lives here, the places screens stand in, and the house's lists. \
         Each change is made as the signed-in admin and written to the event log. To start over \
         from a household file of your own, see <code>den-dash admin household replace</code> in \
         the documentation.</p>",
    );
    if let Some((class, msg)) = notice {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(msg));
    }

    body.push_str(
        "<section><h2>People</h2><p class=\"muted\">A person's role decides which displays show \
         them and what they may do (each display's audience lists roles). Personal grants are on \
         the <a href=\"/settings/intents\">intents page</a>. At least one adult always remains: \
         only adults confirm sensitive changes.</p><ul>",
    );
    let with_pin: std::collections::HashSet<String> = st
        .store
        .person_pins()?
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    for p in st.store.people()? {
        // Their own PIN at the wall (D49): never shown, only whether there is one.
        let pin = if p.role == "service" {
            String::new()
        } else {
            format!(
                "<br><form method=\"post\" action=\"/settings/household/people/{id}/pin\" style=\"display:inline\">\
                 <span class=\"muted\">{state}</span> <input type=\"password\" name=\"pin\" inputmode=\"numeric\" \
                 autocomplete=\"off\" pattern=\"[0-9]{{4,12}}\" maxlength=\"12\" aria-label=\"Their own PIN\"> \
                 <button>Set PIN</button>{remove}</form>",
                id = esc(&p.id),
                state = if with_pin.contains(&p.id) {
                    "PIN set."
                } else {
                    "No PIN of their own."
                },
                remove = if with_pin.contains(&p.id) {
                    " <button name=\"remove\" value=\"1\" formnovalidate>Remove PIN</button>"
                } else {
                    ""
                },
            )
        };
        let current = match (&*p.role, p.kind.as_deref()) {
            ("service", Some(k)) => format!("service:{k}"),
            (r, _) => r.to_string(),
        };
        let _ = write!(
            body,
            "<li><form method=\"post\" action=\"/settings/household/people/{id}\" style=\"display:inline\">\
             <input name=\"name\" value=\"{name}\" maxlength=\"80\" required aria-label=\"Name\"> {roles} \
             {birthday}<button>Save</button></form> \
             <form method=\"post\" action=\"/settings/household/people/{id}/delete\" style=\"display:inline\">\
             <button>Remove</button></form> <span class=\"muted\">({id})</span>{pin}</li>",
            id = esc(&p.id),
            name = esc(&p.name),
            roles = role_select(&current),
            birthday = if p.role == "service" {
                String::new()
            } else {
                format!("{} ", birthday_fields(st.store.birthday(&p.id)?.as_deref()))
            },
        );
    }
    let _ = write!(
        body,
        "</ul><form method=\"post\" action=\"/settings/household/people\"><label>New person \
         <input name=\"name\" maxlength=\"80\" required></label> {} {} <button>Add</button></form>\
         <p class=\"muted\">A birthday is a month and a day, no year: on a display that doesn't show to guests, the \
         countdown card counts down to it and the calendar cards show it on its day. A service actor has none.</p></section>",
        role_select("adult"),
        birthday_fields(None)
    );

    body.push_str(
        "<section><h2>Places</h2><p class=\"muted\">The rooms displays stand in. A place with a \
         display in it can't be removed.</p><ul>",
    );
    for p in st.store.places()? {
        let _ = write!(
            body,
            "<li><form method=\"post\" action=\"/settings/household/places/{id}\" style=\"display:inline\">\
             <input name=\"name\" value=\"{name}\" maxlength=\"80\" required aria-label=\"Name\"> \
             <button>Rename</button></form> \
             <form method=\"post\" action=\"/settings/household/places/{id}/delete\" style=\"display:inline\">\
             <button>Remove</button></form> <span class=\"muted\">({id})</span></li>",
            id = esc(&p.id),
            name = esc(&p.name),
        );
    }
    body.push_str(
        "</ul><form method=\"post\" action=\"/settings/household/places\"><label>New place \
         <input name=\"name\" maxlength=\"80\" required></label> <button>Add</button></form></section>",
    );

    body.push_str(
        "<section><h2>Lists</h2><p class=\"muted\">One item per line. A card that shows a list \
         that is removed says so until it is given another.</p>",
    );
    for l in st.store.lists()? {
        let items: Vec<&str> = l.items.iter().map(|i| i.text.as_str()).collect();
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/household/lists/{id}\">\
             <p><label>Name <input name=\"name\" value=\"{name}\" maxlength=\"80\" required></label> \
             <span class=\"muted\">({id})</span></p>\
             <p><textarea name=\"items\" rows=\"{rows}\" cols=\"48\" aria-label=\"Items\">{items}</textarea></p>\
             <p><button>Save</button></p></form>\
             <form method=\"post\" action=\"/settings/household/lists/{id}/delete\"><button>Remove {name}</button></form>",
            id = esc(&l.id),
            name = esc(&l.name),
            rows = (items.len() + 1).clamp(3, 12),
            items = esc(&items.join("\n")),
        );
    }
    body.push_str(
        "<form method=\"post\" action=\"/settings/household/lists\"><label>New list \
         <input name=\"name\" maxlength=\"80\" required></label> <button>Add</button></form></section>",
    );
    Ok(page(&reg, "Household", &body))
}

async fn household_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(household_html(&st, None)?).into_response())
}

/// After a change: back to the page, or the page with the reason it was refused.
fn done(st: &AppState, r: Result<(), StoreError>) -> Result<Response, AppError> {
    match r {
        Ok(()) => Ok(Redirect::to(PAGE).into_response()),
        Err(StoreError::Invalid(e)) => Ok((
            StatusCode::BAD_REQUEST,
            Html(household_html(st, Some(("error", &e)))?),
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
struct PersonForm {
    name: String,
    role: String,
    /// A birthday's month (1 to 12) and day; both empty clears it (D51).
    #[serde(default)]
    birthday_month: String,
    #[serde(default)]
    birthday_day: String,
}

impl PersonForm {
    /// The birthday as stored ("MM-DD"), `None` to clear it, or why not.
    fn birthday(&self) -> Result<Option<String>, StoreError> {
        let (m, d) = (self.birthday_month.trim(), self.birthday_day.trim());
        if m.is_empty() && d.is_empty() {
            return Ok(None);
        }
        let n = |s: &str| s.parse::<u8>().ok();
        match (n(m), n(d)) {
            (Some(m), Some(d)) => {
                let b = format!("{m:02}-{d:02}");
                crate::fixture::birthday_ok(&b).map_err(StoreError::Invalid)?;
                Ok(Some(b))
            }
            _ => Err(StoreError::Invalid(
                "a birthday needs both its month and its day".into(),
            )),
        }
    }
}

/// A birthday's month and day fields, set to `current` ("MM-DD").
fn birthday_fields(current: Option<&str>) -> String {
    let (m, d) = current
        .and_then(|b| b.split_once('-'))
        .and_then(|(m, d)| Some((m.parse::<u8>().ok()?, d.parse::<u8>().ok()?)))
        .unwrap_or((0, 0));
    let mut out = String::from(
        "<label>Birthday <select name=\"birthday_month\" aria-label=\"Birthday month\"><option value=\"\">none</option>",
    );
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    for (i, name) in MONTHS.iter().enumerate() {
        let v = i as u8 + 1;
        let _ = write!(
            out,
            "<option value=\"{v}\"{}>{name}</option>",
            if v == m { " selected" } else { "" }
        );
    }
    let _ = write!(
        out,
        "</select> <input name=\"birthday_day\" type=\"number\" min=\"1\" max=\"31\" inputmode=\"numeric\" \
         aria-label=\"Birthday day\" style=\"width:4em\" value=\"{}\"></label>",
        if d > 0 { d.to_string() } else { String::new() }
    );
    out
}

#[derive(Deserialize)]
struct NameForm {
    name: String,
}

#[derive(Deserialize)]
struct ListForm {
    name: String,
    #[serde(default)]
    items: String,
}

fn role_of(form: &PersonForm) -> Result<(Role, Option<ServiceKind>), StoreError> {
    parse_role(&form.role).ok_or_else(|| StoreError::Invalid("choose a role".into()))
}

async fn person_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<PersonForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = form.birthday().and_then(|b| {
        let (role, kind) = role_of(&form)?;
        let id = st.store.add_person(&form.name, role, kind, ACTOR)?;
        if role != crate::fixture::Role::Service {
            st.store.set_birthday(&id, b.as_deref(), ACTOR)?;
        }
        Ok(())
    });
    done(&st, r)
}

async fn person_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<PersonForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = form.birthday().and_then(|b| {
        let (role, kind) = role_of(&form)?;
        st.store.update_person(&id, &form.name, role, kind, ACTOR)?;
        // A service actor has no birthday: one it had goes.
        let b = if role == crate::fixture::Role::Service {
            None
        } else {
            b
        };
        st.store.set_birthday(&id, b.as_deref(), ACTOR)
    });
    done(&st, r)
}

async fn person_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.remove_person(&id, ACTOR))
}

#[derive(Deserialize)]
struct PersonPinForm {
    #[serde(default)]
    pin: String,
    #[serde(default)]
    remove: Option<String>,
}

/// Set or remove a person's own PIN for the wall (D49, ADR 0004). 4 to 12 digits, stored as a
/// display's PIN is; never a display's PIN. An agent or a robot has none.
async fn person_pin(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<PersonPinForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let Some(p) = st.store.person(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such person\n").into_response());
    };
    if p.role == "service" {
        return done(
            &st,
            Err(StoreError::Invalid(
                "An agent or a robot has a token, not a PIN.".into(),
            )),
        );
    }
    if form.remove.is_some() {
        return done(&st, st.store.set_person_pin(&id, None, ACTOR).map(|_| ()));
    }
    if !crate::display_web::pin_ok(&form.pin) {
        return done(
            &st,
            Err(StoreError::Invalid("A PIN is 4 to 12 digits.".into())),
        );
    }
    let displays: Vec<String> = st
        .store
        .display_pins()?
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    if crate::display_web::pin_among(&form.pin, displays).await {
        return done(
            &st,
            Err(StoreError::Invalid(
                crate::display_web::PIN_IS_A_DISPLAYS.into(),
            )),
        );
    }
    let pin = form.pin.clone();
    let phc = tokio::task::spawn_blocking(move || crate::display_web::hash_pin(&pin))
        .await
        .map_err(|e| AppError(StoreError::Invalid(e.to_string())))?
        .map_err(|e| AppError(StoreError::Invalid(e)))?;
    done(
        &st,
        st.store.set_person_pin(&id, Some(&phc), ACTOR).map(|_| ()),
    )
}

async fn place_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NameForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.add_place(&form.name, ACTOR).map(|_| ()))
}

async fn place_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<NameForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.rename_place(&id, &form.name, ACTOR))
}

async fn place_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.remove_place(&id, ACTOR))
}

async fn list_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NameForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.add_list(&form.name, ACTOR).map(|_| ()))
}

async fn list_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<ListForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(
        &st,
        st.store.update_list(&id, &form.name, &form.items, ACTOR),
    )
}

async fn list_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.remove_list(&id, ACTOR))
}
