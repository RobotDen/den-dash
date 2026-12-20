//! Theme rules (seasonal looks), through the router as an admin and a display would use them: a rule
//! on Settings picks the theme while it holds on the household's date, and the theme chosen with
//! `den-dash theme use` is used otherwise.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture;
use den_dash::samples;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = AppState::new(store, None);
    // The 20th of December, in the household's zone (the sample's is UTC).
    st.fix_clock("2026-12-20T12:00:00Z".parse().unwrap());
    (st.clone(), web::router(st))
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn get(app: &Router, uri: &str) -> (StatusCode, String) {
    send(
        app,
        Request::get(uri)
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

async fn form(app: &Router, uri: &str, body: &str) -> (StatusCode, String) {
    send(
        app,
        Request::post(uri)
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

/// The page's error line, for a failing assertion's message.
fn error_line(page: &str) -> &str {
    page.find("class=\"error\"")
        .map(|i| &page[i..(i + 200).min(page.len())])
        .unwrap_or("(no error line)")
}

/// The theme a display's scene carries now.
async fn scene_theme(app: &Router) -> String {
    let (status, body) = get(app, "/api/v0/displays/kitchen-panel/scenes/day-board").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    v["theme"]["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_theme_rule_picks_the_theme_while_it_holds_and_settings_shows_it() {
    let (st, app) = household();
    assert_eq!(scene_theme(&app).await, "sample-theme");
    let (_, page) = get(&app, "/settings").await;
    assert!(page.contains("<h2>Theme</h2>"));
    assert!(page.contains("no rule below holds today"));
    let css_before = get(&app, "/theme.css").await.1;

    // Refused: a condition that reads something other than the date, one that doesn't parse, and a
    // theme that isn't installed. Nothing is kept.
    for (body, why) in [
        ("when=hour+%3D%3D+3&theme=casita", "be used: unknown name"),
        ("when=month+%3D%3D&theme=casita", "be used: "),
        (
            "when=month+%3D%3D+12&theme=no-such-theme",
            "no installed pack",
        ),
    ] {
        let (status, page) = form(&app, "/settings/theme-rules", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(page.contains(why), "{body}: {}", error_line(&page));
    }
    assert!(st.store.theme_rules().unwrap().is_empty());

    // December: casita, at once, on the scene and in the style sheet.
    let (status, _) = form(
        &app,
        "/settings/theme-rules",
        "when=month+%3D%3D+12&theme=casita",
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(scene_theme(&app).await, "casita");
    assert_ne!(get(&app, "/theme.css").await.1, css_before);
    let (_, page) = get(&app, "/settings").await;
    assert!(page.contains("rule 1 below holds today"));
    assert!(page.contains("in use today"));
    assert!(
        st.store
            .recent_events(10)
            .unwrap()
            .iter()
            .any(|e| e.action == "theme.rules_changed" && e.actor == "admin")
    );

    // An earlier rule that doesn't hold today is passed over; the first that holds wins.
    form(
        &app,
        "/settings/theme-rules/0/remove",
        "when=month+%3D%3D+12&theme=casita",
    )
    .await;
    form(
        &app,
        "/settings/theme-rules",
        "when=month+%3D%3D+7&theme=casita",
    )
    .await;
    assert_eq!(scene_theme(&app).await, "sample-theme");
    form(
        &app,
        "/settings/theme-rules",
        "when=month+%3D%3D+12+%26%26+day+%3E%3D+20&theme=casita",
    )
    .await;
    assert_eq!(scene_theme(&app).await, "casita");
    assert_eq!(st.store.theme_rules().unwrap().len(), 2);

    // A page left open while the rules changed: its Remove names a rule that isn't there now, and
    // removes nothing.
    let (status, _) = form(
        &app,
        "/settings/theme-rules/0/remove",
        "when=month+%3D%3D+12&theme=casita",
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(st.store.theme_rules().unwrap().len(), 2);

    // Removed: back to the chosen theme. An index that isn't there is 404.
    assert_eq!(
        form(
            &app,
            "/settings/theme-rules/5/remove",
            "when=x&theme=casita"
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    form(
        &app,
        "/settings/theme-rules/1/remove",
        "when=month+%3D%3D+12+%26%26+day+%3E%3D+20&theme=casita",
    )
    .await;
    form(
        &app,
        "/settings/theme-rules/0/remove",
        "when=month+%3D%3D+7&theme=casita",
    )
    .await;
    assert!(st.store.theme_rules().unwrap().is_empty());
    assert_eq!(scene_theme(&app).await, "sample-theme");
}

#[tokio::test]
async fn only_a_signed_in_admin_changes_theme_rules() {
    let (st, app) = household();
    let (status, _) = send(
        &app,
        Request::post("/settings/theme-rules")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("when=month+%3D%3D+12&theme=casita"))
            .unwrap(),
    )
    .await;
    assert!(
        status.is_client_error() || status.is_redirection(),
        "{status}"
    );
    assert!(st.store.theme_rules().unwrap().is_empty());
    // From another site, even signed in: refused.
    let (status, _) = send(
        &app,
        Request::post("/settings/theme-rules")
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .header(header::ORIGIN, "https://other.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("when=month+%3D%3D+12&theme=casita"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(st.store.theme_rules().unwrap().is_empty());
}

#[tokio::test]
async fn the_date_moving_a_rule_on_changes_the_theme_and_its_file_addresses() {
    let (st, app) = household();
    st.fix_clock("2026-12-31T12:00:00Z".parse().unwrap());
    form(
        &app,
        "/settings/theme-rules",
        "when=month+%3D%3D+1&theme=casita",
    )
    .await;
    assert_eq!(scene_theme(&app).await, "sample-theme");
    let rev = st.store.packs_rev().unwrap();

    // The next day is January: the rule holds, with nothing saved. The theme switches, and the
    // revision with it, so the theme's files are at new addresses.
    st.fix_clock("2027-01-01T18:00:00Z".parse().unwrap());
    assert_eq!(scene_theme(&app).await, "casita");
    let after = st.store.packs_rev().unwrap();
    assert!(after > rev, "{after} > {rev}");
    let css = get(&app, "/theme.css").await.1;
    assert!(
        !css.contains(&format!("/theme/{rev}/")),
        "old addresses: {css}"
    );
    // Steady: asked again, nothing moves.
    assert_eq!(scene_theme(&app).await, "casita");
    assert_eq!(st.store.packs_rev().unwrap(), after);
}
