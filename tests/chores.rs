//! Chores Den Dash keeps itself (ADR 0001, step 1): a chore from a household file shows as today's
//! task on the tasks capability, with nothing bound or beside a bound provider's lists; Done and
//! Undo work through the intent path and a display's, with the same checks as any list's; the
//! event log and the ledger's chore rule find the task and its assignee; missed days are recorded
//! once and never pile up; an export carries it all. Step 3: a chore's own coins, proposed for the
//! day's person, with the Chore coins pack's flat rule giving way.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::capability::Binding;
use den_dash::fixture::{self, Role};
use den_dash::intent::{self, Actor, Executor, Intent, Outcome};
use den_dash::pack::Registry;
use den_dash::store::chores::{DayState, MonthDay, NewChore, Repeats};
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
    // The sample provider's groceries, then Den Dash's chores: one Chores list.
    let ids: Vec<&str> = t["tasks"]["lists"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["groceries", "chores"], "{t}");
    assert_ne!(t["source"]["provider"], "den-dash/chores", "{t}");
    let own = list(&t, "chores")[0];
    assert!(
        own["items"].as_array().unwrap().iter().any(|i| i["id"]
            .as_str()
            .unwrap()
            .starts_with("chore-feed-the-fish-")),
        "{own}"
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

/// Chores with coins of their own (step 3): Juniper's, a turn chore (Pip's today, the first
/// day), and one for anyone.
const COINS: &str = r#"
[[chores]]
id = "water-plants"
name = "Water the plants"
repeats = "daily"
assignee = "juniper"
coins = 3
unit = "ledger/coins"

[[chores]]
id = "sweep"
name = "Sweep the hall"
repeats = "daily"
turns = ["pip", "juniper"]
coins = 4

[[chores]]
id = "tidy"
name = "Tidy the shelf"
repeats = "daily"
coins = 2
"#;

/// The sample household, its providers bound (so the Chore coins pack's rule is live), with more
/// Den Dash chores with and without coins.
fn with_coins() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(
        &fixture::parse(&format!("{}\n{COINS}", household_text())).unwrap(),
        "test",
    )
    .unwrap();
    settings::bind_samples(&s, "test").unwrap();
    s
}

fn waiting_coins(s: &Store) -> Vec<den_dash::store::Proposal> {
    s.waiting_proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.intent == "ledger.post")
        .collect()
}

/// Tick a chore off as Ada (an adult may tick anyone's) and let the ledger read it. Returns how
/// many postings it proposed.
fn tick_and_scan(s: &Store, item: &str) -> usize {
    let out = ask(s, &Recorder::default(), "ada", "tasks.complete_item", item);
    assert!(matches!(out, Outcome::Executed { .. }), "{item}: {out:?}");
    let ints = den_dash::integration_host::Integrations::inert();
    den_dash::ledger::scan(s, &Registry::builtin_only(), &ints).unwrap()
}

#[test]
fn a_den_dash_chore_s_own_coins_go_to_the_day_s_person_and_wait_for_an_adult() {
    let s = with_coins();
    let day = today(&s);
    // The task shows its coins, for a card or an agent.
    assert_eq!(
        den_dash::chores::task(&s, "chores", &format!("chore-water-plants-{day}"))["coins"],
        json!({ "amount": 3, "unit": "ledger/coins" })
    );
    // One proposal, the chore's own: the pack's flat 5 gives way.
    assert_eq!(tick_and_scan(&s, &format!("chore-water-plants-{day}")), 1);
    let w = waiting_coins(&s);
    assert_eq!(w.len(), 1, "{w:?}");
    let p = &w[0];
    assert_eq!(p.params["person"], "juniper");
    assert_eq!(p.params["amount"], 3);
    assert_eq!(p.params["unit"], "ledger/coins");
    assert_eq!(p.params["memo"], "Chore: Water the plants");
    assert_eq!(p.params["rule"], "den-dash/chore-coins");
    assert_eq!(p.proposed_by, "ledger:den-dash/chore-coins");
    // It waits: nothing is posted until an adult approves.
    assert!(s.postings(10).unwrap().is_empty());
    // Read again, nothing more.
    let ints = den_dash::integration_host::Integrations::inert();
    assert_eq!(
        den_dash::ledger::scan(&s, &Registry::builtin_only(), &ints).unwrap(),
        0
    );

    // A turn chore's coins go to whoever's turn the day is (the default unit).
    assert_eq!(tick_and_scan(&s, &format!("chore-sweep-{day}")), 1);
    let w = waiting_coins(&s);
    assert_eq!(w.len(), 2, "{w:?}");
    let sweep = w.iter().find(|p| p.params["amount"] == 4).unwrap();
    assert_eq!(sweep.params["person"], "pip");
    assert_eq!(sweep.params["unit"], "ledger/coins");
    assert_eq!(sweep.params["memo"], "Chore: Sweep the hall");
    // The event log has the proposals by id only: no chore's name.
    let log = serde_json::to_string(&s.ledger_events(1000).unwrap()).unwrap();
    assert!(
        !log.contains("Water the plants") && !log.contains("Sweep the hall"),
        "{log}"
    );
}

#[test]
fn a_den_dash_chore_without_coins_or_without_a_person_earns_nothing() {
    let s = with_coins();
    let day = today(&s);
    // Feed the fish has an assignee and no coins: the pack's rule gives way, and the chore has
    // nothing of its own to give.
    assert_eq!(tick_and_scan(&s, &format!("chore-feed-the-fish-{day}")), 0);
    // Tidy the shelf has coins and nobody: a tick doesn't say who did it.
    assert_eq!(tick_and_scan(&s, &format!("chore-tidy-{day}")), 0);
    assert!(waiting_coins(&s).is_empty());
}

// A bound list's chore still earning the pack's flat 5 coins beside Den Dash's chores is
// tests/ledger.rs (a to-do list of its own, since the sample no longer has a bound chores list).

#[test]
fn the_core_s_chore_coins_are_for_den_dash_s_chores_only() {
    use den_dash::ledger::RuleSource;
    let event = |binding: Value| {
        json!({ "action": "intent.executed", "subject": "tasks.complete_item",
            "detail": { "binding": binding,
                "params": { "list": "chores", "item": "chore-sweep-2026-12-14" } } })
    };
    let task = json!({ "id": "chore-sweep-2026-12-14", "text": "Sweep", "list": "chores",
        "assignee": "pip", "repeats": "daily", "coins": { "amount": 4, "unit": "ledger/coins" } });
    let coins = den_dash::chores::Coins;
    assert_eq!(coins.postings(&event(Value::Null), &task).len(), 1);
    // A bound list's tick, even one whose task looks like ours, proposes nothing here.
    assert!(coins.postings(&event(json!("tasks")), &task).is_empty());
    let mut plain = task.clone();
    plain.as_object_mut().unwrap().remove("repeats");
    assert!(coins.postings(&event(Value::Null), &plain).is_empty());
    // Nor does an undo, or an amount out of range.
    let mut undo = event(Value::Null);
    undo["subject"] = json!("tasks.reopen_item");
    assert!(coins.postings(&undo, &task).is_empty());
    let mut big = task.clone();
    big["coins"]["amount"] = json!(1_000_001);
    assert!(coins.postings(&event(Value::Null), &big).is_empty());
    // A long name is cut to a memo's length, on a character boundary.
    let mut long = task.clone();
    long["text"] = json!("é".repeat(300));
    let p = coins.postings(&event(Value::Null), &long);
    assert_eq!(
        p[0].as_ref().unwrap().memo.chars().count(),
        den_dash::ledger::MAX_MEMO
    );
}

#[tokio::test]
async fn an_undo_on_the_display_withdraws_the_chore_s_coins() {
    let (st, app, _) = app(with_coins());
    let device = paired_and_unlocked(&app).await;
    let tick = button(&app, &device, "chore-water-plants-").await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let done = screen(&app, uri, &device, tick).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    // The ledger reads the tick before the undo: Juniper's 3 coins wait.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        1
    );
    let id = waiting_coins(&st.store)[0].id.clone();
    let answer: Value = serde_json::from_str(&done.body).unwrap();
    let undo = json!({
        "intent": answer["undo"]["intent"],
        "binding": answer["undo"]["binding"],
        "params": answer["undo"]["params"],
    });
    let r = screen(&app, uri, &device, undo).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["withdrawn"], 1, "{v}");
    assert!(waiting_coins(&st.store).is_empty());
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "declined");
    let w = st.store.withdrawn_postings(0, 10).unwrap();
    assert_eq!(w.len(), 1);
    assert_eq!((w[0].person.as_str(), w[0].amount), ("juniper", 3));
    assert_eq!(w[0].memo, "Chore: Water the plants");
}

// One coin proposal per chore and day: a re-tick, by a display or an agent, proposes nothing
// while the day's coins wait or were approved; an undo or an adult's decline frees the day.

/// Have the ledger read the log; how many postings it proposed.
fn scan(st: &web::AppState) -> usize {
    let reg = st.registry().unwrap();
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap()
}

/// An agent (the house helper, granted tasks.*) ticks `item` off on the Chores list over MCP.
async fn agent_ticks(app: &Router, token: &str, item: &str) {
    let msg = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "tasks_complete_item", "arguments": {
            "list": "chores", "item": item } } });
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
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(
        v["result"]["structuredContent"]["status"], "executed",
        "{v}"
    );
}

#[tokio::test]
async fn a_chore_ticked_again_the_same_day_proposes_its_coins_once() {
    let (st, app, _) = app(with_coins());
    let device = paired_and_unlocked(&app).await;
    let tick = button(&app, &device, "chore-water-plants-").await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(scan(&st), 1);
    // A second tap on the display (two taps that crossed, or the card not redrawn yet): done
    // already, and its coins wait already.
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(scan(&st), 0);
    // An agent ticks it off too: nothing more.
    let token = agent(&app).await;
    let item = tick["params"]["item"].as_str().unwrap().to_string();
    agent_ticks(&app, &token, &item).await;
    assert_eq!(scan(&st), 0);
    let w = waiting_coins(&st.store);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(
        (w[0].params["person"].clone(), w[0].params["amount"].clone()),
        (json!("juniper"), json!(3))
    );
    // The same with the two read together: the agent's tick first, then the display's.
    let sweep = format!("chore-sweep-{}", today(&st.store));
    agent_ticks(&app, &token, &sweep).await;
    agent_ticks(&app, &token, &sweep).await;
    assert_eq!(scan(&st), 1);
    assert_eq!(waiting_coins(&st.store).len(), 2);
}

#[tokio::test]
async fn an_undo_frees_the_day_so_a_later_tick_proposes_again() {
    let (st, app, _) = app(with_coins());
    let device = paired_and_unlocked(&app).await;
    let tick = button(&app, &device, "chore-water-plants-").await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let done = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(scan(&st), 1);
    let first = waiting_coins(&st.store)[0].id.clone();
    let answer: Value = serde_json::from_str(&done.body).unwrap();
    let undo = json!({
        "intent": answer["undo"]["intent"],
        "binding": answer["undo"]["binding"],
        "params": answer["undo"]["params"],
    });
    let r = screen(&app, uri, &device, undo).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Ticked again: the withdrawn coins don't hold the day, so it proposes once more.
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(scan(&st), 1);
    let w = waiting_coins(&st.store);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_ne!(w[0].id, first);
    assert_eq!(
        st.store.proposal(&first).unwrap().unwrap().status,
        "declined"
    );
    // And a third tap, nothing.
    screen(&app, uri, &device, tick).await;
    assert_eq!(scan(&st), 0);
    assert_eq!(waiting_coins(&st.store).len(), 1);
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

#[test]
fn naming_who_did_it_after_a_tick_leaves_one_proposal_for_that_person() {
    let s = with_coins();
    let day = today(&s);
    let item = format!("chore-water-plants-{day}");
    assert_eq!(tick_and_scan(&s, &item), 1);
    // Ada says Pip did it: Juniper's waiting coins are withdrawn, Pip's proposed.
    let (_, withdrawn) = s
        .chore_done_by("water-plants", "pip", day, "person:ada", now())
        .unwrap();
    assert_eq!(withdrawn, 1);
    let ints = den_dash::integration_host::Integrations::inert();
    let reg = Registry::builtin_only();
    assert_eq!(den_dash::ledger::scan(&s, &reg, &ints).unwrap(), 1);
    let w = waiting_coins(&s);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].params["person"], "pip");
    // A tick after that earns nothing more: Pip's coins hold the day.
    assert_eq!(tick_and_scan(&s, &item), 0);
    // Named again (Juniper after all): Pip's withdrawn, Juniper's proposed, still one.
    let (_, withdrawn) = s
        .chore_done_by("water-plants", "juniper", day, "person:ada", now())
        .unwrap();
    assert_eq!(withdrawn, 1);
    assert_eq!(den_dash::ledger::scan(&s, &reg, &ints).unwrap(), 1);
    let w = waiting_coins(&s);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].params["person"], "juniper");
}

#[test]
fn approved_coins_hold_the_day_and_declined_ones_don_t() {
    let s = with_coins();
    let day = today(&s);
    let reg = Registry::builtin_only();
    let decide = |id: &str, confirm: bool| {
        let out = intent::decide(
            &s,
            &reg,
            &Recorder::default(),
            &Actor::Person("ada".into()),
            id,
            confirm,
        )
        .unwrap();
        assert!(
            matches!(out, Outcome::Executed { .. } | Outcome::Denied { .. }),
            "{out:?}"
        );
    };
    // Approved: it landed, and a re-tick that day proposes nothing.
    let plants = format!("chore-water-plants-{day}");
    assert_eq!(tick_and_scan(&s, &plants), 1);
    decide(&waiting_coins(&s)[0].id.clone(), true);
    assert_eq!(s.postings(10).unwrap().len(), 1);
    assert_eq!(tick_and_scan(&s, &plants), 0);
    assert!(waiting_coins(&s).is_empty());
    assert_eq!(s.postings(10).unwrap().len(), 1);
    // Declined by an adult: those coins aren't paid, so the next tick may propose again (for an
    // adult to decide again).
    let sweep = format!("chore-sweep-{day}");
    assert_eq!(tick_and_scan(&s, &sweep), 1);
    let declined = waiting_coins(&s)[0].id.clone();
    decide(&declined, false);
    assert_eq!(s.proposal(&declined).unwrap().unwrap().status, "declined");
    assert!(waiting_coins(&s).is_empty());
    assert_eq!(tick_and_scan(&s, &sweep), 1);
    assert_eq!(tick_and_scan(&s, &sweep), 0);
    assert_eq!(waiting_coins(&s).len(), 1);
}

#[test]
fn a_household_file_s_coins_are_checked() {
    let parse = |extra: &str| {
        fixture::parse(&format!(
            "{}\n[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"daily\"\n{extra}",
            samples::SAMPLE_HOUSEHOLD
        ))
    };
    for (extra, says) in [
        ("coins = 0\n", "1 to 1000000"),
        ("coins = -5\n", "1 to 1000000"),
        ("coins = 1000001\n", "1 to 1000000"),
        ("coins = 5\nunit = \"coins\"\n", "pack-id/unit-id"),
        ("coins = 5\nunit = \"Ledger/Coins\"\n", "pack-id/unit-id"),
        ("coins = 5\nunit = \"ledger/cöins\"\n", "pack-id/unit-id"),
        ("coins = 5\nunit = \"/\"\n", "pack-id/unit-id"),
        ("unit = \"ledger/coins\"\n", "a unit needs coins"),
    ] {
        let e = parse(extra).unwrap_err();
        assert!(e.contains(says), "{extra}: {e}");
    }
    assert!(parse("coins = 1.5\n").is_err());
    // The unit defaults to the Chore coins pack's coins.
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&parse("coins = 1000000\n").unwrap(), "test")
        .unwrap();
    let c = s.chore("x").unwrap().unwrap().coins.unwrap();
    assert_eq!((c.amount, c.unit.as_str()), (1_000_000, "ledger/coins"));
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
            turns: &[],
            coins: None,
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
                turns: &[],
                coins: None,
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
    // The sample household keeps its chores this way: repeats, a time, turns and coins.
    let sample = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap().chores;
    assert!(sample.iter().any(|c| c.repeats == "daily"));
    assert!(
        sample
            .iter()
            .any(|c| c.repeats != "daily" && c.repeats != "once" && c.by.is_some())
    );
    assert!(sample.iter().any(|c| c.turns.len() >= 2));
    assert!(sample.iter().any(|c| c.coins.is_some()));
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
    let ids: Vec<&str> = chores.iter().map(|c| c.id.as_str()).collect();
    assert!(ids.ends_with(&["feed-the-fish", "bins"]), "{ids:?}");
    let chores = &chores[chores.len() - 2..];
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
    button(app, device, "chore-feed-the-fish-").await
}

/// The Done button on the chore whose task id starts `prefix`, on the panel's chores scene.
async fn button(app: &Router, device: &str, prefix: &str) -> Value {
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
                .is_some_and(|i| i.starts_with(prefix))
        })
        .unwrap_or_else(|| panic!("a Done button on {prefix}: {out:?}"));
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

// Turns and streaks (ADR 0001, step 2).

/// The sample household, with no chores yet.
fn household() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    s
}

/// Add a chore with turns (or none), from `since`.
fn add(s: &Store, id: &str, repeats: Repeats, days: &[Weekday], turns: &[&str], since: Date) {
    s.add_chore(
        &NewChore {
            id: Some(id),
            name: id,
            repeats,
            days,
            by: None,
            assignee: None,
            turns,
            coins: None,
            paused: false,
            since,
        },
        "test",
    )
    .unwrap();
}

fn day(d: Date, n: i64) -> Date {
    d.checked_add(jiff::Span::new().days(n)).unwrap()
}

/// Read the board each day from `from` for `days` days, as a display would: whose `chore` is
/// each day it shows.
fn walk(s: &Store, chore: &str, from: Date, days: i64) -> Vec<(String, String)> {
    (0..days)
        .filter_map(|n| {
            let today = day(from, n);
            let shown = s.chore_days(today).unwrap();
            let (_, d) = shown.into_iter().find(|(c, _)| c.id == chore)?;
            Some((d.day.to_string(), d.assignee.unwrap_or_default()))
        })
        .collect()
}

/// Whose each of a chore's next due days is, as known on `today`.
fn ahead(s: &Store, chore: &str, today: Date) -> Vec<(String, String)> {
    s.chore_ahead(chore, today)
        .unwrap()
        .into_iter()
        .map(|(d, p)| (d.to_string(), p.unwrap_or_default()))
        .collect()
}

/// Review n1: someone leaving the turns mid-rotation never gives another person two days in a
/// row. Juniper, Pip, Rowan from Monday: Thursday is Juniper's again; with Pip gone, Friday must
/// be Rowan's, not Juniper's a second time.
#[test]
fn leaving_the_turns_never_gives_someone_two_days_in_a_row() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(
        &s,
        "dishes",
        Repeats::Daily,
        &[],
        &["juniper", "pip", "rowan"],
        mon,
    );
    let thu = day(mon, 3);
    assert_eq!(walk(&s, "dishes", mon, 4)[3].1, "juniper");
    s.remove_person("pip", "test").unwrap();
    assert_eq!(
        ahead(&s, "dishes", thu)[..3],
        pairs(&[
            ("2026-12-17", "juniper"),
            ("2026-12-18", "rowan"),
            ("2026-12-19", "juniper"),
        ])[..]
    );
    // And what happens matches what was forecast.
    let seen = walk(&s, "dishes", thu, 3);
    assert_eq!(
        seen.iter().map(|(_, p)| p.as_str()).collect::<Vec<_>>(),
        ["juniper", "rowan", "juniper"]
    );
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn turns_follow_the_schedule_known_ahead() {
    let s = household();
    // Monday 2026-12-14.
    let mon = date(2026, 12, 14);
    add(&s, "dishes", Repeats::Daily, &[], &["juniper", "pip"], mon);
    let want = pairs(&[
        ("2026-12-14", "juniper"),
        ("2026-12-15", "pip"),
        ("2026-12-16", "juniper"),
        ("2026-12-17", "pip"),
        ("2026-12-18", "juniper"),
        ("2026-12-19", "pip"),
        ("2026-12-20", "juniper"),
    ]);
    // Known on the first day, and the same when each day comes; done or missed makes no
    // difference (the schedule decides, not who did it last).
    assert_eq!(ahead(&s, "dishes", mon), want);
    s.complete_chore_day("dishes", mon, mon, "person:juniper", 1)
        .unwrap();
    assert_eq!(walk(&s, "dishes", mon, 7), want);

    // Weekly on Tuesday and Friday, three people: each of its days is the next person's.
    add(
        &s,
        "bins",
        Repeats::Weekly,
        &[Weekday::Tuesday, Weekday::Friday],
        &["juniper", "pip", "rowan"],
        mon,
    );
    let want = pairs(&[
        ("2026-12-15", "juniper"),
        ("2026-12-18", "pip"),
        ("2026-12-22", "rowan"),
        ("2026-12-25", "juniper"),
    ]);
    assert_eq!(ahead(&s, "bins", mon)[..4], want[..]);
    assert_eq!(walk(&s, "bins", mon, 14), want);

    // Read only once, after Den Dash was off for days: the same turns.
    let t = household();
    add(
        &t,
        "bins",
        Repeats::Weekly,
        &[Weekday::Tuesday, Weekday::Friday],
        &["juniper", "pip", "rowan"],
        mon,
    );
    let history: Vec<(String, String)> = t
        .chore_history("bins", date(2026, 12, 25))
        .unwrap()
        .into_iter()
        .map(|d| (d.day.to_string(), d.assignee.unwrap_or_default()))
        .collect();
    assert_eq!(history, want);
}

#[test]
fn a_paused_chore_s_days_don_t_take_a_turn() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(&s, "dishes", Repeats::Daily, &[], &["juniper", "pip"], mon);
    assert_eq!(
        walk(&s, "dishes", mon, 2),
        pairs(&[("2026-12-14", "juniper"), ("2026-12-15", "pip")])
    );
    // Paused on Wednesday (its day goes), resumed on Saturday.
    s.set_chore_paused("dishes", true, date(2026, 12, 16), "test")
        .unwrap();
    assert!(ahead(&s, "dishes", date(2026, 12, 17)).is_empty());
    s.set_chore_paused("dishes", false, date(2026, 12, 19), "test")
        .unwrap();
    assert_eq!(
        walk(&s, "dishes", date(2026, 12, 19), 3),
        pairs(&[
            ("2026-12-19", "juniper"),
            ("2026-12-20", "pip"),
            ("2026-12-21", "juniper"),
        ])
    );
}

#[test]
fn a_swap_changes_that_day_only() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(&s, "dishes", Repeats::Daily, &[], &["juniper", "pip"], mon);
    // Rowan does Wednesday (Juniper's); today (Juniper's) goes to Pip.
    s.swap_chore_turn("dishes", date(2026, 12, 16), "rowan", mon, "test")
        .unwrap();
    s.swap_chore_turn("dishes", mon, "pip", mon, "test")
        .unwrap();
    let want = pairs(&[
        ("2026-12-14", "pip"),
        ("2026-12-15", "pip"),
        ("2026-12-16", "rowan"),
        ("2026-12-17", "pip"),
        ("2026-12-18", "juniper"),
    ]);
    assert_eq!(ahead(&s, "dishes", mon)[..5], want[..]);
    assert_eq!(walk(&s, "dishes", mon, 5), want);
    let e = s
        .ledger_events(50)
        .unwrap()
        .into_iter()
        .rev()
        .find(|e| e.action == "chores.turn_swapped")
        .unwrap();
    assert_eq!(e.subject, "dishes");
    assert_eq!(e.detail, json!({ "day": "2026-12-14", "person": "pip" }));

    let today = date(2026, 12, 18);
    let refused = |chore: &str, d: Date, who: &str| {
        s.swap_chore_turn(chore, d, who, today, "test")
            .unwrap_err()
            .to_string()
    };
    // A day gone by, a day done, someone who isn't one of the people, a chore without turns.
    assert!(refused("dishes", date(2026, 12, 17), "rowan").contains("over"));
    s.complete_chore_day("dishes", today, today, "person:juniper", 1)
        .unwrap();
    assert!(refused("dishes", today, "rowan").contains("done already"));
    for who in ["nobody", "日本語", "ü"] {
        let e = refused("dishes", day(today, 1), who);
        assert!(e.contains("household's people") && !e.contains(who), "{e}");
    }
    add(&s, "sweep", Repeats::Daily, &[], &[], mon);
    assert!(refused("sweep", today, "pip").contains("turns"));
}

#[test]
fn an_order_change_applies_from_tomorrow() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(&s, "dishes", Repeats::Daily, &[], &["juniper", "pip"], mon);
    let tue = date(2026, 12, 15);
    assert_eq!(walk(&s, "dishes", mon, 2).len(), 2);
    // On Tuesday (Pip's), the order becomes Rowan, Juniper, Pip.
    let c = s
        .set_chore_turns("dishes", &["rowan", "juniper", "pip"], tue, "test")
        .unwrap();
    assert_eq!(c.turns, ["rowan", "juniper", "pip"]);
    assert_eq!(c.turns_from, Some(date(2026, 12, 16)));
    assert_eq!(
        ahead(&s, "dishes", tue)[..5],
        pairs(&[
            ("2026-12-15", "pip"),
            ("2026-12-16", "rowan"),
            ("2026-12-17", "juniper"),
            ("2026-12-18", "pip"),
            ("2026-12-19", "rowan"),
        ])[..]
    );
    let walked = walk(&s, "dishes", tue, 4);
    assert_eq!(walked[1], ("2026-12-16".to_string(), "rowan".to_string()));
    // Today's and the days gone by keep who they had.
    let history: Vec<(String, String)> = s
        .chore_history("dishes", date(2026, 12, 18))
        .unwrap()
        .into_iter()
        .map(|d| (d.day.to_string(), d.assignee.unwrap_or_default()))
        .collect();
    assert_eq!(
        history,
        pairs(&[
            ("2026-12-14", "juniper"),
            ("2026-12-15", "pip"),
            ("2026-12-16", "rowan"),
            ("2026-12-17", "juniper"),
            ("2026-12-18", "pip"),
        ])
    );
    // A chore of one person's gets turns the same way.
    add(&s, "sweep", Repeats::Daily, &[], &[], mon);
    assert!(
        s.set_chore_turns("sweep", &["pip"], tue, "test")
            .unwrap_err()
            .to_string()
            .contains("2 to")
    );
}

#[test]
fn a_streak_counts_a_person_s_days_done_in_a_row() {
    let s = household();
    let mon = date(2026, 12, 14);
    s.add_chore(
        &NewChore {
            id: Some("fish"),
            name: "Feed the fish",
            repeats: Repeats::Daily,
            days: &[],
            by: None,
            assignee: Some("juniper"),
            turns: &[],
            coins: None,
            paused: false,
            since: mon,
        },
        "test",
    )
    .unwrap();
    let streak = |today: Date| s.chore_streak("fish", "juniper", today).unwrap();
    let tick = |d: Date| {
        s.complete_chore_day("fish", d, d, "person:juniper", 1)
            .unwrap();
    };
    for n in 0..3 {
        tick(day(mon, n));
    }
    assert_eq!(streak(day(mon, 2)), 3);
    // Thursday, still open: the run stands.
    assert_eq!(streak(day(mon, 3)), 3);
    // Friday: Thursday was missed, so it starts again.
    assert_eq!(streak(day(mon, 4)), 0);
    tick(day(mon, 4));
    assert_eq!(streak(day(mon, 4)), 1);
    tick(day(mon, 5));
    assert_eq!(streak(day(mon, 5)), 2);
    // An undo makes the day not done.
    s.reopen_chore_day("fish", day(mon, 5), day(mon, 5))
        .unwrap();
    assert_eq!(streak(day(mon, 5)), 1);
    assert_eq!(streak(day(mon, 6)), 0, "Saturday was left undone");
    // Someone else's streak on it: none.
    assert_eq!(s.chore_streak("fish", "pip", day(mon, 6)).unwrap(), 0);
}

#[test]
fn a_turn_chore_s_streak_counts_only_the_person_s_own_days() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(&s, "dishes", Repeats::Daily, &[], &["juniper", "pip"], mon);
    // Juniper's days: 14, 16, 18. Pip's: 15, 17. Pip misses the 15th.
    for (n, who) in [(0, "juniper"), (2, "juniper"), (3, "pip"), (4, "juniper")] {
        let d = day(mon, n);
        s.chore_days(d).unwrap();
        s.complete_chore_day("dishes", d, d, &format!("person:{who}"), 1)
            .unwrap();
    }
    let fri = day(mon, 4);
    assert_eq!(s.chore_streak("dishes", "juniper", fri).unwrap(), 3);
    assert_eq!(s.chore_streak("dishes", "pip", fri).unwrap(), 1);
    // A pause's days count neither way.
    s.set_chore_paused("dishes", true, day(mon, 5), "test")
        .unwrap();
    s.set_chore_paused("dishes", false, day(mon, 9), "test")
        .unwrap();
    assert_eq!(s.chore_streak("dishes", "juniper", day(mon, 9)).unwrap(), 3);
}

/// The sample household with a chore with turns (Juniper's first, then Ada's) and a time.
const TURNS: &str = r#"
[[chores]]
id = "dishes"
name = "Dishes"
repeats = "daily"
by = "19:00"
turns = ["juniper", "ada"]
"#;

fn with_turns() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(
        &fixture::parse(&format!("{}\n{TURNS}", household_text())).unwrap(),
        "test",
    )
    .unwrap();
    s
}

#[tokio::test]
async fn an_agent_reads_repeats_time_turns_and_streak() {
    let s = with_turns();
    let today = today(&s);
    s.complete_chore_day("feed-the-fish", today, today, "person:juniper", 1)
        .unwrap();
    let (_, app, _) = app(s);
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    let items = list(&t, "chores")[0]["items"].as_array().unwrap().clone();
    let find = |text: &str| {
        items
            .iter()
            .find(|i| i["text"] == text)
            .unwrap_or_else(|| panic!("{text}: {items:?}"))
            .clone()
    };
    let fish = find("Feed the fish");
    assert_eq!(fish["repeats"], "daily");
    assert_eq!(fish["streak"], 1);
    assert!(fish.get("turns").is_none() && fish.get("by").is_none());
    let dishes = find("Dishes");
    assert_eq!(dishes["repeats"], "daily");
    assert_eq!(dishes["by"], "19:00");
    assert_eq!(dishes["assignee"], "juniper");
    assert_eq!(dishes["streak"], 0);
    assert_eq!(dishes["turns"]["order"], json!(["juniper", "ada"]));
    let next = dishes["turns"]["next"].as_array().unwrap();
    assert_eq!(next.len(), 7);
    assert_eq!(
        next[0],
        json!({ "day": today.to_string(), "person": "juniper" })
    );
    assert_eq!(
        next[1],
        json!({ "day": day(today, 1).to_string(), "person": "ada" })
    );
}

/// A monthly chore reads as `monthly: <day>`, and its turns' next days are months apart (D57).
#[tokio::test]
async fn an_agent_reads_a_monthly_chore_s_repeats_and_its_turns_months_ahead() {
    let s = store(false);
    let today = today(&s);
    // Due today: on today's day of the month (or the month's last, on a last day).
    let m = if today == today.last_of_month() {
        MonthDay::Last
    } else {
        MonthDay::Day(today.day())
    };
    let turns = ["juniper", "ada"];
    s.add_chore(
        &NewChore {
            id: Some("rent"),
            name: "Pay the rent",
            repeats: Repeats::Monthly(m),
            days: &[],
            by: None,
            assignee: None,
            turns: &turns,
            coins: None,
            paused: false,
            since: today,
        },
        "test",
    )
    .unwrap();
    let (_, app, _) = app(s);
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    let items = list(&t, "chores")[0]["items"].as_array().unwrap().clone();
    let rent = items
        .iter()
        .find(|i| i["text"] == "Pay the rent")
        .unwrap_or_else(|| panic!("{items:?}"));
    assert_eq!(rent["repeats"], format!("monthly: {}", m.text()));
    assert_eq!(rent["id"], format!("chore-rent-{today}"));
    let next = rent["turns"]["next"].as_array().unwrap();
    assert_eq!(next.len(), 7);
    let mut d = today;
    for (i, n) in next.iter().enumerate() {
        let person = turns[i % 2];
        assert_eq!(*n, json!({ "day": d.to_string(), "person": person }), "{i}");
        d = m.next_after(d).unwrap();
    }
}

#[tokio::test]
async fn a_bound_provider_s_tasks_have_none_of_it_and_still_validate() {
    let (_, app, _) = app(store(true));
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    let theirs = list(&t, "groceries")[0];
    assert!(!theirs["items"].as_array().unwrap().is_empty());
    for i in theirs["items"].as_array().unwrap() {
        for f in ["repeats", "by", "turns", "streak", "coins"] {
            assert!(i.get(f).is_none(), "{f}: {i}");
        }
    }
    use den_dash::capability::Capability;
    use den_dash::capability::model::Data;
    let plain = json!({ "lists": [{ "id": "todo", "name": "To do", "items": [
        { "id": "1", "text": "Call the plumber", "assignee": "ada" }] }] });
    assert!(Data::parse(Capability::Tasks, plain).is_ok());
    // The new fields are checked when given, and unknown ones are still refused.
    let with = |extra: Value| {
        let mut item = json!({ "id": "1", "text": "Dishes" });
        item.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        Data::parse(
            Capability::Tasks,
            json!({ "lists": [{ "id": "l", "name": "L", "items": [item] }] }),
        )
    };
    assert!(
        with(json!({ "repeats": "daily", "by": "19:00", "streak": 2,
            "turns": { "order": ["kit", "sam"], "next": [{ "day": "2026-12-14", "person": "kit" }] } }))
        .is_ok()
    );
    assert!(with(json!({ "by": "7pm" })).is_err());
    assert!(with(json!({ "by": "é:00" })).is_err());
    assert!(with(json!({ "streak": -1 })).is_err());
    assert!(
        with(json!({ "turns": { "order": [], "next": [{ "day": "soon", "person": "kit" }] } }))
            .is_err()
    );
    assert!(with(json!({ "coins": 5 })).is_err());
    assert!(with(json!({ "coins": { "amount": 5, "unit": "ledger/coins" } })).is_ok());
    for bad in [
        json!({ "amount": 0, "unit": "ledger/coins" }),
        json!({ "amount": 1_000_001, "unit": "ledger/coins" }),
        json!({ "amount": 5, "unit": "coins" }),
        json!({ "amount": 5, "unit": "日本/語" }),
        json!({ "amount": 5, "unit": "ledger/coins", "extra": 1 }),
    ] {
        assert!(with(json!({ "coins": bad })).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn a_display_ticks_off_a_turn_chore_only_for_the_day_s_person() {
    // The panel's audience acts as adults only: today's dishes are Juniper's, so not the
    // panel's to tick off, until an adult swaps today's turn to Ada.
    let mut f = fixture::parse(&format!("{}\n{TURNS}", household_text())).unwrap();
    f.displays
        .iter_mut()
        .find(|d| d.id == "kitchen-panel")
        .unwrap()
        .audience
        .act = vec![Role::Adult];
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&f, "test").unwrap();
    settings::bind_samples(&s, "test").unwrap();
    let (st, app, _) = app(s);
    let device = paired_and_unlocked(&app).await;
    let tick = button(&app, &device, "chore-dishes-").await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let day = today(&st.store);
    st.store
        .swap_chore_turn("dishes", day, "ada", day, "test")
        .unwrap();
    let r = screen(&app, uri, &device, tick).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = st.store.chore_day("dishes", day).unwrap().unwrap();
    assert_eq!(d.state, DayState::Done);
    assert_eq!(d.assignee.as_deref(), Some("ada"));
}

#[test]
fn a_household_file_s_turns_are_checked() {
    let bad = |chore: &str| {
        fixture::parse(&format!(
            "{}\n[[chores]]\nid = \"x\"\nname = \"X\"\nrepeats = \"daily\"\n{chore}",
            samples::SAMPLE_HOUSEHOLD
        ))
        .unwrap_err()
    };
    let e = bad("turns = [\"juniper\"]\n");
    assert!(e.contains("turns are 2 to"), "{e}");
    let e = bad("turns = [\"juniper\", \"sam\"]\n");
    assert!(e.contains("unknown person sam in turns"), "{e}");
    let e = bad("turns = [\"juniper\", \"juniper\"]\n");
    assert!(e.contains("in turns twice"), "{e}");
    let e = bad("assignee = \"pip\"\nturns = [\"juniper\", \"pip\"]\n");
    assert!(e.contains("not both"), "{e}");
    let s = with_turns();
    assert_eq!(
        s.chore("dishes").unwrap().unwrap().turns,
        ["juniper", "ada"]
    );
}

#[test]
fn a_removed_person_leaves_the_turns() {
    let s = household();
    let mon = date(2026, 12, 14);
    add(
        &s,
        "dishes",
        Repeats::Daily,
        &[],
        &["juniper", "pip", "rowan"],
        mon,
    );
    add(&s, "bins", Repeats::Daily, &[], &["pip", "juniper"], mon);
    // Today (the 15th) is Pip's dishes; Pip has a swap on the 16th of the bins.
    let tue = day(mon, 1);
    assert_eq!(walk(&s, "dishes", mon, 2)[1].1, "pip");
    s.swap_chore_turn("bins", day(mon, 3), "pip", tue, "test")
        .unwrap();
    s.remove_person("pip", "test").unwrap();
    let dishes = s.chore("dishes").unwrap().unwrap();
    // The same order without Pip, going on from where it was: today (Pip's) is Rowan's now, so
    // the order is kept from Rowan.
    assert_eq!(dishes.turns, ["rowan", "juniper"]);
    // Left with one person, a chore is theirs alone.
    let bins = s.chore("bins").unwrap().unwrap();
    assert!(bins.turns.is_empty());
    assert_eq!(bins.assignee.as_deref(), Some("juniper"));
    assert!(
        ahead(&s, "bins", tue).iter().all(|(_, p)| p == "juniper"),
        "{:?}",
        ahead(&s, "bins", tue)
    );
    // Pip's open day goes to whoever's turn it is now; Pip's done day keeps Pip.
    let today_s = s.chore_day("dishes", tue).unwrap().unwrap();
    assert_eq!(today_s.assignee.as_deref(), Some("rowan"));
    assert_eq!(
        s.chore_day("bins", mon)
            .unwrap()
            .unwrap()
            .assignee
            .as_deref(),
        Some("pip"),
        "a day gone by keeps who it had"
    );
    assert!(
        ahead(&s, "dishes", tue)
            .iter()
            .all(|(_, p)| p == "juniper" || p == "rowan")
    );
}

// A DEN_DASH_NOW install (a fixed clock, for screenshots and demos of a sample): the cards, the
// intent path, Settings → Chores, the agent and the ledger all take the same day, the fixed one.

/// The fixed moment: a Friday, well before any day these tests run on.
const FIXED: &str = "2025-06-13T12:00:00Z";

/// The sample household with its chores (and the sample providers bound), set up and run on the
/// fixed clock, in a fixed zone.
fn fixed_store() -> (Store, Date) {
    let s = Store::open_in_memory().unwrap();
    s.fix_clock(FIXED.parse().unwrap()).unwrap();
    s.install_fixture(&fixture::parse(&household_text()).unwrap(), "test")
        .unwrap();
    s.set_time_zone(Some("Europe/London"), "test").unwrap();
    settings::bind_samples(&s, "test").unwrap();
    let day = date(2025, 6, 13);
    assert_eq!(today(&s).cmp(&day), std::cmp::Ordering::Greater);
    (s, day)
}

#[tokio::test]
async fn a_fixed_clock_install_ticks_the_fixed_day_s_chores_on_the_display_and_through_the_agent() {
    let (s, day) = fixed_store();
    let real = today(&s);
    let (st, app, _) = app(s);
    // The display's Done button names the fixed day's task, and the tick does that day.
    let device = paired_and_unlocked(&app).await;
    let tick = fish_button(&app, &device).await;
    assert_eq!(
        tick["params"]["item"],
        format!("chore-feed-the-fish-{day}"),
        "{tick}"
    );
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let r = screen(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["status"], "executed", "{v}");
    // Its Undo works on the fixed clock too (the tick was logged at the fixed moment), and the
    // day can be ticked again.
    let undo = json!({ "intent": v["undo"]["intent"], "binding": v["undo"]["binding"],
        "params": v["undo"]["params"] });
    let r = screen(&app, uri, &device, undo).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let fish = st.store.chore_day("feed-the-fish", day).unwrap().unwrap();
    assert_eq!(fish.state, DayState::Open);
    let r = screen(&app, uri, &device, tick).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The agent reads the fixed day's chores, and ticks one of them (the bins: it's a Friday).
    let token = agent(&app).await;
    let t = read_tasks(&app, &token).await;
    let items = list(&t, "chores")[0]["items"].as_array().unwrap().clone();
    assert!(!items.is_empty(), "{t}");
    for i in &items {
        let id = i["id"].as_str().unwrap();
        assert!(id.ends_with(&format!("-{day}")), "{t}");
        assert!(
            i["due"].as_str().unwrap().starts_with(&day.to_string()),
            "{t}"
        );
    }
    agent_ticks(&app, &token, &format!("chore-bins-{day}")).await;
    for chore in ["feed-the-fish", "bins"] {
        assert_eq!(
            st.store.chore_day(chore, day).unwrap().unwrap().state,
            DayState::Done,
            "{chore}"
        );
        // The day isn't rolled over to the real date: nothing is missed, and the real day isn't there.
        let history = st.store.chore_history(chore, day).unwrap();
        assert!(
            history.iter().all(|d| d.state != DayState::Missed),
            "{chore}: {history:?}"
        );
        assert!(
            st.store.chore_day(chore, real).unwrap().is_none(),
            "{chore}"
        );
    }
}

#[test]
fn a_timer_started_on_a_fixed_clock_install_counts_from_the_fixed_clock() {
    let (s, _) = fixed_store();
    let fixed: jiff::Timestamp = FIXED.parse().unwrap();
    let out = intent::request(
        &s,
        &Registry::builtin_only(),
        &Recorder::default(),
        intent::Request {
            actor: &Actor::Person("ada".into()),
            intent: "timers.start",
            binding: None,
            params: params(json!({ "name": "Pasta water", "seconds": 600 })),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    // As the card shows it at the fixed moment: all ten minutes still to go.
    let shown = den_dash::timers::shown_all(&s, s.now()).unwrap();
    let t = shown.iter().find(|t| t["name"] == "Pasta water").unwrap();
    assert_eq!(t["state"], "running", "{t}");
    assert_eq!(t["remaining_seconds"], 600, "{t}");
    assert_eq!(
        t["ends_at"],
        (fixed + jiff::SignedDuration::from_secs(600)).to_string(),
        "{t}"
    );
}

#[tokio::test]
async fn settings_chores_shows_the_fixed_day_s_state() {
    let (s, day) = fixed_store();
    let item = format!("chore-feed-the-fish-{day}");
    let out = ask(
        &s,
        &Recorder::default(),
        "ada",
        "tasks.complete_item",
        &item,
    );
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    let (_, app, _) = app(s);
    let r = send(
        &app,
        Request::get("/settings/chores")
            .header(header::HOST, "den.example")
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let fish = r.body.split("<h2>Feed the fish</h2>").nth(1).unwrap();
    let fish = fish.split("</section>").next().unwrap();
    assert!(fish.contains("Done"), "{fish}");
    assert!(!fish.contains("Missed"), "{fish}");
}

#[test]
fn a_bound_list_tick_s_chore_day_is_the_fixed_day() {
    let (s, day) = fixed_store();
    let out = intent::request(
        &s,
        &Registry::builtin_only(),
        &Recorder::default(),
        intent::Request {
            actor: &Actor::Person("ada".into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(json!({ "list": "groceries", "item": "milk" })),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    let tz = den_dash::zone::household(&s).unwrap().tz;
    let keys: Vec<String> = s
        .ledger_events(1000)
        .unwrap()
        .iter()
        .filter(|e| e.detail["params"]["list"] == "groceries")
        .filter_map(|e| den_dash::ledger::chore_day_key(e, &tz))
        .collect();
    assert_eq!(keys.len(), 1, "{keys:?}");
    let key: Value = serde_json::from_str(&keys[0]).unwrap();
    assert_eq!(key[2], "milk", "{key}");
    assert_eq!(key[3], day.to_string(), "{key}");
}
