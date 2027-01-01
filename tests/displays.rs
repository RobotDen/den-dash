//! Displays for real, through the router as a screen and an admin's browser would use them:
//! pairing by an on-screen code (D32), safe mode with a PIN (D37), and what a display's audience
//! may see.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::samples;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Res {
    /// The value a `Set-Cookie` header gives `name`, if any.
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

fn household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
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

async fn screen_json(app: &Router, uri: &str, device: &str, body: serde_json::Value) -> Res {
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

/// The sample household with nothing bound: a fresh install before anyone connects a service.
fn unbound_household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
}

/// Open a display on a new screen, have the admin enter its code, and return the device token.
async fn pair(app: &Router, display: &str) -> String {
    let first = get(app, &format!("/d/{display}"), None).await;
    assert_eq!(first.status, StatusCode::OK);
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = admin_form(
        app,
        &format!("/settings/displays/{display}/pair"),
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = get(
        app,
        &format!("/d/{display}"),
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert_eq!(claimed.status, StatusCode::SEE_OTHER);
    claimed.cookie("dd_display").expect("a device token")
}

#[tokio::test]
async fn a_screen_pairs_once_by_the_code_it_shows() {
    let (_, app) = household();

    // An unpaired screen sees a code, not the display, and nothing of the display's data.
    let first = get(&app, "/d/kitchen-panel", None).await;
    assert_eq!(first.status, StatusCode::OK);
    assert!(first.body.contains("Pair this screen"));
    assert!(
        !first.body.contains("Feed the cat"),
        "no data before pairing"
    );
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    assert_eq!(code.len(), 10);
    assert!(
        first
            .body
            .contains(&format!("{}-{}", &code[..5], &code[5..]))
    );
    let set = first.headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_string();
    assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
    assert_eq!(
        get(&app, "/api/v0/displays/kitchen-panel", None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get(
            &app,
            "/api/v0/displays/kitchen-panel/scenes/day-board",
            None
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // While it waits, the same screen sees the same code again.
    let again = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert!(again.body.contains(&code[..5]) && again.cookie("dd_pairing").is_none());

    // The admin enters it, in any case and with any separators; a wrong code is refused.
    let wrong = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        "code=AAAAA-BBBBB",
    )
    .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let typed = format!("{}+{}", code[..5].to_lowercase(), &code[5..]);
    let ok = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={typed}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    // A code approves once, and only for its own display.
    let twice = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(twice.status, StatusCode::FORBIDDEN);

    // The screen's next look claims it: a device token, and the display.
    let claimed = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert_eq!(claimed.status, StatusCode::SEE_OTHER);
    let device = claimed.cookie("dd_display").unwrap();
    assert_eq!(claimed.cookie("dd_pairing").as_deref(), Some(""));
    let shown = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(shown.status, StatusCode::OK);
    assert!(shown.body.contains("Feed the cat"));
    assert_eq!(
        get(
            &app,
            "/api/v0/displays/kitchen-panel",
            Some(&format!("dd_display={device}"))
        )
        .await
        .status,
        StatusCode::OK
    );

    // The pairing is used up: showing the old cookie again starts over with a new code.
    let replay = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert!(replay.body.contains("Pair this screen"));
    assert_ne!(replay.cookie("dd_pairing").unwrap(), pairing);

    // A screen paired with one display can't open another.
    let other = get(
        &app,
        "/d/hall-glance",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert!(other.body.contains("Pair this screen"));
    assert_eq!(
        get(
            &app,
            "/api/v0/displays/hall-glance",
            Some(&format!("dd_display={device}"))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // Forgetting a display's screens unpairs them.
    admin_form(&app, "/settings/displays/kitchen-panel/unpair", "").await;
    let gone = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert!(gone.body.contains("Pair this screen"));
}

#[tokio::test]
async fn wrong_codes_lock_a_display_out_for_a_while() {
    let (_, app) = household();
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    for _ in 0..den_dash::display_web::PAIR_POLICY.max_failures {
        let r = admin_form(
            &app,
            "/settings/displays/kitchen-panel/pair",
            "code=AAAAA-BBBBB",
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    // Locked out: even the right code is refused now, and the code is not used up.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // Other displays are not affected.
    let hall = get(&app, "/d/hall-glance", None).await;
    let hall_code = hall.cookie("dd_pairing").unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/hall-glance/pair",
        &format!("code={}", hall_code.split_once('.').unwrap().1),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn pairing_needs_the_admin() {
    let (_, app) = household();
    let first = get(&app, "/d/kitchen-panel", None).await;
    let code = first.cookie("dd_pairing").unwrap();
    let code = code.split_once('.').unwrap().1;
    let r = send(
        &app,
        Request::post("/settings/displays/kitchen-panel/pair")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("code={code}")))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn safe_mode_refuses_every_action_until_the_pin() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    let act = |intent: &str| serde_json::json!({ "intent": intent, "params": { "light": "light.kitchen" } });

    // Locked: every action is refused, and logged.
    let info = get(
        &app,
        "/api/v0/displays/kitchen-panel",
        Some(&format!("dd_display={device}")),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&info.body).unwrap();
    assert_eq!(v["locked"], true);
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        act("lights.turn_on"),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("safe mode"), "{}", r.body);
    assert!(
        st.store
            .recent_events(5)
            .unwrap()
            .iter()
            .any(|e| e.actor == "display:kitchen-panel" && e.action == "intent.denied")
    );

    // No PIN yet: nobody can unlock it.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::CONFLICT);

    // The admin sets one; it is stored hashed.
    let set = admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    let phc = st.store.display_pin("kitchen-panel").unwrap().unwrap();
    assert!(phc.starts_with("$argon2id$") && !phc.contains("2468"));
    assert_eq!(
        admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=12")
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // A wrong PIN is refused; the right one unlocks this screen.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "1357" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let info = get(
        &app,
        "/api/v0/displays/kitchen-panel",
        Some(&format!("dd_display={device}")),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&info.body).unwrap();
    assert_eq!(v["locked"], false);

    // Unlocked, the action is no longer refused for safe mode (it goes on to grants and
    // bindings: no lights are bound in the sample).
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        act("lights.turn_on"),
    )
    .await;
    assert!(!r.body.contains("safe mode"), "{}", r.body);

    // Locking it again refuses again; so does a new PIN, which ends every unlock.
    screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/lock",
        &device,
        serde_json::json!({}),
    )
    .await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        act("lights.turn_on"),
    )
    .await;
    assert!(r.body.contains("safe mode"));
    screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=97531").await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        act("lights.turn_on"),
    )
    .await;
    assert!(r.body.contains("safe mode"));
}

#[tokio::test]
async fn wrong_pins_lock_the_screen_out() {
    let (_, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    for _ in 0..5 {
        let r = screen_json(
            &app,
            "/api/v0/displays/kitchen-panel/unlock",
            &device,
            serde_json::json!({ "pin": "0000" }),
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn a_display_acts_only_as_its_audience_may() {
    let (_, app) = household();
    // The hall glance lets nobody act: even unlocked, nothing is granted.
    let device = pair(&app, "hall-glance").await;
    admin_form(&app, "/settings/displays/hall-glance/pin", "pin=2468").await;
    screen_json(
        &app,
        "/api/v0/displays/hall-glance/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    let r = screen_json(
        &app,
        "/api/v0/displays/hall-glance/intents",
        &device,
        serde_json::json!({ "intent": "lights.turn_on", "params": { "light": "light.hall" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("not granted"), "{}", r.body);
    // And a display can't act on another display's behalf.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": "lights.turn_on" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

/// The sample household with the kitchen panel for children and guests alone: they see it and act
/// there, and no adult is in its audience.
fn children_and_guests() -> (Arc<AppState>, Router) {
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    let panel = f
        .displays
        .iter_mut()
        .find(|d| d.id == "kitchen-panel")
        .unwrap();
    panel.audience.see = vec![Role::Child, Role::Guest];
    panel.audience.act = vec![Role::Child, Role::Guest];
    let store = Store::open_in_memory().unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
}

#[tokio::test]
async fn a_childrens_display_only_proposes_a_sensitive_intent_and_nothing_runs() {
    let (st, app) = children_and_guests();
    let device = pair(&app, "kitchen-panel").await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // Children and guests may cancel timers (their grants), and the admin has made cancelling one
    // sensitive: the display may ask, but only an adult can let it happen (D44).
    let r = admin_form(
        &app,
        "/settings/intents/sensitivity",
        "intent=timers.cancel&value=sensitive",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let ran = |st: &AppState| {
        st.store
            .recent_events(200)
            .unwrap()
            .iter()
            .filter(|e| e.action == "intent.executed" || e.action == "intent.failed")
            .count()
    };
    let before = ran(&st);

    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": "timers.cancel", "params": { "timer": "pasta" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["status"], "proposed", "{}", r.body);

    // It waits for an adult, as the display's, and nothing was carried out.
    let waiting = st.store.waiting_proposals().unwrap();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].intent, "timers.cancel");
    assert_eq!(waiting[0].proposed_by, "display:kitchen-panel");
    assert_eq!(waiting[0].params["timer"], "pasta");
    assert_eq!(ran(&st), before, "nothing may run before an adult confirms");

    // A sensitive intent the display's audience isn't granted is refused outright: not even
    // proposed.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": "tasks.remove_item", "params": { "list": "chores", "item": "x" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("not granted"), "{}", r.body);
    assert_eq!(st.store.waiting_proposals().unwrap().len(), 1);
    assert_eq!(ran(&st), before);
}

#[tokio::test]
async fn data_outside_a_displays_audience_is_never_sent() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    // The sample binds the family calendar; the kitchen panel shows to adults, children and
    // guests. Limit the calendar to adults: the panel's calendar card then carries nothing of it.
    let calendar = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "calendar")
        .expect("the sample binds a calendar");
    st.store
        .set_binding_audience(&calendar.id, Some(&[Role::Adult]), "test")
        .unwrap();
    let d = st.store.display("kitchen-panel").unwrap().unwrap();
    let scene_with_agenda = d
        .scenes
        .iter()
        .find(|s| s.layout.cards.iter().any(|c| c.kind == "agenda"));
    if let Some(s) = scene_with_agenda {
        let r = get(
            &app,
            &format!("/api/v0/displays/kitchen-panel/scenes/{}", s.id),
            Some(&format!("dd_display={device}")),
        )
        .await;
        assert!(r.body.contains("Not shown on this display"), "{}", r.body);
    }
    assert!(!web::audience_may_see(&st.store, &d, &calendar).unwrap());
    // Back to everyone: shown.
    st.store
        .set_binding_audience(&calendar.id, None, "test")
        .unwrap();
    assert!(web::audience_may_see(&st.store, &d, &calendar).unwrap());
    // Lab status is for adults and service actors unless an admin says otherwise.
    assert_eq!(
        web::default_audience(den_dash::capability::Capability::Status),
        Some(vec![Role::Adult, Role::Service])
    );
}

#[tokio::test]
async fn who_is_home_never_shows_to_a_guest_facing_screen_unless_an_adult_says_so() {
    let (st, _app) = household();
    let reg = st.registry().unwrap();
    let presence = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability == den_dash::capability::Capability::Presence)
        .expect("the sample's presence binding");
    // The household's own (adults and children) and service actors, by default.
    assert_eq!(
        web::default_audience(den_dash::capability::Capability::Presence),
        Some(vec![Role::Adult, Role::Child, Role::Service])
    );
    // A day board shows to guests too: who's home and away isn't sent to it...
    let t = reg.display_template("day-board/day-board").unwrap();
    let board = t.template.display("hall-board", "Hall board", "kitchen");
    assert!(board.audience.see.contains(&Role::Guest));
    st.store.create_display(&board, "test").unwrap();
    let d = st.store.display("hall-board").unwrap().unwrap();
    assert!(!web::audience_may_see(&st.store, &d, &presence).unwrap());
    // ...until an adult lets guests see it (the binding's audience on Settings).
    st.store
        .set_binding_audience(
            &presence.id,
            Some(&[Role::Adult, Role::Child, Role::Guest]),
            "test",
        )
        .unwrap();
    assert!(web::audience_may_see(&st.store, &d, &presence).unwrap());
    // A display for the household alone shows it by default.
    st.store
        .set_binding_audience(&presence.id, None, "test")
        .unwrap();
    let mut family = t
        .template
        .display("family-board", "Family board", "kitchen");
    family.audience.see = vec![Role::Adult, Role::Child];
    st.store.create_display(&family, "test").unwrap();
    let d = st.store.display("family-board").unwrap().unwrap();
    assert!(web::audience_may_see(&st.store, &d, &presence).unwrap());
}

#[tokio::test]
async fn scene_rules_are_data_and_the_server_says_which_hold() {
    let (_, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    let ask = |q: &str| {
        let app = app.clone();
        let device = device.clone();
        let q = q.to_string();
        async move {
            let r = get(
                &app,
                &format!("/api/v0/displays/kitchen-panel/rules?{q}"),
                Some(&format!("dd_display={device}")),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<serde_json::Value>(&r.body).unwrap()
        }
    };
    // The sample's rule: from 21:00 to 06:00 the panel shows its night scene, until it clears.
    let v = ask("scene=day-board&idle=0&hour=22&minute=5&weekday=3").await;
    // The night rule holds; the idle rule (five minutes untouched) doesn't.
    assert_eq!(v["holds"], serde_json::json!([true, false]));
    assert_eq!(v["show"]["scene"], "night");
    assert_eq!(v["show"]["back"], "clear");
    // Already there: nothing to move to, but the rule still holds.
    let v = ask("scene=night&idle=0&hour=22&minute=5&weekday=3").await;
    assert!(v["show"].is_null() && v["holds"][0] == true);
    // In the morning it no longer holds: the screen goes back by itself.
    let v = ask("scene=night&idle=0&hour=7&minute=0&weekday=3").await;
    assert_eq!(v["holds"], serde_json::json!([false, false]));
    // Out-of-range times are refused; an unpaired screen gets nothing.
    let r = get(
        &app,
        "/api/v0/displays/kitchen-panel/rules?scene=night&hour=24",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let r = get(
        &app,
        "/api/v0/displays/kitchen-panel/rules?scene=night",
        None,
    )
    .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

#[test]
fn a_rule_must_parse_and_name_a_scene_of_its_display() {
    let base = samples::SAMPLE_HOUSEHOLD;
    for (bad, needle) in [
        (
            "when = \"hour >= 21 || hour < 6\"\nshow = \"nowhere\"",
            "unknown scene nowhere",
        ),
        (
            "when = \"temperature > 20\"\nshow = \"night\"",
            "unknown name",
        ),
        ("when = \"hour >=\"\nshow = \"night\"", "when"),
    ] {
        let text = base.replacen(
            "when = \"hour >= 21 || hour < 6\"\nshow = \"night\"",
            bad,
            1,
        );
        let err = fixture::parse(&text).unwrap_err();
        assert!(err.contains(needle), "{bad}: {err}");
    }
}

#[tokio::test]
async fn an_admin_starts_a_display_from_a_template_and_pairs_it() {
    let (st, app) = household();
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(page.body.contains("value=\"day-board/day-board\""));
    assert!(page.body.contains("value=\"picture-frame/picture-frame\""));

    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Dining+room&place=kitchen&template=day-board%2Fday-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = st.store.display("dining-room").unwrap().expect("created");
    assert_eq!(d.place, "kitchen");
    assert!(d.safe_mode);
    // The board, music, the picture show and the night clock; the night rule first, then idle. Every
    // scene shows the timers, so a timer that finishes on any of them chimes.
    assert_eq!(
        d.scenes.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        [
            "board", "music", "home", "week", "house", "rewards", "notes", "sprint", "practice",
            "pictures", "night"
        ]
    );
    for s in &d.scenes {
        assert!(
            s.layout.cards.iter().any(|c| c.kind == "timers"),
            "scene {} shows the timers",
            s.id
        );
    }
    let rules = st.store.display_rules("dining-room").unwrap().unwrap();
    assert_eq!(rules[0]["show"], "sprint");
    assert_eq!(rules[1]["show"], "night");
    assert_eq!(rules[2]["show"], "pictures");
    assert!(
        st.store
            .recent_events(5)
            .unwrap()
            .iter()
            .any(|e| e.action == "display.created" && e.subject == "dining-room")
    );

    // A second one with the same name gets its own id; a bad place or template is refused.
    admin_form(
        &app,
        "/settings/displays/new",
        "name=Dining+room&place=kitchen&template=picture-frame%2Fpicture-frame",
    )
    .await;
    assert!(st.store.display("dining-room-2").unwrap().is_some());
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Attic&place=attic&template=day-board%2Fday-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("unknown place"), "{}", r.body);
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Attic&place=kitchen&template=day-board%2Fnothing",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // It pairs like any display, and idling for five minutes moves it to the picture show.
    let device = pair(&app, "dining-room").await;
    let shown = get(
        &app,
        "/d/dining-room",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(shown.status, StatusCode::OK);
    let v = get(
        &app,
        "/api/v0/displays/dining-room/rules?scene=board&idle=301&hour=12&minute=0&weekday=2",
        Some(&format!("dd_display={device}")),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&v.body).unwrap();
    assert_eq!(v["show"]["scene"], "pictures");
    assert_eq!(v["show"]["back"], "touch");
    // A clean-up sprint (D54) comes before it, and a screen already there stays there.
    st.store.start_sprint(10, 3, None, "test").unwrap();
    for (scene, goes) in [
        ("board", serde_json::json!("sprint")),
        ("sprint", serde_json::Value::Null),
    ] {
        let v = get(
            &app,
            &format!(
                "/api/v0/displays/dining-room/rules?scene={scene}&idle=301&hour=12&minute=0&weekday=2"
            ),
            Some(&format!("dd_display={device}")),
        )
        .await;
        let v: serde_json::Value = serde_json::from_str(&v.body).unwrap();
        assert_eq!(v["show"]["scene"], goes, "{scene}");
    }
    // Creating needs the admin.
    let r = send(
        &app,
        Request::post("/settings/displays/new")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(
                "name=X&place=kitchen&template=day-board%2Fday-board",
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_display_cant_act_on_what_its_audience_may_not_see() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    // The sample's default task list, limited to adults: the kitchen panel also shows to guests.
    let tasks = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "tasks" && b.is_default)
        .expect("the sample binds every capability");
    st.store
        .set_binding_audience(&tasks.id, Some(&[Role::Adult]), "test")
        .unwrap();
    let add =
        serde_json::json!({ "intent": "tasks.add_item", "params": { "list": "x", "text": "y" } });
    // Named, or by default: either way refused.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        add.clone(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("not shown on this display"), "{}", r.body);
    let mut named = add;
    named["binding"] = tasks.id.clone().into();
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        named,
    )
    .await;
    assert!(r.body.contains("not shown on this display"), "{}", r.body);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_pin_guesses_are_held_to_the_limit() {
    let (_, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    // 60 guesses at once, the right one among them: one check at a time, each counted first.
    let mut tasks = Vec::new();
    for i in 0..60 {
        let (app, device) = (app.clone(), device.clone());
        let pin = if i == 37 {
            "2468".to_string()
        } else {
            format!("{:04}", 1000 + i)
        };
        tasks.push(tokio::spawn(async move {
            screen_json(
                &app,
                "/api/v0/displays/kitchen-panel/unlock",
                &device,
                serde_json::json!({ "pin": pin }),
            )
            .await
            .status
        }));
    }
    let mut checked = 0;
    let mut refused_busy = 0;
    for t in tasks {
        match t.await.unwrap() {
            StatusCode::OK | StatusCode::FORBIDDEN => checked += 1,
            StatusCode::TOO_MANY_REQUESTS => refused_busy += 1,
            other => panic!("{other}"),
        }
    }
    assert!(checked <= 5, "at most five PINs were checked: {checked}");
    assert!(refused_busy >= 55, "{refused_busy}");
}

#[tokio::test]
async fn a_flood_of_new_screens_cant_push_out_a_waiting_code() {
    let (_, app) = household();
    // The admin's screen asks first.
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    // Twenty more cookieless requests: four more codes, then no more until one goes.
    let mut busy = 0;
    for _ in 0..20 {
        let r = get(&app, "/d/kitchen-panel", None).await;
        if r.status == StatusCode::SERVICE_UNAVAILABLE {
            assert!(r.cookie("dd_pairing").is_none());
            busy += 1;
        }
    }
    assert_eq!(busy, 16);
    // The first code still works.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
}

#[tokio::test]
async fn the_media_guard_follows_the_screen_and_its_audience() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    let photos = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "photos" && b.is_default)
        .expect("the sample binds every capability");
    let headers = |cookie: &str| {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, cookie.parse().unwrap());
        h
    };
    let screen = headers(&format!("dd_display={device}"));
    let admin = headers(&format!("dd_admin={ADMIN}"));
    let nobody = HeaderMap::new();
    let guard = den_dash::display_web::request_may_see;
    assert!(guard(&st, &screen, &photos).unwrap());
    assert!(guard(&st, &admin, &photos).unwrap());
    assert!(!guard(&st, &nobody, &photos).unwrap());
    st.store
        .set_binding_audience(&photos.id, Some(&[Role::Adult]), "test")
        .unwrap();
    assert!(
        !guard(&st, &screen, &photos).unwrap(),
        "guests may stand there"
    );
    assert!(guard(&st, &admin, &photos).unwrap());
}

#[tokio::test]
async fn the_admin_clears_waiting_codes_so_new_screens_can_pair() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    for _ in 0..5 {
        get(&app, "/d/kitchen-panel", None).await;
    }
    let busy = get(&app, "/d/kitchen-panel", None).await;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body.contains("5 codes waiting, shown just now"),
        "{}",
        page.body
    );

    // Only the admin, from this site.
    let r = send(
        &app,
        Request::post("/settings/displays/kitchen-panel/clear-codes")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = send(
        &app,
        Request::post("/settings/displays/kitchen-panel/clear-codes")
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .header(header::HOST, "den.example")
            .header(header::ORIGIN, "https://elsewhere.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(st.store.waiting_pairings("kitchen-panel").unwrap(), 5);

    let r = admin_form(&app, "/settings/displays/kitchen-panel/clear-codes", "").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("Cleared 5 waiting codes"), "{}", r.body);
    assert_eq!(st.store.waiting_pairings("kitchen-panel").unwrap(), 0);
    assert!(
        st.store
            .recent_events(3)
            .unwrap()
            .iter()
            .any(|e| e.action == "display.pairing_codes_cleared")
    );
    // A new screen gets a code again, and the paired one is still paired.
    let fresh = get(&app, "/d/kitchen-panel", None).await;
    assert!(fresh.cookie("dd_pairing").is_some());
    let shown = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert!(shown.body.contains("Feed the cat"));
}

#[tokio::test]
async fn the_displays_page_shows_a_code_accepted_then_the_screen_paired() {
    let (_, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    // A waiting code, with its age and how long codes last.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("1 code waiting, shown just now; codes expire after 5 minutes"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("http-equiv=\"refresh\""));

    // Entered: back to the Displays page, which says the code is accepted and checks again.
    let ok = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER);
    let to = ok.headers[header::LOCATION].to_str().unwrap().to_string();
    assert_eq!(to, "/settings/displays?waiting=kitchen-panel&had=0");
    let page = get(&app, &to, Some(&admin)).await;
    assert!(
        page.body
            .contains("Code accepted: waiting for the screen to pick it up"),
        "{}",
        page.body
    );
    assert!(page.body.contains("http-equiv=\"refresh\" content=\"3\""));
    assert!(page.body.contains("0 paired screens"));
    assert!(
        !page.body.contains("code waiting"),
        "an accepted code is not listed as waiting"
    );

    // The screen picks it up; the page says so and stops checking.
    let claimed = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert_eq!(claimed.status, StatusCode::SEE_OTHER);
    let page = get(&app, &to, Some(&admin)).await;
    assert!(
        page.body.contains("Kitchen panel: the screen is paired."),
        "{}",
        page.body
    );
    assert!(page.body.contains("1 paired screen"));
    assert!(!page.body.contains("http-equiv=\"refresh\""));
    assert!(!page.body.contains("Code accepted"));
}

#[tokio::test]
async fn a_browser_that_signs_in_as_the_admin_leaves_no_code_behind() {
    let (st, app) = household();
    // The admin's browser opens a display before signing in, and is shown a code.
    let first = get(&app, "/d/kitchen-panel", None).await;
    let set = first
        .headers
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .find(|c| c.starts_with("dd_pairing="))
        .unwrap();
    assert!(
        set.contains("Path=/;"),
        "the sign-in page must see it: {set}"
    );
    let pairing = first.cookie("dd_pairing").unwrap();
    assert_eq!(st.store.waiting_pairings("kitchen-panel").unwrap(), 1);

    // It signs in: its code goes, and so does the cookie.
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = send(
        &app,
        Request::post("/admin")
            .header(header::COOKIE, format!("dd_pairing={pairing}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("code={code}")))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(r.cookie("dd_admin").is_some());
    assert_eq!(r.cookie("dd_pairing").as_deref(), Some(""));
    assert_eq!(st.store.waiting_pairings("kitchen-panel").unwrap(), 0);
}

#[tokio::test]
async fn the_admin_opening_a_display_drops_a_code_its_browser_still_holds() {
    let (st, app) = household();
    let first = get(&app, "/d/hall-glance", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    // A screen elsewhere is waiting too: its code stays.
    get(&app, "/d/hall-glance", None).await;
    assert_eq!(st.store.waiting_pairings("hall-glance").unwrap(), 2);

    let r = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_admin={ADMIN}; dd_pairing={pairing}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.cookie("dd_pairing").as_deref(), Some(""));
    assert_eq!(st.store.waiting_pairings("hall-glance").unwrap(), 1);
}

/// The words the admin's browser gets about why it can't be a screen.
const ADMIN_BROWSER: &str = "This browser is signed in to Settings, so it shows a preview and can't be one of this display's screens. To use this device as a screen, open this page in a private window or another browser.";

#[tokio::test]
async fn the_admins_preview_says_why_it_cannot_be_a_screen() {
    let (_, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    // On the page the server draws, and in what the board script reads.
    let page = get(&app, "/d/kitchen-panel", Some(&admin)).await;
    assert_eq!(page.status, StatusCode::OK);
    let escaped = ADMIN_BROWSER.replace('\'', "&#39;");
    assert!(
        page.body.contains(&escaped) || page.body.contains(ADMIN_BROWSER),
        "{}",
        page.body
    );
    let info = get(&app, "/api/v0/displays/kitchen-panel", Some(&admin)).await;
    let v: serde_json::Value = serde_json::from_str(&info.body).unwrap();
    assert_eq!(v["preview_note"], ADMIN_BROWSER);
    // A paired screen is one of the display's screens: nothing of the kind.
    let device = pair(&app, "kitchen-panel").await;
    let screen = format!("dd_display={device}");
    let page = get(&app, "/d/kitchen-panel", Some(&screen)).await;
    assert!(
        !page.body.contains("signed in to Settings"),
        "{}",
        page.body
    );
    let info = get(&app, "/api/v0/displays/kitchen-panel", Some(&screen)).await;
    let v: serde_json::Value = serde_json::from_str(&info.body).unwrap();
    assert!(v.get("preview_note").is_none(), "{v}");
}

#[tokio::test]
async fn a_code_dropped_as_the_admins_says_why_and_never_pairs() {
    let (st, app) = household();
    // The admin's own browser (a phone signed in to Settings, say) opens the display and is shown
    // a code; opened again as the admin, the code is dropped.
    let first = get(&app, "/d/kitchen-panel", None).await;
    let pairing = first.cookie("dd_pairing").unwrap();
    let code = pairing.split_once('.').unwrap().1.to_string();
    get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_admin={ADMIN}; dd_pairing={pairing}")),
    )
    .await;
    assert_eq!(st.store.waiting_pairings("kitchen-panel").unwrap(), 0);

    // Entered on Displays: refused, saying why, not "wrong, used or expired".
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(r.body.contains("That code was dropped."), "{}", r.body);
    assert!(
        r.body
            .contains("signed in to Settings, so it shows a preview"),
        "{}",
        r.body
    );
    assert!(!r.body.contains("wrong, used or expired"), "{}", r.body);
    // And it never pairs: the browser that held it gets no device token.
    let after = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_pairing={pairing}")),
    )
    .await;
    assert!(after.cookie("dd_display").is_none());
    assert_eq!(st.store.paired_devices("kitchen-panel").unwrap(), 0);

    // Any other wrong code still gets the usual words.
    let wrong = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        "code=AAAAA-BBBBB",
    )
    .await;
    assert!(wrong.body.contains("That code is wrong, used or expired."));
}

#[tokio::test]
async fn an_expired_code_on_a_display_with_a_screen_is_not_reported_as_paired() {
    let (st, app) = household();
    pair(&app, "kitchen-panel").await;
    // A second screen's code is entered, then left to expire unclaimed.
    let other = get(&app, "/d/kitchen-panel", None).await;
    let code = other
        .cookie("dd_pairing")
        .unwrap()
        .split_once('.')
        .unwrap()
        .1
        .to_string();
    let ok = admin_form(
        &app,
        "/settings/displays/kitchen-panel/pair",
        &format!("code={code}"),
    )
    .await;
    let to = ok.headers[header::LOCATION].to_str().unwrap().to_string();
    assert!(to.ends_with("&had=1"), "{to}");
    st.store.clear_pairings("kitchen-panel", "test").unwrap();
    let page = get(&app, &to, Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(!page.body.contains("the screen is paired"), "{}", page.body);
    assert!(
        page.body.contains("didn&#39;t pick its code up in time"),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn a_day_board_starts_with_dinner_and_groceries_chosen_and_dims_at_night() {
    let (st, app) = household();
    // The form offers the default bindings' calendars and lists, with the ones whose names say so
    // chosen to start with.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains("<option value=\"dinners\" selected>Dinners</option>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("<option value=\"groceries\" selected>Groceries</option>")
    );
    assert!(
        page.body
            .contains("<option value=\"countdowns\" selected>Countdowns</option>"),
        "{}",
        page.body
    );

    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board&dinner_calendar=dinners&groceries_list=groceries&countdown_calendar=countdowns",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    let board = d.scenes.iter().find(|s| s.id == "board").unwrap();
    let card = |id: &str| {
        board
            .layout
            .cards
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .settings
            .clone()
    };
    assert_eq!(card("dinner")["calendar"], "dinners");
    assert_eq!(card("groceries")["list"], "groceries");
    assert_eq!(card("countdown")["calendar"], "countdowns");
    // The template's clock is 24-hour unless the form says otherwise.
    assert_eq!(card("clock")["hour_cycle"], "24h");
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Hall&place=kitchen&template=day-board%2Fday-board&hour_cycle=12h",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let hall = st.store.display("hall").unwrap().unwrap();
    for s in &hall.scenes {
        for c in s.layout.cards.iter().filter(|c| c.kind == "clock") {
            assert_eq!(c.settings["hour_cycle"], "12h", "{}", s.id);
        }
    }
    // The calendar card leaves the dinners to the dinner card.
    assert_eq!(card("agenda")["skip_calendar"], "dinners");

    // The night scene is dark from the server's first page, before any script runs.
    let night = get(
        &app,
        "/d/kitchen-wall?scene=night",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert_eq!(night.status, StatusCode::OK);
    assert!(
        night.body.contains("<html lang=\"en\" class=\"dd-dim\">"),
        "{}",
        night.body
    );
    let day = get(&app, "/d/kitchen-wall", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(day.body.contains("<html lang=\"en\">"), "{}", day.body);

    // The sample's photos have pictures (built in): Settings has no "nothing to show" for them.
    let settings = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        !settings
            .body
            .contains("No photo source with pictures is bound"),
        "{}",
        settings.body
    );
    // With no photo source at all, it says a picture show shows the time instead.
    let photos = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "photos")
        .unwrap();
    st.store.delete_binding(&photos.id, "test").unwrap();
    let settings = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        settings
            .body
            .contains("No photo source with pictures is bound"),
        "{}",
        settings.body
    );
}

#[tokio::test]
async fn the_admin_draws_a_scene_dark_and_dim_and_back() {
    let (st, app) = household();
    let dim = |st: &AppState, scene: &str| {
        st.store
            .display("kitchen-panel")
            .unwrap()
            .unwrap()
            .scenes
            .iter()
            .find(|s| s.id == scene)
            .unwrap()
            .layout
            .dim
    };
    assert!(dim(&st, "night") && !dim(&st, "family"));
    // A display started before scenes could be dim gets it on Settings → Displays.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains("action=\"/settings/displays/kitchen-panel/scenes/family/dim\""),
        "{}",
        page.body
    );
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/scenes/family/dim",
        "dim=on",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(dim(&st, "family"));
    let family = get(
        &app,
        "/d/kitchen-panel?scene=family",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(family.body.contains("<html lang=\"en\" class=\"dd-dim\">"));
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/scenes/family/dim",
        "dim=off",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(!dim(&st, "family"));
    // Only the admin, only a real scene, only on or off.
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/kitchen-panel/scenes/nowhere/dim",
            "dim=on"
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/kitchen-panel/scenes/family/dim",
            "dim=maybe"
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    let r = send(
        &app,
        Request::post("/settings/displays/kitchen-panel/scenes/family/dim")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("dim=on"))
            .unwrap(),
    )
    .await;
    assert!(
        !r.status.is_success() && !dim(&st, "family"),
        "{}",
        r.status
    );
}

/// The kinds of a scene's cards, as the screen or the admin's preview gets them.
fn kinds(body: &str) -> Vec<String> {
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    v["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["kind"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn an_unbound_board_shows_one_set_up_card_and_the_admin_sees_what_is_missing() {
    let (_st, app) = unbound_household();
    let device = pair(&app, "kitchen-panel").await;
    let screen = Some(format!("dd_display={device}"));
    let admin = Some(format!("dd_admin={ADMIN}"));
    let scene = "/api/v0/displays/kitchen-panel/scenes/day-board";

    // A screen: the time and what needs no binding, and one calm card in place of the empty ones.
    let r = get(&app, scene, screen.as_deref()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let on_screen = kinds(&r.body);
    assert!(on_screen.contains(&"clock".to_string()), "{on_screen:?}");
    assert_eq!(
        on_screen.iter().filter(|k| *k == "set-up").count(),
        1,
        "{on_screen:?}"
    );
    // The timers stay: Den Dash keeps timers itself, so they work with nothing bound.
    assert!(on_screen.contains(&"timers".to_string()), "{on_screen:?}");
    // So do the chores: the sample's are Den Dash's own. The groceries card's list isn't.
    assert!(on_screen.contains(&"tasks".to_string()), "{on_screen:?}");
    for gone in ["weather", "agenda", "dinner", "groceries", "now-playing"] {
        assert!(
            !on_screen.contains(&gone.to_string()),
            "{gone} on {on_screen:?}"
        );
    }
    assert!(r.body.contains("Nearly ready"), "{}", r.body);
    assert!(!r.body.contains("is connected."), "{}", r.body);
    assert!(!r.body.contains("unbound"), "{}", r.body);

    // The admin's preview: every card, the unbound ones marked, and no set-up card.
    let a = get(&app, scene, admin.as_deref()).await;
    let v: serde_json::Value = serde_json::from_str(&a.body).unwrap();
    let cards = v["cards"].as_array().unwrap();
    assert!(!kinds(&a.body).contains(&"set-up".to_string()));
    let weather = cards.iter().find(|c| c["kind"] == "weather").unwrap();
    assert_eq!(weather["unbound"], true);
    let clock = cards.iter().find(|c| c["kind"] == "clock").unwrap();
    assert!(clock.get("unbound").is_none());
    // A picture show isn't unbound: with nothing to show it shows the time.
    let photo = get(
        &app,
        "/api/v0/displays/kitchen-panel/scenes/pictures",
        screen.as_deref(),
    )
    .await;
    assert!(
        kinds(&photo.body).contains(&"photo".to_string()),
        "{}",
        photo.body
    );

    // The server-drawn page says the same: no empty boxes for a screen, the hint for the admin.
    let page = get(&app, "/d/kitchen-panel?scene=day-board", screen.as_deref()).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Nearly ready"), "{}", page.body);
    assert!(!page.body.contains("is connected."), "{}", page.body);
    assert!(!page.body.contains("Only you see this"));
    let preview = get(&app, "/d/kitchen-panel?scene=day-board", admin.as_deref()).await;
    assert!(
        preview.body.contains("Only you see this"),
        "{}",
        preview.body
    );
    assert!(!preview.body.contains("Nearly ready"));
}

#[tokio::test]
async fn a_bound_board_gets_no_set_up_card() {
    let (_st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    for scene in ["day-board", "night", "family", "chores", "pictures"] {
        let r = get(
            &app,
            &format!("/api/v0/displays/kitchen-panel/scenes/{scene}"),
            Some(&format!("dd_display={device}")),
        )
        .await;
        assert!(
            !kinds(&r.body).contains(&"set-up".to_string()),
            "{scene}: {}",
            r.body
        );
    }
    let r = get(
        &app,
        "/api/v0/displays/kitchen-panel/scenes/day-board",
        Some(&format!("dd_display={device}")),
    )
    .await;
    for shown in ["clock", "weather", "agenda"] {
        assert!(
            kinds(&r.body).contains(&shown.to_string()),
            "{shown}: {}",
            r.body
        );
    }
}

/// Every text in a scene card's view, joined.
fn texts_of(scene: &serde_json::Value, id: &str) -> String {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(t) = m.get("text").and_then(|t| t.as_str()) {
                    out.push(t.to_string());
                }
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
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

#[tokio::test]
async fn birthdays_are_household_facing_and_only_for_people_the_audience_sees() {
    let (st, app) = household();
    st.fix_clock("2026-12-05T09:30:00Z".parse().unwrap());
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let board = |id: &'static str, see: Vec<den_dash::fixture::Role>| {
        let mut d = t.template.display(id, id, "kitchen");
        d.audience.act = see.clone();
        d.audience.see = see;
        st.store.create_display(&d, "test").unwrap();
    };
    use den_dash::fixture::Role::{Adult, Child};
    board("family-board", vec![Adult, Child]);
    board("study-board", vec![Adult]);
    let scene = |id: &'static str, device: String| {
        let app = app.clone();
        async move {
            let r = get(
                &app,
                &format!("/api/v0/displays/{id}/scenes/board"),
                Some(&format!("dd_display={device}")),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<serde_json::Value>(&r.body).unwrap()
        }
    };
    let family = pair(&app, "family-board").await;
    let study = pair(&app, "study-board").await;

    // A household-facing board: Juniper's birthday (12-12) counts down by itself, even with no
    // countdown calendar chosen yet.
    let s = scene("family-board", family.clone()).await;
    assert_eq!(
        texts_of(&s, "countdown"),
        "Choose a calendar for this card. | 7 | days until Juniper's birthday"
    );

    // Set on Settings → Household (a month and a day): Pip's, tomorrow.
    let r = admin_form(
        &app,
        "/settings/household/people/pip",
        "name=Pip&role=child&birthday_month=12&birthday_day=6",
    )
    .await;
    assert!(
        r.status.is_success() || r.status == StatusCode::SEE_OTHER,
        "{}",
        r.body
    );
    assert_eq!(st.store.birthday("pip").unwrap().as_deref(), Some("12-06"));
    let s = scene("family-board", family.clone()).await;
    assert!(
        texts_of(&s, "countdown").contains("Tomorrow | Pip's birthday"),
        "{}",
        texts_of(&s, "countdown")
    );

    // An adults-only board: only adults' birthdays, as its people list has only adults.
    let s = serde_json::to_string(&scene("study-board", study.clone()).await).unwrap();
    assert!(
        !s.contains("Juniper's birthday") && !s.contains("Pip's birthday"),
        "{s}"
    );
    st.store.set_birthday("ada", Some("12-08"), "test").unwrap();
    let s = serde_json::to_string(&scene("study-board", study).await).unwrap();
    assert!(s.contains("Ada's birthday"), "{s}");

    // A board that shows to guests (the sample's kitchen panel): no birthdays at all, as for
    // who's home; its countdown is its calendar's alone.
    let kitchen = pair(&app, "kitchen-panel").await;
    let r = get(
        &app,
        "/api/v0/displays/kitchen-panel/scenes/day-board",
        Some(&format!("dd_display={kitchen}")),
    )
    .await;
    assert!(!r.body.contains("Ada's birthday") && !r.body.contains("Juniper's birthday"));
    let s: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert!(texts_of(&s, "countdown").contains("14 | days until the winter holidays"));

    // A day that doesn't exist, or half a birthday, is refused; both empty clears it.
    let r = admin_form(
        &app,
        "/settings/household/people/pip",
        "name=Pip&role=child&birthday_month=2&birthday_day=30",
    )
    .await;
    assert!(
        r.body.contains("a birthday is a month and a day"),
        "{}",
        r.status
    );
    let r = admin_form(
        &app,
        "/settings/household/people/pip",
        "name=Pip&role=child&birthday_month=2&birthday_day=",
    )
    .await;
    assert!(
        r.body.contains("needs both its month and its day"),
        "{}",
        r.status
    );
    assert_eq!(st.store.birthday("pip").unwrap().as_deref(), Some("12-06"));
    admin_form(
        &app,
        "/settings/household/people/pip",
        "name=Pip&role=child&birthday_month=&birthday_day=",
    )
    .await;
    assert_eq!(st.store.birthday("pip").unwrap(), None);
    // The household page shows Juniper's.
    let page = get(
        &app,
        "/settings/household",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains(r#"<option value="12" selected>December</option>"#)
    );
}

#[tokio::test]
async fn the_day_board_counts_down_to_the_events_in_its_countdown_calendar() {
    let (st, app) = household();
    // The sample's countdowns are 14 and 35 days ahead of its day.
    st.fix_clock("2026-12-05T09:30:00Z".parse().unwrap());
    let device = pair(&app, "kitchen-panel").await;
    let r = get(
        &app,
        "/api/v0/displays/kitchen-panel/scenes/day-board",
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let scene: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    let t = texts_of(&scene, "countdown");
    assert!(t.contains("14 | days until the winter holidays"), "{t}");
    assert!(t.contains("35 | days until Pip's birthday"), "{t}");
    // Only that calendar's events: the family's are on the calendar card.
    assert!(!t.contains("Bike repair"), "{t}");

    // The sample's dates move with today (`dates_from`), so its countdowns stay this far ahead;
    // today's and tomorrow's are worked out by `today::annotate` (see its tests).
}

/// The first picture a scene's cards show, as a paired screen gets it.
async fn first_picture(app: &Router, display: &str, scene: &str, device: &str) -> Option<String> {
    let r = get(
        app,
        &format!("/api/v0/displays/{display}/scenes/{scene}"),
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let start = r.body.find("\"src\":\"/media/")? + 7;
    let end = start + r.body[start..].find('"')?;
    Some(r.body[start..end].to_string())
}

#[tokio::test]
async fn the_sample_household_has_pictures_and_a_display_can_show_one_album() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    // The sample's photos have invented pictures, served at /media as any photo source's are.
    let src = first_picture(&app, "kitchen-panel", "pictures", &device)
        .await
        .expect("the picture show shows a picture");
    let res = send(
        &app,
        Request::get(&src)
            .header(header::COOKIE, format!("dd_display={device}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{src}");
    assert_eq!(res.headers.get(header::CONTENT_TYPE).unwrap(), "image/png");
    // Only to this display's screens and the admin, and only the sample's own photos.
    let stranger = get(&app, &src, None).await;
    assert_eq!(stranger.status, StatusCode::NOT_FOUND);
    let binding = src.split('/').nth(2).unwrap();
    let none = get(
        &app,
        &format!("/media/{binding}/p9"),
        Some(&format!("dd_display={device}")),
    )
    .await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    // A binding to the sample for anything but photos has no pictures, though its provider does.
    let weather = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "weather")
        .unwrap();
    let not_photos = get(
        &app,
        &format!("/media/{}/p1", weather.id),
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert_eq!(not_photos.status, StatusCode::NOT_FOUND);

    // New display offers the albums; the one chosen is the photo cards' and the picture show's.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains("<option value=\"\">Every album</option>"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("<option value=\"coast\">Coast</option>"),
        "{}",
        page.body
    );
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Hall&place=kitchen&template=day-board%2Fday-board&photo_album=coast",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let hall = st.store.display("hall").unwrap().unwrap();
    for s in &hall.scenes {
        for c in s.layout.cards.iter().filter(|c| c.kind == "photo") {
            assert_eq!(c.settings["album"], "coast", "{}", s.id);
        }
    }
    let hall_device = pair(&app, "hall").await;
    let shown = first_picture(&app, "hall", "pictures", &hall_device).await;
    assert!(
        shown.as_deref().is_some_and(|s| s.ends_with("/p3")),
        "{shown:?}"
    );
}

/// The chat cards of a display's scenes, as (scene, card settings).
fn chat_cards(d: &den_dash::store::DisplayView) -> Vec<(String, serde_json::Value)> {
    d.scenes
        .iter()
        .flat_map(|s| {
            s.layout
                .cards
                .iter()
                .filter(|c| c.kind == "chat")
                .map(move |c| (s.id.clone(), c.settings.clone()))
        })
        .collect()
}

#[tokio::test]
async fn new_display_offers_the_assistant_for_its_chat_cards() {
    let (st, app) = household();
    // The sample binds an assistant, and the workshop template has a chat card: the choice is offered,
    // the default assistant first.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body.contains(
            "<select name=\"assistant\"><option value=\"none\" selected>No chat card (as the template has it)</option><option value=\"default\">The default assistant (Sample assistant)</option>"
        ),
        "{}",
        page.body
    );
    let assistant = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "assistant")
        .unwrap();

    // Chosen: the workshop's chat card talks to that binding.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        &format!(
            "name=Workshop&place=kitchen&template=lab%2Fworkshop&assistant={}",
            assistant.id
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let chats = chat_cards(&st.store.display("workshop").unwrap().unwrap());
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert_eq!(chats[0].1["binding"], assistant.id.as_str());

    // Not chosen: the chat card follows whichever assistant is the default.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Shed&place=kitchen&template=lab%2Fworkshop",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let chats = chat_cards(&st.store.display("shed").unwrap().unwrap());
    assert!(chats[0].1.get("binding").is_none(), "{chats:?}");

    // Only an assistant binding of this install.
    for bad in ["no-such-binding", "sample-weather"] {
        let r = admin_form(
            &app,
            "/settings/displays/new",
            &format!("name=Loft&place=kitchen&template=lab%2Fworkshop&assistant={bad}"),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(r.body.contains("There is no such assistant."), "{}", r.body);
    }
    assert!(st.store.display("loft").unwrap().is_none());

    // No assistant bound: no choice.
    let (_st, bare) = unbound_household();
    let page = get(
        &bare,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(!page.body.contains("name=\"assistant\""), "{}", page.body);
}

/// The cards of a display's scene.
fn scene_cards_of(st: &AppState, display: &str, scene: &str) -> Vec<den_dash::fixture::Card> {
    st.store
        .display(display)
        .unwrap()
        .unwrap()
        .scenes
        .into_iter()
        .find(|s| s.id == scene)
        .unwrap()
        .layout
        .cards
}

#[tokio::test]
async fn the_assistant_choice_places_a_chat_card_where_the_template_keeps_one() {
    let (st, app) = household();
    let assistant = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "assistant")
        .unwrap();
    let make = |name: &str, template: &str, choice: &str| {
        format!("name={name}&place=kitchen&template={template}&assistant={choice}")
    };
    // The default assistant: on the day board, a chat card in the board's photo place.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        &make("Kitchen+wall", "day-board%2Fday-board", "default"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let board = scene_cards_of(&st, "kitchen-wall", "board");
    let chat = board
        .iter()
        .find(|c| c.kind == "chat")
        .expect("a chat card");
    assert_eq!((chat.x, chat.y, chat.w, chat.h), (9, 2, 3, 4));
    assert!(
        chat.settings.get("binding").is_none(),
        "follows the default"
    );
    assert_eq!(chat.settings["replaces"]["kind"], "photo");
    assert!(!board.iter().any(|c| c.kind == "photo"));
    // The picture show still shows the photos; nothing else on the board moved.
    assert!(
        scene_cards_of(&st, "kitchen-wall", "pictures")
            .iter()
            .any(|c| c.kind == "photo")
    );
    for (id, x, y) in [("clock", 0, 0), ("agenda", 3, 0), ("timers", 9, 0)] {
        let c = board.iter().find(|c| c.id == id).unwrap();
        assert_eq!((c.x, c.y), (x, y), "{id}");
    }

    // A named one: its binding.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        &make("Hall", "day-board%2Fday-board", &assistant.id),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let chat = scene_cards_of(&st, "hall", "board")
        .into_iter()
        .find(|c| c.kind == "chat")
        .unwrap();
    assert_eq!(chat.settings["binding"], assistant.id.as_str());

    // None: the template as it is.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        &make("Den", "day-board%2Fday-board", "none"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let den = scene_cards_of(&st, "den", "board");
    assert!(den.iter().any(|c| c.kind == "photo") && !den.iter().any(|c| c.kind == "chat"));

    // The command center keeps no place for one and stays read-only; the picture frame neither.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        &make("Rack", "lab%2Fcommand-center", "default"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let rack = st.store.display("rack").unwrap().unwrap();
    assert!(rack.audience.act.is_empty());
    assert!(
        !rack
            .scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .any(|c| c.kind == "chat")
    );
}

#[tokio::test]
async fn a_displays_row_places_changes_and_drops_its_chat_card() {
    let (st, app) = household();
    let assistant = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "assistant")
        .unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board&photo_album=garden",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let photo = scene_cards_of(&st, "kitchen-wall", "board")
        .into_iter()
        .find(|c| c.id == "photo")
        .unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Rack&place=kitchen&template=lab%2Fcommand-center",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // The row offers it where there's a place (the day board), not on the command center.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains("action=\"/settings/displays/kitchen-wall/assistant\"")
    );
    assert!(
        !page
            .body
            .contains("action=\"/settings/displays/rack/assistant\"")
    );
    // Settings says plainly that no display shows the assistant yet.
    let settings = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        settings
            .body
            .contains("No display shows a chat card for it yet"),
        "{}",
        settings.body
    );

    // Placed, without re-creating the display.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/assistant",
        "assistant=default",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let chat = scene_cards_of(&st, "kitchen-wall", "board")
        .into_iter()
        .find(|c| c.kind == "chat")
        .unwrap();
    assert!(chat.settings.get("binding").is_none());
    let settings = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        settings
            .body
            .contains("Shown on Kitchen wall (a chat card)"),
        "{}",
        settings.body
    );
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body.contains("<option value=\"default\" selected>"),
        "{}",
        page.body
    );

    // Changed to a named one.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/assistant",
        &format!("assistant={}", assistant.id),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let chat = scene_cards_of(&st, "kitchen-wall", "board")
        .into_iter()
        .find(|c| c.kind == "chat")
        .unwrap();
    assert_eq!(chat.settings["binding"], assistant.id.as_str());

    // Dropped: the photo card is back exactly as it was, its album too.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/assistant",
        "assistant=none",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let back = scene_cards_of(&st, "kitchen-wall", "board")
        .into_iter()
        .find(|c| c.id == "photo")
        .expect("the photo card is back");
    assert_eq!(
        serde_json::to_value(&back).unwrap(),
        serde_json::to_value(&photo).unwrap()
    );
    assert_eq!(back.settings["album"], "garden");

    // The command center acts for nobody: no chat card, whatever is asked. No such assistant anywhere.
    let r = admin_form(
        &app,
        "/settings/displays/rack/assistant",
        "assistant=default",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body
            .contains("This display acts for nobody, so a chat card there could never ask."),
        "{}",
        r.body
    );
    assert!(
        scene_cards_of(&st, "rack", "overview")
            .iter()
            .all(|c| c.kind != "chat")
    );
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/assistant",
        "assistant=sample-weather",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("There is no such assistant."), "{}", r.body);
}

#[tokio::test]
async fn a_workshops_own_chat_card_stays_and_changes_assistant() {
    let (st, app) = household();
    let assistant = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "assistant")
        .unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Workshop&place=kitchen&template=lab%2Fworkshop",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let cards = |st: &AppState| chat_cards(&st.store.display("workshop").unwrap().unwrap());

    // Its row offers the assistant, but not "no chat card": the card is the workshop's own.
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    let at = page
        .body
        .find("action=\"/settings/displays/workshop/assistant\"")
        .expect("the workshop's row offers the assistant");
    let form = &page.body[at..at + page.body[at..].find("</form>").unwrap()];
    assert!(!form.contains("value=\"none\""), "{form}");
    assert!(
        form.contains("<option value=\"default\" selected>"),
        "{form}"
    );

    // None is refused, and the card stays.
    let r = admin_form(
        &app,
        "/settings/displays/workshop/assistant",
        "assistant=none",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body
            .contains("chat card is part of its template: choose which assistant it talks to."),
        "{}",
        r.body
    );
    assert_eq!(cards(&st).len(), 1);

    // A named assistant, then the default again: the same card each time.
    let r = admin_form(
        &app,
        "/settings/displays/workshop/assistant",
        &format!("assistant={}", assistant.id),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let chats = cards(&st);
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert_eq!(chats[0].1["binding"], assistant.id.as_str());
    let r = admin_form(
        &app,
        "/settings/displays/workshop/assistant",
        "assistant=default",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let chats = cards(&st);
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert!(chats[0].1.get("binding").is_none(), "{chats:?}");

    // Settings says what anyone asking can have it do.
    let settings = get(&app, "/settings", Some(&format!("dd_admin={ADMIN}"))).await;
    assert!(
        settings.body.contains(
            "While it answers on a display, it may do only what both its grants and that display's audience allow."
        ),
        "{}",
        settings.body
    );
}

#[tokio::test]
async fn scene_cards_are_checked_before_they_are_stored() {
    let (st, app) = household();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let mut cards = scene_cards_of(&st, "kitchen-wall", "board");
    let before = cards.clone();
    cards[0].x = 100;
    let err = st
        .store
        .set_scene_cards("kitchen-wall", "board", &cards, "admin")
        .unwrap_err();
    assert!(err.to_string().contains("outside the grid"), "{err}");
    cards[0] = before[1].clone();
    let err = st
        .store
        .set_scene_cards("kitchen-wall", "board", &cards, "admin")
        .unwrap_err();
    assert!(err.to_string().contains("duplicate id"), "{err}");
    assert_eq!(
        serde_json::to_value(scene_cards_of(&st, "kitchen-wall", "board")).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
}

#[tokio::test]
async fn a_chat_card_giving_back_a_card_that_does_not_fit_is_a_400() {
    let (st, app) = household();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board&assistant=default",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // A crafted chat card: what it would give back lies outside the grid.
    let mut cards = scene_cards_of(&st, "kitchen-wall", "board");
    let chat = cards.iter_mut().find(|c| c.kind == "chat").unwrap();
    chat.settings["replaces"]["x"] = serde_json::json!(100);
    st.store
        .set_scene_cards("kitchen-wall", "board", &cards, "admin")
        .unwrap();

    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/assistant",
        "assistant=none",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(r.body.contains("fit the display"), "{}", r.body);
    assert!(r.body.contains("outside the grid"), "{}", r.body);
    // Nothing was written: the chat card is still there.
    assert_eq!(
        serde_json::to_value(scene_cards_of(&st, "kitchen-wall", "board")).unwrap(),
        serde_json::to_value(&cards).unwrap()
    );
}

#[tokio::test]
async fn a_locked_day_board_may_ask_the_assistant() {
    // Asking never needs the PIN (ruling 2026-12-07): a locked board may ask.
    let (st, app) = household();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board&assistant=default",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let device = pair(&app, "kitchen-wall").await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-wall/assistant",
        &device,
        serde_json::json!({ "message": "hello" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("event: done"), "{}", r.body);

    // Asking is granted to the board as its act roles' grants together (adults and children): the
    // adult role's "*" includes assistant.ask, so whoever stands at the board, a child too, may ask.
    // A child's own grants don't include it, so a children-only display can't.
    let board = den_dash::intent::Actor::Display("kitchen-wall".into());
    assert!(den_dash::intent::allowed(&st.store, &board, "assistant.ask").unwrap());
    let child_grants = den_dash::intent::default_grants("child");
    assert!(
        !child_grants
            .iter()
            .any(|g| *g == "assistant.ask" || *g == "assistant.*" || *g == "*")
    );
}

/// "Set a timer for ten minutes": `timers.start` with a name and seconds starts a timer Den Dash
/// keeps itself, beside the bound provider's (the sample's here). The Timers card shows it with
/// when it ends; once its time has passed it is done and carries the chime's key, so a screen with
/// sound chimes. Paused, it keeps what it had left; cancelled, it's gone.
#[tokio::test]
async fn a_timer_by_duration_runs_on_den_dash_shows_and_chimes_when_done() {
    let (st, app) = household();
    let start = jiff::Timestamp::now();
    st.fix_clock(start);
    let device = pair(&app, "kitchen-panel").await;
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    let act = |intent: &'static str, params: serde_json::Value| {
        let (app, device) = (app.clone(), device.clone());
        async move {
            let r = screen_json(
                &app,
                "/api/v0/displays/kitchen-panel/intents",
                &device,
                serde_json::json!({ "intent": intent, "params": params }),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{intent}: {}", r.body);
            let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
            assert_eq!(v["status"], "executed", "{intent}: {}", r.body);
            v["result"].clone()
        }
    };
    let board = || {
        let (app, device) = (app.clone(), device.clone());
        async move {
            let r = get(
                &app,
                "/api/v0/displays/kitchen-panel/scenes/day-board",
                Some(&format!("dd_display={device}")),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<serde_json::Value>(&r.body).unwrap()
        }
    };

    let started = act(
        "timers.start",
        serde_json::json!({ "name": "Pasta water", "seconds": 600 }),
    )
    .await;
    let id = started["timer"]["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("den-dash-timer-"), "{started}");
    assert_eq!(started["timer"]["state"], "running", "{started}");
    assert_eq!(started["timer"]["duration_seconds"], 600, "{started}");

    // On the card, beside the bound provider's timers, running, with no chime yet.
    let chime = format!("\"key\":\"timer:{id}\"");
    let scene = board().await;
    let t = texts_of(&scene, "timers");
    assert!(t.contains("Pasta water") && t.contains("ends "), "{t}");
    assert!(
        t.contains("Bread proving"),
        "the provider's timers stay: {t}"
    );
    assert!(!scene.to_string().contains(&chime), "{scene}");

    // Its time passes (the card is drawn just after it ends): done, with the chime's key.
    let ends: jiff::Timestamp = started["timer"]["ends_at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    st.fix_clock(ends + jiff::SignedDuration::from_secs(1));
    let scene = board().await;
    let card = scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "timers")
        .unwrap()
        .to_string();
    assert!(card.contains(&chime), "{card}");
    assert!(
        texts_of(&scene, "timers").contains("Pasta water | done"),
        "{scene}"
    );

    // Another, paused: it keeps what it had left; then cancelled, it's gone.
    st.fix_clock(start);
    let tea = act(
        "timers.start",
        serde_json::json!({ "name": "Tea", "seconds": 240 }),
    )
    .await;
    let tea_id = tea["timer"]["id"].as_str().unwrap().to_string();
    let paused = act("timers.pause", serde_json::json!({ "timer": tea_id })).await;
    assert_eq!(paused["timer"]["state"], "paused", "{paused}");
    let left = paused["timer"]["remaining_seconds"].as_i64().unwrap();
    assert!((230..=240).contains(&left), "{paused}");
    assert!(texts_of(&board().await, "timers").contains("Tea | paused"));
    // Its Resume button on the card, sent as the screen sends it (with the card's binding): it
    // runs on with what it had left.
    let button = |scene: &serde_json::Value, intent: &str, timer: &str| {
        fn find(v: &serde_json::Value, intent: &str, timer: &str) -> Option<serde_json::Value> {
            match v {
                serde_json::Value::Object(m) => {
                    if m.get("type").and_then(|t| t.as_str()) == Some("button")
                        && m.get("intent").and_then(|t| t.as_str()) == Some(intent)
                        && m["params"]["timer"] == timer
                    {
                        return Some(v.clone());
                    }
                    m.values().find_map(|x| find(x, intent, timer))
                }
                serde_json::Value::Array(a) => a.iter().find_map(|x| find(x, intent, timer)),
                _ => None,
            }
        }
        find(scene, intent, timer)
    };
    let resume = button(&board().await, "timers.resume", &tea_id).expect("a Resume button");
    assert!(button(&board().await, "timers.pause", &tea_id).is_none());
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": resume["intent"], "binding": resume["binding"], "params": resume["params"] }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["result"]["timer"]["state"], "running", "{}", r.body);
    assert_eq!(
        v["result"]["timer"]["remaining_seconds"], left,
        "{}",
        r.body
    );
    assert!(button(&board().await, "timers.pause", &tea_id).is_some());
    // A card with nothing bound names an empty binding: the same as none, so a Den Dash timer
    // still pauses.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": "timers.pause", "binding": "", "params": { "timer": tea_id } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // Cancel, from its button: it's gone.
    let cancel = button(&board().await, "timers.cancel", &tea_id).expect("a Cancel button");
    assert_eq!(cancel["text"], "Cancel");
    act("timers.cancel", cancel["params"].clone()).await;
    assert!(!texts_of(&board().await, "timers").contains("Tea"));
}

/// Pair a screen as `pair` does, from a browser that says it is `ua`.
async fn pair_as(app: &Router, display: &str, ua: &str) -> String {
    let first = get(app, &format!("/d/{display}"), None).await;
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    admin_form(
        app,
        &format!("/settings/displays/{display}/pair"),
        &format!("code={code}"),
    )
    .await;
    let claimed = send(
        app,
        Request::get(format!("/d/{display}"))
            .header(header::COOKIE, format!("dd_pairing={pairing}"))
            .header(header::USER_AGENT, ua)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(claimed.status, StatusCode::SEE_OTHER);
    claimed.cookie("dd_display").expect("a device token")
}

#[tokio::test]
async fn a_screen_that_lost_its_pairing_is_told_why_and_nothing_more() {
    let (_, app) = household();
    let pi = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chromium/120.0 Chrome/120.0 Safari/537.36";
    let phone = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
    let open = |ua: Option<&'static str>| {
        let app = app.clone();
        async move {
            let mut r = Request::get("/d/kitchen-panel");
            if let Some(ua) = ua {
                r = r.header(header::USER_AGENT, ua);
            }
            send(&app, r.body(Body::empty()).unwrap()).await
        }
    };
    // Nothing paired yet: no note.
    let before = open(Some(pi)).await;
    assert!(before.body.contains("Pair this screen"));
    assert!(
        !before.body.contains("paired screen like this one"),
        "{}",
        before.body
    );

    pair_as(&app, "kitchen-panel", pi).await;
    // The same kind of screen, its cookie gone (a restart that lost it, say): asked to pair again,
    // and told why, with the day the old one was last seen. Not what kind it was, or anything else.
    let again = open(Some(pi)).await;
    assert_eq!(again.status, StatusCode::OK);
    assert!(again.body.contains("Pair this screen"));
    assert!(
        again.body.contains(
            "This display had a paired screen like this one, last seen today. If this screen lost \
             its pairing, an adult can remove the old one on Settings → Displays."
        ),
        "{}",
        again.body
    );
    assert!(
        !again.body.contains("Chromium") && !again.body.contains("Linux"),
        "{}",
        again.body
    );
    // Another kind of screen, or one that says nothing of itself, gets no note.
    assert!(
        !open(Some(phone))
            .await
            .body
            .contains("paired screen like this one")
    );
    assert!(
        !open(None)
            .await
            .body
            .contains("paired screen like this one")
    );
}

#[tokio::test]
async fn the_displays_page_tells_paired_screens_apart_and_forgets_one() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    // Two screens on one display: a kiosk and a phone that opened it once.
    let kiosk = pair_as(
        &app,
        "kitchen-panel",
        "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chromium/120.0 Chrome/120.0 Safari/537.36",
    )
    .await;
    let phone = pair_as(
        &app,
        "kitchen-panel",
        "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
    )
    .await;

    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains("2 paired screens"), "{}", page.body);
    assert!(
        page.body
            .contains("Chromium on Linux (ARM) · paired just now · last seen just now"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("Safari on iPhone · paired just now · last seen just now"),
        "{}",
        page.body
    );
    // Each display says whether its PIN is set, safe mode or not, and shows its id (the address a
    // screen opens).
    assert!(
        page.body.contains("<code>kitchen-panel</code>"),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("2 paired screens · no PIN · safe mode"),
        "{}",
        page.body
    );
    let r = admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert!(r.status.is_success(), "{}", r.body);
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body.contains("2 paired screens · PIN set · safe mode"),
        "{}",
        page.body
    );
    // The user agent itself is never kept or shown.
    assert!(!page.body.contains("AppleWebKit"), "{}", page.body);

    // Forget the phone: its token stops working, the kiosk's doesn't.
    let screens = st.store.screens("kitchen-panel").unwrap();
    let phone_row = screens
        .iter()
        .find(|s| s.kind.as_deref() == Some("Safari on iPhone"))
        .unwrap()
        .id;
    let action = format!("/settings/displays/kitchen-panel/screens/{phone_row}/forget");
    assert!(page.body.contains(&action), "{}", page.body);
    let r = admin_form(&app, &action, "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(st.store.paired_devices("kitchen-panel").unwrap(), 1);
    let gone = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_display={phone}")),
    )
    .await;
    assert!(
        gone.cookie("dd_pairing").is_some(),
        "the phone is asked to pair again"
    );
    let kept = get(
        &app,
        "/d/kitchen-panel",
        Some(&format!("dd_display={kiosk}")),
    )
    .await;
    assert_eq!(kept.status, StatusCode::OK);
    assert!(
        kept.cookie("dd_pairing").is_none(),
        "the kiosk stays paired"
    );

    // Only the admin forgets, and only a screen of that display.
    let r = send(&app, Request::post(&action).body(Body::empty()).unwrap()).await;
    assert_ne!(r.status, StatusCode::SEE_OTHER);
    let kiosk_row = st.store.screens("kitchen-panel").unwrap()[0].id;
    let r = admin_form(
        &app,
        &format!("/settings/displays/kitchen-wall/screens/{kiosk_row}/forget"),
        "",
    )
    .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);
    assert_eq!(st.store.paired_devices("kitchen-panel").unwrap(), 1);
}

/// The day board's Rewards scene (D50): offered to a board made before it, with why its rewards card
/// would show nothing there; on a board guests see, the card says so until an adult turns on **Show
/// rewards here** (logged); a household-only board shows them as its audience says.
#[tokio::test]
async fn the_day_board_s_rewards_scene_shows_rewards_where_the_household_alone_sees_or_an_adult_says()
 {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    // A board from before the Rewards scene, its template recorded. Guests see it (the template's
    // audience), and there are no rewards yet.
    let mut old = t.template.display("hall-board", "Hall board", "kitchen");
    old.scenes.retain(|s| s.id != "rewards");
    st.store
        .create_display_from(&old, Some("day-board/day-board"), "test")
        .unwrap();
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("Rewards: everything else on this display stays as it is."),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("Rewards: Rewards: guests see this display, and rewards are the household"),
        "{}",
        page.body
    );
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/template-scenes",
        "template=day-board/day-board",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(r.body.contains("Hall board: added Rewards."), "{}", r.body);

    let scene = |display: &'static str| {
        let app = app.clone();
        let admin = admin.clone();
        async move {
            let r = get(
                &app,
                &format!("/api/v0/displays/{display}/scenes/rewards"),
                Some(&admin),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            texts_of(&serde_json::from_str(&r.body).unwrap(), "rewards")
        }
    };
    st.store
        .add_reward(
            "Kite day",
            "ledger/coins",
            30,
            &["ledger/coins".to_string()],
            "admin",
        )
        .unwrap();
    // Guests see it: the card says why, and nothing of the rewards.
    let card = scene("hall-board").await;
    assert!(card.contains("Not shown on a display guests see"), "{card}");
    assert!(!card.contains("Kite day"), "{card}");

    // An adult turns it on: shown, and logged with what it was.
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/rewards",
        "show_rewards=on",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(r.body.contains("Saved: rewards show here."), "{}", r.body);
    assert!(
        r.body
            .contains("Guests see this display: they see who asked for what"),
        "{}",
        r.body
    );
    assert_eq!(
        st.store
            .display("hall-board")
            .unwrap()
            .unwrap()
            .show_rewards,
        Some(true)
    );
    st.store.set_ledger_cursor(0).unwrap();
    let logged: Vec<_> = st
        .store
        .ledger_events(100_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "display.show_rewards")
        .collect();
    assert_eq!(logged.len(), 1);
    assert_eq!(logged[0].subject, "hall-board");
    assert_eq!(
        logged[0].detail,
        serde_json::json!({ "from": "audience", "to": "on" })
    );
    let card = scene("hall-board").await;
    assert!(card.contains("Kite day"), "{card}");

    // Back to its audience: not shown again. Only the admin; only a display there is; a known
    // choice.
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/rewards",
        "show_rewards=audience",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(
        scene("hall-board")
            .await
            .contains("Not shown on a display guests see")
    );
    let r = send(
        &app,
        Request::post("/settings/displays/hall-board/rewards")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("show_rewards=on"))
            .unwrap(),
    )
    .await;
    assert!(
        !r.status.is_success() && r.status != StatusCode::SEE_OTHER,
        "{}",
        r.status
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/nowhere/rewards",
            "show_rewards=on"
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/hall-board/rewards",
            "show_rewards=maybe"
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        st.store
            .display("hall-board")
            .unwrap()
            .unwrap()
            .show_rewards,
        None
    );

    // A board only the household sees shows them, as its audience says.
    let mut family = t
        .template
        .display("family-board", "Family board", "kitchen");
    family.audience.see = vec![Role::Adult, Role::Child];
    st.store
        .create_display_from(&family, Some("day-board/day-board"), "test")
        .unwrap();
    let card = scene("family-board").await;
    assert!(card.contains("Kite day"), "{card}");
    // Turned off there by an adult: it says so, not that guests see it.
    let r = admin_form(
        &app,
        "/settings/displays/family-board/rewards",
        "show_rewards=off",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    let card = scene("family-board").await;
    assert!(
        card.contains("Rewards are turned off on this display"),
        "{card}"
    );
    assert!(
        !card.contains("guests") && !card.contains("Kite day"),
        "{card}"
    );
    let r = admin_form(
        &app,
        "/settings/displays/family-board/rewards",
        "show_rewards=audience",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(scene("family-board").await.contains("Kite day"));

    // A household-only board from before the scene, rewards turned off there: the offer says that,
    // not that guests see it.
    let mut den = t.template.display("den-board", "Den board", "kitchen");
    den.audience.see = vec![Role::Adult, Role::Child];
    den.scenes.retain(|s| s.id != "rewards");
    st.store
        .create_display_from(&den, Some("day-board/day-board"), "test")
        .unwrap();
    assert!(
        st.store
            .set_show_rewards("den-board", Some(false), "test")
            .unwrap()
    );
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("Rewards: Rewards: Show rewards here is off for this display"),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn a_display_gains_its_template_s_new_scenes_and_keeps_everything_else() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    // A day board as an earlier version made it: no Music scene, and no template recorded.
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let mut old = t.template.display("hall-board", "Hall board", "kitchen");
    old.scenes.retain(|s| s.id != "music");
    st.store.create_display(&old, "test").unwrap();
    assert_eq!(st.store.display_template("hall-board").unwrap(), None);

    // Its own state: a paired screen, a PIN, a voice key, a scene drawn dim.
    let screen = pair(&app, "hall-board").await;
    let r = admin_form(&app, "/settings/displays/hall-board/pin", "pin=2468").await;
    assert!(r.status.is_success(), "{}", r.body);
    let r = admin_form(&app, "/settings/displays/hall-board/voice-keys", "").await;
    assert!(r.status.is_success(), "{}", r.body);
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/scenes/board/dim",
        "dim=on",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let keys_before = st.store.voice_keys("hall-board").unwrap();
    let rules_before = st.store.display_rules("hall-board").unwrap();

    // Settings offers a choice of template, since none is recorded.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("/settings/displays/hall-board/template-scenes"),
        "{}",
        page.body
    );

    // Only the admin may add.
    let r = send(
        &app,
        Request::post("/settings/displays/hall-board/template-scenes")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("template=day-board/day-board"))
            .unwrap(),
    )
    .await;
    assert!(!r.status.is_success(), "{}", r.body);
    assert!(st.store.display_template("hall-board").unwrap().is_none());

    let r = admin_form(
        &app,
        "/settings/displays/hall-board/template-scenes",
        "template=day-board/day-board",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(r.body.contains("Hall board: added Music."), "{}", r.body);

    // The Music scene, where the template has it; everything else as it was.
    let d = st.store.display("hall-board").unwrap().unwrap();
    let ids: Vec<&str> = d.scenes.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "board", "music", "home", "week", "house", "rewards", "notes", "sprint", "practice",
            "pictures", "night"
        ]
    );
    assert!(d.scenes[0].layout.dim, "the board stays dim");
    assert_eq!(
        st.store.display_template("hall-board").unwrap().as_deref(),
        Some("day-board/day-board")
    );
    assert!(st.store.display_pin("hall-board").unwrap().is_some());
    assert_eq!(st.store.voice_keys("hall-board").unwrap(), keys_before);
    assert_eq!(st.store.display_rules("hall-board").unwrap(), rules_before);
    assert_eq!(st.store.paired_devices("hall-board").unwrap(), 1);
    let still = get(&app, "/d/hall-board", Some(&format!("dd_display={screen}"))).await;
    assert_eq!(still.status, StatusCode::OK);
    assert!(
        still.cookie("dd_pairing").is_none(),
        "the screen stays paired"
    );

    // Again: nothing to add, nothing logged, and the button is gone.
    let logged = |st: &AppState| {
        st.store
            .recent_events(500)
            .unwrap()
            .iter()
            .filter(|e| e.action == "display.template_scenes_added")
            .count()
    };
    assert_eq!(logged(&st), 1);
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/template-scenes",
        "template=day-board/day-board",
    )
    .await;
    assert!(r.body.contains("nothing to add"), "{}", r.body);
    assert_eq!(logged(&st), 1);
    assert!(
        !r.body
            .contains("/settings/displays/hall-board/template-scenes"),
        "{}",
        r.body
    );
    // Once recorded, another template can't be named for it.
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/template-scenes",
        "template=picture-frame/picture-frame",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);

    // A display started from a template now records it.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Porch+board&place=kitchen&template=day-board/day-board&assistant=none",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    assert_eq!(
        st.store.display_template("porch-board").unwrap().as_deref(),
        Some("day-board/day-board")
    );
}

#[tokio::test]
async fn a_display_of_another_shape_is_never_offered_or_given_the_day_board_s_scenes() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    // A picture frame made before templates were recorded.
    let reg = st.registry().unwrap();
    let frame = reg
        .display_template("picture-frame/picture-frame")
        .unwrap()
        .template
        .display("hall-frame", "Hall frame", "kitchen");
    st.store.create_display(&frame, "test").unwrap();
    let scenes_before: Vec<String> = st
        .store
        .display("hall-frame")
        .unwrap()
        .unwrap()
        .scenes
        .iter()
        .map(|s| s.id.clone())
        .collect();

    // It has every scene of its own template, and fits no other: nothing is offered.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        !page
            .body
            .contains("/settings/displays/hall-frame/template-scenes"),
        "{}",
        page.body
    );
    // Naming the day board anyway is refused, and nothing changes or is recorded.
    let r = admin_form(
        &app,
        "/settings/displays/hall-frame/template-scenes",
        "template=day-board/day-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(
        r.body.contains("can&#39;t have come from that template")
            || r.body.contains("can't have come from that template"),
        "{}",
        r.body
    );
    let after: Vec<String> = st
        .store
        .display("hall-frame")
        .unwrap()
        .unwrap()
        .scenes
        .iter()
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(after, scenes_before);
    assert_eq!(st.store.display_template("hall-frame").unwrap(), None);
}

#[tokio::test]
async fn a_scene_drawn_dark_and_dim_stays_so_and_is_not_offered_an_update_for_it() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();

    // A day board as its template has it, whose board the admin then draws dark and dim: no
    // update is offered for that.
    let d = t.template.display("hall-board", "Hall board", "kitchen");
    st.store.create_display(&d, "test").unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/hall-board/scenes/board/dim",
        "dim=on",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let board = st.store.display("hall-board").unwrap().unwrap();
    assert!(
        board
            .scenes
            .iter()
            .find(|s| s.id == "board")
            .unwrap()
            .layout
            .dim
    );
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        !page
            .body
            .contains("/settings/displays/hall-board/scenes/board/update"),
        "{}",
        page.body
    );

    // A board with a card made smaller than the template's: that is the display's own layout, and
    // no update is offered for it.
    let mut d = t.template.display("yard-board", "Yard board", "kitchen");
    let board = d.scenes.iter_mut().find(|s| s.id == "board").unwrap();
    board.cards.iter_mut().find(|c| c.w > 1).unwrap().w -= 1;
    st.store.create_display(&d, "test").unwrap();
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        !page
            .body
            .contains("/settings/displays/yard-board/scenes/board/update")
    );

    // A dimmed board without one of the template's cards: the update adds it and keeps the board
    // dark and dim.
    let mut d = t.template.display("porch-board", "Porch board", "kitchen");
    let board = d.scenes.iter_mut().find(|s| s.id == "board").unwrap();
    board.dim = true;
    board.cards.retain(|c| c.id != "clock");
    let moved_id = "clock".to_string();
    st.store.create_display(&d, "test").unwrap();
    let link = "/settings/displays/porch-board/scenes/board/update";
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains(link));
    let cmp = get(&app, link, Some(&admin)).await;
    assert_eq!(cmp.status, StatusCode::OK);
    assert!(cmp.body.contains("adds clock (clock)"));
    assert!(!cmp.body.contains("no longer dark and dim"), "{}", cmp.body);
    assert!(cmp.body.contains("the update keeps it so"), "{}", cmp.body);
    let shown = cmp
        .body
        .split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    let r = admin_form(&app, link, &format!("shown={shown}")).await;
    assert!(r.status.is_success(), "{}", r.body);
    let after = st.store.display("porch-board").unwrap().unwrap();
    let board = after.scenes.iter().find(|s| s.id == "board").unwrap();
    assert!(board.layout.dim);
    let tpl_board = t.template.scenes.iter().find(|s| s.id == "board").unwrap();
    let want = tpl_board.cards.iter().find(|c| c.id == moved_id).unwrap();
    let got = board
        .layout
        .cards
        .iter()
        .find(|c| c.id == moved_id)
        .unwrap();
    assert_eq!(
        (got.x, got.y, got.w, got.h),
        (want.x, want.y, want.w, want.h)
    );
    // Now only its dim differs from the template: nothing more to update.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(!page.body.contains(link), "{}", page.body);
}

#[tokio::test]
async fn a_board_update_asks_for_its_new_cards_and_keeps_the_layout_without_them() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    // An older board: no countdown, dinner or coins cards, and the agenda down the whole column.
    let mut d = t.template.display("hall-board", "Hall board", "kitchen");
    let board = d.scenes.iter_mut().find(|s| s.id == "board").unwrap();
    board
        .cards
        .retain(|c| !["countdown", "dinner", "coins"].contains(&c.id.as_str()));
    let agenda = board.cards.iter_mut().find(|c| c.id == "agenda").unwrap();
    (agenda.y, agenda.h) = (0, 6);
    st.store.create_display(&d, "test").unwrap();
    let link = "/settings/displays/hall-board/scenes/board/update";
    let place = |id: &str| {
        let d = st.store.display("hall-board").unwrap().unwrap();
        let b = d.scenes.iter().find(|s| s.id == "board").unwrap();
        b.layout
            .cards
            .iter()
            .find(|c| c.id == id)
            .map(|c| (c.x, c.y, c.w, c.h, c.settings.clone()))
    };

    // The comparison offers the three, each to untick; the calendars are bound, so dinner and
    // the countdown start ticked, and it asks which calendars, as New display does.
    let cmp = get(&app, link, Some(&admin)).await;
    assert_eq!(cmp.status, StatusCode::OK);
    let b = &cmp.body;
    assert!(b.contains(r#"name="add.dinner" checked"#), "{b}");
    assert!(b.contains(r#"name="add.countdown" checked"#), "{b}");
    assert!(b.contains(r#"name="add.coins""#), "{b}");
    let coins = b
        .split(r#"name="add.coins""#)
        .nth(1)
        .unwrap()
        .split("</p>")
        .next()
        .unwrap();
    // Nobody has coins yet: the coins card starts unticked, and says why.
    assert!(!coins.starts_with(" checked"), "{coins}");
    assert!(
        coins.contains("Left out unless you tick it: nobody has coins yet"),
        "{coins}"
    );
    assert!(b.contains(r#"<select name="dinner_calendar">"#), "{b}");
    assert!(b.contains(r#"<option value="dinners" selected>"#), "{b}");
    assert!(b.contains(r#"<select name="countdown_calendar">"#), "{b}");
    assert!(b.contains("Show the result"), "{b}");
    // With them, the agenda gives up the room they need, and the result is drawn.
    assert!(
        b.contains("agenda <code>agenda</code> at column 3, row 0, 3×3"),
        "{b}"
    );
    assert!(b.contains("class=\"scene-map\""), "{b}");

    // Unticked, the board stays as it is: the result says so.
    let res = get(&app, &format!("{link}?chosen=1"), Some(&admin)).await;
    assert!(
        res.body
            .contains("agenda <code>agenda</code> at column 3, row 0, 3×6")
    );
    assert!(!res.body.contains(r#"name="add.dinner" checked"#));
    assert!(!res.body.contains("dinner_calendar"));

    // The dinner card alone, on the dinners calendar.
    let shown = cmp
        .body
        .split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    let r = admin_form(
        &app,
        link,
        &format!("shown={shown}&chosen=1&add.dinner=on&dinner_calendar=dinners"),
    )
    .await;
    assert!(
        r.body.contains("Day board is updated from its template"),
        "{}",
        r.status
    );
    let dinner = place("dinner").expect("the dinner card");
    assert_eq!(dinner.4["calendar"], "dinners");
    assert!(place("countdown").is_none() && place("coins").is_none());
    // The agenda made room, and leaves the dinner calendar to the dinner card.
    let agenda = place("agenda").unwrap();
    assert_eq!((agenda.0, agenda.1, agenda.2, agenda.3), (3, 0, 3, 3));
    assert_eq!(agenda.4["skip_calendar"], "dinners");
    // What was left out stays offered.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains(link));
    let again = get(&app, link, Some(&admin)).await;
    assert!(again.body.contains(r#"name="add.countdown""#));
    assert!(!again.body.contains(r#"name="add.dinner""#));

    // Confirming with nothing ticked changes nothing.
    let shown = again
        .body
        .split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    let r = admin_form(&app, link, &format!("shown={shown}&chosen=1")).await;
    assert!(
        r.body
            .contains("nothing to change in that scene, as chosen")
    );
}

#[tokio::test]
async fn an_old_night_scene_takes_its_template_s_version_and_the_display_keeps_its_settings() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    // A day board whose night scene is as it was before the template made it dark and added
    // what's next: a clock alone, set to the household's 12-hour time.
    let mut old = t.template.display("hall-board", "Hall board", "kitchen");
    let night = old.scenes.iter_mut().find(|s| s.id == "night").unwrap();
    night.dim = false;
    night.cards.retain(|c| c.id == "night-clock");
    night.cards[0].settings = serde_json::json!({ "hour_cycle": "12h" });
    st.store.create_display(&old, "test").unwrap();
    let screen = pair(&app, "hall-board").await;
    let r = admin_form(&app, "/settings/displays/hall-board/pin", "pin=2468").await;
    assert!(r.status.is_success(), "{}", r.body);
    let r = admin_form(&app, "/settings/displays/hall-board/voice-keys", "").await;
    assert!(r.status.is_success(), "{}", r.body);
    let keys_before = st.store.voice_keys("hall-board").unwrap();
    let board_before =
        serde_json::to_value(&st.store.display("hall-board").unwrap().unwrap().scenes[0].layout)
            .unwrap();

    // Settings links the night scene (and only it) to its comparison.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    let link = "/settings/displays/hall-board/scenes/night/update";
    assert!(page.body.contains(link), "{}", page.body);
    assert!(
        !page
            .body
            .contains("/settings/displays/hall-board/scenes/board/update"),
        "{}",
        page.body
    );

    // The comparison: what changes, and the confirmation carrying the scene as shown.
    let cmp = get(&app, link, Some(&admin)).await;
    assert_eq!(cmp.status, StatusCode::OK, "{}", cmp.body);
    // Dark and dim stays the display's own choice; the comparison says how to change it.
    assert!(!cmp.body.contains("drawn dark and dim"), "{}", cmp.body);
    assert!(
        cmp.body
            .contains("The template draws this scene dark and dim"),
        "{}",
        cmp.body
    );
    assert!(
        cmp.body.contains("adds agenda (night-next)"),
        "{}",
        cmp.body
    );
    let shown = cmp
        .body
        .split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    // Only the admin sees or confirms it.
    assert_ne!(get(&app, link, None).await.status, StatusCode::OK);
    let r = send(
        &app,
        Request::post(link)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("shown={shown}")))
            .unwrap(),
    )
    .await;
    assert!(!r.status.is_success(), "{}", r.body);
    // A confirmation of something other than what is there now is refused.
    let r = admin_form(&app, link, "shown=0000").await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);

    let r = admin_form(&app, link, &format!("shown={shown}")).await;
    assert!(r.status.is_success(), "{}", r.body);
    assert!(
        r.body.contains("Night is updated from its template"),
        "{}",
        r.body
    );

    // The template's night, with the display's own clock setting kept.
    let d = st.store.display("hall-board").unwrap().unwrap();
    let night = d.scenes.iter().find(|s| s.id == "night").unwrap();
    assert!(!night.layout.dim);
    let ids: Vec<&str> = night.layout.cards.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["night-clock", "night-next", "night-timers"]);
    assert_eq!(night.layout.cards[0].settings["hour_cycle"], "12h");
    assert_eq!(night.layout.cards[0].settings["show_date"], true);
    // Everything else as it was.
    assert_eq!(
        serde_json::to_value(&d.scenes[0].layout).unwrap(),
        board_before
    );
    assert!(st.store.display_pin("hall-board").unwrap().is_some());
    assert_eq!(st.store.voice_keys("hall-board").unwrap(), keys_before);
    let still = get(&app, "/d/hall-board", Some(&format!("dd_display={screen}"))).await;
    assert_eq!(still.status, StatusCode::OK);
    assert!(still.cookie("dd_pairing").is_none());
    assert_eq!(
        st.store.display_template("hall-board").unwrap().as_deref(),
        Some("day-board/day-board")
    );
    let logged = st
        .store
        .recent_events(500)
        .unwrap()
        .iter()
        .filter(|e| e.action == "display.scene_updated")
        .count();
    assert_eq!(logged, 1);

    // Now as the template has it: no link, and confirming again changes nothing.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(!page.body.contains(link), "{}", page.body);
    let r = admin_form(&app, link, &format!("shown={shown}")).await;
    assert!(
        r.body.contains("as its template has it already"),
        "{}",
        r.body
    );
    let logged_again = st
        .store
        .recent_events(500)
        .unwrap()
        .iter()
        .filter(|e| e.action == "display.scene_updated")
        .count();
    assert_eq!(logged_again, 1);

    // A display just started from the template, with choices and the Assistant's chat card, is
    // as its template has it: nothing to update.
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Porch+board&place=kitchen&template=day-board/day-board&assistant=default&dinner_calendar=dinners&groceries_list=groceries&hour_cycle=12h&photo_album=garden",
    )
    .await;
    assert!(r.status.is_success(), "{}", r.body);
    for scene in ["board", "music", "pictures", "night"] {
        assert!(
            !r.body.contains(&format!(
                "/settings/displays/porch-board/scenes/{scene}/update"
            )),
            "{scene}: {}",
            r.body
        );
    }
}

/// A calendar host for the undo test: it adds and removes events as Home Assistant 2026.5 would,
/// each with a uid, and lists them as its data does.
#[derive(Default, Clone)]
struct CalendarHost {
    events: Arc<std::sync::Mutex<Vec<den_dash::capability::model::Event>>>,
    ran: Arc<std::sync::Mutex<Vec<String>>>,
}

impl den_dash::intent::Executor for CalendarHost {
    fn execute(
        &self,
        _reg: &den_dash::pack::Registry,
        _b: Option<&den_dash::capability::Binding>,
        i: &den_dash::intent::Intent,
        p: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let text = |k: &str| p[k].as_str().unwrap().to_string();
        self.ran.lock().unwrap().push(i.name.clone());
        let mut events = self.events.lock().unwrap();
        match i.name.as_str() {
            "calendar.add_event" => {
                let uid = format!("u{}", events.len() + 1);
                events.push(den_dash::capability::model::Event {
                    id: format!("{}/{uid}", text("calendar")),
                    calendar: text("calendar"),
                    title: text("title"),
                    start: text("start"),
                    end: text("end"),
                    all_day: text("start").len() == 10,
                    location: None,
                });
            }
            "calendar.remove_event" => {
                let id = format!("{}/{}", text("calendar"), text("uid"));
                events.retain(|e| e.id != id);
            }
            other => return Err(format!("not here: {other}")),
        }
        Ok(serde_json::json!({ "ok": true }))
    }

    fn calendar_events(
        &self,
        _reg: &den_dash::pack::Registry,
        _b: &den_dash::capability::Binding,
    ) -> Vec<den_dash::capability::model::Event> {
        self.events.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_display_takes_back_an_event_it_just_added_and_only_that_one() {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store.set_time_zone(Some("America/Denver"), "test").unwrap();
    store
        .save_binding(
            &den_dash::capability::Binding {
                id: "house-calendar".into(),
                capability: den_dash::capability::Capability::Calendar,
                provider: "home-assistant/hub".into(),
                label: "House".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    store
        .set_event_calendar(Some(("house-calendar", "calendar.family")), "test")
        .unwrap();
    let host = CalendarHost::default();
    let st = AppState::with_executor(store, None, None, Box::new(host.clone()));
    let app = web::router(st.clone());
    let device = pair(&app, "kitchen-panel").await;
    // The sample panel is in safe mode: unlocked with its PIN, as a family would.
    let r = admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert!(
        r.status.is_redirection() || r.status.is_success(),
        "{}",
        r.body
    );
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let act = |body: serde_json::Value| {
        let (app, device) = (app.clone(), device.clone());
        async move {
            screen_json(
                &app,
                "/api/v0/displays/kitchen-panel/intents",
                &device,
                body,
            )
            .await
        }
    };

    // Added from the screen (the household's time, no offset): the answer offers its Undo.
    let r = act(serde_json::json!({ "intent": "calendar.add_event",
        "params": { "title": "Dentist", "start": "2026-12-07T09:00" } }))
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    let undo = &v["undo"];
    assert_eq!(undo["intent"], "calendar.remove_event", "{v}");
    assert_eq!(undo["label"], "Dentist");
    assert_eq!(undo["seconds"], 10);
    let token = undo["params"]["added"].as_str().unwrap().to_string();
    assert_eq!(host.events.lock().unwrap().len(), 1);

    // An Undo naming nothing this display added: refused, and nothing removed.
    let r = act(serde_json::json!({ "intent": "calendar.remove_event",
        "params": { "added": "not-a-token" } }))
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(r.body.contains("too late to undo"), "{}", r.body);
    assert_eq!(host.events.lock().unwrap().len(), 1);

    // The Undo: that event is removed at once, without waiting for an adult.
    let r = act(serde_json::json!({ "intent": "calendar.remove_event",
        "params": { "added": token } }))
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(host.events.lock().unwrap().is_empty());
    assert_eq!(
        *host.ran.lock().unwrap(),
        ["calendar.add_event", "calendar.remove_event"]
    );
    // Once only.
    let r = act(serde_json::json!({ "intent": "calendar.remove_event",
        "params": { "added": token } }))
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Any other removal from the screen waits for an adult, as everywhere.
    let r = act(serde_json::json!({ "intent": "calendar.add_event",
        "params": { "title": "Swim", "start": "2026-12-08" } }))
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let id = host.events.lock().unwrap()[0].id.clone();
    let r = act(serde_json::json!({ "intent": "calendar.remove_event",
        "params": { "event": id } }))
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    assert_eq!(host.events.lock().unwrap().len(), 1);
}

/// The choose options of a card's view, as (text, chosen to start with).
fn speaker_options(scene: &serde_json::Value, id: &str) -> Vec<(String, bool)> {
    fn walk(v: &serde_json::Value, out: &mut Vec<(String, bool)>) {
        match v {
            serde_json::Value::Object(m) => {
                if m.get("type").and_then(|t| t.as_str()) == Some("choose") {
                    out.push((
                        m["text"].as_str().unwrap_or_default().to_string(),
                        m["value"] == m["initial"],
                    ));
                }
                m.values().for_each(|x| walk(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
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
    out
}

#[tokio::test]
async fn a_display_plays_on_its_place_s_speaker_and_shows_its_place_s_lights_first() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    for (name, place) in [("Lounge wall", "living-room"), ("Kitchen wall", "kitchen")] {
        let r = admin_form(
            &app,
            "/settings/displays/new",
            &format!(
                "name={}&place={place}&template=day-board%2Fday-board",
                name.replace(' ', "+")
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }
    let scene = |display: &'static str, scene: &'static str| {
        let app = app.clone();
        let admin = admin.clone();
        async move {
            let r = get(
                &app,
                &format!("/api/v0/displays/{display}/scenes/{scene}"),
                Some(&admin),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<serde_json::Value>(&r.body).unwrap()
        }
    };
    // In the living room, "Living room" is the speaker named for the place (the sample lists the
    // Kitchen speaker first); in the kitchen, the Kitchen speaker.
    assert_eq!(
        speaker_options(&scene("lounge-wall", "music").await, "music"),
        [
            ("Kitchen speaker".into(), false),
            ("Living room".into(), true)
        ]
    );
    assert_eq!(
        speaker_options(&scene("kitchen-wall", "music").await, "music"),
        [
            ("Kitchen speaker".into(), true),
            ("Living room".into(), false)
        ]
    );
    // The place's lights first: the sofa lamp in the living room, the ceiling in the kitchen.
    let lights = texts_of(&scene("lounge-wall", "home").await, "home-lights");
    assert!(
        lights.starts_with("Lights | Sofa lamp | on | Hallway lamp | off | Kitchen ceiling"),
        "{lights}"
    );
    let lights = texts_of(&scene("kitchen-wall", "home").await, "home-lights");
    assert!(
        lights.starts_with("Lights | Kitchen ceiling | on | Hallway lamp"),
        "{lights}"
    );
    // The calendar card says "Calendar", not the binding's name.
    let agenda = texts_of(&scene("kitchen-wall", "board").await, "agenda");
    assert!(agenda.starts_with("Calendar | "), "{agenda}");

    // Settings → Displays lists the speakers and the lights to choose from.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    for want in [
        "action=\"/settings/displays/kitchen-wall/speakers\"",
        "<option value=\"living-room-tv\">Living room</option>",
        "<input type=\"checkbox\" name=\"players\" value=\"kitchen-speaker\"> Kitchen speaker",
        "action=\"/settings/displays/kitchen-wall/lights\"",
        "<input type=\"checkbox\" name=\"lights\" value=\"sofa-lamp\"> Sofa lamp",
    ] {
        assert!(page.body.contains(want), "{want}: {}", page.body);
    }
    // The admin names the Music card's speaker and the speakers it offers...
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/speakers",
        "player=living-room-tv&players=living-room-tv",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let music = texts_of(&scene("kitchen-wall", "music").await, "music");
    assert!(music.starts_with("Music | On Living room | "), "{music}");
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    for c in d.scenes.iter().flat_map(|s| s.layout.cards.iter()) {
        match c.kind.as_str() {
            "music" => {
                assert_eq!(c.settings["player"], "living-room-tv");
                assert_eq!(c.settings["players"], serde_json::json!(["living-room-tv"]));
            }
            "now-playing" => {
                assert!(c.settings.get("player").is_none());
                assert_eq!(c.settings["players"], serde_json::json!(["living-room-tv"]));
            }
            _ => {}
        }
    }
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains(
        "<input type=\"checkbox\" name=\"players\" value=\"living-room-tv\" checked> Living room"
    ));
    // ...and back to the place's own, every speaker.
    let r = admin_form(&app, "/settings/displays/kitchen-wall/speakers", "player=").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        speaker_options(&scene("kitchen-wall", "music").await, "music"),
        [
            ("Kitchen speaker".into(), true),
            ("Living room".into(), false)
        ]
    );
    // The lights it shows, in the order listed; none ticked: every light again.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/lights",
        "lights=hallway-lamp&lights=sofa-lamp",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let lights = texts_of(&scene("kitchen-wall", "home").await, "home-lights");
    assert!(
        lights.starts_with("Lights | Hallway lamp | off | Sofa lamp | on | Dinner"),
        "{lights}"
    );
    let r = admin_form(&app, "/settings/displays/kitchen-wall/lights", "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let lights = texts_of(&scene("kitchen-wall", "home").await, "home-lights");
    assert!(lights.starts_with("Lights | Kitchen ceiling"), "{lights}");
    // Only the admin; only a display there is; no control characters, nothing over-long.
    let r = send(
        &app,
        Request::post("/settings/displays/kitchen-wall/lights")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("lights=sofa-lamp"))
            .unwrap(),
    )
    .await;
    assert!(
        !r.status.is_success() && r.status != StatusCode::SEE_OTHER,
        "{}",
        r.status
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/nowhere/lights",
            "lights=sofa-lamp"
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/kitchen-wall/lights",
            "lights=a%0Ab"
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    let long = "x".repeat(201);
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/kitchen-wall/speakers",
            &format!("players={long}")
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    // Not ASCII: kept as it is, never a panic.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/lights",
        "lights=k%C3%BCche-%E2%98%85",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body.contains("küche-★ (not there now)"),
        "{}",
        page.body
    );
}

/// The sample household in a database file (so a test can read the event log's every column),
/// with the Kitchen wall started from the day board, its dinner calendar the sample's "dinners".
async fn calendar_household(dir: &std::path::Path) -> (Arc<AppState>, Router) {
    let store = Store::open(&dir.join("den.db")).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    st.fix_clock("2026-12-04T09:30:00Z".parse().unwrap());
    let app = web::router(st.clone());
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Kitchen+wall&place=kitchen&template=day-board%2Fday-board&dinner_calendar=dinners",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    (st, app)
}

/// A scene of a display as the admin's preview gets it.
async fn admin_scene(app: &Router, display: &str, scene: &str) -> serde_json::Value {
    let r = get(
        app,
        &format!("/api/v0/displays/{display}/scenes/{scene}"),
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    serde_json::from_str(&r.body).unwrap()
}

/// What the Kitchen wall's agenda, week and month cards say, as one text each.
async fn calendar_texts(app: &Router) -> [String; 3] {
    let board = admin_scene(app, "kitchen-wall", "board").await;
    let week = admin_scene(app, "kitchen-wall", "week").await;
    [
        texts_of(&board, "agenda"),
        texts_of(&week, "week-days"),
        texts_of(&week, "week-month"),
    ]
}

#[tokio::test]
async fn a_display_s_calendar_cards_show_only_the_calendars_ticked_for_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (st, app) = calendar_household(tmp.path()).await;
    let admin = format!("dd_admin={ADMIN}");

    // Before: every calendar, the agenda leaving out the dinners (skip_calendar, from the dinner
    // calendar chosen when the display was started).
    let [agenda, week, month] = calendar_texts(&app).await;
    assert!(agenda.contains("Grandpa Teo visits"), "{agenda}");
    assert!(agenda.contains("the winter holidays"), "{agenda}");
    assert!(!agenda.contains("Lasagne"), "{agenda}");
    assert!(week.contains("Grandpa Teo visits"), "{week}");
    assert!(week.contains("Lasagne"), "{week}");
    assert!(month.contains("Grandpa Teo visits"), "{month}");
    assert!(month.contains("Swimming lesson"), "{month}");

    // The form lists the calendar connections and the calendars of the one the cards read.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    for want in [
        "action=\"/settings/displays/kitchen-wall/calendars\"",
        "<option value=\"\">The default calendar connection (Sample calendar)</option>",
        "<option value=\"sample-calendar\">Sample calendar</option>",
        "<input type=\"checkbox\" name=\"calendars\" value=\"family\"> Family",
        "<input type=\"checkbox\" name=\"calendars\" value=\"school\"> School",
        "<input type=\"checkbox\" name=\"calendars\" value=\"dinners\"> Dinners",
    ] {
        assert!(page.body.contains(want), "{want}: {}", page.body);
    }

    // The dinners and the countdowns only: the family's and the school's go from all three
    // cards, and the agenda still leaves the dinners out.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "binding=&calendars=dinners&calendars=countdowns",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let [agenda, week, month] = calendar_texts(&app).await;
    assert!(!agenda.contains("Grandpa Teo visits"), "{agenda}");
    assert!(agenda.contains("the winter holidays"), "{agenda}");
    assert!(!agenda.contains("Lasagne"), "{agenda}");
    assert!(!week.contains("Grandpa Teo visits"), "{week}");
    assert!(week.contains("Lasagne"), "{week}");
    assert!(!month.contains("Grandpa Teo visits"), "{month}");
    assert!(!month.contains("Swimming lesson"), "{month}");
    assert!(month.contains("Lasagne"), "{month}");
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    let mut set = 0;
    for c in d.scenes.iter().flat_map(|s| s.layout.cards.iter()) {
        match c.kind.as_str() {
            "agenda" | "week" | "month" => {
                set += 1;
                assert_eq!(
                    c.settings["calendars"],
                    serde_json::json!(["dinners", "countdowns"])
                );
                assert!(c.settings.get("binding").is_none());
            }
            _ => assert!(c.settings.get("calendars").is_none(), "{}", c.kind),
        }
    }
    assert_eq!(set, 4, "two agendas, the week and the month");
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body.contains(
            "<input type=\"checkbox\" name=\"calendars\" value=\"dinners\" checked> Dinners"
        ),
        "{}",
        page.body
    );

    // skip_calendars on the week leaves the dinners out there too, after the allow-list.
    st.store
        .set_card_setting(
            "kitchen-wall",
            &["week"],
            "skip_calendars",
            Some(&serde_json::json!(["dinners"])),
            "test",
        )
        .unwrap();
    let [_, week, month] = calendar_texts(&app).await;
    assert!(!week.contains("Lasagne"), "{week}");
    assert!(month.contains("Lasagne"), "{month}");
    st.store
        .set_card_setting("kitchen-wall", &["week"], "skip_calendars", None, "test")
        .unwrap();

    // None ticked: every calendar again.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "binding=",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let [agenda, week, month] = calendar_texts(&app).await;
    assert!(agenda.contains("Grandpa Teo visits"), "{agenda}");
    assert!(week.contains("Grandpa Teo visits"), "{week}");
    assert!(month.contains("Swimming lesson"), "{month}");
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    assert!(
        d.scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .all(|c| c.settings.get("calendars").is_none())
    );

    // Another calendar connection: the cards read it (one not connected: no sample events), and
    // a tick the form sent for the old one's calendars isn't kept, since the new one lists none.
    st.store
        .save_binding(
            &den_dash::capability::Binding {
                id: "house-calendar".into(),
                capability: den_dash::capability::Capability::Calendar,
                provider: "home-assistant/hub".into(),
                label: "House".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "binding=house-calendar&calendars=family",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let [agenda, week, _] = calendar_texts(&app).await;
    assert!(!agenda.contains("Grandpa Teo visits"), "{agenda}");
    assert!(!week.contains("Grandpa Teo visits"), "{week}");
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    for c in d.scenes.iter().flat_map(|s| s.layout.cards.iter()) {
        if matches!(c.kind.as_str(), "agenda" | "week" | "month") {
            assert_eq!(c.settings["binding"], "house-calendar");
            assert!(c.settings.get("calendars").is_none());
        }
    }
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("<option value=\"house-calendar\" selected>House</option>"),
        "{}",
        page.body
    );

    // The event log says which setting changed on how many cards: ids only, never a calendar.
    let conn = rusqlite::Connection::open(tmp.path().join("den.db")).unwrap();
    let rows: Vec<String> = conn
        .prepare("SELECT subject, detail FROM events WHERE action = 'display.card_setting_set'")
        .unwrap()
        .query_map([], |r| {
            Ok(format!(
                "{}|{}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        rows.iter()
            .any(|r| r.contains("\"key\":\"calendars\"") && r.contains("\"cards\":4")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("\"key\":\"binding\"")),
        "{rows:?}"
    );
    for r in &rows {
        assert!(r.starts_with("kitchen-wall|"), "{r}");
        for word in ["family", "dinners", "house-calendar", "School"] {
            assert!(!r.contains(word), "{r}");
        }
    }
}

#[tokio::test]
async fn the_calendars_form_is_the_admin_s_and_refuses_what_it_can_t_save() {
    let tmp = tempfile::tempdir().unwrap();
    let (st, app) = calendar_household(tmp.path()).await;
    let post = |form: &'static str, cookie: bool, origin: Option<&'static str>| {
        let app = app.clone();
        async move {
            let mut r = Request::post("/settings/displays/kitchen-wall/calendars")
                .header(header::HOST, "den.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
            if cookie {
                r = r.header(header::COOKIE, format!("dd_admin={ADMIN}"));
            }
            if let Some(o) = origin {
                r = r.header(header::ORIGIN, o);
            }
            send(&app, r.body(Body::from(form)).unwrap()).await
        }
    };
    let untouched = || {
        let d = st.store.display("kitchen-wall").unwrap().unwrap();
        d.scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .all(|c| c.settings.get("calendars").is_none() && c.settings.get("binding").is_none())
    };
    // Signed out, or from another site: refused.
    let r = post("calendars=school", false, None).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    let r = post("calendars=school", true, Some("https://elsewhere.example")).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(untouched());
    // From this site: saved.
    let r = post("calendars=school", true, Some("http://den.example")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(!untouched());
    let r = post("", true, None).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(untouched());

    // A binding there isn't, or one that isn't a calendar; two bindings; control characters;
    // anything over-long; too many calendars: refused, and nothing saved.
    for (form, says) in [
        ("binding=nowhere", "There is no such calendar connection."),
        (
            "binding=sample-lights",
            "There is no such calendar connection.",
        ),
        (
            "binding=sample-calendar&binding=house",
            "Choose one calendar connection.",
        ),
        ("calendars=fam%0Aily", "Choose from the lists shown."),
        ("binding=sample%09calendar", "Choose from the lists shown."),
    ] {
        let r = admin_form(&app, "/settings/displays/kitchen-wall/calendars", form).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{form}: {}", r.body);
        assert!(r.body.contains(says), "{form}: {}", r.body);
        assert!(untouched(), "{form}");
    }
    let long = format!("calendars={}", "x".repeat(201));
    let r = admin_form(&app, "/settings/displays/kitchen-wall/calendars", &long).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let many: Vec<String> = (0..65).map(|i| format!("calendars=c{i}")).collect();
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        &many.join("&"),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("Choose at most 64."), "{}", r.body);
    assert!(untouched());
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/nowhere/calendars",
            "calendars=family"
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );

    // A saved calendar the binding doesn't list now stays, ticked, saying so; not ASCII is kept
    // as it is, never a panic.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "calendars=family&calendars=k%C3%BCche-%E2%98%85",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body.contains(
            "<input type=\"checkbox\" name=\"calendars\" value=\"küche-★\" checked> küche-★ (not there now)"
        ),
        "{}",
        page.body
    );
    // So does a saved binding that has gone.
    st.store
        .set_card_setting(
            "kitchen-wall",
            &["agenda", "week", "month"],
            "binding",
            Some(&serde_json::json!("old-calendar")),
            "test",
        )
        .unwrap();
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body.contains(
            "<option value=\"old-calendar\" selected>old-calendar (not there now)</option>"
        ),
        "{}",
        page.body
    );
}

#[tokio::test]
async fn the_calendars_form_warns_when_new_events_go_to_a_calendar_the_display_doesn_t_show() {
    let tmp = tempfile::tempdir().unwrap();
    let (st, app) = calendar_household(tmp.path()).await;
    let admin = format!("dd_admin={ADMIN}");
    const WARNING: &str = "New events go to the Family calendar of Sample calendar, and this \
                           display&#39;s calendar cards don&#39;t show it";
    // No calendar picked for new events: nothing to warn about.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "calendars=school",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

    st.store
        .set_event_calendar(Some(("sample-calendar", "family")), "test")
        .unwrap();
    // The family calendar isn't ticked: saved, with the warning, and the form keeps saying so.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains(WARNING), "{}", page.body);
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "calendars=school&calendars=dinners",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains(&format!("Saved. {WARNING}")), "{}", r.body);
    let d = st.store.display("kitchen-wall").unwrap().unwrap();
    let agenda = d
        .scenes
        .iter()
        .flat_map(|s| s.layout.cards.iter())
        .find(|c| c.id == "agenda")
        .unwrap();
    assert_eq!(
        agenda.settings["calendars"],
        serde_json::json!(["school", "dinners"])
    );

    // Ticked: no warning.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "calendars=school&calendars=family",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(!page.body.contains("New events go to"), "{}", page.body);
    // Every calendar: none either.
    let r = admin_form(&app, "/settings/displays/kitchen-wall/calendars", "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

    // The cards reading another connection don't show it, whatever is ticked.
    st.store
        .save_binding(
            &den_dash::capability::Binding {
                id: "house-calendar".into(),
                capability: den_dash::capability::Capability::Calendar,
                provider: "home-assistant/hub".into(),
                label: "House".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "binding=house-calendar",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains(WARNING), "{}", r.body);

    // Shown by the allow-list but left out by every card's skip_calendar: still hidden.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-wall/calendars",
        "binding=&calendars=family",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    st.store
        .set_card_setting(
            "kitchen-wall",
            &["agenda", "week", "month"],
            "skip_calendar",
            Some(&serde_json::json!("family")),
            "test",
        )
        .unwrap();
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains(WARNING), "{}", page.body);
}

#[tokio::test]
async fn an_add_waits_only_for_a_calendar_read_from_a_cache() {
    // New events to the sample's calendar, which is read each time a card is drawn: nothing to
    // wait for, so the answer comes at once even though the fake host never lists the event.
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store
        .set_event_calendar(Some(("sample-calendar", "family")), "test")
        .unwrap();
    #[derive(Clone)]
    struct Quiet;
    impl den_dash::intent::Executor for Quiet {
        fn execute(
            &self,
            _: &den_dash::pack::Registry,
            _: Option<&den_dash::capability::Binding>,
            _: &den_dash::intent::Intent,
            _: &serde_json::Map<String, serde_json::Value>,
        ) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({ "ok": true }))
        }
    }
    let st = AppState::with_executor(store, None, None, Box::new(Quiet));
    let app = web::router(st.clone());
    let device = pair(&app, "kitchen-panel").await;
    let r = admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    assert!(r.status.is_redirection() || r.status.is_success());
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let began = std::time::Instant::now();
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        serde_json::json!({ "intent": "calendar.add_event",
            "params": { "title": "Swim", "start": "2026-12-08" } }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        began.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
}

/// The plan widget of a scene's card, wherever it sits in the card's view.
fn plan_of(scene: &serde_json::Value, id: &str) -> serde_json::Value {
    fn find(v: &serde_json::Value) -> Option<serde_json::Value> {
        match v {
            serde_json::Value::Object(m)
                if m.get("type").and_then(|t| t.as_str()) == Some("plan") =>
            {
                Some(v.clone())
            }
            serde_json::Value::Object(m) => m.values().find_map(find),
            serde_json::Value::Array(a) => a.iter().find_map(find),
            _ => None,
        }
    }
    let card = scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no card {id}"));
    find(&card["view"]).unwrap_or_else(|| panic!("no plan in {card}"))
}

#[tokio::test]
async fn the_house_plan_lights_rooms_marks_motion_and_taps_only_as_the_display_may() {
    let (st, app) = household();
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let wall = |id: &'static str, act: Vec<Role>| {
        let mut d = t.template.display(id, id, "living-room");
        d.audience.see = vec![Role::Adult, Role::Child, Role::Guest];
        d.audience.act = act;
        st.store.create_display(&d, "test").unwrap();
    };
    wall("lounge-wall", vec![Role::Adult, Role::Child]);
    wall("lounge-guest-wall", vec![]);
    let scene = |id: &'static str, device: String| {
        let app = app.clone();
        async move {
            let r = get(
                &app,
                &format!("/api/v0/displays/{id}/scenes/house"),
                Some(&format!("dd_display={device}")),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            serde_json::from_str::<serde_json::Value>(&r.body).unwrap()
        }
    };
    let lounge = pair(&app, "lounge-wall").await;
    let guest = pair(&app, "lounge-guest-wall").await;

    // Each room: lit or not, motion or not, the display's own room; a tap for its lights.
    let s = scene("lounge-wall", lounge.clone()).await;
    let plan = plan_of(&s, "house-plan");
    let rooms = plan["rooms"].as_array().unwrap();
    let room = |name: &str| rooms.iter().find(|r| r["name"] == name).unwrap().clone();
    let living = room("Living room");
    assert_eq!(
        (&living["lit"], &living["motion"], &living["here"]),
        (&true.into(), &true.into(), &true.into())
    );
    assert_eq!(living["intent"], "lights.turn_off");
    assert_eq!(living["lights"], serde_json::json!(["sofa-lamp"]));
    let hall = room("Hallway");
    assert_eq!(
        (&hall["lit"], &hall["motion"]),
        (&false.into(), &false.into())
    );
    assert_eq!(hall["intent"], "lights.turn_on");
    assert!(room("Study").get("intent").is_none());
    assert!(
        texts_of(&s, "house-plan").contains("All off"),
        "{}",
        texts_of(&s, "house-plan")
    );
    // Never who: nobody's name is anywhere in the scene's plan card.
    let card = serde_json::to_string(&s["cards"][0]).unwrap();
    for name in ["Ada", "Rowan", "Juniper", "Pip"] {
        assert!(!card.contains(name), "{card}");
    }

    // The tap is what the screen sends: it runs as the display (unlocked: safe mode).
    admin_form(&app, "/settings/displays/lounge-wall/pin", "pin=2468").await;
    screen_json(
        &app,
        "/api/v0/displays/lounge-wall/unlock",
        &lounge,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    let r = screen_json(
        &app,
        "/api/v0/displays/lounge-wall/intents",
        &lounge,
        serde_json::json!({ "intent": "lights.turn_on", "binding": plan["binding"], "params": { "light": "hallway-lamp" } }),
    )
    .await;
    // Past every check of the display's: the sample provider itself takes no actions.
    assert!(r.body.contains("takes no actions"), "{}", r.body);

    // A display whose audience may not act: the plan, with no taps and no scene buttons.
    let s = scene("lounge-guest-wall", guest).await;
    let plan = plan_of(&s, "house-plan");
    for r in plan["rooms"].as_array().unwrap() {
        assert!(
            r.get("intent").is_none()
                && r.get("lights")
                    .is_none_or(|l| l.as_array().unwrap().is_empty()),
            "{r}"
        );
    }
    assert!(!texts_of(&s, "house-plan").contains("All off"));

    // Sensors limited to adults, and the display shows to guests: no motion anywhere.
    let sensors = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "sensors" && b.is_default)
        .expect("the sample binds sensors");
    st.store
        .set_binding_audience(&sensors.id, Some(&[Role::Adult]), "test")
        .unwrap();
    let s = scene("lounge-wall", lounge).await;
    let plan = plan_of(&s, "house-plan");
    assert!(
        plan["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["motion"] == false),
        "{plan}"
    );
    assert_eq!(plan_of(&s, "house-plan")["rooms"][2]["lit"], true);
}

/// Settings → Displays → People: the admin picks who a display's Who's home cards show (an
/// assistant's login, never home or away, can be left out); none ticked: everyone listed.
#[tokio::test]
async fn a_display_s_who_s_home_shows_only_the_people_ticked_for_it() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let mut family = t
        .template
        .display("family-board", "Family board", "kitchen");
    family.audience.see = vec![Role::Adult, Role::Child];
    st.store.create_display(&family, "test").unwrap();
    let people = || {
        let app = app.clone();
        let admin = admin.clone();
        async move {
            let r = get(
                &app,
                "/api/v0/displays/family-board/scenes/home",
                Some(&admin),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            texts_of(&serde_json::from_str(&r.body).unwrap(), "home-people")
        }
    };
    let everyone = people().await;
    for name in ["Ada", "Rowan", "Juniper", "Pip"] {
        assert!(everyone.contains(name), "{name}: {everyone}");
    }

    // Settings → Displays lists the people to choose from.
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    for want in [
        "action=\"/settings/displays/family-board/people\"",
        "<legend>People</legend>",
        "<input type=\"checkbox\" name=\"people\" value=\"ada\"> Ada",
        "<input type=\"checkbox\" name=\"people\" value=\"pip\"> Pip",
    ] {
        assert!(page.body.contains(want), "{want}: {}", page.body);
    }

    // Two ticked: only those two, on every Who's home card of the display.
    let r = admin_form(
        &app,
        "/settings/displays/family-board/people",
        "people=pip&people=ada",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let shown = people().await;
    assert!(shown.starts_with("Who's home | Ada | home"), "{shown}");
    assert!(shown.contains("Pip"), "{shown}");
    assert!(
        !shown.contains("Rowan") && !shown.contains("Juniper"),
        "{shown}"
    );
    let d = st.store.display("family-board").unwrap().unwrap();
    let cards: Vec<_> = d
        .scenes
        .iter()
        .flat_map(|s| s.layout.cards.iter())
        .filter(|c| c.kind == "presence")
        .collect();
    assert!(!cards.is_empty());
    for c in cards {
        assert_eq!(c.settings["people"], serde_json::json!(["pip", "ada"]));
    }
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body
            .contains("<input type=\"checkbox\" name=\"people\" value=\"ada\" checked> Ada")
    );

    // A person no longer listed stays on the form, ticked, until the admin unticks them.
    let r = admin_form(
        &app,
        "/settings/displays/family-board/people",
        "people=ada&people=moved-out",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(
        page.body.contains("moved-out (not there now)"),
        "{}",
        page.body
    );

    // None ticked: everyone again.
    let r = admin_form(&app, "/settings/displays/family-board/people", "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(people().await, everyone);

    // Ticking doesn't widen who may see it: a guest-facing board still isn't sent who's home.
    let board = t.template.display("hall-board", "Hall board", "kitchen");
    st.store.create_display(&board, "test").unwrap();
    let r = admin_form(&app, "/settings/displays/hall-board/people", "people=ada").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = get(
        &app,
        "/api/v0/displays/hall-board/scenes/home",
        Some(&admin),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let hall = texts_of(&serde_json::from_str(&r.body).unwrap(), "home-people");
    assert!(!hall.contains("Ada"), "{hall}");

    // Only the admin, from this origin; only a display there is; nothing odd.
    let r = send(
        &app,
        Request::post("/settings/displays/family-board/people")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("people=ada"))
            .unwrap(),
    )
    .await;
    assert!(
        !r.status.is_success() && r.status != StatusCode::SEE_OTHER,
        "{}",
        r.status
    );
    let r = send(
        &app,
        Request::post("/settings/displays/family-board/people")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, &admin)
            .header(header::ORIGIN, "https://elsewhere.example")
            .body(Body::from("people=ada"))
            .unwrap(),
    )
    .await;
    assert!(
        !r.status.is_success() && r.status != StatusCode::SEE_OTHER,
        "{}",
        r.status
    );
    assert_eq!(
        admin_form(&app, "/settings/displays/nowhere/people", "people=ada")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/family-board/people",
            "people=a%0Ab"
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(people().await, everyone);
}

/// The day board's picture show is a this-day show (D52): on a board made from the template, the
/// sample's on-this-day photo with how long ago, and the day's first event, only while the
/// display's audience may see the calendar.
#[tokio::test]
async fn the_day_boards_picture_show_is_a_this_day_show() {
    let (st, app) = household();
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Dining+room&place=kitchen&template=day-board%2Fday-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let d = st.store.display("dining-room").unwrap().unwrap();
    let show = d
        .scenes
        .iter()
        .find(|s| s.id == "pictures")
        .unwrap()
        .layout
        .cards
        .iter()
        .find(|c| c.kind == "photo")
        .unwrap()
        .clone();
    assert_eq!(show.id, "this-day");
    assert_eq!(show.settings["show"], "this-day");
    let device = pair(&app, "dining-room").await;
    let cookie = format!("dd_display={device}");
    let scene = "/api/v0/displays/dining-room/scenes/pictures";
    let r = get(&app, scene, Some(&cookie)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("years ago"), "{}", r.body);
    assert!(r.body.contains("The first snowman"), "{}", r.body);
    assert!(
        r.body.contains("/p4\""),
        "the on-this-day photo: {}",
        r.body
    );
    // First the memory, then the other photos, so it isn't the only picture all day.
    let (memory, other) = (
        r.body.find("The first snowman").unwrap(),
        r.body
            .find("The sandcastle")
            .expect("another photo follows"),
    );
    assert!(memory < other, "the memory first: {}", r.body);
    assert_eq!(r.body.matches("years ago").count(), 1, "{}", r.body);
    assert!(
        r.body.contains("Today: Grandpa Teo visits"),
        "the day's first event: {}",
        r.body
    );
    // The display's own calendar choice (Settings → Displays → Calendars): only the dinners
    // calendar, so the day's first event is the dinner, not the family's all-day visit.
    st.store
        .set_card_setting(
            "dining-room",
            &["agenda", "week", "month"],
            "calendars",
            Some(&serde_json::json!(["dinners"])),
            "test",
        )
        .unwrap();
    let r = get(&app, scene, Some(&cookie)).await;
    assert!(r.body.contains("Today: Lasagne"), "{}", r.body);
    assert!(!r.body.contains("Grandpa Teo"), "{}", r.body);
    st.store
        .set_card_setting(
            "dining-room",
            &["agenda", "week", "month"],
            "calendars",
            None,
            "test",
        )
        .unwrap();

    // A calendar this display's audience may not see: no line, and nothing of it read.
    assert!(
        st.store
            .set_binding_audience("sample-calendar", Some(&[fixture::Role::Service]), "test")
            .unwrap()
    );
    let r = get(&app, scene, Some(&cookie)).await;
    assert!(r.body.contains("The first snowman"), "{}", r.body);
    assert!(!r.body.contains("Grandpa Teo"), "{}", r.body);
}

/// A board made before the this-day show (its picture show card `show`, a plain slideshow) is
/// offered it by Update a scene: the new card to tick, in place of the old one.
#[tokio::test]
async fn an_older_boards_picture_show_is_offered_the_this_day_show() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let mut d = t.template.display("hall-board", "Hall board", "kitchen");
    let pictures = d.scenes.iter_mut().find(|s| s.id == "pictures").unwrap();
    let photo = pictures
        .cards
        .iter_mut()
        .find(|c| c.kind == "photo")
        .unwrap();
    photo.id = "show".into();
    photo.settings = serde_json::json!({ "show": "slideshow" });
    st.store.create_display(&d, "test").unwrap();
    let cmp = get(
        &app,
        "/settings/displays/hall-board/scenes/pictures/update",
        Some(&admin),
    )
    .await;
    assert_eq!(cmp.status, StatusCode::OK);
    let b = &cmp.body;
    assert!(b.contains(r#"name="add.this-day""#), "{b}");
    assert!(b.contains("adds photo (this-day)"), "{b}");
    assert!(b.contains("takes away photo (show)"), "{b}");
}

/// D59: a display that lets everyday taps work while locked. The setting is the admin's, on
/// Settings → Displays, and logged; locked, an everyday tap works as the display, and one that needs
/// an adult becomes a proposal this screen may confirm with the display's PIN.
#[tokio::test]
async fn locked_everyday_taps_act_as_the_display_and_one_that_needs_an_adult_waits_for_the_pin_here()
 {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    let cookie = format!("dd_display={device}");
    let tap = |name: &str| serde_json::json!({ "intent": "timers.start", "params": { "name": name, "seconds": 300 } });

    // The admin chooses it; a value that is neither is refused, and nothing changes.
    let bad = admin_form(
        &app,
        "/settings/displays/kitchen-panel/while-locked",
        "while_locked=maybe",
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/while-locked",
        "while_locked=everyday",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("everyday taps work"), "{}", r.body);
    let changed: Vec<_> = st
        .store
        .recent_events(10)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "display.while_locked")
        .collect();
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].actor, "admin");
    assert_eq!(changed[0].subject, "kitchen-panel");
    // The same again changes nothing, and logs nothing more.
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/while-locked",
        "while_locked=everyday",
    )
    .await;
    assert_eq!(
        st.store
            .recent_events(20)
            .unwrap()
            .iter()
            .filter(|e| e.action == "display.while_locked")
            .count(),
        1
    );
    let v: serde_json::Value = serde_json::from_str(
        &get(&app, "/api/v0/displays/kitchen-panel", Some(&cookie))
            .await
            .body,
    )
    .unwrap();
    assert_eq!(
        (v["locked"].as_bool(), v["while_locked"].as_str()),
        (Some(true), Some("everyday"))
    );

    // Locked: an everyday tap works, as the display.
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap("pasta"),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(
        st.store
            .recent_events(5)
            .unwrap()
            .iter()
            .any(|e| e.actor == "display:kitchen-panel" && e.action == "intent.executed"),
    );

    // One that needs an adult: a proposal, this display's, which the screen can't confirm until
    // the display has a PIN.
    st.store
        .set_intent_sensitivity("timers.start", Some(true), "admin")
        .unwrap();
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap("eggs"),
    )
    .await;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    let id = v["confirm"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["confirm"]["pin"], false);
    assert!(
        v["confirm"]["words"].as_str().unwrap().contains("eggs"),
        "{v}"
    );
    assert_eq!(
        st.store.proposal_display(&id).unwrap().as_deref(),
        Some("kitchen-panel")
    );

    // With a PIN set, the same tap offers the same proposal, now to confirm here.
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap("eggs"),
    )
    .await;
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["confirm"]["id"], id.as_str());
    assert_eq!(v["confirm"]["pin"], true);
    let digest = v["confirm"]["digest"].as_str().unwrap().to_string();
    let confirm = |pin: &str| serde_json::json!({ "pin": pin, "digest": digest });
    let uri = format!("/api/v0/displays/kitchen-panel/proposals/{id}/confirm");
    let wrong = screen_json(&app, &uri, &device, confirm("1357")).await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    let ok = screen_json(&app, &uri, &device, confirm("2468")).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    assert!(ok.body.contains("executed"), "{}", ok.body);
    // Confirming one doesn't unlock the screen.
    let v: serde_json::Value = serde_json::from_str(
        &get(&app, "/api/v0/displays/kitchen-panel", Some(&cookie))
            .await
            .body,
    )
    .unwrap();
    assert_eq!(v["locked"], true);
}

/// D59: nothing until the PIN (the default for a display not from the day board): a locked
/// screen's tap is refused, and the answer asks the screen to unlock first; once unlocked, it works.
#[tokio::test]
async fn nothing_until_the_pin_asks_the_screen_to_unlock_first() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    assert_eq!(
        st.store
            .display("kitchen-panel")
            .unwrap()
            .unwrap()
            .while_locked,
        fixture::WhileLocked::Pin
    );
    let tap = serde_json::json!({ "intent": "timers.start", "params": { "name": "pasta", "seconds": 300 } });
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap.clone(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["unlock"], true);
    assert!(v["reason"].as_str().unwrap().contains("safe mode"));
    admin_form(&app, "/settings/displays/kitchen-panel/pin", "pin=2468").await;
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/unlock",
        &device,
        serde_json::json!({ "pin": "2468" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    let r = screen_json(&app, "/api/v0/displays/kitchen-panel/intents", &device, tap).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// D59: templates say what a display started from them lets its locked screens do: everyday taps
/// for the day board and the picture frame, nothing until the PIN for the lab's screens.
#[test]
fn templates_set_what_works_while_locked() {
    let (st, _) = household();
    let reg = st.registry().unwrap();
    for (t, want) in [
        ("day-board/day-board", fixture::WhileLocked::Everyday),
        (
            "picture-frame/picture-frame",
            fixture::WhileLocked::Everyday,
        ),
        ("lab/command-center", fixture::WhileLocked::Pin),
        ("lab/workshop", fixture::WhileLocked::Pin),
    ] {
        if let Some(e) = reg.display_template(t) {
            assert_eq!(e.template.while_locked, want, "{t}");
        }
    }
    let t = reg.display_template("day-board/day-board").unwrap();
    st.store
        .create_display_from(
            &t.template.display("hall-board", "Hall board", "hallway"),
            Some("day-board/day-board"),
            "admin",
        )
        .unwrap();
    assert_eq!(
        st.store
            .display("hall-board")
            .unwrap()
            .unwrap()
            .while_locked,
        fixture::WhileLocked::Everyday
    );
}

/// D59: on an everyday board, taps needing an adult make proposals with no PIN; at most ten wait per
/// display, and the eleventh is refused in plain words. Everyday taps still work.
#[tokio::test]
async fn a_display_has_at_most_ten_taps_waiting_for_an_adult() {
    let (st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/while-locked",
        "while_locked=everyday",
    )
    .await;
    st.store
        .set_intent_sensitivity("timers.start", Some(true), "admin")
        .unwrap();
    let tap = |name: String| serde_json::json!({ "intent": "timers.start", "params": { "name": name, "seconds": 300 } });
    for n in 0..10 {
        let r = screen_json(
            &app,
            "/api/v0/displays/kitchen-panel/intents",
            &device,
            tap(format!("timer {n}")),
        )
        .await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{n}: {}", r.body);
    }
    assert_eq!(st.store.waiting_proposals_on("kitchen-panel").unwrap(), 10);
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap("timer 10".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    assert!(
        r.body.contains("too many changes are waiting"),
        "{}",
        r.body
    );
    assert_eq!(st.store.waiting_proposals_on("kitchen-panel").unwrap(), 10);
    // Another display is not held to this one's count.
    assert_eq!(
        st.store.waiting_proposals_on("hallway-frame").unwrap_or(0),
        0
    );
    // An everyday tap still works.
    st.store
        .set_intent_sensitivity("timers.start", None, "admin")
        .unwrap();
    let r = screen_json(
        &app,
        "/api/v0/displays/kitchen-panel/intents",
        &device,
        tap("pasta".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}

/// "Show birthdays here" (D62): a display guests see shows no birthdays by default (#222), until
/// an adult switches them on for it (a family board whose guests are family); then, as everywhere,
/// only the birthdays of people its audience sees. Off hides them on a household-only display too.
/// Logged; "as its audience says" goes back to the default.
#[tokio::test]
async fn an_adult_can_show_birthdays_on_a_display_guests_see() {
    let (st, app) = household();
    st.fix_clock("2026-12-05T09:30:00Z".parse().unwrap());
    let kitchen = pair(&app, "kitchen-panel").await;
    let scene = || {
        let app = app.clone();
        let cookie = format!("dd_display={kitchen}");
        async move {
            let r = get(
                &app,
                "/api/v0/displays/kitchen-panel/scenes/day-board",
                Some(&cookie),
            )
            .await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            r.body
        }
    };
    let events = || {
        st.store
            .recent_events(50)
            .unwrap()
            .into_iter()
            .filter(|e| e.action == "display.show_birthdays")
            .collect::<Vec<_>>()
    };
    // By default: none, as guests see the kitchen panel; the page says why.
    assert!(!scene().await.contains("Juniper's birthday"));
    let page = get(
        &app,
        "/settings/displays",
        Some(&format!("dd_admin={ADMIN}")),
    )
    .await;
    assert!(
        page.body
            .contains("action=\"/settings/displays/kitchen-panel/birthdays\"")
            && page
                .body
                .contains("as its audience says: off, as guests see it"),
        "{}",
        page.body
    );

    // Only the three choices.
    let bad = admin_form(
        &app,
        "/settings/displays/kitchen-panel/birthdays",
        "show_birthdays=maybe",
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        admin_form(
            &app,
            "/settings/displays/nowhere/birthdays",
            "show_birthdays=on"
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert!(events().is_empty());

    // On: Juniper's (12-12, a child, whom the panel's audience sees) counts down there.
    let r = admin_form(
        &app,
        "/settings/displays/kitchen-panel/birthdays",
        "show_birthdays=on",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body.contains("Saved: birthdays show here."), "{}", r.body);
    assert!(
        r.body
            .contains("Guests see this display: they see these birthdays too."),
        "{}",
        r.body
    );
    let s: serde_json::Value = serde_json::from_str(&scene().await).unwrap();
    assert!(
        texts_of(&s, "countdown").contains("days until Juniper's birthday"),
        "{}",
        texts_of(&s, "countdown")
    );
    let e = events();
    assert_eq!(e.len(), 1);
    assert_eq!(
        (e[0].actor.as_str(), e[0].subject.as_str()),
        ("admin", "kitchen-panel")
    );
    // The same again logs nothing more.
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/birthdays",
        "show_birthdays=on",
    )
    .await;
    assert_eq!(events().len(), 1);
    assert_eq!(
        st.store
            .display("kitchen-panel")
            .unwrap()
            .unwrap()
            .show_birthdays,
        Some(true)
    );

    // Back to "as its audience says": none again.
    admin_form(
        &app,
        "/settings/displays/kitchen-panel/birthdays",
        "show_birthdays=audience",
    )
    .await;
    assert!(!scene().await.contains("Juniper's birthday"));
    assert_eq!(
        st.store
            .display("kitchen-panel")
            .unwrap()
            .unwrap()
            .show_birthdays,
        None
    );

    // Off hides them on a household-only display, which shows them by default.
    let t = st
        .registry()
        .unwrap()
        .display_template("day-board/day-board")
        .unwrap()
        .template
        .display("study-board", "Study board", "kitchen");
    let mut study = t;
    study.audience.see = vec![Role::Adult, Role::Child];
    study.audience.act = study.audience.see.clone();
    st.store.create_display(&study, "test").unwrap();
    let device = pair(&app, "study-board").await;
    let board = || {
        let app = app.clone();
        let cookie = format!("dd_display={device}");
        async move {
            get(
                &app,
                "/api/v0/displays/study-board/scenes/board",
                Some(&cookie),
            )
            .await
            .body
        }
    };
    assert!(board().await.contains("Juniper's birthday"));
    admin_form(
        &app,
        "/settings/displays/study-board/birthdays",
        "show_birthdays=off",
    )
    .await;
    assert!(!board().await.contains("Juniper's birthday"));

    // Switched on, still only the people its audience sees: on a board for children and guests,
    // Juniper's (a child) but not Ada's (an adult).
    st.store.set_birthday("ada", Some("12-08"), "test").unwrap();
    let mut kids = st
        .registry()
        .unwrap()
        .display_template("day-board/day-board")
        .unwrap()
        .template
        .display("kids-board", "Kids board", "kitchen");
    kids.audience.see = vec![Role::Child, Role::Guest];
    kids.audience.act = vec![Role::Child];
    st.store.create_display(&kids, "test").unwrap();
    assert!(
        st.store
            .set_show_birthdays("kids-board", Some(true), "test")
            .unwrap()
    );
    let device = pair(&app, "kids-board").await;
    let body = get(
        &app,
        "/api/v0/displays/kids-board/scenes/board",
        Some(&format!("dd_display={device}")),
    )
    .await
    .body;
    assert!(
        body.contains("Juniper's birthday") && !body.contains("Ada's birthday"),
        "{body}"
    );
}

/// The choice is the display's: an export carries it and a restore keeps it (D62).
#[test]
fn an_export_carries_whether_a_display_shows_birthdays() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    {
        let store = Store::open(&db).unwrap();
        store
            .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        assert!(
            store
                .set_show_birthdays("kitchen-panel", Some(true), "admin")
                .unwrap()
        );
        assert!(
            !store
                .set_show_birthdays("nowhere", Some(true), "admin")
                .unwrap()
        );
    }
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    den_dash::ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    let data = to.path().join("data");
    den_dash::ops::restore(&file, &data).unwrap();
    let s = Store::open(&data.join(den_dash::store::DB_FILE)).unwrap();
    assert_eq!(
        s.display("kitchen-panel").unwrap().unwrap().show_birthdays,
        Some(true)
    );
}

/// D52 part two: the day board's picture show plays clips. "Show clips here" on Settings → Displays
/// turns them off and on again; off, a clip isn't in the show at all, its still included. The screen
/// gets a clip only as its picture's own, on the portal.
#[tokio::test]
async fn the_day_boards_picture_show_plays_clips_unless_the_display_turns_them_off() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let r = admin_form(
        &app,
        "/settings/displays/new",
        "name=Dining+room&place=kitchen&template=day-board%2Fday-board",
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let clips = |st: &AppState| {
        let d = st.store.display("dining-room").unwrap().unwrap();
        d.scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .find(|c| c.id == "this-day")
            .unwrap()
            .settings
            .get("clips")
            .cloned()
    };
    assert_eq!(
        clips(&st),
        Some(serde_json::json!(true)),
        "the template turns them on"
    );
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(page.body.contains("Show clips here"), "{}", page.body);
    assert!(
        page.body.contains(r#"name="clips" value="1" checked"#),
        "{}",
        page.body
    );

    let device = pair(&app, "dining-room").await;
    let cookie = format!("dd_display={device}");
    let scene = "/api/v0/displays/dining-room/scenes/pictures";
    let photos = st
        .store
        .bindings()
        .unwrap()
        .into_iter()
        .find(|b| b.capability.id() == "photos" && b.is_default)
        .unwrap()
        .id;
    let clip = format!("/media/{photos}/p5/clip");
    let r = get(&app, scene, Some(&cookie)).await;
    assert!(
        r.body.contains(&format!("\"video\":\"{clip}\"")),
        "the sample's clip, over its still: {}",
        r.body
    );
    // The sample's clip plays from the binary: a WebM, whole or the one range a screen asks for.
    let whole = get(&app, &clip, Some(&cookie)).await;
    assert_eq!(whole.status, StatusCode::OK);
    assert_eq!(whole.headers[header::CONTENT_TYPE], "video/webm");
    assert_eq!(whole.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    let len = den_dash::samples::sample_clip("sample-data/household", "p5")
        .expect("the sample's clip")
        .len();
    assert!(len < 32 * 1024, "a few kilobytes: {len}");
    let ranged = |range: &'static str| {
        let app = app.clone();
        let cookie = cookie.clone();
        let clip = clip.clone();
        async move {
            send(
                &app,
                Request::get(clip)
                    .header(header::COOKIE, cookie)
                    .header(header::RANGE, range)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
        }
    };
    let r = ranged("bytes=0-3").await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(r.headers[header::CONTENT_RANGE], format!("bytes 0-3/{len}"));
    assert_eq!(
        r.body.as_bytes(),
        [0x1a, 0x45, 0xdf, 0xa3],
        "a WebM (EBML) starts so"
    );
    let r = ranged("bytes=10-").await;
    assert_eq!(r.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        r.headers[header::CONTENT_RANGE],
        format!("bytes 10-{}/{len}", len - 1)
    );
    let r = ranged("bytes=999999-").await;
    assert_eq!(r.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(r.headers[header::CONTENT_RANGE], format!("bytes */{len}"));
    // Only its own picture's clip: the other sample photos have none.
    let r = get(&app, &format!("/media/{photos}/p1/clip"), Some(&cookie)).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);

    // Off: the clip is left out of the show, its still too, and the screen can't stream it.
    let r = admin_form(&app, "/settings/displays/dining-room/clips", "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(clips(&st), None);
    let r = get(&app, scene, Some(&cookie)).await;
    assert!(!r.body.contains("/p5"), "{}", r.body);
    assert!(!r.body.contains("\"video\""), "{}", r.body);
    assert_eq!(
        get(&app, &clip, Some(&cookie)).await.status,
        StatusCode::NOT_FOUND
    );
    // The admin's preview still plays it.
    assert_eq!(get(&app, &clip, Some(&admin)).await.status, StatusCode::OK);
    let page = get(&app, "/settings/displays", Some(&admin)).await;
    assert!(!page.body.contains(r#"name="clips" value="1" checked"#));

    // On again.
    let r = admin_form(&app, "/settings/displays/dining-room/clips", "clips=1").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(clips(&st), Some(serde_json::json!(true)));
    // Only the admin, and only a display that exists.
    let stranger = send(
        &app,
        Request::post("/settings/displays/dining-room/clips")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("clips=1"))
            .unwrap(),
    )
    .await;
    assert_ne!(stranger.status, StatusCode::SEE_OTHER);
    assert_eq!(
        admin_form(&app, "/settings/displays/no-such/clips", "clips=1")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

/// A board made before clips is offered them by Update a scene: the template's setting is new.
#[tokio::test]
async fn an_older_boards_picture_show_is_offered_its_clips() {
    let (st, app) = household();
    let admin = format!("dd_admin={ADMIN}");
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let mut d = t.template.display("hall-board", "Hall board", "kitchen");
    let pictures = d.scenes.iter_mut().find(|s| s.id == "pictures").unwrap();
    let photo = pictures
        .cards
        .iter_mut()
        .find(|c| c.kind == "photo")
        .unwrap();
    photo.settings = serde_json::json!({ "show": "this-day" });
    st.store.create_display(&d, "test").unwrap();
    let cmp = get(
        &app,
        "/settings/displays/hall-board/scenes/pictures/update",
        Some(&admin),
    )
    .await;
    assert_eq!(cmp.status, StatusCode::OK);
    assert!(
        cmp.body.contains("changes photo (this-day)"),
        "{}",
        cmp.body
    );
}

/// How a clip played goes to the log from this display's screens only, as ids and numbers.
#[tokio::test]
async fn a_screen_says_how_a_clip_played() {
    let (_st, app) = household();
    let device = pair(&app, "kitchen-panel").await;
    let uri = "/api/v0/displays/kitchen-panel/clip-played";
    let ok = serde_json::json!({ "binding": "sample-photos", "photo": "p5", "seconds": 12, "dropped": 3, "total": 360 });
    assert_eq!(
        screen_json(&app, uri, &device, ok.clone()).await.status,
        StatusCode::NO_CONTENT
    );
    for bad in [
        serde_json::json!({ "binding": "Not An Id", "photo": "p5", "seconds": 1, "dropped": 0, "total": 1 }),
        serde_json::json!({ "binding": "sample-photos", "photo": "p5\nx", "seconds": 1, "dropped": 0, "total": 1 }),
        serde_json::json!({ "binding": "sample-photos", "photo": "p5", "seconds": 1, "dropped": 9, "total": 1 }),
        serde_json::json!({ "binding": "sample-photos", "photo": "p5", "seconds": 9999, "dropped": 0, "total": 1 }),
    ] {
        assert_eq!(
            screen_json(&app, uri, &device, bad.clone()).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    // Not this display's screen: refused as any unpaired request is.
    assert_eq!(
        screen_json(&app, uri, "not-a-paired-screen", ok)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}
