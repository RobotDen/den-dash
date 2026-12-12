//! Photos on the settings pages: the photos the household hid ("never show this picture again",
//! the `photos.hide` intent), each with its picture and when and by whom it was hidden, and Unhide.
//! Hiding changes nothing in the photo service: Den Dash only leaves the photo out of every card
//! (`web::capability_data`).

use crate::settings;
use crate::store::StoreError;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

const PAGE: &str = "/settings/photos";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(photos_page))
        .route("/settings/photos/unhide", post(unhide))
}

async fn photos_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

fn date(unix: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix)
        .map(|t| t.date().to_string())
        .unwrap_or_default()
}

fn render(st: &AppState, notice: Option<&str>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let bindings = st.store.bindings()?;
    let label = |id: &str| {
        bindings
            .iter()
            .find(|b| b.id == id)
            .map(|b| b.label.clone())
            .unwrap_or_else(|| format!("{id} (no longer bound)"))
    };
    let mut body = String::from(
        "<h1>Photos</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">Photos hidden from every display, by a tap on a photo card or by asking a \
         display's assistant to never show a picture again. Nothing is changed in the photo service; \
         Unhide puts a photo back into the cards.</p>",
    );
    if let Some(n) = notice {
        let _ = write!(body, "<p class=\"muted\">{}</p>", esc(n));
    }
    let hidden = st.store.hidden_photos()?;
    if hidden.is_empty() {
        body.push_str("<p class=\"muted\">No photos are hidden.</p>");
    } else {
        body.push_str("<ul class=\"hidden-photos\">");
        for h in &hidden {
            // Its picture, only for ids the media route itself serves (a plain id, a binding id):
            // a hidden photo's id is whatever was asked for, and must not make this page's browser
            // fetch some other path.
            let picture = if crate::pack::integration::media_id_ok(&h.photo)
                && crate::capability::provider::is_binding_id(&h.binding)
            {
                format!(
                    "<img src=\"/media/{}/{}\" alt=\"\" loading=\"lazy\" width=\"120\" height=\"90\" \
                     style=\"object-fit:cover\">",
                    esc(&h.binding),
                    esc(&h.photo)
                )
            } else {
                "<span class=\"muted\">(no picture)</span>".to_string()
            };
            let _ = write!(
                body,
                "<li>{picture} {label} · hidden {when} by {who} \
                 <form class=\"inline\" method=\"post\" action=\"/settings/photos/unhide\">\
                 <input type=\"hidden\" name=\"binding\" value=\"{b}\">\
                 <input type=\"hidden\" name=\"photo\" value=\"{p}\">\
                 <button type=\"submit\">Unhide</button></form></li>",
                b = esc(&h.binding),
                p = esc(&h.photo),
                label = esc(&label(&h.binding)),
                when = date(h.hidden_at),
                who = esc(&h.hidden_by),
            );
        }
        body.push_str("</ul>");
    }
    Ok(page(&reg, "Photos", &body))
}

#[derive(Deserialize)]
struct UnhideForm {
    binding: String,
    photo: String,
}

async fn unhide(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<UnhideForm>,
) -> Result<Response, AppError> {
    if let Err(r) = settings::admin(&st, &headers, true) {
        return Ok(r);
    }
    if !st.store.unhide_photo(&f.binding, &f.photo, "admin")? {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(render(&st, Some("That photo wasn't hidden."))?),
        )
            .into_response());
    }
    Ok(Html(render(&st, Some("The photo shows again."))?).into_response())
}
