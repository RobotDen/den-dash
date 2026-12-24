//! Settings → Practice (D55, ADR 0008): the household's decks, who practises each, and how they are
//! doing. Every change is a same-origin form `POST` behind the admin session; the log has numbers only,
//! never a deck's words.

use crate::pack::deck::{MAX_NEW_PER_DAY, MAX_PER_DAY};
use crate::settings::admin;
use crate::store::practice::{self, NewDeck};
use crate::store::{Store, StoreError};
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use std::fmt::Write as _;
use std::sync::Arc;

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/practice";

type Fields = Vec<(String, String)>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(practice_page).post(add))
        .route("/settings/practice/copy", post(copy))
        .route("/settings/practice/{id}", post(change))
        .route("/settings/practice/{id}/remove", post(remove))
        .route("/settings/practice/{id}/reset", post(reset))
}

fn field<'a>(f: &'a Fields, k: &str) -> &'a str {
    f.iter()
        .find(|(n, _)| n == k)
        .map_or("", |(_, v)| v.as_str())
}

/// A deck from its form.
fn read(f: &Fields) -> Result<NewDeck, StoreError> {
    let number = |k: &str| {
        field(f, k)
            .trim()
            .parse::<i64>()
            .map_err(|_| StoreError::Invalid("a day's numbers are whole numbers".into()))
    };
    let people: Vec<String> = f
        .iter()
        .filter(|(n, _)| n == "person")
        .map(|(_, v)| v.clone())
        .collect();
    Ok(NewDeck {
        name: field(f, "name").to_string(),
        people: (field(f, "everyone") != "yes").then_some(people),
        per_day: number("per_day")?,
        new_per_day: number("new_per_day")?,
        items: practice::read_lines(field(f, "items")).map_err(StoreError::Invalid)?,
    })
}

/// The fields of a deck's form.
fn fields(store: &Store, d: &NewDeck) -> Result<String, StoreError> {
    let mut s = format!(
        "<p><label>Name <input name=\"name\" maxlength=\"80\" required value=\"{}\"></label></p>\
         <p>Who practises it: <label><input type=\"checkbox\" name=\"everyone\" value=\"yes\"{}> \
         everyone</label>, or",
        esc(&d.name),
        if d.people.is_none() { " checked" } else { "" }
    );
    for p in store.people()?.iter().filter(|p| p.role != "service") {
        let on = d.people.as_ref().is_some_and(|w| w.contains(&p.id));
        let _ = write!(
            s,
            " <label><input type=\"checkbox\" name=\"person\" value=\"{}\"{}> {}</label>",
            esc(&p.id),
            if on { " checked" } else { "" },
            esc(&p.name)
        );
    }
    let lines: Vec<String> = d.items.iter().map(practice::line).collect();
    let _ = write!(
        s,
        "</p><p><label>At most <input type=\"number\" name=\"per_day\" min=\"1\" max=\"{MAX_PER_DAY}\" \
         value=\"{}\" required> a day</label>, <label>of them at most <input type=\"number\" \
         name=\"new_per_day\" min=\"0\" max=\"{MAX_NEW_PER_DAY}\" value=\"{}\" required> new</label></p>\
         <p><label>One a line: <code>what is asked = the answer</code>, or only a text to learn. Add \
         <code> | where it is from</code> if you like.<br><textarea name=\"items\" rows=\"10\" \
         cols=\"70\" required>{}</textarea></label></p>",
        d.per_day,
        d.new_per_day,
        esc(&lines.join("\n"))
    );
    Ok(s)
}

fn render(
    st: &AppState,
    error: Option<&str>,
    typed: Option<&NewDeck>,
) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let people = st.store.people()?;
    let today = crate::chores::today_here(&st.store)?;
    let mut body = String::from(
        "<h1>Practice</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">Things to learn by heart, a few a day, on the Practice card. Someone unlocks \
         the screen with their own PIN and sees what is theirs for today. One they knew comes back later \
         each time, after 1, 2, 4, 8 and then 16 days; one they didn't comes back tomorrow. Each person needs a PIN of their \
         own, on Household.</p>",
    );
    if let Some(e) = error {
        let _ = write!(body, "<p class=\"error\">{}</p>", esc(e));
    }
    for d in st.store.decks()? {
        let as_new = NewDeck {
            name: d.name.clone(),
            people: d.people.clone(),
            per_day: d.per_day,
            new_per_day: d.new_per_day,
            items: d.items.iter().map(|i| i.card.clone()).collect(),
        };
        let _ = write!(
            body,
            "<h2>{}</h2><p class=\"muted\">Deck {}, items: {}.</p>",
            esc(&d.name),
            d.id,
            d.items.len()
        );
        let mine: Vec<_> = people
            .iter()
            .filter(|p| p.role != "service" && d.is_for(&p.id))
            .collect();
        if mine.is_empty() {
            body.push_str("<p>Nobody practises it now: choose who below.</p>");
        } else {
            body.push_str(
                "<table cellpadding=\"6\"><tr><th>Who</th><th>Left today</th><th>Not started</th><th>Box 1</th>\
                 <th>2</th><th>3</th><th>4</th><th>5 (known)</th><th>Reviews in 30 days</th><th></th></tr>",
            );
            for p in mine {
                let day = st.store.practice_day(&d, &p.id, today)?;
                let g = st.store.progress(d.id, &p.id, today)?;
                let started: i64 = g.boxes.iter().sum();
                let _ = write!(
                    body,
                    "<tr><td>{}</td><td>{}</td><td>{}</td>",
                    esc(&p.name),
                    day.left.len(),
                    d.items.len() as i64 - started
                );
                for b in g.boxes {
                    let _ = write!(body, "<td>{b}</td>");
                }
                let _ = write!(
                    body,
                    "<td>{}</td><td><form method=\"post\" action=\"{PAGE}/{}/reset\" \
                     class=\"inline\"><input type=\"hidden\" name=\"person\" value=\"{}\"><button>Start \
                     over</button></form></td></tr>",
                    g.reviews,
                    d.id,
                    esc(&p.id)
                );
            }
            body.push_str("</table>");
        }
        let _ = write!(
            body,
            "<details><summary>Change it</summary><form method=\"post\" action=\"{PAGE}/{id}\">{}\
             <p class=\"muted\">An item keeps what everyone knows of it while its question or its text \
             stays the same.</p><p><button type=\"submit\">Save</button></p></form>\
             <form method=\"post\" action=\"{PAGE}/{id}/remove\"><button>Remove this deck, and everyone's \
             progress on it</button></form></details>",
            fields(&st.store, &as_new)?,
            id = d.id
        );
    }
    let offered = reg.decks();
    if !offered.is_empty() {
        body.push_str("<h2>Ready-made decks</h2><ul>");
        for (id, d) in offered {
            let _ = write!(
                body,
                "<li>{} (items: {}) <form method=\"post\" action=\"{PAGE}/copy\" class=\"inline\"><input \
                 type=\"hidden\" name=\"deck\" value=\"{}\"><button>Add</button></form></li>",
                esc(&d.entry.name),
                d.deck.items.len(),
                esc(&id)
            );
        }
        body.push_str("</ul>");
    }
    let blank = NewDeck {
        name: String::new(),
        people: None,
        per_day: 5,
        new_per_day: 1,
        items: Vec::new(),
    };
    let _ = write!(
        body,
        "<h2>A deck of your own</h2><form method=\"post\" action=\"{PAGE}\">{}<p><button \
         type=\"submit\">Add</button></p></form>",
        fields(&st.store, typed.unwrap_or(&blank))?
    );
    Ok(page(&reg, "Practice", &body))
}

async fn practice_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None, None)?).into_response())
}

fn done<T>(st: &AppState, r: Result<T, StoreError>) -> Result<Response, AppError> {
    match r {
        Ok(_) => Ok(Redirect::to(PAGE).into_response()),
        Err(StoreError::Invalid(m)) => {
            Ok((StatusCode::BAD_REQUEST, Html(render(st, Some(&m), None)?)).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

async fn add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let new = match read(&f) {
        Ok(d) => d,
        Err(e) => return done::<()>(&st, Err(e)),
    };
    match st.store.add_deck(&new, ACTOR) {
        // What was typed stays in the form.
        Err(StoreError::Invalid(m)) => Ok((
            StatusCode::BAD_REQUEST,
            Html(render(&st, Some(&m), Some(&new))?),
        )
            .into_response()),
        r => done(&st, r),
    }
}

async fn copy(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let id = field(&f, "deck");
    let r = match reg.decks().into_iter().find(|(i, _)| i == id) {
        Some((_, d)) => st.store.add_deck(
            &NewDeck {
                name: d.entry.name.clone(),
                people: None,
                per_day: d.deck.per_day,
                new_per_day: d.deck.new_per_day,
                items: d.deck.items.clone(),
            },
            ACTOR,
        ),
        None => Err(StoreError::Invalid("no pack has that deck".into())),
    };
    done(&st, r)
}

async fn change(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let r = read(&f).and_then(|d| st.store.change_deck(id, &d, ACTOR));
    done(&st, r)
}

async fn remove(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let r = st.store.remove_deck(id, ACTOR);
    done(&st, r)
}

async fn reset(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let r = st.store.reset_practice(id, field(&f, "person"), ACTOR);
    done(&st, r)
}
