//! Settings → Chores and the `chores.*` intents (ADR 0001, step 4): the page is the signed-in
//! admin's; chores are added, changed, paused, swapped and removed through its forms, with the
//! event log holding ids and numbers only; coins are in a declared unit; an adult names who did a
//! chore and its coins go to that person (and the pack's flat rule doesn't pay too); chores are
//! brought in from a bound list after a preview, with nothing in the list changed; agents' `chores.*`
//! requests are proposals an adult confirms; and nothing anyone types panics or ends up in a
//! logged error.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::capability::Binding;
use den_dash::fixture;
use den_dash::intent::{self, Actor, Executor, Intent, Outcome};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::store::chores::{DayState, MonthDay, NewChore, Repeats};
use den_dash::{samples, settings, web};
use http_body_util::BodyExt;
use jiff::civil::Date;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use tower::ServiceExt;

/// A name no message or event detail may carry.
const ODD: &str = "Zanzibar polish";
/// Its id, as the store makes it from the name.
const ODD_ID: &str = "zanzibar-polish";

const CHORES: &str = r#"
[[chores]]
id = "dishes"
name = "Dishes"
repeats = "daily"
turns = ["juniper", "pip"]

[[chores]]
id = "tidy"
name = "Tidy the shelf"
repeats = "daily"
coins = 2

[[chores]]
id = "water-plants"
name = "Water the plants"
repeats = "daily"
assignee = "juniper"
coins = 3
"#;

struct Nothing;

impl Executor for Nothing {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        _: &Intent,
        _: &Map<String, Value>,
    ) -> Result<Value, String> {
        Ok(json!({ "ok": true }))
    }
}

/// The sample household with its providers bound (the Chore coins pack's rule and the sample's
/// bound lists are live) and three chores of Den Dash's own.
fn store() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(
        &fixture::parse(&format!("{}\n{CHORES}", samples::SAMPLE_HOUSEHOLD)).unwrap(),
        "test",
    )
    .unwrap();
    settings::bind_samples(&s, "test").unwrap();
    s
}

fn today(s: &Store) -> Date {
    den_dash::chores::today_here(s).unwrap()
}

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn app(s: Store) -> (Arc<web::AppState>, Router) {
    s.add_admin_session(ADMIN, 3600).unwrap();
    let st = web::AppState::with_executor(s, None, None, Box::new(Nothing));
    (st.clone(), web::router(st))
}

/// A household's to-do lists as Home Assistant would hold them: a pack with a static chores list,
/// its dates moving so 5 December 2026 is today, as the sample's do.
const TODO_PACK: &str = r#"
format = "den-dash/pack@0"
id = "to-do"
name = "To-do lists"
version = "0.1.0"
description = "A bound chores list to bring chores in from."
license = "Apache-2.0"

[[integrations]]
id = "lists"
name = "To-do lists"
provides = ["tasks"]
source = "static"
data = "data/lists.toml"
dates_from = "2026-12-05"
"#;

const TODO_DATA: &str = r#"
[tasks]
lists = [
  { id = "chores", name = "Chores", items = [
    { id = "c1", text = "Feed the cat", assignee = "juniper", due = "2026-12-03" },
    { id = "c2", text = "Water the plants", assignee = "pip" },
    { id = "c3", text = "Wash the car", done = true },
  ] },
]
"#;

/// The app with the to-do pack installed under `packs` and the household's tasks bound to it (as
/// `sample-tasks`, in place of the sample's lists).
fn app_with_todo_list(s: Store, packs: &std::path::Path) -> (Arc<web::AppState>, Router) {
    let commit = "0".repeat(40);
    let dir = den_dash::pack::install_dir(packs, "to-do", &commit);
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("den-pack.toml"), TODO_PACK).unwrap();
    std::fs::write(dir.join("data/lists.toml"), TODO_DATA).unwrap();
    s.record_pack(
        "to-do",
        "To-do lists",
        "0.1.0",
        "https://git.example/to-do.git",
        &commit,
        "{}",
        "test",
    )
    .unwrap();
    s.save_binding(
        &Binding {
            id: "sample-tasks".into(),
            capability: den_dash::capability::Capability::Tasks,
            provider: "to-do/lists".into(),
            label: "To-do lists".into(),
            settings: Default::default(),
            is_default: true,
            secret_keys: vec![],
        },
        "test",
    )
    .unwrap();
    s.add_admin_session(ADMIN, 3600).unwrap();
    let st = web::AppState::with_executor(s, None, Some(packs.to_path_buf()), Box::new(Nothing));
    assert!(
        st.registry().unwrap().integration("to-do/lists").is_some(),
        "the to-do pack loads"
    );
    (st.clone(), web::router(st))
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

async fn send(app: &Router, req: Request<Body>) -> Res {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn get(uri: &str, signed_in: bool) -> Request<Body> {
    let mut r = Request::get(uri).header(header::HOST, "den.example");
    if signed_in {
        r = r.header(header::COOKIE, format!("dd_admin={ADMIN}"));
    }
    r.body(Body::empty()).unwrap()
}

fn form(uri: &str, body: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::ORIGIN, "http://den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Every event in the log, as JSON text (the ledger's cursor is set back to the start).
fn log(s: &Store) -> Vec<den_dash::store::ledger::Event> {
    s.set_ledger_cursor(0).unwrap();
    s.ledger_events(100_000).unwrap()
}

/// No event's detail, and no logged reason or error, carries a chore's or a person's name (as
/// written: ids, like a person's `pip` or a chore's `zanzibar-polish`, may be there).
fn assert_log_has_no_names(s: &Store, names: &[&str]) {
    for e in log(s) {
        let d = e.detail.to_string();
        for n in names {
            assert!(!d.contains(n), "{}: {d}", e.action);
        }
    }
}

fn scan(s: &Store) -> usize {
    let ints = den_dash::integration_host::Integrations::inert();
    den_dash::ledger::scan(s, &Registry::builtin_only(), &ints).unwrap()
}

fn waiting_coins(s: &Store) -> Vec<den_dash::store::Proposal> {
    s.waiting_proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.intent == "ledger.post")
        .collect()
}

#[tokio::test]
async fn the_chores_page_is_the_signed_in_admin_s() {
    let (_, app) = app(store());
    let r = send(&app, get("/settings/chores", false)).await;
    assert!(r.status.is_redirection(), "{}", r.status);
    assert_eq!(r.headers[header::LOCATION], "/admin");
    // A change without the session, or from another site, is refused.
    let r = send(
        &app,
        Request::post("/settings/chores")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("name=X&repeats=daily"))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let mut cross = form("/settings/chores", "name=X&repeats=daily");
    cross
        .headers_mut()
        .insert(header::ORIGIN, "http://elsewhere.example".parse().unwrap());
    assert_eq!(send(&app, cross).await.status, StatusCode::FORBIDDEN);
    for uri in [
        "/settings/chores/dishes/remove",
        "/settings/chores/bring-in?from=sample-tasks/chores",
    ] {
        assert!(send(&app, get(uri, false)).await.status.is_redirection());
    }

    let r = send(&app, get("/settings/chores", true)).await;
    assert_eq!(r.status, StatusCode::OK);
    for want in [
        "Dishes",
        "turns: Juniper, then Pip",
        "Tidy the shelf",
        "2 ledger/coins",
        "Water the plants",
        "To do today.",
        "Juniper&#39;s day; 0 in a row.",
    ] {
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    // Linked from Settings.
    let r = send(&app, get("/settings", true)).await;
    assert!(r.body.contains("href=\"/settings/chores\""), "{}", r.body);
}

#[tokio::test]
async fn chores_are_added_changed_paused_and_removed_through_the_forms() {
    let (st, app) = app(store());
    let day = today(&st.store);
    let add = format!(
        "name={}&repeats=weekly&tue=1&fri=1&by=18%3A30&who=person%3Ajuniper&coins=6&unit=ledger%2Fcoins&day={day}",
        enc(ODD)
    );
    let r = send(&app, form("/settings/chores", &add)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let c = st.store.chore(ODD_ID).unwrap().expect("added");
    assert_eq!(c.name, ODD);
    assert_eq!(c.repeats_text(), "weekly: tue, fri");
    assert_eq!(c.by.as_deref(), Some("18:30"));
    assert_eq!(c.assignee.as_deref(), Some("juniper"));
    assert_eq!(c.coins.as_ref().map(|k| k.amount), Some(6));

    // Changed: every day, turns among Pip then Juniper (by name, any case), no time, no coins.
    let change = format!(
        "name={}&repeats=daily&by=&who=turns&turns=pip%2C+JUNIPER&coins=&unit=ledger%2Fcoins",
        enc(ODD)
    );
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}"), &change)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let c = st.store.chore(ODD_ID).unwrap().unwrap();
    assert_eq!(c.repeats, Repeats::Daily);
    assert!(c.days.is_empty());
    assert_eq!(c.by, None);
    assert_eq!(c.turns, ["pip", "juniper"]);
    assert_eq!(c.assignee, None);
    assert_eq!(c.coins, None);

    // Paused and resumed.
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}/pause"), "")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(st.store.chore(ODD_ID).unwrap().unwrap().paused);
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}/resume"), "")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(!st.store.chore(ODD_ID).unwrap().unwrap().paused);

    // Removing asks first, then removes.
    let r = send(
        &app,
        get(&format!("/settings/chores/{ODD_ID}/remove"), true),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body.contains(ODD) && r.body.contains("go with it"),
        "{}",
        r.body
    );
    assert!(st.store.chore(ODD_ID).unwrap().is_some(), "not yet");
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}/remove"), "")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(st.store.chore(ODD_ID).unwrap().is_none());
    // Removing it again: refused calmly.
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}/remove"), "")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Logged by the admin, with ids and numbers only.
    let events = log(&st.store);
    let mine: Vec<_> = events.iter().filter(|e| e.subject == ODD_ID).collect();
    let actions: Vec<&str> = mine.iter().map(|e| e.action.as_str()).collect();
    assert_eq!(
        actions,
        [
            "chores.added",
            "chores.changed",
            "chores.changed",
            "chores.changed",
            "chores.removed"
        ]
    );
    assert!(mine.iter().all(|e| e.actor == "admin"));
    assert_eq!(
        mine[1].detail,
        json!({ "repeats": "daily", "days": [], "by": null, "coins": null, "unit": null,
            "turns": ["pip", "juniper"] })
    );
    assert_log_has_no_names(&st.store, &[ODD, "Juniper", "Pip"]);
    let _ = day;
}

#[tokio::test]
async fn an_order_change_on_the_page_applies_from_tomorrow_and_a_swap_that_day_only() {
    let (st, app) = app(store());
    let day = today(&st.store);
    let tomorrow = day.tomorrow().unwrap();
    // Today is Juniper's (the first day), tomorrow Pip's.
    assert_eq!(
        st.store.chore_person("dishes", day).unwrap().as_deref(),
        Some("juniper")
    );
    let _ = st.store.chore_days(day).unwrap();
    let r = send(
        &app,
        form(
            "/settings/chores/dishes",
            "name=Dishes&repeats=daily&who=turns&turns=Rowan%2C+Juniper%2C+Pip",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let ahead = st.store.chore_ahead("dishes", day).unwrap();
    let who: Vec<(Date, String)> = ahead
        .into_iter()
        .take(3)
        .map(|(d, p)| (d, p.unwrap()))
        .collect();
    assert_eq!(
        who[0],
        (day, "juniper".to_string()),
        "today keeps who it had"
    );
    assert_eq!(
        who[1],
        (tomorrow, "rowan".to_string()),
        "the new order from tomorrow"
    );

    // The same order again changes nothing (and logs nothing).
    let before = log(&st.store).len();
    let r = send(
        &app,
        form(
            "/settings/chores/dishes",
            "name=Dishes&repeats=daily&who=turns&turns=rowan%2C+juniper%2C+pip",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(log(&st.store).len(), before);

    // Swap tomorrow to Pip: that day only.
    let r = send(
        &app,
        form(
            "/settings/chores/dishes/swap",
            &format!("day={tomorrow}&person=pip"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let ahead = st.store.chore_ahead("dishes", day).unwrap();
    assert_eq!(ahead[1], (tomorrow, Some("pip".to_string())));
    assert_eq!(ahead[2].1.as_deref(), Some("juniper"));
    let e = log(&st.store)
        .into_iter()
        .rev()
        .find(|e| e.action == "chores.turn_swapped")
        .unwrap();
    assert_eq!(e.subject, "dishes");
    assert_eq!(
        e.detail,
        json!({ "day": tomorrow.to_string(), "person": "pip" })
    );
    // A day gone by can't be swapped; the page says why.
    let r = send(
        &app,
        form(
            "/settings/chores/dishes/swap",
            &format!("day={}&person=pip", day.yesterday().unwrap()),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("is over"), "{}", r.body);
}

#[tokio::test]
async fn coins_are_in_a_unit_the_ledger_declares() {
    let (st, app) = app(store());
    let r = send(&app, get("/settings/chores", true)).await;
    let units: Vec<String> = Registry::builtin_only()
        .ledger_units()
        .into_iter()
        .map(|(u, _)| u)
        .collect();
    assert!(!units.is_empty());
    for u in &units {
        assert!(
            r.body.contains(&format!("<option value=\"{u}\"")),
            "{u}: {}",
            r.body
        );
    }
    let r = send(
        &app,
        form(
            "/settings/chores",
            &format!("name={}&repeats=daily&coins=5&unit=ledger%2Fgems", enc(ODD)),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body
            .contains("isn&#39;t one the household&#39;s ledger declares"),
        "{}",
        r.body
    );
    assert!(st.store.chore(ODD_ID).unwrap().is_none());
    // Out of range or not a number: refused too.
    for coins in ["0", "-3", "1000001", "lots"] {
        let r = send(
            &app,
            form(
                "/settings/chores",
                &format!(
                    "name={}&repeats=daily&coins={coins}&unit=ledger%2Fcoins",
                    enc(ODD)
                ),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{coins}");
    }
    assert!(st.store.chore(ODD_ID).unwrap().is_none());
}

#[tokio::test]
async fn naming_who_did_it_gives_that_person_the_coins_and_the_pack_doesn_t_pay_too() {
    let (st, app) = app(store());
    let day = today(&st.store);
    // Tidy the shelf: coins and nobody. Pip did it.
    let r = send(&app, form("/settings/chores/tidy/done-by", "person=pip")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Marked done by Pip"), "{}", r.body);
    let d = st.store.chore_day("tidy", day).unwrap().unwrap();
    assert_eq!(d.state, DayState::Done);
    assert_eq!(d.done_by.as_deref(), Some("person:pip"));
    assert_eq!(scan(&st.store), 1, "the chore's own coins only");
    let w = waiting_coins(&st.store);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].params["person"], "pip");
    assert_eq!(w[0].params["amount"], 2);
    assert_eq!(w[0].params["rule"], "den-dash/chore-coins");
    assert_eq!(w[0].params["memo"], "Chore: Tidy the shelf");

    // Water the plants is Juniper's; Ada ticks it off on her behalf, then the adult says Rowan
    // did it: Juniper's waiting coins are withdrawn and Rowan's proposed.
    let item = format!("chore-water-plants-{day}");
    let o = intent::request(
        &st.store,
        &Registry::builtin_only(),
        &Nothing,
        intent::Request {
            actor: &Actor::Person("ada".into()),
            intent: "tasks.complete_item",
            binding: None,
            params: json!({ "list": "chores", "item": item })
                .as_object()
                .unwrap()
                .clone(),
        },
    )
    .unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(scan(&st.store), 1);
    let juniper = waiting_coins(&st.store)
        .into_iter()
        .find(|p| p.params["person"] == "juniper")
        .expect("Juniper's, for the tick");
    let r = send(
        &app,
        form("/settings/chores/water-plants/done-by", "person=rowan"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("withdrawn"), "{}", r.body);
    assert_eq!(scan(&st.store), 1);
    let w = waiting_coins(&st.store);
    assert!(w.iter().all(|p| p.id != juniper.id), "Juniper's withdrawn");
    let rowan: Vec<_> = w.iter().filter(|p| p.params["person"] == "rowan").collect();
    assert_eq!(rowan.len(), 1, "{w:?}");
    assert_eq!(rowan[0].params["amount"], 3);
    assert_eq!(
        st.store
            .chore_day("water-plants", day)
            .unwrap()
            .unwrap()
            .done_by
            .as_deref(),
        Some("person:rowan")
    );

    // Once an adult has approved a day's coins, naming someone else is refused.
    let o = intent::decide(
        &st.store,
        &Registry::builtin_only(),
        &Nothing,
        &Actor::Admin,
        &rowan[0].id,
        true,
    )
    .unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let r = send(
        &app,
        form("/settings/chores/water-plants/done-by", "person=pip"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("approved already"), "{}", r.body);
    // Someone who isn't one of the people (or is an agent): refused, without repeating it.
    for who in ["nobody", "house-helper", "日本語"] {
        let r = send(
            &app,
            form(
                "/settings/chores/tidy/done-by",
                &format!("person={}", enc(who)),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{who}");
        assert!(r.body.contains("household&#39;s people"), "{}", r.body);
    }

    // Logged as chores.done_by with ids and a date; no names.
    let e = log(&st.store)
        .into_iter()
        .find(|e| e.action == "chores.done_by" && e.subject == "tidy")
        .unwrap();
    assert_eq!(
        e.detail,
        json!({ "day": day.to_string(), "item": format!("chore-tidy-{day}"), "person": "pip" })
    );
    assert_log_has_no_names(&st.store, &["Tidy the shelf", "Water the plants", "Rowan"]);
}

#[tokio::test]
async fn chores_are_brought_in_from_a_bound_list_after_a_preview() {
    let packs = tempfile::tempdir().unwrap();
    let (st, app) = app_with_todo_list(store(), packs.path());
    let day = today(&st.store);
    let r = send(&app, get("/settings/chores", true)).await;
    assert!(
        r.body.contains("value=\"sample-tasks/chores\""),
        "{}",
        r.body
    );
    let before = st.store.chores().unwrap().len();

    // The preview: how many, and which; nothing added yet.
    let r = send(
        &app,
        get("/settings/chores/bring-in?from=sample-tasks%2Fchores", true),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for want in [
        "this adds <strong>2</strong> chores",
        "Feed the cat",
        "Water the plants",
        "Juniper",
        "Pip",
        "duplicates",
    ] {
        assert!(r.body.contains(want), "{want}: {}", r.body);
    }
    // Den Dash's own "Water the plants" (the sample's, and this test's) shares a name: the preview
    // says so.
    assert!(r.body.contains("kept already"), "{}", r.body);
    assert_eq!(st.store.chores().unwrap().len(), before);

    let r = send(
        &app,
        form("/settings/chores/bring-in", "from=sample-tasks%2Fchores"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Brought in 2 chores"), "{}", r.body);
    let all = st.store.chores().unwrap();
    assert_eq!(all.len(), before + 2);
    let new = &all[before..];
    assert_eq!(new[0].name, "Feed the cat");
    assert_eq!(new[0].repeats, Repeats::Once);
    assert_eq!(new[0].assignee.as_deref(), Some("juniper"));
    assert!(
        new[0].since <= day,
        "its due day, moved with the sample's dates"
    );
    assert_eq!(new[1].name, "Water the plants");
    assert_eq!(new[1].assignee.as_deref(), Some("pip"));
    assert_eq!(new[1].since, day, "no due day: today");
    assert!(new.iter().all(|c| c.coins.is_none() && c.turns.is_empty()));

    // Nothing in the list changed: still both open, the same items.
    let r = send(
        &app,
        get("/settings/chores/bring-in?from=sample-tasks%2Fchores", true),
    )
    .await;
    assert!(
        r.body.contains("this adds <strong>2</strong> chores"),
        "{}",
        r.body
    );
    let e = log(&st.store)
        .into_iter()
        .find(|e| e.action == "chores.brought_in")
        .unwrap();
    assert_eq!(e.subject, "sample-tasks");
    assert_eq!(e.detail, json!({ "count": 2 }));
    assert_log_has_no_names(&st.store, &["Feed the cat", "Water the plants"]);

    // A list that isn't there, or isn't bound: refused calmly.
    for from in ["sample-tasks%2Fnope", "nothing%2Fchores", "no-slash"] {
        let r = send(
            &app,
            form("/settings/chores/bring-in", &format!("from={from}")),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{from}: {}", r.body);
    }
    assert_eq!(st.store.chores().unwrap().len(), before + 2);
}

// --- the chores.* intents -------------------------------------------------------------------

async fn rpc(app: &Router, token: &str, method: &str, params: Value) -> Value {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let r = send(
        app,
        Request::post("/mcp")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(msg.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    serde_json::from_str::<Value>(&r.body).unwrap()["result"].clone()
}

async fn call(app: &Router, token: &str, tool: &str, args: Value) -> Value {
    rpc(
        app,
        token,
        "tools/call",
        json!({ "name": tool, "arguments": args }),
    )
    .await["structuredContent"]
        .clone()
}

/// An agent token for the house helper.
async fn agent(app: &Router) -> String {
    let r = send(
        app,
        form(
            "/settings/agents/tokens",
            "person=house-helper&label=kitchen+assistant",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let start = r.body.find("dd_agent_").expect("the token is shown once");
    r.body[start..start + "dd_agent_".len() + 64].to_string()
}

async fn confirm(app: &Router, proposal: &Value) {
    let id = proposal["proposal"].as_str().expect("a proposal");
    let r = send(app, form(&format!("/settings/proposals/{id}/confirm"), "")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
}

#[tokio::test]
async fn an_agent_s_chores_intents_are_proposals_an_adult_confirms() {
    let (st, app) = app(store());
    let token = agent(&app).await;
    // Not granted: not offered, and refused.
    let tools = rpc(&app, &token, "tools/list", json!({})).await;
    assert!(
        !tools.to_string().contains("chores_add"),
        "not offered without the grant"
    );
    let r = call(
        &app,
        &token,
        "chores_add",
        json!({ "name": ODD, "repeats": "daily" }),
    )
    .await;
    assert_eq!(r["status"], "denied", "{r}");
    assert_eq!(r["reason"], "not granted", "{r}");

    st.store
        .set_grants("person:house-helper", &["chores.*".into()], "test")
        .unwrap();
    let tools = rpc(&app, &token, "tools/list", json!({})).await;
    for name in [
        "chores_add",
        "chores_change",
        "chores_remove",
        "chores_swap_turn",
    ] {
        let t = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} offered"));
        assert_eq!(t["_meta"]["den-dash/sensitive"], true, "{name}");
        let d = t["description"].as_str().unwrap();
        assert!(d.contains("this only proposes it"), "{name}: {d}");
        assert!(t["inputSchema"]["properties"].get("binding").is_none());
    }

    // Proposed, not carried out.
    let p = call(
        &app,
        &token,
        "chores_add",
        json!({ "name": ODD, "repeats": "weekly", "days": "tue, fri", "by": "18:00",
            "person": "juniper", "coins": 4 }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    assert!(st.store.chore(ODD_ID).unwrap().is_none());
    // An adult confirms it: carried out by the core, as that adult.
    confirm(&app, &p).await;
    let c = st.store.chore(ODD_ID).unwrap().expect("added on confirm");
    assert_eq!(c.repeats_text(), "weekly: tue, fri");
    assert_eq!(c.assignee.as_deref(), Some("juniper"));
    let k = c.coins.unwrap();
    assert_eq!((k.amount, k.unit.as_str()), (4, "ledger/coins"));

    // A change, a swap and a removal, each proposed and then confirmed.
    let p = call(
        &app,
        &token,
        "chores_change",
        json!({ "chore": ODD_ID, "turns": "pip, juniper", "clear": "by, coins" }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().by.as_deref(),
        Some("18:00")
    );
    confirm(&app, &p).await;
    let c = st.store.chore(ODD_ID).unwrap().unwrap();
    assert_eq!(c.turns, ["pip", "juniper"]);
    assert_eq!((c.by, c.coins), (None, None));

    let day = today(&st.store);
    let p = call(
        &app,
        &token,
        "chores_swap_turn",
        json!({ "chore": "dishes", "day": day.to_string(), "person": "rowan" }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    confirm(&app, &p).await;
    assert_eq!(
        st.store.chore_person("dishes", day).unwrap().as_deref(),
        Some("rowan")
    );

    let p = call(&app, &token, "chores_remove", json!({ "chore": ODD_ID })).await;
    assert_eq!(p["status"], "proposed", "{p}");
    assert!(st.store.chore(ODD_ID).unwrap().is_some());
    confirm(&app, &p).await;
    assert!(st.store.chore(ODD_ID).unwrap().is_none());

    // The log: each carried out by the confirming admin, with ids and numbers only.
    let events = log(&st.store);
    let ran: Vec<&str> = events
        .iter()
        .filter(|e| e.action == "intent.executed" && e.subject.starts_with("chores."))
        .map(|e| e.subject.as_str())
        .collect();
    assert_eq!(
        ran,
        [
            "chores.add",
            "chores.change",
            "chores.swap_turn",
            "chores.remove"
        ]
    );
    let add = events
        .iter()
        .find(|e| e.action == "intent.executed" && e.subject == "chores.add")
        .unwrap();
    assert_eq!(add.actor, "admin");
    // Its required ids (optional ones aren't logged, as for every intent); never the name.
    assert_eq!(add.detail["params"], json!({ "repeats": "weekly" }));
    assert_log_has_no_names(&st.store, &[ODD, "Juniper", "Rowan"]);
}

/// A chore added now starts today or later (#203 n1): a first day gone by would record every day
/// since as missed, up to a year of them for a repeating chore. Settings and `chores.add` refuse
/// it, for a once chore too, in fixed words; today and days ahead are fine.
#[tokio::test]
async fn a_chore_added_now_starts_today_or_later() {
    let (st, app) = app(store());
    let day = today(&st.store);
    let yesterday = day.yesterday().unwrap();
    let long_ago = day.checked_sub(jiff::Span::new().days(300)).unwrap();
    let before = st.store.chores().unwrap().len();

    // The page's first-day field starts at today.
    let page = send(&app, get("/settings/chores", true)).await;
    assert!(
        page.body.contains(&format!("min=\"{day}\"")),
        "{}",
        page.body
    );
    for (repeats, past) in [
        ("daily", long_ago),
        ("weekdays", yesterday),
        ("once", yesterday),
    ] {
        let r = send(
            &app,
            form(
                "/settings/chores",
                &format!("name={}&repeats={repeats}&who=&day={past}", enc(ODD)),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{repeats}: {}", r.body);
        assert!(r.body.contains("today or later"), "{}", r.body);
    }
    assert_eq!(st.store.chores().unwrap().len(), before);
    assert!(st.store.chore(ODD_ID).unwrap().is_none());
    // Nothing missed was recorded for a chore that wasn't added.
    assert!(!log(&st.store).iter().any(|e| e.action == "chores.missed"));

    // Today and a day ahead are fine.
    for (n, d) in [(1, day), (2, day.tomorrow().unwrap())] {
        let r = send(
            &app,
            form(
                "/settings/chores",
                &format!("name=Chore+{n}&repeats=daily&who=&day={d}"),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{d}: {}", r.body);
    }
    assert_eq!(st.store.chores().unwrap().len(), before + 2);

    // chores.add: refused before it is even proposed, in fixed words.
    st.store
        .set_grants("person:house-helper", &["chores.*".into()], "test")
        .unwrap();
    let token = agent(&app).await;
    for (repeats, past) in [("daily", long_ago), ("once", yesterday)] {
        let r = call(
            &app,
            &token,
            "chores_add",
            json!({ "name": ODD, "repeats": repeats, "day": past.to_string() }),
        )
        .await;
        assert_eq!(r["status"], "denied", "{r}");
        let reason = r["reason"].as_str().unwrap();
        assert!(reason.contains("first day is today or later"), "{reason}");
        assert!(!reason.to_lowercase().contains("zanzibar"), "{reason}");
    }
    assert!(st.store.waiting_proposals().unwrap().is_empty());
    let r = call(
        &app,
        &token,
        "chores_add",
        json!({ "name": ODD, "repeats": "daily", "day": day.to_string() }),
    )
    .await;
    assert_eq!(r["status"], "proposed", "{r}");
    assert_log_has_no_names(&st.store, &[ODD]);
}

#[tokio::test]
async fn bad_chores_requests_are_refused_in_fixed_words() {
    let (st, app) = app(store());
    st.store
        .set_grants("person:house-helper", &["chores.*".into()], "test")
        .unwrap();
    let token = agent(&app).await;
    for (tool, args, want) in [
        (
            "chores_add",
            json!({ "name": ODD, "repeats": ODD }),
            "repeats is",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "weekly" }),
            "needs its days",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "days": ODD }),
            "days are",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "by": ODD }),
            "HH:MM",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "person": "zanzibar" }),
            "household's people",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "turns": "pip, zanzibar" }),
            "household's people",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "turns": "pip" }),
            "2 to",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "person": "pip", "turns": "pip, juniper" }),
            "not both",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "coins": 3, "unit": "ledger/zanzibar" }),
            "declares",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "coins": -3 }),
            "whole number",
        ),
        (
            "chores_add",
            json!({ "name": "é".repeat(201), "repeats": "daily" }),
            "1 to 200",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "once", "day": "2026-12-18T10:00" }),
            "day is a day",
        ),
        (
            "chores_change",
            json!({ "chore": "zanzibar" }),
            "no such chore",
        ),
        (
            "chores_change",
            json!({ "chore": "tidy", "clear": ODD }),
            "clear takes",
        ),
        (
            "chores_change",
            json!({ "chore": "tidy", "paused": ODD }),
            "paused is",
        ),
        (
            "chores_swap_turn",
            json!({ "chore": "tidy", "day": "2026-12-18", "person": "zanzibar" }),
            "household's people",
        ),
        ("chores_remove", json!({ "chore": ODD }), "no such chore"),
    ] {
        let r = call(&app, &token, tool, args.clone()).await;
        assert_eq!(r["status"], "denied", "{tool} {args}: {r}");
        let reason = r["reason"].as_str().unwrap();
        assert!(reason.contains(want), "{tool} {args}: {reason}");
        assert!(!reason.to_lowercase().contains("zanzibar"), "{reason}");
    }
    assert!(st.store.waiting_proposals().unwrap().is_empty());

    // A proposal that no longer holds when confirmed fails, in fixed words too.
    let p = call(
        &app,
        &token,
        "chores_change",
        json!({ "chore": "tidy", "name": ODD }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    st.store.remove_chore("tidy", "test").unwrap();
    confirm(&app, &p).await;
    let failed = log(&st.store)
        .into_iter()
        .rev()
        .find(|e| e.action == "intent.failed" && e.subject == "chores.change")
        .expect("the failure is logged");
    assert!(
        failed.detail["detail"]
            .as_str()
            .unwrap()
            .contains("no such chore"),
        "{}",
        failed.detail
    );
    assert_log_has_no_names(&st.store, &[ODD, "Tidy the shelf"]);
}

#[test]
fn the_store_s_messages_name_no_chore_or_person() {
    let s = store();
    let day = today(&s);
    let new = |repeats, days: &'static [jiff::civil::Weekday], by, assignee| NewChore {
        id: None,
        name: ODD,
        repeats,
        days,
        by,
        assignee,
        turns: &[],
        coins: None,
        paused: false,
        since: day,
    };
    for c in [
        new(Repeats::Weekly, &[], None, None),
        new(Repeats::Daily, &[jiff::civil::Weekday::Monday], None, None),
        new(Repeats::Daily, &[], Some("zanzibar"), None),
        new(Repeats::Daily, &[], None, Some("zanzibar")),
    ] {
        let e = s.add_chore(&c, "test").unwrap_err().to_string();
        assert!(!e.to_lowercase().contains("zanzibar"), "{e}");
    }
}

#[tokio::test]
async fn text_that_isn_t_ascii_never_panics() {
    let (st, app) = app(store());
    let wide = "日本語".repeat(70);
    let odd = [
        "日本語",
        "é",
        "１８:００",
        "ü8:0é",
        "２０２６-１２-１８",
        "2026-12-1é",
        wide.as_str(),
        "\u{202e}x",
    ];
    for v in odd {
        let e = enc(v);
        for body in [
            format!("name={e}&repeats=daily"),
            format!("name=X&repeats={e}"),
            format!("name=X&repeats=daily&by={e}"),
            format!("name=X&repeats=daily&who=turns&turns={e}%2C{e}"),
            format!("name=X&repeats=daily&who=person%3A{e}"),
            format!("name=X&repeats=daily&coins={e}&unit={e}"),
            format!("name=X&repeats=once&day={e}"),
            format!("name=X&repeats=monthly&day_of_month={e}"),
            format!("name=X&repeats={e}&day_of_month={e}"),
        ] {
            let r = send(&app, form("/settings/chores", &body)).await;
            assert!(
                r.status == StatusCode::SEE_OTHER || r.status == StatusCode::BAD_REQUEST,
                "{body}: {}",
                r.status
            );
        }
        for uri in [
            "/settings/chores/dishes/swap".to_string(),
            format!("/settings/chores/{e}/done-by"),
        ] {
            let r = send(&app, form(&uri, &format!("day={e}&person={e}"))).await;
            assert!(r.status.is_client_error(), "{uri}: {}", r.status);
        }
        let r = send(
            &app,
            get(&format!("/settings/chores/bring-in?from={e}"), true),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        for (intent, params) in [
            (
                "chores.add",
                json!({ "name": v, "repeats": v, "days": v, "by": v, "turns": v }),
            ),
            (
                "chores.add",
                json!({ "name": v, "repeats": "daily", "by": v }),
            ),
            (
                "chores.add",
                json!({ "name": v, "repeats": "monthly", "day_of_month": v }),
            ),
            (
                "chores.change",
                json!({ "chore": "dishes", "day_of_month": v }),
            ),
            ("chores.change", json!({ "chore": v, "name": v })),
            (
                "chores.change",
                json!({ "chore": "dishes", "days": v, "clear": v, "paused": v }),
            ),
            (
                "chores.swap_turn",
                json!({ "chore": "dishes", "day": "2026-12-18", "person": v }),
            ),
        ] {
            let _ = intent::request(
                &st.store,
                &Registry::builtin_only(),
                &Nothing,
                intent::Request {
                    actor: &Actor::Person("ada".into()),
                    intent,
                    binding: None,
                    params: params.as_object().unwrap().clone(),
                },
            )
            .unwrap();
        }
    }
    // A name of 200 characters that aren't ASCII is a name like any other.
    let long = "é".repeat(200);
    let r = send(
        &app,
        form(
            "/settings/chores",
            &format!("name={}&repeats=daily", enc(&long)),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(st.store.chores().unwrap().iter().any(|c| c.name == long));
    // The page still renders with whatever was added.
    assert_eq!(
        send(&app, get("/settings/chores", true)).await.status,
        StatusCode::OK
    );
}

// --- monthly chores (D57) -----------------------------------------------------------------------

#[tokio::test]
async fn monthly_chores_are_added_and_changed_through_the_form() {
    let (st, app) = app(store());
    // The form offers monthly, with a day of the month from 1st to 31st or the last day.
    let page = send(&app, get("/settings/chores", true)).await.body;
    assert!(page.contains("<option value=\"monthly\""), "{page}");
    assert!(page.contains("name=\"day_of_month\""));
    assert!(page.contains("<option value=\"31\">31st</option>"));
    assert!(page.contains("<option value=\"last\">last day</option>"));
    assert!(page.contains("falls on that month's last day"));

    let add = format!(
        "name={}&repeats=monthly&day_of_month=31&who=person%3Ajuniper",
        enc(ODD)
    );
    let r = send(&app, form("/settings/chores", &add)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let c = st.store.chore(ODD_ID).unwrap().expect("added");
    assert_eq!(c.repeats, Repeats::Monthly(MonthDay::Day(31)));
    assert_eq!(c.repeats_text(), "monthly: 31");
    let page = send(&app, get("/settings/chores", true)).await.body;
    assert!(page.contains("monthly: 31st"), "{page}");
    // Its form shows its day chosen.
    assert!(page.contains("<option value=\"31\" selected>31st</option>"));

    // Changed to the month's last day, then to the 15th.
    let change = format!(
        "name={}&repeats=monthly&day_of_month=last&who=person%3Ajuniper",
        enc(ODD)
    );
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}"), &change)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let c = st.store.chore(ODD_ID).unwrap().unwrap();
    assert_eq!(c.repeats, Repeats::Monthly(MonthDay::Last));
    let page = send(&app, get("/settings/chores", true)).await.body;
    assert!(page.contains("monthly: last day"), "{page}");
    let change = format!(
        "name={}&repeats=monthly&day_of_month=15&who=person%3Ajuniper",
        enc(ODD)
    );
    send(&app, form(&format!("/settings/chores/{ODD_ID}"), &change)).await;
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().repeats,
        Repeats::Monthly(MonthDay::Day(15))
    );
    // Another repeat ignores the day the form always sends.
    let change = format!(
        "name={}&repeats=daily&day_of_month=15&who=person%3Ajuniper",
        enc(ODD)
    );
    let r = send(&app, form(&format!("/settings/chores/{ODD_ID}"), &change)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().repeats,
        Repeats::Daily
    );

    // A day that isn't one is refused in fixed words, without the text.
    for (day, want) in [
        ("0", "1 to 31, or last"),
        ("32", "1 to 31, or last"),
        ("first", "1 to 31, or last"),
        ("15.5", "1 to 31, or last"),
        ("quixotic", "1 to 31, or last"),
        ("", "needs its day of the month"),
    ] {
        let body = format!("name=X&repeats=monthly&day_of_month={}", enc(day));
        let r = send(&app, form("/settings/chores", &body)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{day:?}");
        assert!(r.body.contains(want), "{day:?}: {}", r.body);
        assert!(!r.body.contains("quixotic"), "{}", r.body);
    }
    let r = send(&app, form("/settings/chores", "name=X&repeats=monthly")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("needs its day of the month"), "{}", r.body);

    // Logged with ids and numbers: the day, or "last".
    let changed: Vec<Value> = log(&st.store)
        .into_iter()
        .filter(|e| e.action == "chores.changed" && e.subject == ODD_ID)
        .map(|e| e.detail)
        .collect();
    assert_eq!(changed[0]["repeats"], "monthly");
    assert_eq!(changed[0]["day_of_month"], "last");
    assert_eq!(changed[1]["day_of_month"], "15");
    assert_log_has_no_names(&st.store, &[ODD, "Juniper"]);
}

#[tokio::test]
async fn an_agent_s_monthly_chore_is_checked_before_it_is_proposed() {
    let (st, app) = app(store());
    st.store
        .set_grants("person:house-helper", &["chores.*".into()], "test")
        .unwrap();
    let token = agent(&app).await;
    // The tool says what the day of the month is.
    let tools = rpc(&app, &token, "tools/list", json!({})).await;
    let add = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "chores_add")
        .unwrap();
    let p = &add["inputSchema"]["properties"]["day_of_month"];
    assert!(
        p["description"]
            .as_str()
            .unwrap()
            .contains("falls on that month's last day"),
        "{p}"
    );
    assert_eq!(p["oneOf"][0]["maximum"], 31, "{p}");

    // Added on the 31st (a number), then changed to the last day (text), then to the 10th with
    // the day alone.
    let p = call(
        &app,
        &token,
        "chores_add",
        json!({ "name": ODD, "repeats": "monthly", "day_of_month": 31, "person": "juniper" }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    confirm(&app, &p).await;
    let c = st.store.chore(ODD_ID).unwrap().expect("added on confirm");
    assert_eq!(c.repeats, Repeats::Monthly(MonthDay::Day(31)));
    let p = call(
        &app,
        &token,
        "chores_change",
        json!({ "chore": ODD_ID, "repeats": "monthly", "day_of_month": "last" }),
    )
    .await;
    confirm(&app, &p).await;
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().repeats,
        Repeats::Monthly(MonthDay::Last)
    );
    let p = call(
        &app,
        &token,
        "chores_change",
        json!({ "chore": ODD_ID, "day_of_month": 10 }),
    )
    .await;
    confirm(&app, &p).await;
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().repeats,
        Repeats::Monthly(MonthDay::Day(10))
    );
    // Monthly again without a day keeps its day; a read says it.
    let p = call(
        &app,
        &token,
        "chores_change",
        json!({ "chore": ODD_ID, "repeats": "monthly", "name": ODD }),
    )
    .await;
    assert_eq!(p["status"], "proposed", "{p}");
    confirm(&app, &p).await;
    assert_eq!(
        st.store.chore(ODD_ID).unwrap().unwrap().repeats_text(),
        "monthly: 10"
    );

    // Refused before proposing, in fixed words, never echoing what was given.
    for (tool, args, want) in [
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly" }),
            "needs its day of the month",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": 0 }),
            "1 to 31, or last",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": 32 }),
            "1 to 31, or last",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": 15.5 }),
            "1 to 31, or last",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": "first" }),
            "1 to 31, or last",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": "quixotic" }),
            "1 to 31, or last",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "daily", "day_of_month": 15 }),
            "only a monthly chore",
        ),
        (
            "chores_add",
            json!({ "name": ODD, "repeats": "monthly", "day_of_month": 15, "days": "tue" }),
            "only a weekly chore has days",
        ),
        (
            "chores_change",
            json!({ "chore": "tidy", "repeats": "monthly" }),
            "needs its day of the month",
        ),
        (
            "chores_change",
            json!({ "chore": "tidy", "repeats": "weekly", "days": "tue", "day_of_month": 3 }),
            "only a monthly chore",
        ),
    ] {
        let r = call(&app, &token, tool, args.clone()).await;
        assert_eq!(r["status"], "denied", "{tool} {args}: {r}");
        let reason = r["reason"].as_str().unwrap();
        assert!(reason.contains(want), "{tool} {args}: {reason}");
        assert!(!reason.to_lowercase().contains("zanzibar"), "{reason}");
        assert!(!reason.contains("quixotic"), "{reason}");
        assert!(!reason.contains("first"), "{reason}");
    }
    assert!(st.store.waiting_proposals().unwrap().is_empty());
    assert_log_has_no_names(&st.store, &[ODD, "Juniper", "quixotic"]);
}

#[test]
fn a_household_file_s_monthly_chores_are_checked() {
    let with = |extra: &str| {
        format!(
            "{}\n[[chores]]\nid = \"rent\"\nname = \"Rent\"\nrepeats = \"monthly\"\n{extra}\n",
            samples::SAMPLE_HOUSEHOLD
        )
    };
    for (extra, want) in [
        ("day_of_month = 15", Repeats::Monthly(MonthDay::Day(15))),
        ("day_of_month = 31", Repeats::Monthly(MonthDay::Day(31))),
        ("day_of_month = 1", Repeats::Monthly(MonthDay::Day(1))),
        ("day_of_month = \"last\"", Repeats::Monthly(MonthDay::Last)),
    ] {
        let f = fixture::parse(&with(extra)).unwrap_or_else(|e| panic!("{extra}: {e}"));
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(&f, "test").unwrap();
        assert_eq!(s.chore("rent").unwrap().unwrap().repeats, want, "{extra}");
    }
    for (extra, want) in [
        ("day_of_month = 0", "1 to 31, or last"),
        ("day_of_month = 32", "1 to 31, or last"),
        ("day_of_month = -1", "1 to 31, or last"),
        ("day_of_month = 15.0", "1 to 31, or last"),
        ("day_of_month = \"first\"", "1 to 31, or last"),
        ("day_of_month = \"15\"", "1 to 31, or last"),
        ("day_of_month = true", "1 to 31, or last"),
        ("", "needs its day of the month"),
        (
            "day_of_month = 15\ndays = [\"tue\"]",
            "only a weekly chore has days",
        ),
    ] {
        let e = fixture::parse(&with(extra)).unwrap_err();
        assert!(e.contains(want), "{extra}: {e}");
    }
    // Only a monthly chore has a day of the month.
    let daily = format!(
        "{}\n[[chores]]\nid = \"rent\"\nname = \"Rent\"\nrepeats = \"daily\"\nday_of_month = 3\n",
        samples::SAMPLE_HOUSEHOLD
    );
    let e = fixture::parse(&daily).unwrap_err();
    assert!(
        e.contains("only a monthly chore has a day of the month"),
        "{e}"
    );
}
