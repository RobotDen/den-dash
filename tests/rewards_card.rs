//! The rewards card (D50, ADR 0005, the card step): what it is given (`Store::rewards_board`, a
//! plain read), and on a screen, the panel of one's own coins only for the person that screen is
//! unlocked as (D49).

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::samples;
use den_dash::store::Store;
use den_dash::store::ledger::NewPosting;
use den_dash::store::rewards::Ask;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const COINS: &str = "ledger/coins";
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PANEL: &str = "kitchen-panel";
const DISPLAY_PIN: &str = "2468";
const PIP_PIN: &str = "1357";

fn units() -> Vec<String> {
    vec![COINS.to_string()]
}

fn post(s: &Store, person: &str, amount: i64) {
    s.post(
        &NewPosting {
            person,
            unit: COINS,
            amount,
            memo: "Chores",
            rule: None,
            event: None,
            proposal: None,
        },
        "admin",
    )
    .unwrap();
}

fn ask(s: &Store, reward: i64, person: &str) {
    s.ask_reward(
        &Ask {
            reward,
            person,
            display: Some(PANEL),
            units: &units(),
        },
        &format!("person:{person}"),
    )
    .unwrap();
}

/// Two rewards, Pip with 50 coins who asked for the 40-coin one.
fn board_store() -> (Store, i64, i64) {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let ride = s
        .add_reward("Cinema night", COINS, 40, &units(), "admin")
        .unwrap();
    let kite = s
        .add_reward("A new kite", COINS, 10, &units(), "admin")
        .unwrap();
    post(&s, "pip", 50);
    ask(&s, ride.id, "pip");
    (s, ride.id, kite.id)
}

#[test]
fn the_board_shows_everyones_requests_and_the_unlocked_persons_own_coins() {
    let (s, ride, kite) = board_store();
    let now = s.now().as_second();

    // As Pip: 50 coins, 40 held, 10 free; the ride is too dear now, the kite can be asked for.
    let b = serde_json::to_value(s.rewards_board(Some("pip"), now - 86_400).unwrap()).unwrap();
    let me = &b["unlocked"];
    assert_eq!(me["person"], "pip");
    assert_eq!(me["name"], "Pip");
    assert_eq!(me["waiting"], 1);
    assert_eq!(me["accounts"][0]["unit"], COINS);
    assert_eq!(
        (
            me["accounts"][0]["balance"].as_i64(),
            me["accounts"][0]["held"].as_i64()
        ),
        (Some(50), Some(40))
    );
    assert_eq!(me["accounts"][0]["available"], 10);
    let reward = |id: i64| {
        b["rewards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(reward(ride)["can_ask"], false);
    assert_eq!(reward(ride)["why_not"], "balance");
    assert_eq!(reward(kite)["can_ask"], true);
    assert!(reward(kite).get("why_not").is_none());
    assert_eq!(b["waiting"][0]["person_name"], "Pip");
    assert_eq!(b["waiting"][0]["name"], "Cinema night");
    assert_eq!(b["waiting"][0]["mine"], true);

    // Nobody unlocked: everyone's requests, no one's own coins, nothing to ask with.
    let b = serde_json::to_value(s.rewards_board(None, now - 86_400).unwrap()).unwrap();
    assert!(b.get("unlocked").is_none(), "{b}");
    assert_eq!(b["waiting"][0]["mine"], false);
    assert!(
        b["rewards"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["can_ask"] == false)
    );

    // Someone else unlocked: Pip's request isn't theirs.
    let b = serde_json::to_value(s.rewards_board(Some("juniper"), now - 86_400).unwrap()).unwrap();
    assert_eq!(b["unlocked"]["person"], "juniper");
    assert_eq!(b["waiting"][0]["mine"], false);

    // An adult's yes: the last day's answers say so.
    let r = s.waiting_requests().unwrap()[0].id;
    s.decide_request(r, true, "admin").unwrap();
    let b = serde_json::to_value(s.rewards_board(None, now - 86_400).unwrap()).unwrap();
    assert_eq!(b["waiting"].as_array().unwrap().len(), 0);
    assert_eq!(b["answered"][0]["answer"], "yes");
    assert_eq!(b["answered"][0]["person_name"], "Pip");
}

#[test]
fn reading_the_board_writes_nothing_and_leaves_out_a_request_past_its_week() {
    let (s, _, _) = board_store();
    s.set_ledger_cursor(0).unwrap();
    let before = s.ledger_events(100_000).unwrap().len();
    let now = s.now().as_second();
    let _ = s.rewards_board(Some("pip"), now - 86_400).unwrap();
    s.set_ledger_cursor(0).unwrap();
    assert_eq!(
        s.ledger_events(100_000).unwrap().len(),
        before,
        "a read logs nothing"
    );

    // Eight days on: the request is past its week. The board leaves it out (and frees its coins)
    // without releasing it; the regular pass does that.
    s.fix_clock(jiff::Timestamp::from_second(now + 8 * 86_400).unwrap())
        .unwrap();
    let b = serde_json::to_value(s.rewards_board(Some("pip"), now).unwrap()).unwrap();
    assert_eq!(b["waiting"].as_array().unwrap().len(), 0, "{b}");
    assert_eq!(b["unlocked"]["accounts"][0]["available"], 50);
    s.set_ledger_cursor(0).unwrap();
    assert_eq!(s.ledger_events(100_000).unwrap().len(), before);
}

// --- on a screen ------------------------------------------------------------------------------------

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

async fn pair(app: &Router) -> String {
    let first = get(app, &format!("/d/{PANEL}"), None).await;
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = admin_form(
        app,
        &format!("/settings/displays/{PANEL}/pair"),
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    get(
        app,
        &format!("/d/{PANEL}"),
        Some(&format!("dd_pairing={pairing}")),
    )
    .await
    .cookie("dd_display")
    .expect("a device token")
}

/// The sample household with a rewards card on the kitchen panel's first scene, two rewards and
/// Pip's 50 coins; the panel's PIN and Pip's own.
async fn household() -> (Arc<AppState>, Router, String) {
    household_seen_by(&[]).await
}

/// [`household`], with the kitchen panel also shown to these roles.
async fn household_seen_by(more: &[fixture::Role]) -> (Arc<AppState>, Router, String) {
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    let panel = f.displays.iter_mut().find(|d| d.id == PANEL).unwrap();
    // The rewards card is household-facing only: the panel shows to its household here, unless a
    // test adds guests.
    panel.audience.see.retain(|r| *r != fixture::Role::Guest);
    for r in more {
        if !panel.audience.see.contains(r) {
            panel.audience.see.push(*r);
        }
    }
    let scene = panel.scenes[0].id.clone();
    panel.scenes[0].cards = vec![fixture::Card {
        id: "rewards".into(),
        kind: "ledger/rewards".into(),
        x: 0,
        y: 0,
        w: 4,
        h: 3,
        settings: json!({}),
    }];
    let store = Store::open_in_memory().unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store
        .add_reward("Cinema night", COINS, 40, &units(), "admin")
        .unwrap();
    post(&store, "pip", 50);
    let st = AppState::new(store, None);
    let app = web::router(st.clone());
    let r = admin_form(
        &app,
        &format!("/settings/displays/{PANEL}/pin"),
        &format!("pin={DISPLAY_PIN}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = admin_form(
        &app,
        "/settings/household/people/pip/pin",
        &format!("pin={PIP_PIN}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    (st, app, scene)
}

/// The rewards card's texts in the scene this screen gets.
async fn card_text(app: &Router, scene: &str, device: &str) -> String {
    let r = get(
        app,
        &format!("/api/v0/displays/{PANEL}/scenes/{scene}"),
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let card = v["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "ledger/rewards")
        .unwrap_or_else(|| panic!("no rewards card: {}", r.body))
        .clone();
    card["view"].to_string()
}

#[tokio::test]
async fn a_screen_shows_ones_own_coins_only_unlocked_as_oneself() {
    let (st, app, scene) = household().await;
    let device = pair(&app).await;
    // Locked, as nobody: the rewards and their price, no one's coins.
    let t = card_text(&app, &scene, &device).await;
    assert!(t.contains("Cinema night") && t.contains("40 coins"), "{t}");
    assert!(
        !t.contains("free"),
        "no one's coins on a screen unlocked as nobody: {t}"
    );

    // Unlocked as Pip, with Pip's own PIN: Pip's coins, and what Pip can ask for.
    let r = screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/unlock"),
        &device,
        json!({ "pin": PIP_PIN, "person": "pip" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let t = card_text(&app, &scene, &device).await;
    assert!(t.contains("Pip") && t.contains("50 coins free"), "{t}");
    assert!(
        t.contains(r#""intent":"rewards.request""#),
        "an Ask button: {t}"
    );
    assert!(
        !t.contains(r#""intent":"rewards.withdraw""#),
        "nothing of Pip's to withdraw yet: {t}"
    );

    // Pip asks, through the wall's ask route with Pip's own PIN: Pip's request then has Withdraw,
    // and Yes and No for an adult; Pip's coins show it held.
    let reward = st.store.rewards().unwrap()[0].id;
    let r = screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/rewards/ask"),
        &device,
        json!({ "person": "pip", "reward": reward, "pin": PIP_PIN }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let t = card_text(&app, &scene, &device).await;
    assert!(t.contains(r#""intent":"rewards.withdraw""#), "{t}");
    assert!(t.contains(r#""intent":"rewards.decide""#), "{t}");
    assert!(t.contains("10 coins free") && t.contains("40 held"), "{t}");

    // Another screen of the same display, not unlocked: not Pip's coins, nor Pip's Withdraw.
    let other = pair(&app).await;
    let t = card_text(&app, &scene, &other).await;
    assert!(!t.contains("free"), "{t}");
    assert!(!t.contains(r#""intent":"rewards.withdraw""#), "{t}");

    // Locked again: gone.
    let r = screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/lock"),
        &device,
        json!({}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let t = card_text(&app, &scene, &device).await;
    assert!(!t.contains("free"), "{t}");
    assert!(!t.contains(r#""intent":"rewards.withdraw""#), "{t}");
}

#[test]
fn the_card_is_on_the_chore_coins_pack() {
    let reg = den_dash::pack::Registry::builtin_only();
    let c = reg.card("ledger/rewards").expect("the rewards card");
    assert_eq!(String::from(c.entry.data), "rewards");
    let _ = Role::Child;
}

/// Household-facing only (D50, as approved): on a display guests see, the card shows nothing of the
/// rewards, the requests or anyone's coins.
#[tokio::test]
async fn a_display_guests_see_shows_no_rewards() {
    let (_st, app, scene) = household_seen_by(&[fixture::Role::Guest]).await;
    let device = pair(&app).await;
    let t = card_text(&app, &scene, &device).await;
    assert!(t.contains("Not shown on a display guests see"), "{t}");
    assert!(!t.contains("Cinema night") && !t.contains("coins"), "{t}");
}
