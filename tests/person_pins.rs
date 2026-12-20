//! Each person's own PIN at the wall (D49, ADR 0004), through the router as a screen and an
//! admin's browser use it: PINs set on Settings → Household (never a display's, and the reverse),
//! a screen unlocked as a person on two counts, acting as the display held to that person's grants
//! as well, logged as them, a chore's coins for whoever ticked it, every way such an unlock ends,
//! and the PINs never in the event log or an export.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::intent::{self, Actor};
use den_dash::samples;
use den_dash::store::{self, Store};
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PANEL: &str = "kitchen-panel";
/// The panel's own PIN (the adult key) and the people's.
const DISPLAY_PIN: &str = "2468";
const PIP_PIN: &str = "1357";
const JUNIPER_PIN: &str = "8642";
const ROWAN_PIN: &str = "97531";
const TEO_PIN: &str = "9753";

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
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

fn household_with(panel: impl FnOnce(&mut fixture::Audience)) -> (Arc<AppState>, Router) {
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    panel(
        &mut f
            .displays
            .iter_mut()
            .find(|d| d.id == PANEL)
            .unwrap()
            .audience,
    );
    let store = Store::open_in_memory().unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
}

fn household() -> (Arc<AppState>, Router) {
    household_with(|_| {})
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
    let claimed = get(
        app,
        &format!("/d/{PANEL}"),
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    claimed.cookie("dd_display").expect("a device token")
}

async fn set_pin(app: &Router, person: &str, pin: &str) -> Res {
    admin_form(
        app,
        &format!("/settings/household/people/{person}/pin"),
        &format!("pin={pin}"),
    )
    .await
}

/// The panel's PIN and Pip's, Juniper's, Rowan's and Teo's own.
async fn pins(app: &Router) {
    let r = admin_form(
        app,
        &format!("/settings/displays/{PANEL}/pin"),
        &format!("pin={DISPLAY_PIN}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for (p, pin) in [
        ("pip", PIP_PIN),
        ("juniper", JUNIPER_PIN),
        ("rowan", ROWAN_PIN),
        ("teo", TEO_PIN),
    ] {
        let r = set_pin(app, p, pin).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{p}: {}", r.body);
    }
}

async fn unlock(app: &Router, device: &str, body: Value) -> Res {
    screen_json(
        app,
        &format!("/api/v0/displays/{PANEL}/unlock"),
        device,
        body,
    )
    .await
}

async fn unlock_as(app: &Router, device: &str, person: &str, pin: &str) -> Res {
    unlock(app, device, json!({ "pin": pin, "person": person })).await
}

async fn info(app: &Router, device: &str) -> Value {
    get(
        app,
        &format!("/api/v0/displays/{PANEL}"),
        Some(&format!("dd_display={device}")),
    )
    .await
    .json()
}

async fn act(app: &Router, device: &str, body: Value) -> Res {
    screen_json(
        app,
        &format!("/api/v0/displays/{PANEL}/intents"),
        device,
        body,
    )
    .await
}

/// Every event with its detail, as JSON text (nothing has read the log yet in these tests).
fn log_text(st: &AppState) -> String {
    serde_json::to_string(
        &st.store
            .ledger_events(10_000)
            .unwrap()
            .iter()
            .map(|e| json!([e.actor, e.action, e.subject, e.detail]))
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

#[tokio::test]
async fn an_adult_sets_and_removes_a_persons_own_pin_never_a_displays() {
    let (st, app) = household();
    let r = set_pin(&app, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let hash = st.store.person_pin("pip").unwrap().expect("stored");
    assert!(hash.starts_with("$argon2id$"), "stored hashed");
    // Settings says only whether there is one.
    let page = get(
        &app,
        "/settings/household",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(page.body.contains("PIN set."), "{}", page.body);
    assert!(!page.body.contains(PIP_PIN) && !page.body.contains(&hash));

    // Refused: a service actor, a PIN that isn't 4 to 12 digits, nobody signed in.
    let r = set_pin(&app, "house-helper", "4444").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("a token, not a PIN"), "{}", r.body);
    assert!(st.store.person_pin("house-helper").unwrap().is_none());
    for bad in ["12", "abcd", "1234567890123"] {
        let r = set_pin(&app, "juniper", bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let stranger = send(
        &app,
        Request::post("/settings/household/people/juniper/pin")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("pin=5555"))
            .unwrap(),
    )
    .await;
    assert!(stranger.status.is_client_error());
    assert!(st.store.person_pin("juniper").unwrap().is_none());

    // A display's PIN is never a person's, and a person's never a display's: not saying whose.
    admin_form(
        &app,
        &format!("/settings/displays/{PANEL}/pin"),
        &format!("pin={DISPLAY_PIN}"),
    )
    .await;
    let r = set_pin(&app, "juniper", DISPLAY_PIN).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("That is a display&#39;s PIN"), "{}", r.body);
    assert!(st.store.person_pin("juniper").unwrap().is_none());
    let r = admin_form(
        &app,
        &format!("/settings/displays/{PANEL}/pin"),
        &format!("pin={PIP_PIN}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body.contains("That is someone&#39;s own PIN"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("Pip"), "never whose: {}", r.body);

    // Removed.
    let r = admin_form(&app, "/settings/household/people/pip/pin", "pin=&remove=1").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(st.store.person_pin("pip").unwrap().is_none());

    // Logged with no detail; never a PIN or a hash.
    let log = log_text(&st);
    assert!(log.contains("person_pin.set") && log.contains("person_pin.removed"));
    for secret in [PIP_PIN, DISPLAY_PIN, "$argon2"] {
        assert!(!log.contains(secret), "{secret} in the log: {log}");
    }
}

#[tokio::test]
async fn a_screen_unlocks_as_a_person_who_may_act_there_with_their_own_pin() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;

    // Offered: those with a PIN whose role acts on the panel (adults and children), not Teo (a
    // guest) and not Ada (no PIN).
    let i = info(&app, &device).await;
    let offered: Vec<&str> = i["unlock_as"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(offered, ["rowan", "juniper", "pip"]);
    assert!(i.get("unlocked_as").is_none());

    // Refused in the same words, before any PIN is checked: a guest here, nobody, no PIN, an
    // agent, an id that isn't one. Each counts at the display, so the display's own PIN (which
    // starts the count over) comes between.
    for batch in [["teo", "nobody", "ada"], ["house-helper", "Bad\nId", "teo"]] {
        for who in batch {
            let r = unlock_as(&app, &device, who, TEO_PIN).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{who}");
            assert!(
                r.body.contains("can't unlock this display"),
                "{who}: {}",
                r.body
            );
        }
        let r = unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        screen_json(
            &app,
            &format!("/api/v0/displays/{PANEL}/lock"),
            &device,
            json!({}),
        )
        .await;
    }
    // Pip's PIN is Pip's only.
    let r = unlock_as(&app, &device, "juniper", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("wrong PIN"));
    assert_eq!(info(&app, &device).await["locked"], true);

    let r = unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["as"], json!({ "id": "pip", "name": "Pip" }));
    let i = info(&app, &device).await;
    assert_eq!(i["locked"], false);
    assert_eq!(i["unlocked_as"]["id"], "pip");
    assert_eq!(i["unlocked_as"]["name"], "Pip");
    // How long it stays unlocked, on the server's clock: five minutes, give or take the test.
    let left = i["unlocked_as"]["seconds_left"].as_i64().unwrap();
    assert!((290..=300).contains(&left), "{left}");
    let log = log_text(&st);
    assert!(
        log.contains(r#""display.unlocked","kitchen-panel",{"as":"pip"}"#),
        "{log}"
    );
    assert!(
        log.contains(r#""display.unlock_refused","kitchen-panel",{"as":"juniper"}"#),
        "{log}"
    );

    // The display's own PIN unlocks as the display: nobody named.
    let r = unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(info(&app, &device).await.get("unlocked_as").is_none());
}

#[tokio::test]
async fn wrong_pins_count_at_the_display_and_for_the_person_and_a_right_one_clears_neither_for_the_other()
 {
    let (_st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    // Four wrong at the display's own PIN, then Pip's right PIN: it doesn't clear the display's
    // count, so one more wrong display PIN locks the display out.
    for _ in 0..4 {
        let r = unlock(&app, &device, json!({ "pin": "0000" })).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = unlock(&app, &device, json!({ "pin": "0000" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS, "{}", r.body);
    // Locked out at the display: nobody unlocks there, as anyone.
    let r = unlock_as(&app, &device, "juniper", JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);

    // On another install: five wrong of Juniper's at a display lock out both counts.
    let (_st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    for _ in 0..5 {
        let r = unlock_as(&app, &device, "juniper", "0000").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = unlock_as(&app, &device, "juniper", JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    let r = unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
    assert_eq!(
        r.status,
        StatusCode::TOO_MANY_REQUESTS,
        "a child's misses lock the display's own PIN too (accepted)"
    );
}

#[tokio::test]
async fn refusals_before_a_pin_count_only_at_the_display() {
    let (_st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    // Five tries naming someone who can't unlock here: the display's count is spent...
    for _ in 0..5 {
        let r = unlock_as(&app, &device, "teo", TEO_PIN).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // ...and Teo's own isn't: on a display where guests act, Teo still unlocks.
    let (_st, app) = household_with(|a| a.act = vec![Role::Adult, Role::Child, Role::Guest]);
    let device = pair(&app).await;
    pins(&app).await;
    let r = unlock_as(&app, &device, "teo", TEO_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

#[test]
fn a_person_at_a_display_may_do_only_what_both_may_and_never_confirms() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let at = |p: &str| Actor::AtDisplay {
        display: PANEL.into(),
        person: p.into(),
    };
    // The display lets adults act (everything), the child may not add an event: refused.
    assert!(intent::allowed(&store, &Actor::Display(PANEL.into()), "calendar.add_event").unwrap());
    assert!(!intent::allowed(&store, &at("pip"), "calendar.add_event").unwrap());
    assert!(intent::allowed(&store, &at("pip"), "lights.turn_on").unwrap());
    // The other way: a grant of the person's own the display's roles don't have.
    store
        .set_grants("person:juniper", &["calendar.add_event".into()], "test")
        .unwrap();
    assert!(intent::allowed(&store, &at("juniper"), "calendar.add_event").unwrap());
    store
        .set_grants("role:adult", &["lights.*".into()], "test")
        .unwrap();
    assert!(!intent::allowed(&store, &Actor::Display(PANEL.into()), "calendar.add_event").unwrap());
    assert!(
        !intent::allowed(&store, &at("juniper"), "calendar.add_event").unwrap(),
        "never more than the display"
    );
    // An adult at a display is no adult who confirms, and has no role of its own.
    assert!(!intent::may_confirm(&store, &at("rowan")).unwrap());
    assert!(intent::may_confirm(&store, &Actor::Person("rowan".into())).unwrap());
    assert_eq!(
        at("rowan").log_name(),
        "person:rowan (at display:kitchen-panel)"
    );
    assert_eq!(
        at("rowan").at_display_detail(),
        Some(json!({ "display": PANEL, "person": "rowan" }))
    );
    assert_eq!(Actor::Display(PANEL.into()).at_display(), None);
    assert_eq!(Actor::Admin.at_display(), None);
}

#[tokio::test]
async fn unlocked_as_a_person_the_screen_is_still_the_display() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    let r = unlock_as(&app, &device, "rowan", ROWAN_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // A sensitive intent is proposed for an adult, never carried out by the adult at the wall.
    let r = act(
        &app,
        &device,
        json!({ "intent": "ledger.post", "params": {
            "person": "pip", "unit": "ledger/coins", "amount": 3, "memo": "Extra" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let p = st
        .store
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .find(|p| p.intent == "ledger.post")
        .expect("proposed");
    assert_eq!(p.proposed_by, "person:rowan (at display:kitchen-panel)");
    let log = log_text(&st);
    assert!(
        log.contains(r#""display":"kitchen-panel""#) && log.contains(r#""person":"rowan""#),
        "the proposal's event says who and where: {log}"
    );

    // A binding the display may not see stays out of reach, whoever unlocked it.
    st.store
        .set_binding_audience("sample-lights", Some(&[Role::Service]), "test")
        .unwrap();
    let r = act(
        &app,
        &device,
        json!({ "intent": "lights.turn_on", "binding": "sample-lights", "params": { "light": "kitchen" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("not shown on this display"), "{}", r.body);
    let log = log_text(&st);
    assert!(
        log.contains(r#""reason":"that is not shown on this display","display":"kitchen-panel","person":"rowan""#)
            || log.contains(r#""display":"kitchen-panel","person":"rowan","reason":"that is not shown on this display""#),
        "a refusal says who and where: {log}"
    );

    // Locked again: refused, as the display is.
    let r = screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/lock"),
        &device,
        json!({}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = act(
        &app,
        &device,
        json!({ "intent": "timers.start", "params": { "name": "Tea", "seconds": 60 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("safe mode"), "{}", r.body);
    assert!(log_text(&st).contains(r#""display.locked","kitchen-panel",{"as":"rowan"}"#));
}

#[tokio::test]
async fn a_chore_ticked_as_a_person_pays_them_and_an_adult_has_the_last_word() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    let today = den_dash::chores::today_here(&st.store).unwrap();
    let item = format!("chore-feed-the-cat-{today}");
    // Feed the cat is Pip's; Juniper does it.
    let r = unlock_as(&app, &device, "juniper", JUNIPER_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = act(
        &app,
        &device,
        json!({ "intent": "tasks.complete_item", "params": { "list": "chores", "item": item } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let reg = st.registry().unwrap();
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap();
    let coins = |st: &AppState| -> Vec<String> {
        st.store
            .waiting_proposals()
            .unwrap()
            .into_iter()
            .filter(|p| p.intent == "ledger.post")
            .map(|p| p.params["person"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(coins(&st), ["juniper"], "whoever ticked it");

    // An adult names who did it on Settings → Chores: theirs instead.
    let r = admin_form(&app, "/settings/chores/feed-the-cat/done-by", "person=pip").await;
    assert!(
        r.status.is_redirection() || r.status == StatusCode::OK,
        "{}",
        r.body
    );
    den_dash::ledger::scan(&st.store, &reg, &st.integrations).unwrap();
    assert_eq!(coins(&st), ["pip"]);
}

#[tokio::test]
async fn every_change_to_the_person_ends_their_unlock_at_once() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    let unlocked_as = |app: Router, device: String| async move {
        info(&app, &device).await.get("unlocked_as").cloned()
    };

    // Their PIN changed.
    unlock_as(&app, &device, "juniper", JUNIPER_PIN).await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_some());
    set_pin(&app, "juniper", "11223344").await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());
    assert_eq!(info(&app, &device).await["locked"], true);

    // Their PIN removed.
    unlock_as(&app, &device, "juniper", "11223344").await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_some());
    admin_form(
        &app,
        "/settings/household/people/juniper/pin",
        "pin=&remove=1",
    )
    .await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());

    // Their role changed (a guest doesn't act on the panel, and keeps the PIN).
    unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_some());
    let r = admin_form(
        &app,
        "/settings/household/people/pip",
        "name=Pip&role=guest",
    )
    .await;
    assert!(r.status.is_redirection(), "{}", r.body);
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());
    assert_eq!(info(&app, &device).await["locked"], true);
    assert!(st.store.person_pin("pip").unwrap().is_some());

    // Removed from the household: their PIN goes with them.
    unlock_as(&app, &device, "rowan", ROWAN_PIN).await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_some());
    let r = admin_form(&app, "/settings/household/people/rowan/delete", "").await;
    assert!(r.status.is_redirection(), "{}", r.body);
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());
    assert!(st.store.person_pin("rowan").unwrap().is_none());

    // The open padlock, and a new unlock with the display's own PIN.
    let (_st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    unlock_as(&app, &device, "pip", PIP_PIN).await;
    screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/lock"),
        &device,
        json!({}),
    )
    .await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());
    unlock_as(&app, &device, "pip", PIP_PIN).await;
    unlock(&app, &device, json!({ "pin": DISPLAY_PIN })).await;
    assert!(unlocked_as(app.clone(), device.clone()).await.is_none());
    assert_eq!(info(&app, &device).await["locked"], false);
}

#[test]
fn a_households_file_keeps_its_peoples_pins_and_drops_those_it_leaves_out() {
    let store = Store::open_in_memory().unwrap();
    let f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    store.install_fixture(&f, "test").unwrap();
    store
        .set_person_pin(
            "pip",
            Some("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA"),
            "test",
        )
        .unwrap();
    store
        .set_person_pin(
            "juniper",
            Some("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA"),
            "test",
        )
        .unwrap();
    store
        .set_person_pin(
            "teo",
            Some("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA"),
            "test",
        )
        .unwrap();
    // The file keeps Pip, makes Juniper an agent, and leaves Teo out.
    let mut g = f.clone();
    g.people.retain(|p| p.id != "teo");
    // Its list item that named Teo names nobody now.
    for l in &mut g.lists {
        for i in &mut l.items {
            if i.person.as_deref() == Some("teo") {
                i.person = None;
            }
        }
    }
    for p in &mut g.people {
        if p.id == "juniper" {
            p.role = Role::Guest;
        }
    }
    store.replace_household(&g, "test").unwrap();
    assert!(store.person_pin("pip").unwrap().is_some());
    assert!(
        store.person_pin("juniper").unwrap().is_some(),
        "a new role keeps it"
    );
    assert!(store.person_pin("teo").unwrap().is_none());
}

#[test]
fn an_export_leaves_peoples_pins_out_and_says_so() {
    let from = tempfile::tempdir().unwrap();
    {
        let db = store::prepare_data_dir(from.path()).unwrap();
        let s = Store::open(&db).unwrap();
        s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        s.set_person_pin(
            "pip",
            Some("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA"),
            "test",
        )
        .unwrap();
    }
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    let e = den_dash::ops::export(from.path(), &file).unwrap();
    assert_eq!(e.left_out.person_pins, 1);
    assert!(
        e.left_out
            .to_do()
            .iter()
            .any(|l| l == "1 person's PINs: set them again on Settings → Household"),
        "{:?}",
        e.left_out.to_do()
    );
    let raw = std::fs::read(&file).unwrap();
    assert!(
        !raw.windows(9).any(|w| w == b"$argon2id"),
        "no PIN hash in the export"
    );
}

/// A person unlocked at a display who may no longer act there as themselves (here their role is
/// taken out of the display's audience.act behind the app's back, as a future audience setting
/// or a restore could) is not unlocked at all: never left acting with the display's own grants.
#[tokio::test]
async fn a_person_who_stops_qualifying_is_locked_out_not_left_as_the_display() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("den-dash.db");
    let f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    let store = Store::open(&path).unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    let app = web::router(st.clone());
    let device = pair(&app).await;
    pins(&app).await;
    let r = unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Children no longer act at this display; adults still do.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let raw: String = conn
        .query_row(
            "SELECT audience FROM displays WHERE id = ?1",
            [PANEL],
            |r| r.get(0),
        )
        .unwrap();
    let mut audience: Value = serde_json::from_str(&raw).unwrap();
    audience["act"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r != "child");
    assert!(
        audience["act"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "adult")
    );
    conn.execute(
        "UPDATE displays SET audience = ?1 WHERE id = ?2",
        rusqlite::params![audience.to_string(), PANEL],
    )
    .unwrap();

    // Something the display's adults may do and a child may not: refused, as on a locked screen.
    let r = act(
        &app,
        &device,
        json!({ "intent": "photos.hide", "params": { "photo": "p1" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("safe mode"), "{}", r.body);
    assert!(!log_text(&st).contains(r#""intent.executed","photos.hide""#));
    // The screen says it is locked, and as nobody.
    let v = info(&app, &device).await;
    assert!(v["unlocked_as"].is_null(), "{v}");
}

/// D59 meets D49: on a display with nothing until the PIN, a tap is refused and asks the screen to
/// unlock; the screen unlocks as a person with their own PIN and replays the tap, which then acts as
/// that person at the display. On an everyday display, a locked tap acts as the display itself.
#[tokio::test]
async fn a_tap_replayed_after_unlock_as_acts_as_that_person() {
    let (st, app) = household();
    let device = pair(&app).await;
    pins(&app).await;
    let tap =
        |name: &str| json!({ "intent": "timers.start", "params": { "name": name, "seconds": 60 } });
    let ran = |st: &AppState, actor: &str| {
        st.store
            .recent_events(50)
            .unwrap()
            .iter()
            .any(|e| e.actor == actor && e.action == "intent.executed")
    };
    let as_pip = format!("person:pip (at display:{PANEL})");

    // Nothing until the PIN (the panel's default): refused, asking to unlock first.
    let r = act(&app, &device, tap("first")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert_eq!(r.json()["unlock"], true);
    // The pad unlocks as Pip; the screen replays the same tap.
    let r = unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let r = act(&app, &device, tap("first")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        ran(&st, &as_pip),
        "the replayed tap acts as Pip at the display"
    );

    // Everyday taps: locked again, the tap acts as the display.
    admin_form(
        &app,
        &format!("/settings/displays/{PANEL}/while-locked"),
        "while_locked=everyday",
    )
    .await;
    screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/lock"),
        &device,
        json!({}),
    )
    .await;
    let r = act(&app, &device, tap("second")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(ran(&st, &format!("display:{PANEL}")));
}

/// A display not in safe mode offers Unlock as… too (ADR 0004): unlocked as a person there, its
/// taps are that person's at the display, held to both their grants and the display's; locked
/// again, they are the display's.
#[tokio::test]
async fn a_display_not_in_safe_mode_unlocks_as_a_person_too() {
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    f.displays
        .iter_mut()
        .find(|d| d.id == PANEL)
        .unwrap()
        .safe_mode = false;
    let store = Store::open_in_memory().unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    let app = web::router(st.clone());
    let device = pair(&app).await;
    pins(&app).await;

    // Not locked, and it says who may unlock as themselves.
    let v = info(&app, &device).await;
    assert_eq!(v["safe_mode"], false, "{v}");
    assert_eq!(v["locked"], false, "{v}");
    assert!(
        v["unlock_as"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == "pip"),
        "{v}"
    );

    // As the display, an adult-only everyday thing works (its act roles include adults).
    let hide = json!({ "intent": "photos.hide", "params": { "photo": "p1" } });
    let r = act(&app, &device, hide.clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Unlocked as a child: their taps are theirs, and held to their grants too.
    let r = unlock_as(&app, &device, "pip", PIP_PIN).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = info(&app, &device).await;
    assert_eq!(v["unlocked_as"]["id"], "pip", "{v}");
    let r = act(&app, &device, hide.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = act(
        &app,
        &device,
        json!({ "intent": "timers.start", "params": { "name": "Tea", "seconds": 60 } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let log = log_text(&st);
    assert!(
        log.contains("person:pip (at display:kitchen-panel)"),
        "logged as the child at the display: {log}"
    );

    // Locked again: the display's own taps, as before.
    let r = screen_json(
        &app,
        &format!("/api/v0/displays/{PANEL}/lock"),
        &device,
        json!({}),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v = info(&app, &device).await;
    assert!(v["unlocked_as"].is_null(), "{v}");
    let r = act(&app, &device, hide).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
