//! Settings → Notes (D53, ADR 0006): the typed notes still up, for the signed-in admin, who may
//! write one and dismiss any. Every change is a same-origin form `POST` behind the admin session,
//! and the store logs it with ids only, never a note's text.

use crate::settings::admin;
use crate::store::StoreError;
use crate::store::notes::MAX_NOTE;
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
const PAGE: &str = "/settings/notes";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(notes_page).post(note_write))
        .route("/settings/notes/{id}/dismiss", post(note_dismiss))
}

fn render(st: &AppState, error: Option<&str>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let people = st.store.people()?;
    let name = |id: &str| people.iter().find(|p| p.id == id).map(|p| p.name.clone());
    let tz = crate::zone::household(&st.store)?.tz;
    let mut body = String::from(
        "<h1>Notes</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">Short notes to one person, shown by the Notes card on displays that show \
         to them and not to guests (or where Show notes here is on, under Displays). A private one \
         shows only who it is for until they unlock the screen with their own PIN. A note goes by \
         itself after 14 days. The event log keeps who wrote to whom, never the words.</p>",
    );
    if let Some(e) = error {
        let _ = write!(body, "<p class=\"error\">{}</p>", esc(e));
    }
    body.push_str("<h2>Still up</h2>");
    let notes = st.store.open_notes()?;
    if notes.is_empty() {
        body.push_str("<p class=\"muted\">No notes.</p>");
    } else {
        body.push_str("<ul>");
        for n in &notes {
            let when = jiff::Timestamp::from_second(n.written_at)
                .map(|t| {
                    t.to_zoned(tz.clone())
                        .strftime("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            let _ = write!(
                body,
                "<li><strong>{to}</strong>: {text} <span class=\"muted\">(from {from}, {when}{private})\
                 </span> <form method=\"post\" action=\"{PAGE}/{id}/dismiss\" class=\"inline\">\
                 <button>Dismiss</button></form></li>",
                to = esc(&name(&n.to).unwrap_or_else(|| n.to.clone())),
                // Private is private from the household's adults too, on the wall as here.
                text = if n.is_private {
                    "<em>private</em>".to_string()
                } else {
                    esc(&n.text)
                },
                from = esc(&st.store.note_from(&n.from, &name)?),
                private = if n.is_private { ", private" } else { "" },
                id = n.id,
            );
        }
        body.push_str("</ul>");
    }
    let _ = write!(
        body,
        "<h2>Write a note</h2><form method=\"post\" action=\"{PAGE}\"><p><label>To <select name=\"to\">"
    );
    for p in people.iter().filter(|p| p.role != "service") {
        let _ = write!(
            body,
            "<option value=\"{}\">{}</option>",
            esc(&p.id),
            esc(&p.name)
        );
    }
    let _ = write!(
        body,
        "</select></label> <label>Note <input name=\"text\" maxlength=\"{MAX_NOTE}\" size=\"50\" \
         required></label> <label><input type=\"checkbox\" name=\"private\" value=\"yes\"> \
         private</label> <button type=\"submit\">Leave it</button></p></form>"
    );
    Ok(page(&reg, "Notes", &body))
}

async fn notes_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

fn done<T>(st: &AppState, r: Result<T, StoreError>) -> Result<Response, AppError> {
    match r {
        Ok(_) => Ok(Redirect::to(PAGE).into_response()),
        Err(StoreError::Invalid(m)) => {
            Ok((StatusCode::BAD_REQUEST, Html(render(st, Some(&m))?)).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
struct NoteForm {
    #[serde(default)]
    to: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    #[serde(rename = "private")]
    is_private: String,
}

async fn note_write(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<NoteForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let r = st
        .store
        .write_note(&f.to, ACTOR, &f.text, f.is_private == "yes", ACTOR);
    done(&st, r)
}

async fn note_dismiss(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let r = st.store.dismiss_note(id, None, ACTOR);
    done(&st, r)
}
