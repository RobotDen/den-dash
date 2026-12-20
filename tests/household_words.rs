//! The household's own words (D63): a display's scene and a ledger unit renamed on Settings. The
//! names live in the database (exported and restored with it), win over a template's update and
//! the theme's word, and the event log records the ids, not the words.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Res {
    status: StatusCode,
    body: String,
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
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn get(app: &Router, uri: &str) -> Res {
    send(
        app,
        Request::get(uri)
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

async fn form(app: &Router, uri: &str, form: &str, admin: bool) -> Res {
    let mut r =
        Request::post(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if admin {
        r = r.header(header::COOKIE, format!("dd_admin={ADMIN}"));
    }
    send(app, r.body(Body::from(form.to_string())).unwrap()).await
}

/// The event log's subjects for `action`.
fn logged(st: &AppState, action: &str) -> Vec<String> {
    st.store
        .recent_events(1000)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == action)
        .map(|e| e.subject)
        .collect()
}

fn scene(st: &AppState, display: &str, id: &str) -> (String, bool) {
    let d = st.store.display(display).unwrap().unwrap();
    let s = d.scenes.iter().find(|s| s.id == id).unwrap();
    (s.name.clone(), s.named)
}

#[tokio::test]
async fn a_scene_renamed_on_settings_keeps_its_name_through_a_template_update() {
    let (st, app) = household();
    let reg = st.registry().unwrap();
    let t = reg.display_template("day-board/day-board").unwrap();
    let tpl_name = t
        .template
        .scenes
        .iter()
        .find(|s| s.id == "board")
        .unwrap()
        .name
        .clone();
    // An older board, without the clock: the template has an update for it.
    let mut d = t.template.display("porch-board", "Porch board", "kitchen");
    d.scenes
        .iter_mut()
        .find(|s| s.id == "board")
        .unwrap()
        .cards
        .retain(|c| c.id != "clock");
    st.store.create_display(&d, "test").unwrap();
    let rename = "/settings/displays/porch-board/scenes/board/name";
    let page = get(&app, "/settings/displays").await;
    assert!(
        page.body.contains(&format!("action=\"{rename}\"")),
        "{}",
        page.body
    );

    let r = form(&app, rename, "name=+The+kitchen+table+", true).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        scene(&st, "porch-board", "board"),
        ("The kitchen table".into(), true)
    );
    assert_eq!(logged(&st, "display.scene_renamed"), ["porch-board/board"]);

    // The template's update adds the clock and keeps the name.
    let link = "/settings/displays/porch-board/scenes/board/update";
    let cmp = get(&app, link).await;
    assert_eq!(cmp.status, StatusCode::OK);
    let shown = cmp
        .body
        .split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|r| r.split('"').next())
        .unwrap()
        .to_string();
    let r = form(&app, link, &format!("shown={shown}"), true).await;
    assert!(
        r.status.is_success() || r.status == StatusCode::SEE_OTHER,
        "{}",
        r.body
    );
    let after = st.store.display("porch-board").unwrap().unwrap();
    let board = after.scenes.iter().find(|s| s.id == "board").unwrap();
    assert!(board.layout.cards.iter().any(|c| c.id == "clock"));
    assert_eq!(
        (board.name.as_str(), board.named),
        ("The kitchen table", true)
    );
    // And the name alone is no reason to offer an update again.
    let page = get(&app, "/settings/displays").await;
    assert!(!page.body.contains(link), "{}", page.body);

    // Empty gives back the template's name.
    let r = form(&app, rename, "name=", true).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(scene(&st, "porch-board", "board"), (tpl_name, false));
}

#[tokio::test]
async fn only_the_admin_renames_a_real_scene_with_plain_words() {
    let (st, app) = household();
    let before = scene(&st, "kitchen-panel", "family");
    let rename = "/settings/displays/kitchen-panel/scenes/family/name";
    assert_ne!(
        form(&app, rename, "name=Ours", false).await.status,
        StatusCode::SEE_OTHER
    );
    let long = "x".repeat(61);
    for bad in [format!("name={long}"), "name=two%0Alines".to_string()] {
        assert_eq!(
            form(&app, rename, &bad, true).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    // A display not started from a template has no name to go back to.
    assert_eq!(
        form(&app, rename, "name=", true).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        form(
            &app,
            "/settings/displays/kitchen-panel/scenes/nowhere/name",
            "name=Ours",
            true
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(scene(&st, "kitchen-panel", "family"), before);
    assert!(logged(&st, "display.scene_renamed").is_empty());
    // 60 characters is fine.
    let r = form(&app, rename, &format!("name={}", "y".repeat(60)), true).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
}

#[tokio::test]
async fn a_ledger_unit_takes_the_household_s_word() {
    let (st, app) = household();
    let reg = st.registry().unwrap();
    let unit = |st: &AppState| {
        den_dash::ledger::unit_names(&st.store, &reg)
            .unwrap()
            .into_iter()
            .find(|(u, _)| u == "ledger/coins")
            .unwrap()
            .1
    };
    assert_eq!(unit(&st), "Coins");
    let page = get(&app, "/ledger").await;
    assert!(
        page.body.contains("action=\"/ledger/unit-name\""),
        "{}",
        page.body
    );

    let r = form(
        &app,
        "/ledger/unit-name",
        "unit=ledger%2Fcoins&name=Acorns",
        true,
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(unit(&st), "Acorns");
    let report = den_dash::ledger::report(&st.store, &reg, 10).unwrap();
    assert!(
        report["units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["name"] == "Acorns"),
        "{report}"
    );
    assert_eq!(logged(&st, "ledger.unit_renamed"), ["ledger/coins"]);

    // Only the admin, only a unit a pack brings, only plain words.
    assert_ne!(
        form(
            &app,
            "/ledger/unit-name",
            "unit=ledger%2Fcoins&name=Beans",
            false
        )
        .await
        .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        form(
            &app,
            "/ledger/unit-name",
            "unit=ledger%2Fbeans&name=Beans",
            true
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        form(
            &app,
            "/ledger/unit-name",
            &format!("unit=ledger%2Fcoins&name={}", "z".repeat(61)),
            true
        )
        .await
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(unit(&st), "Acorns");

    // Empty gives back the pack's name.
    let r = form(&app, "/ledger/unit-name", "unit=ledger%2Fcoins&name=", true).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(unit(&st), "Coins");
    assert!(st.store.unit_names().unwrap().is_empty());
}
