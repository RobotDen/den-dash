//! Settings → Chores (ADR 0001, step 4): the chores Den Dash keeps, for the signed-in admin.
//!
//! The page lists every chore (how it repeats, its time, who does it, its coins, today's state and
//! the day's person's streak) and changes them directly: add, change, pause or resume, remove (after
//! a confirm step), swap one day's turn, and name who did today's chore, so its coins go to that
//! person. It also brings chores in from a bound list: it says how many open items it will add and
//! lists them first, then copies them as chores that happen once; nothing in the list changes.
//!
//! Like the other settings pages, every change is a same-origin form `POST` behind the admin
//! session, made as the signed-in admin (the adult who confirms it), and the store writes each to
//! the event log with ids and numbers only (`chores.added`, `chores.changed`, `chores.removed`,
//! `chores.turn_swapped`, `chores.done_by`, `chores.brought_in`): never a chore's or a person's
//! name.

use crate::capability::Capability;
use crate::capability::model::TaskList;
use crate::chores::{self, BringIn};
use crate::settings::admin;
use crate::store::chores::{
    BAD_MONTH_DAY, Chore, ChoreChange, Coins, DayState, MonthDay, NEEDS_MONTH_DAY, NewChore,
    Repeats, Who,
};
use crate::store::{PersonRow, StoreError};
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use jiff::civil::{Date, Weekday};
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::Arc;

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/chores";
/// How far back the page lists a chore's missed days.
const MISSED_SHOWN_DAYS: i64 = 14;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(chores_page).post(chore_add))
        .route(
            "/settings/chores/bring-in",
            get(bring_in_preview).post(bring_in_copy),
        )
        .route("/settings/chores/{id}", post(chore_save))
        .route("/settings/chores/{id}/pause", post(chore_pause))
        .route("/settings/chores/{id}/resume", post(chore_resume))
        .route(
            "/settings/chores/{id}/remove",
            get(chore_remove_confirm).post(chore_remove),
        )
        .route("/settings/chores/{id}/swap", post(chore_swap))
        .route("/settings/chores/{id}/done-by", post(chore_done_by))
}

const DAYS: [(&str, &str, Weekday); 7] = [
    ("mon", "Mon", Weekday::Monday),
    ("tue", "Tue", Weekday::Tuesday),
    ("wed", "Wed", Weekday::Wednesday),
    ("thu", "Thu", Weekday::Thursday),
    ("fri", "Fri", Weekday::Friday),
    ("sat", "Sat", Weekday::Saturday),
    ("sun", "Sun", Weekday::Sunday),
];

const REPEATS: [(&str, &str); 5] = [
    ("once", "Once"),
    ("daily", "Every day"),
    ("weekdays", "Weekdays (Monday to Friday)"),
    ("weekly", "Weekly, on the days ticked"),
    ("monthly", "Monthly, on the day of the month chosen"),
];

/// How a chore repeats, for the page: as a read says it, but a monthly chore's day in words
/// (`monthly: 15th`, `monthly: last day`).
fn repeats_words(c: &Chore) -> String {
    match c.repeats {
        Repeats::Monthly(m) => format!("monthly: {}", m.words()),
        _ => c.repeats_text(),
    }
}

/// The household's people who do chores (not agents or robots): (id, name).
fn doers(people: &[PersonRow]) -> Vec<(String, String)> {
    people
        .iter()
        .filter(|p| p.role != "service")
        .map(|p| (p.id.clone(), p.name.clone()))
        .collect()
}

fn name_of(people: &[PersonRow], id: &str) -> String {
    people
        .iter()
        .find(|p| p.id == id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Who did a day, as the log names them (`person:<id>`, `display:<id>`, `admin`), in words.
fn doer_words(people: &[PersonRow], done_by: &str) -> String {
    if let Some(id) = done_by.strip_prefix("person:") {
        return name_of(people, id.split(' ').next().unwrap_or(id));
    }
    if done_by.starts_with("display:") {
        return "a tick on a display".into();
    }
    done_by.to_string()
}

fn who_words(people: &[PersonRow], c: &Chore) -> String {
    if c.has_turns() {
        let names: Vec<String> = c.turns.iter().map(|p| name_of(people, p)).collect();
        format!("turns: {}", names.join(", then "))
    } else {
        match &c.assignee {
            Some(p) => name_of(people, p),
            None => "anyone".into(),
        }
    }
}

/// The fields of a chore's form, filled from `c` when there is one.
fn chore_fields(
    c: Option<&Chore>,
    people: &[PersonRow],
    units: &[(String, String)],
    today: Date,
) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<p><label>Name <input name=\"name\" value=\"{}\" maxlength=\"200\" required></label></p>",
        esc(c.map(|c| c.name.as_str()).unwrap_or_default())
    );
    out.push_str("<p><label>Repeats <select name=\"repeats\">");
    let current = c.map(|c| c.repeats.as_str()).unwrap_or("daily");
    for (v, label) in REPEATS {
        let _ = write!(
            out,
            "<option value=\"{v}\"{}>{label}</option>",
            if v == current { " selected" } else { "" }
        );
    }
    out.push_str("</select></label> ");
    for (v, label, d) in DAYS {
        let _ = write!(
            out,
            "<label><input type=\"checkbox\" name=\"{v}\" value=\"1\"{}> {label}</label> ",
            if c.is_some_and(|c| c.days.contains(&d)) {
                " checked"
            } else {
                ""
            }
        );
    }
    // The day of the month, read only for a monthly chore.
    let month_day = c.and_then(|c| c.repeats.month_day());
    out.push_str("<label>Day of the month <select name=\"day_of_month\">");
    let choices = (1..=31)
        .filter_map(MonthDay::from_number)
        .chain([MonthDay::Last]);
    for m in choices {
        let _ = write!(
            out,
            "<option value=\"{}\"{}>{}</option>",
            m.text(),
            if month_day == Some(m) {
                " selected"
            } else {
                ""
            },
            m.words()
        );
    }
    out.push_str(
        "</select></label> <span class=\"muted\">(for monthly: a day past a month's end, like \
         the 31st in April, falls on that month's last day)</span>",
    );
    let _ = write!(
        out,
        "</p><p><label>By <input type=\"time\" name=\"by\" value=\"{}\"></label> \
         <span class=\"muted\">(leave empty: by the end of the day)</span></p>",
        esc(c.and_then(|c| c.by.as_deref()).unwrap_or_default())
    );
    let who = match c {
        Some(c) if c.has_turns() => "turns".to_string(),
        Some(Chore {
            assignee: Some(p), ..
        }) => format!("person:{p}"),
        _ => String::new(),
    };
    let _ = write!(
        out,
        "<p><label>Who <select name=\"who\"><option value=\"\"{}>Anyone</option>",
        if who.is_empty() { " selected" } else { "" }
    );
    for (id, name) in doers(people) {
        let v = format!("person:{id}");
        let _ = write!(
            out,
            "<option value=\"{}\"{}>{}</option>",
            esc(&v),
            if v == who { " selected" } else { "" },
            esc(&name)
        );
    }
    let turns: Vec<String> = c
        .map(|c| c.turns.iter().map(|p| name_of(people, p)).collect())
        .unwrap_or_default();
    let _ = write!(
        out,
        "<option value=\"turns\"{}>Turns, in this order</option></select></label> \
         <label>Turns <input name=\"turns\" value=\"{}\" maxlength=\"400\" placeholder=\"Kit, Alex\"></label> \
         <span class=\"muted\">(two or more names, comma-separated; a new order applies from \
         tomorrow)</span></p>",
        if who == "turns" { " selected" } else { "" },
        esc(&turns.join(", "))
    );
    if units.is_empty() {
        out.push_str(
            "<p class=\"muted\">No ledger unit is declared, so chores can't earn coins (the Chore \
             coins pack declares one).</p>",
        );
    } else {
        let coins = c.and_then(|c| c.coins.as_ref());
        let _ = write!(
            out,
            "<p><label>Coins <input type=\"number\" name=\"coins\" min=\"1\" max=\"{}\" value=\"{}\"></label> \
             <label>in <select name=\"unit\">",
            crate::pack::ledger::MAX_AMOUNT,
            coins.map(|k| k.amount.to_string()).unwrap_or_default()
        );
        let mut listed = false;
        for (id, name) in units {
            let selected = coins.is_some_and(|k| k.unit == *id);
            listed |= selected;
            let _ = write!(
                out,
                "<option value=\"{}\"{}>{}</option>",
                esc(id),
                if selected { " selected" } else { "" },
                esc(&format!("{name} ({id})"))
            );
        }
        // A unit no pack declares now (its pack was removed) stays as it was until changed.
        if let Some(k) = coins.filter(|_| !listed) {
            let _ = write!(
                out,
                "<option value=\"{u}\" selected>{u} (no longer declared)</option>",
                u = esc(&k.unit)
            );
        }
        out.push_str(
            "</select></label> <span class=\"muted\">(leave empty: no coins; proposed for an \
             adult to approve when it's done)</span></p>",
        );
    }
    if c.is_none() {
        let _ = write!(
            out,
            "<p><label>First day <input type=\"date\" name=\"day\" value=\"{today}\" min=\"{today}\"></label> \
             <span class=\"muted\">(today or later; a once chore happens on this day)</span></p>"
        );
    }
    out
}

/// Today's state of a chore in words, with the day's person and their streak.
fn today_words(
    st: &AppState,
    people: &[PersonRow],
    c: &Chore,
    day: Option<&crate::store::chores::ChoreDay>,
    today: Date,
) -> Result<String, StoreError> {
    let Some(d) = day else {
        return Ok(if c.paused {
            "Paused.".into()
        } else {
            "Not due today.".into()
        });
    };
    let mut out = match d.state {
        DayState::Done => match &d.done_by {
            Some(by) => format!("Done, by {}.", doer_words(people, by)),
            None => "Done.".into(),
        },
        DayState::Open if d.day < today => format!("Open since {} (late).", d.day),
        DayState::Open => "To do today.".into(),
        DayState::Missed => "Missed.".into(),
    };
    if let Some(p) = &d.assignee {
        let streak = st.store.chore_streak(&c.id, p, today)?;
        let _ = write!(out, " {}'s day; {streak} in a row.", name_of(people, p));
    }
    Ok(out)
}

fn render(st: &AppState, notice: Option<(&str, &str)>) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let today = chores::today_here(&st.store)?;
    let people = st.store.people()?;
    let units = crate::ledger::unit_names(&st.store, &reg)?;
    let mut body = String::from(
        "<h1>Chores</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">The chores Den Dash keeps: they come back on their own, take turns, keep \
         streaks and can earn coins. Each change is made as the signed-in admin and written to the \
         event log, with ids and numbers only. Coins wait for an adult on the \
         <a href=\"/settings/intents\">intents page</a>.</p>",
    );
    if let Some((class, msg)) = notice {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(msg));
    }
    let shown: Vec<(Chore, crate::store::chores::ChoreDay)> = st.store.chore_days(today)?;
    let chores_kept = st.store.chores()?;
    if chores_kept.is_empty() {
        body.push_str(
            "<p class=\"muted\">No chores yet: add one below, or bring them in from a list.</p>",
        );
    }
    let doers = doers(&people);
    for c in &chores_kept {
        let day = shown.iter().find(|(s, _)| s.id == c.id).map(|(_, d)| d);
        let id = esc(&c.id);
        let mut facts = vec![repeats_words(c)];
        if let Some(by) = &c.by {
            facts.push(format!("by {by}"));
        }
        facts.push(who_words(&people, c));
        if let Some(k) = &c.coins {
            facts.push(format!("{} {}", k.amount, k.unit));
        }
        if c.paused {
            facts.push("paused".into());
        }
        let _ = write!(
            body,
            "<section class=\"chore\"><h2>{name}</h2><p class=\"muted\">{facts} <span>({id})</span></p><p>{state}</p>",
            name = esc(&c.name),
            facts = esc(&facts.join(" · ")),
            state = esc(&today_words(st, &people, c, day, today)?),
        );
        let floor = today
            .checked_sub(jiff::Span::new().days(MISSED_SHOWN_DAYS))
            .unwrap_or(today);
        let missed: Vec<String> = st
            .store
            .chore_history(&c.id, today)?
            .into_iter()
            .filter(|d| d.state == DayState::Missed && d.day >= floor)
            .map(|d| d.day.to_string())
            .collect();
        if !missed.is_empty() {
            let _ = write!(
                body,
                "<p class=\"muted\">Missed in the last {MISSED_SHOWN_DAYS} days: {}</p>",
                missed.join(", ")
            );
        }
        // Name who did it: today's (or a once chore's) day, open or done.
        if day.is_some() && !doers.is_empty() {
            let _ = write!(
                body,
                "<form method=\"post\" action=\"/settings/chores/{id}/done-by\"><label>Done by \
                 <select name=\"person\">"
            );
            for (pid, pname) in &doers {
                let _ = write!(
                    body,
                    "<option value=\"{}\">{}</option>",
                    esc(pid),
                    esc(pname)
                );
            }
            body.push_str(
                "</select></label> <button>Mark done</button> <span class=\"muted\">(its coins \
                 go to that person, for an adult to approve)</span></form>",
            );
        }
        if c.has_turns() && !c.paused {
            let _ = write!(
                body,
                "<form method=\"post\" action=\"/settings/chores/{id}/swap\"><label>Swap the turn on \
                 <input type=\"date\" name=\"day\" value=\"{today}\" required></label> <label>to \
                 <select name=\"person\">"
            );
            for (pid, pname) in &doers {
                let _ = write!(
                    body,
                    "<option value=\"{}\">{}</option>",
                    esc(pid),
                    esc(pname)
                );
            }
            body.push_str("</select></label> <button>Swap</button> <span class=\"muted\">(that day only)</span></form>");
        }
        let _ = write!(
            body,
            "<details><summary>Change</summary><form method=\"post\" action=\"/settings/chores/{id}\">{}\
             <p><button>Save</button></p></form></details>",
            chore_fields(Some(c), &people, &units, today)
        );
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/chores/{id}/{}\" class=\"inline\"><button>{}</button></form> \
             <a href=\"/settings/chores/{id}/remove\">Remove…</a></section>",
            if c.paused { "resume" } else { "pause" },
            if c.paused { "Resume" } else { "Pause" },
        );
    }
    let _ = write!(
        body,
        "<section><h2>Add a chore</h2><form method=\"post\" action=\"{PAGE}\">{}\
         <p><button>Add</button></p></form></section>",
        chore_fields(None, &people, &units, today)
    );
    body.push_str(&bring_in_section(st, &reg, today)?);
    Ok(page(&reg, "Chores", &body))
}

/// A bound tasks list's lists, read as cards get them; or why not, in plain words.
fn bound_lists(
    st: &AppState,
    reg: &crate::pack::Registry,
    b: &crate::capability::Binding,
    today: Date,
) -> Result<Vec<TaskList>, String> {
    let (data, _) = crate::web::binding_data(reg, &st.integrations, b, today);
    if data.is_null() {
        return Err(format!(
            "{} can't be read just now. Try again in a moment.",
            b.label
        ));
    }
    let lists = data.get("lists").cloned().unwrap_or_default();
    serde_json::from_value::<Vec<TaskList>>(lists)
        .map_err(|_| format!("{} has no lists Den Dash can read.", b.label))
}

fn bring_in_section(
    st: &AppState,
    reg: &crate::pack::Registry,
    today: Date,
) -> Result<String, StoreError> {
    let mut out = String::from(
        "<section><h2>Bring in chores from a list</h2><p class=\"muted\">Copies a bound list's \
         open items as chores that happen once: the text, the due day and time, and the assignee \
         when it is one of the household's people. Nothing in the list changes. Then set the \
         repeats, turns and coins on each, above.</p>",
    );
    let bindings: Vec<_> = st
        .store
        .bindings()?
        .into_iter()
        .filter(|b| b.capability == Capability::Tasks)
        .collect();
    let mut options = String::new();
    for b in &bindings {
        match bound_lists(st, reg, b, today) {
            Ok(lists) => {
                for l in lists {
                    let open = l
                        .items
                        .iter()
                        .filter(|i| !i.done && i.repeats.is_none())
                        .count();
                    let _ = write!(
                        options,
                        "<option value=\"{}\">{}</option>",
                        esc(&format!("{}/{}", b.id, l.id)),
                        esc(&format!("{}: {} ({open} open)", b.label, l.name))
                    );
                }
            }
            Err(e) => {
                let _ = write!(out, "<p class=\"muted\">{}</p>", esc(&e));
            }
        }
    }
    if options.is_empty() {
        out.push_str("<p class=\"muted\">No bound list to bring chores in from.</p></section>");
    } else {
        let _ = write!(
            out,
            "<form method=\"get\" action=\"/settings/chores/bring-in\"><label>List \
             <select name=\"from\">{options}</select></label> <button>See what it adds</button></form></section>"
        );
    }
    Ok(out)
}

async fn chores_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None)?).into_response())
}

/// After a change: back to the page (with a note, when there is one), or the page with the
/// reason it was refused.
fn done(st: &AppState, r: Result<Option<String>, StoreError>) -> Result<Response, AppError> {
    match r {
        Ok(None) => Ok(Redirect::to(PAGE).into_response()),
        Ok(Some(note)) => Ok(Html(render(st, Some(("muted", &note)))?).into_response()),
        Err(StoreError::Invalid(e)) => Ok((
            StatusCode::BAD_REQUEST,
            Html(render(st, Some(("error", &e)))?),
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

#[derive(Deserialize, Default)]
struct ChoreForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    repeats: String,
    #[serde(default)]
    mon: Option<String>,
    #[serde(default)]
    tue: Option<String>,
    #[serde(default)]
    wed: Option<String>,
    #[serde(default)]
    thu: Option<String>,
    #[serde(default)]
    fri: Option<String>,
    #[serde(default)]
    sat: Option<String>,
    #[serde(default)]
    sun: Option<String>,
    #[serde(default)]
    day_of_month: String,
    #[serde(default)]
    by: String,
    #[serde(default)]
    who: String,
    #[serde(default)]
    turns: String,
    #[serde(default)]
    coins: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    day: String,
}

/// Who does a chore, as a form says it.
enum FormWho {
    Anyone,
    Person(String),
    Turns(Vec<String>),
}

/// A chore's form, read and checked as far as the form goes (the store checks the rest). Messages
/// are fixed words: never the text typed.
struct Parsed {
    repeats: Repeats,
    days: Vec<Weekday>,
    by: Option<String>,
    who: FormWho,
    coins: Option<Coins>,
    day: Option<Date>,
}

fn invalid(m: impl Into<String>) -> StoreError {
    StoreError::Invalid(m.into())
}

fn parse_form(st: &AppState, f: &ChoreForm, current: Option<&Chore>) -> Result<Parsed, StoreError> {
    let reg = st.registry()?;
    let kind = f.repeats.trim();
    if !Repeats::is_name(kind) {
        return Err(invalid("choose how it repeats"));
    }
    // The form always sends a day of the month; only a monthly chore reads it.
    let month_day = match (kind, f.day_of_month.trim()) {
        ("monthly", "") => return Err(invalid(NEEDS_MONTH_DAY)),
        ("monthly", d) => Some(MonthDay::parse(d).ok_or_else(|| invalid(BAD_MONTH_DAY))?),
        _ => None,
    };
    let repeats = Repeats::from_parts(kind, month_day).map_err(invalid)?;
    let ticked = [&f.mon, &f.tue, &f.wed, &f.thu, &f.fri, &f.sat, &f.sun];
    let days: Vec<Weekday> = DAYS
        .iter()
        .zip(ticked)
        .filter(|(_, t)| t.is_some())
        .map(|((_, _, d), _)| *d)
        .collect();
    let by = Some(f.by.trim())
        .filter(|b| !b.is_empty())
        .map(str::to_string);
    let people = doers(&st.store.people()?);
    let who = match f.who.trim() {
        "" => FormWho::Anyone,
        "turns" => {
            let mut ids = Vec::new();
            for given in f.turns.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                ids.push(chores::match_person(&people, given).ok_or_else(|| {
                    invalid("turns name someone who isn't one of the household's people")
                })?);
            }
            FormWho::Turns(ids)
        }
        w => match w.strip_prefix("person:") {
            Some(p) if people.iter().any(|(id, _)| id == p) => FormWho::Person(p.to_string()),
            Some(_) => {
                return Err(invalid(
                    "a chore's person isn't one of the household's people",
                ));
            }
            None => return Err(invalid("choose who does it")),
        },
    };
    let coins = match f.coins.trim() {
        "" => None,
        n => {
            let amount: i64 = n.parse().map_err(|_| {
                invalid(format!(
                    "a chore's coins are a whole number from 1 to {}",
                    crate::pack::ledger::MAX_AMOUNT
                ))
            })?;
            let unit = Some(f.unit.trim()).filter(|u| !u.is_empty());
            // Coins as they are stay, even in a unit no pack declares now.
            match current.and_then(|c| c.coins.clone()) {
                Some(k) if k.amount == amount && Some(k.unit.as_str()) == unit => Some(k),
                _ => Some(chores::coins_in(&reg, amount, unit).map_err(invalid)?),
            }
        }
    };
    let day = match f.day.trim() {
        "" => None,
        d => Some(
            d.parse::<Date>()
                .ok()
                .filter(|_| d.len() == 10)
                .ok_or_else(|| invalid("the first day is a date, like 2026-12-18"))?,
        ),
    };
    Ok(Parsed {
        repeats,
        days,
        by,
        who,
        coins,
        day,
    })
}

async fn chore_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<ChoreForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = (|| {
        let p = parse_form(&st, &f, None)?;
        let today = chores::today_here(&st.store)?;
        if p.day.is_some_and(|d| d < today) {
            return Err(invalid(chores::PAST_DAY));
        }
        let turns: Vec<&str> = match &p.who {
            FormWho::Turns(t) => t.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        if matches!(p.who, FormWho::Turns(_)) && turns.len() < 2 {
            return Err(invalid(format!(
                "a chore's turns are 2 to {} people",
                crate::store::chores::MAX_TURNS
            )));
        }
        st.store.add_chore(
            &NewChore {
                id: None,
                name: &f.name,
                repeats: p.repeats,
                days: &p.days,
                by: p.by.as_deref(),
                assignee: match &p.who {
                    FormWho::Person(id) => Some(id.as_str()),
                    _ => None,
                },
                turns: &turns,
                coins: p.coins,
                paused: false,
                since: p.day.unwrap_or(today),
            },
            ACTOR,
        )?;
        Ok(None)
    })();
    done(&st, r)
}

async fn chore_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<ChoreForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = (|| {
        let current = st
            .store
            .chore(&id)?
            .ok_or_else(|| invalid("no such chore"))?;
        let p = parse_form(&st, &f, Some(&current))?;
        let today = chores::today_here(&st.store)?;
        if p.day.is_some_and(|d| d < today) {
            return Err(invalid(chores::PAST_DAY));
        }
        let turns: Vec<&str> = match &p.who {
            FormWho::Turns(t) => t.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        };
        st.store.change_chore(
            &id,
            &ChoreChange {
                name: Some(&f.name),
                schedule: Some((p.repeats, &p.days)),
                by: Some(p.by.as_deref()),
                who: Some(match &p.who {
                    FormWho::Anyone => Who::Anyone,
                    FormWho::Person(id) => Who::Person(id),
                    FormWho::Turns(_) => Who::Turns(&turns),
                }),
                coins: Some(p.coins),
            },
            today,
            ACTOR,
        )?;
        Ok(None)
    })();
    done(&st, r)
}

async fn chore_pause(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = chores::today_here(&st.store)
        .and_then(|today| st.store.set_chore_paused(&id, true, today, ACTOR))
        .map(|_| None);
    done(&st, r)
}

async fn chore_resume(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = chores::today_here(&st.store)
        .and_then(|today| st.store.set_chore_paused(&id, false, today, ACTOR))
        .map(|_| None);
    done(&st, r)
}

/// Removing a chore asks first: its days and streaks go with it.
async fn chore_remove_confirm(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let Some(c) = st.store.chore(&id)? else {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(render(&st, Some(("error", "no such chore")))?),
        )
            .into_response());
    };
    let body = format!(
        "<h1>Remove a chore</h1><p><a href=\"{PAGE}\">Chores</a></p>\
         <p>Remove <strong>{name}</strong>? Its days, streaks and swaps go with it. Coins it \
         proposed that still wait stay for an adult to decide.</p>\
         <form method=\"post\" action=\"/settings/chores/{id}/remove\"><button>Remove {name}</button></form> \
         <p><a href=\"{PAGE}\">Keep it</a></p>",
        name = esc(&c.name),
        id = esc(&c.id),
    );
    Ok(Html(page(&reg, "Remove a chore", &body)).into_response())
}

async fn chore_remove(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    change!(st, headers);
    done(&st, st.store.remove_chore(&id, ACTOR).map(|_| None))
}

#[derive(Deserialize)]
struct SwapForm {
    #[serde(default)]
    day: String,
    #[serde(default)]
    person: String,
}

async fn chore_swap(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<SwapForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = (|| {
        let d = f.day.trim();
        let day = d
            .parse::<Date>()
            .ok()
            .filter(|_| d.len() == 10)
            .ok_or_else(|| invalid("the day is a date, like 2026-12-18"))?;
        let today = chores::today_here(&st.store)?;
        st.store
            .swap_chore_turn(&id, day, f.person.trim(), today, ACTOR)?;
        Ok(None)
    })();
    done(&st, r)
}

#[derive(Deserialize)]
struct PersonForm {
    #[serde(default)]
    person: String,
}

async fn chore_done_by(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<PersonForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = (|| {
        let today = chores::today_here(&st.store)?;
        let now = st.store.now().as_second();
        let (_, withdrawn) = st
            .store
            .chore_done_by(&id, f.person.trim(), today, ACTOR, now)?;
        let people = st.store.people()?;
        let mut note = format!(
            "Marked done by {}. Any coins it earns wait for an adult on the intents page.",
            name_of(&people, f.person.trim())
        );
        if withdrawn > 0 {
            note.push_str(" The coins proposed for the earlier tick were withdrawn.");
        }
        Ok(Some(note))
    })();
    done(&st, r)
}

#[derive(Deserialize)]
struct FromForm {
    #[serde(default)]
    from: String,
}

/// What bringing in `from` (`<binding>/<list>`) would add now: the binding's label, and the
/// chores. Refused calmly when the list can't be read or isn't there.
fn bring_in_plan(st: &AppState, from: &str) -> Result<(String, Vec<BringIn>), StoreError> {
    let reg = st.registry()?;
    let (binding, list) = from
        .split_once('/')
        .ok_or_else(|| invalid("choose a list"))?;
    let b = st
        .store
        .binding(binding)?
        .filter(|b| b.capability == Capability::Tasks)
        .ok_or_else(|| invalid("that list isn't bound now"))?;
    let today = chores::today_here(&st.store)?;
    let lists = bound_lists(st, &reg, &b, today).map_err(invalid)?;
    let l = lists
        .into_iter()
        .find(|l| l.id == list)
        .ok_or_else(|| invalid("that list isn't there now"))?;
    let tz = crate::zone::household(&st.store)?.tz;
    let people = doers(&st.store.people()?);
    Ok((b.label, chores::bring_in(&l.items, &people, &tz, today)))
}

async fn bring_in_preview(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(f): Query<FromForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    let reg = st.registry()?;
    let (label, adds) = match bring_in_plan(&st, &f.from) {
        Ok(p) => p,
        Err(e) => return done(&st, Err(e)),
    };
    let people = st.store.people()?;
    let kept: Vec<String> = st
        .store
        .chores()?
        .into_iter()
        .map(|c| c.name.to_lowercase())
        .collect();
    let mut body = format!(
        "<h1>Bring in chores</h1><p><a href=\"{PAGE}\">Chores</a></p>\
         <p>From <strong>{}</strong>: ",
        esc(&label)
    );
    if adds.is_empty() {
        body.push_str("no open items, so nothing to bring in.</p>");
        return Ok(Html(page(&reg, "Bring in chores", &body)).into_response());
    }
    let _ = write!(
        body,
        "this adds <strong>{n}</strong> chore{s} that happen once. Nothing in the list changes. \
         Bringing the same list in again adds them again, as duplicates.</p><ul>",
        n = adds.len(),
        s = if adds.len() == 1 { "" } else { "s" },
    );
    for a in &adds {
        let mut facts = vec![a.day.to_string()];
        if let Some(by) = &a.by {
            facts.push(format!("by {by}"));
        }
        facts.push(match &a.person {
            Some(p) => name_of(&people, p),
            None => "anyone".into(),
        });
        let twice = if kept.contains(&a.name.to_lowercase()) {
            " <span class=\"badge\">a chore with this name is kept already</span>"
        } else {
            ""
        };
        let _ = write!(
            body,
            "<li>{} <span class=\"muted\">{}</span>{twice}</li>",
            esc(&a.name),
            esc(&facts.join(" · "))
        );
    }
    let _ = write!(
        body,
        "</ul><form method=\"post\" action=\"/settings/chores/bring-in\">\
         <input type=\"hidden\" name=\"from\" value=\"{}\"><button>Bring in {} chore{}</button></form>\
         <p><a href=\"{PAGE}\">Not now</a></p>",
        esc(&f.from),
        adds.len(),
        if adds.len() == 1 { "" } else { "s" },
    );
    Ok(Html(page(&reg, "Bring in chores", &body)).into_response())
}

async fn bring_in_copy(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<FromForm>,
) -> Result<Response, AppError> {
    change!(st, headers);
    let r = (|| {
        let (_, adds) = bring_in_plan(&st, &f.from)?;
        if adds.is_empty() {
            return Ok(Some(
                "That list has no open items: nothing was brought in.".into(),
            ));
        }
        let new: Vec<NewChore<'_>> = adds
            .iter()
            .map(|a| NewChore {
                id: None,
                name: &a.name,
                repeats: Repeats::Once,
                days: &[],
                by: a.by.as_deref(),
                assignee: a.person.as_deref(),
                turns: &[],
                coins: None,
                paused: false,
                since: a.day,
            })
            .collect();
        let added = st.store.add_chores(&new, ACTOR)?;
        let binding = f.from.split_once('/').map(|(b, _)| b).unwrap_or_default();
        st.store.log(
            ACTOR,
            "chores.brought_in",
            binding,
            &serde_json::json!({ "count": added.len() }),
        )?;
        Ok(Some(format!(
            "Brought in {} chore{}. Set their repeats, turns and coins below.",
            added.len(),
            if added.len() == 1 { "" } else { "s" }
        )))
    })();
    done(&st, r)
}
