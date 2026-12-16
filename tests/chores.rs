//! Chores Den Dash keeps itself (ADR 0001, step 1): a chore from a household file shows as today's
//! task on the tasks capability, with nothing bound or beside a bound provider's lists; Done and
//! Undo work through the intent path and a display's, with the same checks as any list's; the
//! event log and the ledger's chore rule find the task and its assignee; missed days are recorded
//! once and never pile up; an export carries it all.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::capability::Binding;
use den_dash::fixture::{self, Role};
use den_dash::intent::{self, Actor, Executor, Intent, Outcome};
use den_dash::pack::Registry;
use den_dash::store::chores::{DayState, NewChore, Repeats};
use den_dash::store::{self, Store};
use den_dash::{samples, settings, web};
use http_body_util::BodyExt;
use jiff::civil::{Date, Weekday, date};
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

/// The sample household with two chores of Den Dash's own.
const CHORES: &str = r#"
[[chores]]
id = "feed-the-fish"
name = "Feed the fish"
repeats = "daily"
assignee = "juniper"

[[chores]]
id = "bins"
name = "Bins out"
repeats = "weekly"
days = ["tue", "fri"]
by = "19:00"
"#;

fn household_text() -> String {
    format!("{}\n{CHORES}", samples::SAMPLE_HOUSEHOLD)
}

/// Carries out every intent a provider would, and remembers which.
#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl Executor for Recorder {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        _: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0.lock().unwrap().push(i.name.clone());
        Ok(json!({ "ok": true }))
    }
}

fn today(s: &Store) -> Date {
    jiff::Timestamp::now()
        .to_zoned(den_dash::zone::household(s).unwrap().tz)
        .date()
}

/// The sample household with its chores; the sample providers bound when `bound`.
fn store(bound: bool) -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(&household_text()).unwrap(), "test")
        .unwrap();
    if bound {
        settings::bind_samples(&s, "test").unwrap();
    }
    s
}

fn params(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn ask(s: &Store, exec: &dyn Executor, who: &str, intent: &str, item: &str) -> Outcome {
    intent::request(
        s,
        &Registry::builtin_only(),
        exec,
        intent::Request {
            actor: &Actor::Person(who.into()),
            intent,
            binding: None,
            params: params(json!({ "list": "chores", "item": item })),
        },
    )
    .unwrap()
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

fn cookie(r: &Res, name: &str) -> Option<String> {
    r.headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find_map(|c| {
            let (kv, _) = c.split_once(';').unwrap_or((c, ""));
            let (k, v) = kv.split_once('=')?;
            (k == name).then(|| v.to_string())
        })
}

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn admin_form(uri: &str, form: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form.to_string()))
        .unwrap()
}

/// An agent token for the house helper, issued on the settings page.
async fn agent(app: &Router) -> String {
    let r = send(
        app,
        admin_form(
            "/settings/agents/tokens",
            "person=house-helper&label=kitchen+assistant",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let start = r.body.find("dd_agent_").expect("the token is shown once");
    r.body[start..start + "dd_agent_".len() + 64].to_string()
}

/// The tasks capability as an agent reads it (MCP `read`).
async fn read_tasks(app: &Router, token: &str) -> Value {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "read", "arguments": { "capability": "tasks" } } });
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
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["result"]["isError"], false, "{v}");
    v["result"]["structuredContent"].clone()
}

fn app(s: Store) -> (Arc<web::AppState>, Router, Recorder) {
    s.add_admin_session(ADMIN, 3600).unwrap();
    s.set_grants("person:house-helper", &["tasks.*".into()], "admin")
        .unwrap();
    let rec = Recorder::default();
    let st = web::AppState::with_executor(s, None, None, Box::new(rec.clone()));
    (st.clone(), web::router(st), rec)
}

fn list<'a>(tasks: &'a Value, id: &str) -> Vec<&'a Value> {
    tasks["tasks"]["lists"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["id"] == id)
        .collect()
}

#[tokio::test]
async fn today_s_chore_shows_on_the_tasks_capability_with_nothing_bound() {
    let s = store(false);
    let day = today(&s);
    let (_, app, _) = app(s);
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    assert_eq!(t["source"]["connected"], true, "{t}");
    assert_eq!(t["source"]["provider"], "den-dash/chores", "{t}");
    let lists = list(&t, "chores");
    assert_eq!(lists.len(), 1, "{t}");
    assert_eq!(lists[0]["name"], "Chores");
    let fish = lists[0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["text"] == "Feed the fish")
        .unwrap_or_else(|| panic!("today's Feed the fish: {t}"));
    assert_eq!(fish["id"], format!("chore-feed-the-fish-{day}"));
    assert_eq!(fish["done"], false);
    assert_eq!(fish["due"], day.to_string());
    assert_eq!(fish["assignee"], "juniper");
    // The bins are on today's list only on a Tuesday or a Friday.
    let bins = lists[0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["text"] == "Bins out");
    assert_eq!(
        bins,
        matches!(day.weekday(), Weekday::Tuesday | Weekday::Friday)
    );
}

#[tokio::test]
async fn a_bound_provider_s_lists_still_show_beside_chores() {
    let (_, app, _) = app(store(true));
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    // The sample provider's groceries and chores, then Den Dash's.
    let ids: Vec<&str> = t["tasks"]["lists"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["groceries", "chores", "chores"], "{t}");
    assert_ne!(t["source"]["provider"], "den-dash/chores", "{t}");
    let own = list(&t, "chores")[1];
    assert!(
        own["items"][0]["id"]
            .as_str()
            .unwrap()
            .starts_with("chore-feed-the-fish-")
    );
}

#[test]
fn done_and_undo_go_through_the_intent_path_and_the_log() {
    let s = store(true);
    let day = today(&s);
    let item = format!("chore-feed-the-fish-{day}");
    let rec = Recorder::default();
    let out = ask(&s, &rec, "juniper", "tasks.complete_item", &item);
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    assert_eq!(
        s.chore_day("feed-the-fish", day).unwrap().unwrap().state,
        DayState::Done
    );
    // Den Dash did it: the bound provider was never asked, though one is bound.
    assert!(rec.0.lock().unwrap().is_empty());
    // Logged as for any list: list chores, the item's id, no binding.
    let e = s
        .ledger_events(500)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.action == "intent.executed" && e.subject == "tasks.complete_item")
        .expect("the tick is logged");
    assert_eq!(e.actor, "person:juniper");
    assert_eq!(
        e.detail["params"],
        json!({ "list": "chores", "item": item })
    );
    assert!(e.detail["binding"].is_null());

    let out = ask(&s, &rec, "juniper", "tasks.reopen_item", &item);
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    assert_eq!(
        s.chore_day("feed-the-fish", day).unwrap().unwrap().state,
        DayState::Open
    );
    // Grants still hold: a guest may not tick chores off by default.
    let out = ask(&s, &rec, "teo", "tasks.complete_item", &item);
    assert!(matches!(out, Outcome::Denied { .. }), "{out:?}");
    // A day that isn't one of the chore's fails, and says why.
    let out = ask(
        &s,
        &rec,
        "juniper",
        "tasks.complete_item",
        "chore-feed-the-fish-1999-01-01",
    );
    assert!(matches!(out, Outcome::Failed { .. }), "{out:?}");
    // The failure is logged, but never with the chore's name: the log keeps no free text.
    let failed = s
        .ledger_events(500)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.action == "intent.failed" && e.subject == "tasks.complete_item")
        .expect("the failure is logged");
    assert!(
        !failed.detail.to_string().contains("Feed the fish"),
        "{}",
        failed.detail
    );
}

#[test]
fn the_ledger_s_chore_rule_finds_the_chore_and_its_assignee() {
    let s = store(true);
    let reg = Registry::builtin_only();
    let ints = den_dash::integration_host::Integrations::inert();
    let item = format!("chore-feed-the-fish-{}", today(&s));
    let out = ask(
        &s,
        &Recorder::default(),
        "ada",
        "tasks.complete_item",
        &item,
    );
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    assert_eq!(den_dash::ledger::scan(&s, &reg, &ints).unwrap(), 1);
    let p = s
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .find(|p| p.intent == "ledger.post")
        .expect("coins proposed");
    assert_eq!(p.params["person"], "juniper");
    assert_eq!(p.params["memo"], "Chore: Feed the fish");
}

#[test]
fn the_next_day_is_open_again_and_the_undone_day_is_missed() {
    let s = Store::open_in_memory().unwrap();
    let d = date(2026, 12, 14);
    s.add_chore(
        &NewChore {
            id: Some("feed-the-fish"),
            name: "Feed the fish",
            repeats: Repeats::Daily,
            days: &[],
            by: None,
            assignee: None,
            paused: false,
            since: d,
        },
        "test",
    )
    .unwrap();
    assert_eq!(s.chore_days(d).unwrap().len(), 1);
    let next = date(2026, 12, 15);
    let shown = s.chore_days(next).unwrap();
    assert_eq!(shown.len(), 1, "never two open");
    assert_eq!(shown[0].1.day, next);
    assert_eq!(shown[0].1.state, DayState::Open);
    assert_eq!(
        s.chore_day("feed-the-fish", d).unwrap().unwrap().state,
        DayState::Missed
    );
    // Den Dash down over three midnights: each due day in between is missed, once.
    let later = date(2026, 12, 18);
    let history = |s: &Store| -> Vec<(String, DayState)> {
        s.chore_history("feed-the-fish", later)
            .unwrap()
            .into_iter()
            .map(|d| (d.day.to_string(), d.state))
            .collect()
    };
    assert_eq!(s.chore_days(later).unwrap().len(), 1);
    let want: Vec<(String, DayState)> = [
        ("2026-12-14", DayState::Missed),
        ("2026-12-15", DayState::Missed),
        ("2026-12-16", DayState::Missed),
        ("2026-12-17", DayState::Missed),
        ("2026-12-18", DayState::Open),
    ]
    .into_iter()
    .map(|(d, s)| (d.to_string(), s))
    .collect();
    assert_eq!(history(&s), want);
    s.chore_days(later).unwrap();
    assert_eq!(history(&s), want, "reading again changes nothing");
}

#[test]
fn weekdays_and_weekly_chores_land_on_their_days() {
    let s = Store::open_in_memory().unwrap();
    // Monday 2026-12-14 to Sunday 2026-12-20.
    let mon = date(2026, 12, 14);
    for (id, repeats, days) in [
        ("lunches", Repeats::Weekdays, &[][..]),
        (
            "bins",
            Repeats::Weekly,
            &[Weekday::Tuesday, Weekday::Friday][..],
        ),
    ] {
        s.add_chore(
            &NewChore {
                id: Some(id),
                name: id,
                repeats,
                days,
                by: None,
                assignee: None,
                paused: false,
                since: mon,
            },
            "test",
        )
        .unwrap();
    }
    let mut seen = Vec::new();
    for n in 0..7 {
        let day = mon.checked_add(jiff::Span::new().days(n)).unwrap();
        let ids: Vec<String> = s
            .chore_days(day)
            .unwrap()
            .into_iter()
            .map(|(c, _)| c.id)
            .collect();
        seen.push((day.weekday(), ids.join(",")));
    }
    use Weekday::*;
    assert_eq!(
        seen,
        [
            (Monday, "lunches".to_string()),
            (Tuesday, "lunches,bins".to_string()),
            (Wednesday, "lunches".to_string()),
            (Thursday, "lunches".to_string()),
            (Friday, "lunches,bins".to_string()),
            (Saturday, String::new()),
            (Sunday, String::new()),
        ]
    );
}

#[tokio::test]
async fn a_paused_chore_shows_nothing() {
    let f = household_text().replace(
        "repeats = \"daily\"\nassignee",
        "repeats = \"daily\"\npaused = true\nassignee",
    );
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(&f).unwrap(), "test")
        .unwrap();
    let (_, app, _) = app(s);
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    let items = list(&t, "chores")[0]["items"].as_array().unwrap().clone();
    assert!(
        items.iter().all(|i| i["text"] != "Feed the fish"),
        "{items:?}"
    );
}

#[test]
fn a_household_file_s_chores_are_checked() {
    let bad = |chores: &str| {
        fixture::parse(&format!("{}\n{chores}", samples::SAMPLE_HOUSEHOLD)).unwrap_err()
    };
    let e = bad("[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"hourly\"\n");
    assert!(e.contains("repeats is once"), "{e}");
    let e = bad("[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"weekly\"\n");
    assert!(e.contains("needs its days"), "{e}");
    let e =
        bad("[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"weekly\"\ndays = [\"someday\"]\n");
    assert!(e.contains("is not a day"), "{e}");
    let e = bad("[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"daily\"\nassignee = \"sam\"\n");
    assert!(e.contains("unknown person sam"), "{e}");
    // The sample household itself has none yet.
    assert!(
        fixture::parse(samples::SAMPLE_HOUSEHOLD)
            .unwrap()
            .chores
            .is_empty()
    );
}

#[test]
fn an_export_carries_the_chores_and_their_days() {
    let from = tempfile::tempdir().unwrap();
    let day = {
        let db = store::prepare_data_dir(from.path()).unwrap();
        let s = Store::open(&db).unwrap();
        s.install_fixture(&fixture::parse(&household_text()).unwrap(), "test")
            .unwrap();
        let day = today(&s);
        s.complete_chore_day("feed-the-fish", day, day, "person:juniper", 1)
            .unwrap();
        day
    };
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    den_dash::ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    let data = to.path().join("data");
    den_dash::ops::restore(&file, &data).unwrap();
    let s = Store::open(&data.join(store::DB_FILE)).unwrap();
    let chores = s.chores().unwrap();
    assert_eq!(
        chores.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["feed-the-fish", "bins"]
    );
    assert_eq!(chores[1].days, [Weekday::Tuesday, Weekday::Friday]);
    assert_eq!(chores[1].by.as_deref(), Some("19:00"));
    let d = s.chore_day("feed-the-fish", day).unwrap().unwrap();
    assert_eq!(d.state, DayState::Done);
    assert_eq!(d.done_by.as_deref(), Some("person:juniper"));
}

/// Pair a screen with the kitchen panel and unlock it with its PIN; returns the device token.
async fn paired_and_unlocked(app: &Router) -> String {
    let get = |uri: &str, cookie: Option<String>| {
        let mut r = Request::get(uri);
        if let Some(c) = cookie {
            r = r.header(header::COOKIE, c);
        }
        r.body(Body::empty()).unwrap()
    };
    let first = send(app, get("/d/kitchen-panel", None)).await;
    let pairing = cookie(&first, "dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = send(
        app,
        admin_form(
            "/settings/displays/kitchen-panel/pair",
            &format!("code={code}"),
        ),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = send(
        app,
        get("/d/kitchen-panel", Some(format!("dd_pairing={pairing}"))),
    )
    .await;
    let device = cookie(&claimed, "dd_display").expect("a device token");
    send(
        app,
        admin_form("/settings/displays/kitchen-panel/pin", "pin=2468"),
    )
    .await;
    let r = screen(
        app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    device
}

async fn screen(app: &Router, uri: &str, device: &str, body: Value) -> Res {
    send(
        app,
        Request::post(uri)
            .header(header::COOKIE, format!("dd_display={device}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

/// The Done button on today's Feed the fish, on the panel's chores scene.
async fn fish_button(app: &Router, device: &str) -> Value {
    let r = send(
        app,
        Request::get("/api/v0/displays/kitchen-panel/scenes/chores")
            .header(header::COOKIE, format!("dd_display={device}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    fn walk(v: &Value, out: &mut Vec<Value>) {
        match v {
            Value::Object(o) if o.get("type") == Some(&json!("button")) => out.push(v.clone()),
            Value::Object(o) => o.values().for_each(|c| walk(c, out)),
            Value::Array(a) => a.iter().for_each(|c| walk(c, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&serde_json::from_str::<Value>(&r.body).unwrap(), &mut out);
    let b = out
        .iter()
        .find(|b| {
            b["params"]["item"]
                .as_str()
                .is_some_and(|i| i.starts_with("chore-feed-the-fish-"))
        })
        .unwrap_or_else(|| panic!("a Done button on Feed the fish: {out:?}"));
    json!({ "intent": b["intent"], "binding": b["binding"], "params": b["params"] })
}

#[tokio::test]
async fn a_display_ticks_off_a_den_dash_chore_and_undoes_it() {
    let (st, app, rec) = app(store(true));
    let device = paired_and_unlocked(&app).await;
    let tick = fish_button(&app, &device).await;
    // The card names the bound provider's binding (its source); Den Dash's chore ignores it.
    assert!(tick["binding"].is_string(), "{tick}");
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(rec.0.lock().unwrap().is_empty(), "no provider was asked");
    let day = today(&st.store);
    assert_eq!(
        st.store
            .chore_day("feed-the-fish", day)
            .unwrap()
            .unwrap()
            .state,
        DayState::Done
    );
    // The screen offers Undo, named for the chore.
    let answer: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(answer["undo"]["label"], "Feed the fish", "{answer}");
    let undo = json!({
        "intent": answer["undo"]["intent"],
        "binding": answer["undo"]["binding"],
        "params": answer["undo"]["params"],
    });
    let r = screen(&app, uri, &device, undo.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        st.store
            .chore_day("feed-the-fish", day)
            .unwrap()
            .unwrap()
            .state,
        DayState::Open
    );
    // Undone, the tick earns nothing.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        0
    );
    // A second undo has nothing to undo.
    let r = screen(&app, uri, &device, undo).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

#[tokio::test]
async fn a_display_doesn_t_tick_off_a_chore_for_someone_who_doesn_t_act_there() {
    // The panel's audience acts as adults only: Juniper's chore is not its to tick off.
    let mut f = fixture::parse(&household_text()).unwrap();
    let panel = f
        .displays
        .iter_mut()
        .find(|d| d.id == "kitchen-panel")
        .unwrap();
    panel.audience.act = vec![Role::Adult];
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&f, "test").unwrap();
    settings::bind_samples(&s, "test").unwrap();
    let (st, app, _) = app(s);
    let device = paired_and_unlocked(&app).await;
    let tick = fish_button(&app, &device).await;
    let r = screen(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tick,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("doesn't act on this display"), "{}", r.body);
    assert_eq!(
        st.store
            .chore_day("feed-the-fish", today(&st.store))
            .unwrap()
            .unwrap()
            .state,
        DayState::Open
    );
}

#[tokio::test]
async fn an_agent_ticks_off_a_chore_by_its_list_and_id() {
    let (st, app, rec) = app(store(true));
    let token = agent(&app).await;
    let day = today(&st.store);
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "tasks_complete_item", "arguments": {
            "list": "chores", "item": format!("chore-feed-the-fish-{day}") } } });
    let r = send(
        &app,
        Request::post("/mcp")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from(msg.to_string()))
            .unwrap(),
    )
    .await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(
        v["result"]["structuredContent"]["status"], "executed",
        "{v}"
    );
    assert!(rec.0.lock().unwrap().is_empty());
    assert_eq!(
        st.store
            .chore_day("feed-the-fish", day)
            .unwrap()
            .unwrap()
            .state,
        DayState::Done
    );
}
