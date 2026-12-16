//! Ticking a chore off from the wall (D13): the chores card's "Done" button, through the router as
//! a paired screen uses it. Safe mode keeps a display read-only until its PIN (D37), a display acts
//! only as its audience may, and only for the people its audience lets act there; a chore done
//! proposes its coins for an adult to approve, as any other way of ticking it off does.
//!
//! The chores are the sample household's own, which Den Dash keeps (ADR 0001): a tick is carried
//! out by Den Dash itself, with no binding, and is kept. "Feed the cat" is Pip's every day and earns
//! 2 coins; "Set the table" takes turns, Juniper's on the day the sample is installed, for 1.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::capability::Binding;
use den_dash::fixture::{self, Role};
use den_dash::intent::{Executor, Intent};
use den_dash::pack::Registry;
use den_dash::samples;
use den_dash::store::Store;
use den_dash::store::chores::DayState;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use jiff::civil::Date;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// What was carried out: the intent, the binding and the params.
type Done = Vec<(String, Option<String>, Map<String, Value>)>;

/// Carries out every intent, and remembers what it was asked.
#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Done>>);

impl Executor for Recorder {
    fn execute(
        &self,
        _: &Registry,
        b: Option<&Binding>,
        i: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0
            .lock()
            .unwrap()
            .push((i.name.clone(), b.map(|b| b.id.clone()), params.clone()));
        Ok(json!({ "ok": true }))
    }
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Res {
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|c| {
                let (kv, _) = c.split_once(';').unwrap_or((c, ""));
                let (k, v) = kv.split_once('=')?;
                (k == name).then(|| v.to_string())
            })
    }
}

/// The sample household, with the kitchen panel's audience changed by `panel`.
fn household(panel: impl FnOnce(&mut fixture::Audience)) -> (Arc<AppState>, Router, Recorder) {
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    panel(
        &mut f
            .displays
            .iter_mut()
            .find(|d| d.id == "kitchen-panel")
            .unwrap()
            .audience,
    );
    let store = Store::open_in_memory().unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let rec = Recorder::default();
    let st = AppState::with_executor(store, None, None, Box::new(rec.clone()));
    (st.clone(), web::router(st), rec)
}

/// Today in the household's zone, as the chores count it.
fn today(store: &Store) -> Date {
    den_dash::chores::today_here(store).unwrap()
}

/// The task id of `chore`'s day today.
fn item(store: &Store, chore: &str) -> String {
    format!("chore-{chore}-{}", today(store))
}

/// How many of the sample's chores are due today (each has a Done button while open).
fn due_today(store: &Store) -> usize {
    store.chore_days(today(store)).unwrap().len()
}

/// The state of `chore`'s day today (after the day's rollover).
fn state(store: &Store, chore: &str) -> DayState {
    let day = today(store);
    store
        .chore_history(chore, day)
        .unwrap()
        .into_iter()
        .find(|d| d.day == day)
        .expect("today's chore is on record")
        .state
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

async fn get(app: &Router, uri: &str, cookie: Option<&str>) -> Res {
    let mut r = Request::get(uri);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    send(app, r.body(Body::empty()).unwrap()).await
}

async fn admin_form(app: &Router, uri: &str, form: &str) -> Res {
    send(
        app,
        Request::post(uri)
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.to_string()))
            .unwrap(),
    )
    .await
}

async fn screen_json(app: &Router, uri: &str, device: &str, body: Value) -> Res {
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

/// Pair a new screen with the kitchen panel; returns its device token.
async fn pair(app: &Router) -> String {
    let first = get(app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = admin_form(
        app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = get(
        app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    claimed.cookie("dd_display").expect("a device token")
}

/// Set the panel's PIN and unlock this screen with it.
async fn unlock(app: &Router, device: &str) {
    admin_form(app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    let r = screen_json(
        app,
        "/api/v0/displays/kitchen-panel/unlock",
        device,
        json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// The buttons on the panel's chores scene, as this screen gets it.
async fn buttons(app: &Router, device: &str) -> Vec<Value> {
    let r = get(
        app,
        "/api/v0/displays/kitchen-panel/scenes/chores",
        Some(&format!("dd_display={device}")),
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
    out
}

/// What the "Done" button on today's "Feed the cat" (Pip's) asks for.
fn tick_feed_the_cat(buttons: &[Value]) -> Value {
    tick_of(buttons, "chore-feed-the-cat-")
}

/// What the "Done" button on today's day of the chore whose task ids start with `prefix` asks for.
fn tick_of(buttons: &[Value], prefix: &str) -> Value {
    let b = buttons
        .iter()
        .find(|b| {
            b["params"]["item"]
                .as_str()
                .is_some_and(|i| i.starts_with(prefix))
        })
        .unwrap_or_else(|| panic!("a Done button on {prefix}: {buttons:?}"));
    json!({ "intent": b["intent"], "binding": b["binding"], "params": b["params"] })
}

#[tokio::test]
async fn a_family_display_ticks_a_chore_off_once_unlocked_and_the_coins_wait_for_an_adult() {
    // The sample's kitchen panel: adults, children and guests see it; adults and children act.
    let (st, app, rec) = household(|_| {});
    let device = pair(&app).await;

    // The screen acts as the display; the admin's browser only previews it.
    let info = |cookie: String| {
        let app = app.clone();
        async move {
            let r = get(&app, "/api/v0/displays/kitchen-panel", Some(&cookie)).await;
            serde_json::from_str::<Value>(&r.body).unwrap()["acts"].clone()
        }
    };
    assert_eq!(info(format!("dd_display={device}")).await, json!(true));
    assert_eq!(info(format!("dd_admin={ADMIN}")).await, json!(false));

    // Each open chore has its button, naming the chore's day and its list. The card's binding
    // comes along, but Den Dash carries out its own chores' ticks, whatever binding is named.
    let bs = buttons(&app, &device).await;
    assert_eq!(bs.len(), due_today(&st.store), "{bs:?}");
    let tick = tick_feed_the_cat(&bs);
    let cat = item(&st.store, "feed-the-cat");
    assert_eq!(tick["intent"], "tasks.complete_item");
    assert_eq!(tick["params"], json!({ "list": "chores", "item": cat }));

    // In safe mode, locked: refused, and nothing is carried out.
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let r = screen_json(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("safe mode"), "{}", r.body);
    assert_eq!(state(&st.store, "feed-the-cat"), DayState::Open);

    // Unlocked with the PIN: done, by Den Dash (no provider is asked), and kept.
    unlock(&app, &device).await;
    let r = screen_json(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(state(&st.store, "feed-the-cat"), DayState::Done);
    assert!(rec.0.lock().unwrap().is_empty());

    // The chore's own coins are proposed for Pip, for an adult to approve.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        1
    );
    let waiting: Vec<_> = st
        .store
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.intent == "ledger.post")
        .collect();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].params["person"], "pip");
    assert_eq!(waiting[0].params["unit"], "ledger/coins");
    assert_eq!(waiting[0].params["amount"], 2);
}

#[tokio::test]
async fn a_display_whose_audience_may_not_tick_chores_shows_no_button_and_is_refused() {
    // Children and guests see the panel; only guests act there, and guests aren't granted
    // tasks.complete_item by default.
    let (st, app, rec) = household(|a| {
        a.see = vec![Role::Child, Role::Guest];
        a.act = vec![Role::Guest];
    });
    let device = pair(&app).await;
    unlock(&app, &device).await;
    assert!(buttons(&app, &device).await.is_empty());
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        json!({ "intent": "tasks.complete_item",
            "params": { "list": "chores", "item": item(&st.store, "feed-the-cat") } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("not granted"), "{}", r.body);
    assert!(rec.0.lock().unwrap().is_empty());
    assert_eq!(state(&st.store, "feed-the-cat"), DayState::Open);
}

#[tokio::test]
async fn a_guest_display_cant_tick_a_childs_chore_even_when_guests_may() {
    let (st, app, rec) = household(|a| {
        a.see = vec![Role::Guest];
        a.act = vec![Role::Guest];
    });
    // An admin lets guests tick chores off: the button shows, but a child's chore still isn't
    // this display's to tick, since no child acts here.
    st.store
        .set_grants("role:guest", &["tasks.complete_item".to_string()], "test")
        .unwrap();
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let tick = tick_feed_the_cat(&buttons(&app, &device).await);
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tick,
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("doesn't act on this display"), "{}", r.body);
    assert!(rec.0.lock().unwrap().is_empty());
    assert_eq!(state(&st.store, "feed-the-cat"), DayState::Open);
}

/// On a sample install (the sample's providers bound, the real executor), "Done" works and is
/// kept: the sample's chores are Den Dash's, so a tick is still there after a restart.
#[tokio::test]
async fn on_a_sample_install_done_is_kept_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(dir.path()).unwrap();
    let store = Store::open(&db).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    let app = web::router(st.clone());
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let due = due_today(&st.store);

    let uri = "/api/v0/displays/kitchen-panel/intents";
    let tick = tick_feed_the_cat(&buttons(&app, &device).await);
    let r = screen_json(&app, uri, &device, tick.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Done: it leaves the card's buttons; the others stay.
    let left = buttons(&app, &device).await;
    assert_eq!(left.len(), due - 1, "{left:?}");
    assert!(
        !left
            .iter()
            .any(|b| b["params"]["item"] == tick["params"]["item"]),
        "{left:?}"
    );
    // Its coins wait for an adult.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        1
    );
    // Only a day the chore has: one long gone isn't there to tick.
    let mut nope = tick.clone();
    nope["params"]["item"] = json!("chore-feed-the-cat-1999-01-01");
    let r = screen_json(&app, uri, &device, nope).await;
    assert_ne!(r.status, StatusCode::OK, "{}", r.body);

    // A restart: the same data, opened again. The tick is still there.
    drop(app);
    drop(st);
    let again = AppState::new(Store::open(&db).unwrap(), None);
    assert_eq!(state(&again.store, "feed-the-cat"), DayState::Done);
    let app2 = web::router(again);
    assert_eq!(buttons(&app2, &device).await.len(), due - 1);
}

/// The undo a tick's answer offers, as the screen would send it.
fn undo_of(answer: &Res) -> Value {
    let v: Value = serde_json::from_str(&answer.body).unwrap();
    let u = &v["undo"];
    assert_eq!(u["intent"], "tasks.reopen_item", "{v}");
    json!({ "intent": u["intent"], "binding": u["binding"], "params": u["params"] })
}

fn waiting_coins(st: &AppState) -> Vec<den_dash::store::Proposal> {
    st.store
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.intent == "ledger.post")
        .collect()
}

#[tokio::test]
async fn an_undo_in_the_window_reopens_the_chore_and_withdraws_its_waiting_coins() {
    let (st, app, rec) = household(|_| {});
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let tick = tick_feed_the_cat(&buttons(&app, &device).await);
    let done = screen_json(&app, uri, &device, tick).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    let v: Value = serde_json::from_str(&done.body).unwrap();
    assert_eq!(v["undo"]["label"], "Feed the cat");
    assert_eq!(v["undo"]["seconds"], 10);
    let cat = item(&st.store, "feed-the-cat");
    assert_eq!(
        v["undo"]["params"],
        json!({ "list": "chores", "item": cat })
    );

    // The ledger has read the tick: Pip's coins wait for an adult.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        1
    );
    let id = waiting_coins(&st)[0].id.clone();
    assert!(v["undo"]["binding"].is_null(), "{v}");
    let seq = st
        .store
        .recent_completion("display:kitchen-panel", None, "chores", &cat, 10)
        .unwrap()
        .expect("the tick is in the log");

    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["withdrawn"], 1);
    // Two undos that crossed: the second records nothing more.
    assert_eq!(
        st.store
            .undo_completion(seq, "display:kitchen-panel")
            .unwrap(),
        0
    );
    assert!(v.get("undo").is_none(), "an undo offers no undo");
    // Den Dash reopened its chore itself: no provider was asked either way.
    assert_eq!(state(&st.store, "feed-the-cat"), DayState::Open);
    assert!(rec.0.lock().unwrap().is_empty());
    assert!(waiting_coins(&st).is_empty());
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "declined");

    // Once is all: the same undo again is too late.
    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("too late"), "{}", r.body);
}

#[tokio::test]
async fn an_undo_before_the_ledger_reads_the_tick_earns_nothing() {
    let (st, app, _) = household(|_| {});
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let done = screen_json(
        &app,
        uri,
        &device,
        tick_feed_the_cat(&buttons(&app, &device).await),
    )
    .await;
    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // The ledger reads the tick after its undo: nothing is proposed.
    let reg = st.registry().unwrap();
    assert_eq!(
        den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap(),
        0
    );
    assert!(waiting_coins(&st).is_empty());
}

#[tokio::test]
async fn an_undo_is_this_displays_own_short_and_held_to_safe_mode() {
    let (st, app, rec) = household(|_| {});
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let cat = item(&st.store, "feed-the-cat");
    let reopen =
        json!({ "intent": "tasks.reopen_item", "params": { "list": "chores", "item": cat } });

    // Nothing ticked off here: nothing to undo, even for a display allowed to reopen.
    let r = screen_json(&app, uri, &device, reopen.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("too late"), "{}", r.body);

    let done = screen_json(
        &app,
        uri,
        &device,
        tick_feed_the_cat(&buttons(&app, &device).await),
    )
    .await;
    assert_eq!(done.status, StatusCode::OK);
    // Another actor's completion of the same item isn't this display's to undo, and the window
    // is short: a second later, a one-second window has closed.
    assert!(
        st.store
            .recent_completion("display:hall-glance", None, "chores", &cat, 10)
            .unwrap()
            .is_none()
    );
    assert!(
        st.store
            .recent_completion("display:kitchen-panel", None, "chores", &cat, 10)
            .unwrap()
            .is_some()
    );
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    assert!(
        st.store
            .recent_completion("display:kitchen-panel", None, "chores", &cat, 1)
            .unwrap()
            .is_none()
    );

    // Locked again, in safe mode: the undo is refused like any action, and nothing is carried out.
    screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/lock",
        &device,
        json!({}),
    )
    .await;
    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("safe mode"), "{}", r.body);
    assert_eq!(
        state(&st.store, "feed-the-cat"),
        DayState::Done,
        "only the tick ran"
    );
    assert!(rec.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn coins_an_adult_already_approved_stay_when_the_tick_is_undone() {
    let (st, app, _) = household(|_| {});
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let done = screen_json(
        &app,
        uri,
        &device,
        tick_feed_the_cat(&buttons(&app, &device).await),
    )
    .await;
    let reg = st.registry().unwrap();
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap();
    let id = waiting_coins(&st)[0].id.clone();
    st.store
        .claim_proposal(&id, true, "admin")
        .unwrap()
        .unwrap();

    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(
        serde_json::from_str::<Value>(&r.body).unwrap()["withdrawn"],
        0
    );
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "confirmed");
}

#[tokio::test]
async fn on_a_sample_install_an_undo_puts_the_chore_back() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    let app = web::router(st.clone());
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let due = due_today(&st.store);
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let done = screen_json(
        &app,
        uri,
        &device,
        tick_feed_the_cat(&buttons(&app, &device).await),
    )
    .await;
    assert_eq!(buttons(&app, &device).await.len(), due - 1);
    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(buttons(&app, &device).await.len(), due, "the chore is back");
}

/// Every text of the scene's card `id`, joined.
fn card_text(scene: &Value, id: &str) -> String {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(t) = m.get("text").and_then(Value::as_str) {
                    out.push(t.to_string());
                }
                m.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let card = scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no card {id}"));
    let mut out = vec![];
    walk(&card["view"], &mut out);
    out.join(" | ")
}

/// Coins an undo withdrew don't just vanish: the report, /ledger and the balances card say they
/// were withdrawn, undone on the display, for a day. An adult's decline isn't shown that way.
#[tokio::test]
async fn coins_an_undo_withdrew_show_as_withdrawn() {
    let (st, app, _) = household(|_| {});
    let device = pair(&app).await;
    unlock(&app, &device).await;
    let uri = "/api/v0/displays/kitchen-panel/intents";
    let reg = st.registry().unwrap();

    // Pip's chore is ticked off; its 2 coins wait; the tick is undone.
    let tick = tick_feed_the_cat(&buttons(&app, &device).await);
    let done = screen_json(&app, uri, &device, tick).await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap();
    let r = screen_json(&app, uri, &device, undo_of(&done)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The report: one withdrawn posting, from that display, and Pip's row says so.
    let report = den_dash::ledger::report(&st.store, &reg, 10).unwrap();
    let w = &report["withdrawn"];
    assert_eq!(w.as_array().unwrap().len(), 1, "{report}");
    assert_eq!(w[0]["person"], "pip");
    assert_eq!(w[0]["display"], "kitchen-panel");
    assert_eq!(w[0]["amount"], 2);
    let pip = report["balances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["person"] == "pip")
        .expect("Pip still has a row, though nothing landed");
    assert_eq!(
        (pip["balance"].as_i64(), pip["pending"].as_i64()),
        (Some(0), Some(0))
    );
    assert_eq!(pip["withdrawn"], 2);

    // /ledger, for the admin.
    let page = get(&app, "/ledger", Some(&format!("dd_admin={ADMIN}"))).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("<h2>Withdrawn</h2>"), "{}", page.body);
    assert!(
        page.body
            .contains("withdrawn (undone on the display kitchen-panel)"),
        "{}",
        page.body
    );

    // The balances card on the chores scene, as the panel draws it.
    let scene = get(
        &app,
        "/api/v0/displays/kitchen-panel/scenes/chores",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(scene.status, StatusCode::OK, "{}", scene.body);
    let coins = card_text(&serde_json::from_str(&scene.body).unwrap(), "coins");
    assert!(
        coins.contains("2 withdrawn (undone on the display)"),
        "{coins}"
    );

    // An adult declining a proposal is a decision, not a withdrawal: not listed.
    // Today's "Set the table" is Juniper's (the first of its turns, on the day the sample is
    // installed).
    let table = tick_of(&buttons(&app, &device).await, "chore-set-the-table-");
    let r = screen_json(&app, uri, &device, table).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap();
    let id = waiting_coins(&st)[0].id.clone();
    let r = admin_form(&app, &format!("/settings/proposals/{id}/decline"), "").await;
    assert!(
        r.status.is_redirection() || r.status.is_success(),
        "{}",
        r.body
    );
    assert_eq!(st.store.proposal(&id).unwrap().unwrap().status, "declined");
    let report = den_dash::ledger::report(&st.store, &reg, 10).unwrap();
    assert_eq!(report["withdrawn"].as_array().unwrap().len(), 1, "{report}");
}
