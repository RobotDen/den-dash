//! The HTTP surface, driven through the router as a browser or a probe would.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use tower::ServiceExt;

const CODE: &str = "ABCDE-FGH23";

/// An admin session the tests sign in with: display pages answer only their paired screens and
/// the admin (D32). Pairing itself is tested in tests/displays.rs.
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn app() -> Router {
    let store = Store::open_in_memory().unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    web::router(AppState::new(store, Some(CODE.into())))
}

fn request(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .body(Body::empty())
        .unwrap()
}

async fn get(app: &Router, uri: &str) -> (StatusCode, String, Option<String>) {
    let res = app.clone().oneshot(request(uri)).await.unwrap();
    let status = res.status();
    let location = res
        .headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string());
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        String::from_utf8_lossy(&body).into_owned(),
        location,
    )
}

async fn post_setup(app: &Router, form: &str) -> (StatusCode, String) {
    let res = app
        .clone()
        .oneshot(
            Request::post("/setup")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn health_endpoints_answer_before_setup() {
    let app = app();
    assert_eq!(get(&app, "/healthz").await.0, StatusCode::OK);
    assert_eq!(get(&app, "/readyz").await.0, StatusCode::OK);
}

#[tokio::test]
async fn first_run_redirects_to_the_setup_page() {
    let app = app();
    let (status, _, location) = get(&app, "/").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/setup"));
    let (status, body, _) = get(&app, "/setup").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Setup code"));
    assert!(body.contains("value=\"sample-household\""));
    assert!(body.contains("value=\"sample-lab\""));
}

#[tokio::test]
async fn setup_refuses_a_wrong_code_and_changes_nothing() {
    let app = app();
    let (status, body) = post_setup(&app, "code=WRONG-CODE1&start=sample-household").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("setup code is not right"));
    assert_eq!(
        get(&app, "/").await.0,
        StatusCode::SEE_OTHER,
        "still not set up"
    );
}

#[tokio::test]
async fn setup_with_the_sample_household_then_both_displays_and_their_scenes_render() {
    let app = app();
    let (status, _) = post_setup(&app, "code=abcde+fgh23&start=sample-household").await;
    assert_eq!(status, StatusCode::SEE_OTHER);

    let (status, body, _) = get(&app, "/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("The Sample Household"));
    assert!(body.contains("/d/kitchen-panel") && body.contains("/d/hall-glance"));

    // The home scene by default, then every other scene by name.
    let (status, body, _) = get(&app, "/d/kitchen-panel").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("grid-template-columns: repeat(12, 1fr)"));
    assert!(
        body.contains("Feed the cat"),
        "the chores list card renders its items"
    );
    assert!(body.contains("safe mode"));
    let (status, body, _) = get(&app, "/d/kitchen-panel?scene=night").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("card-clock"));
    let (status, body, _) = get(&app, "/d/hall-glance?scene=away").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Everyone away"));

    assert_eq!(get(&app, "/d/nowhere").await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        get(&app, "/d/kitchen-panel?scene=nowhere").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn setup_happens_only_once() {
    let app = app();
    assert_eq!(
        post_setup(&app, &format!("code={CODE}&start=sample-lab"))
            .await
            .0,
        StatusCode::SEE_OTHER
    );
    // Even with the right code, a second setup is refused and the setup page goes away.
    let (status, _) = post_setup(&app, &format!("code={CODE}&start=sample-household")).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, location) = get(&app, "/setup").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/"));
}

#[tokio::test]
async fn the_api_serves_people_and_displays_as_json() {
    let app = app();
    post_setup(&app, &format!("code={CODE}&start=sample-lab")).await;

    let (status, body, _) = get(&app, "/api/v0/people").await;
    assert_eq!(status, StatusCode::OK);
    let people: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(
        people
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["role"] == "service" && p["kind"] == "robot"),
        "{body}"
    );

    let (_, body, _) = get(&app, "/api/v0/displays").await;
    let displays: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(displays.as_array().unwrap().len(), 2);

    let (status, body, _) = get(&app, "/api/v0/displays/shelf-screen").await;
    assert_eq!(status, StatusCode::OK);
    let d: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(
        d["scenes"][0]["layout"]["grid"]["columns"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(
        get(&app, "/api/v0/displays/nowhere").await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_empty_setup_escapes_what_people_type() {
    let app = app();
    let (status, _) = post_setup(
        &app,
        &format!("code={CODE}&start=empty&install_name=%3Cb%3EHome%3C%2Fb%3E&first_adult=A%22lex"),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (_, body, _) = get(&app, "/").await;
    assert!(body.contains("&lt;b&gt;Home&lt;/b&gt;"));
    assert!(!body.contains("<b>Home</b>"));
    assert!(body.contains("A&quot;lex"));
}

#[tokio::test]
async fn an_empty_setup_needs_both_names() {
    let app = app();
    let (status, body) =
        post_setup(&app, &format!("code={CODE}&start=empty&install_name=Home")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("required"));
}

/// Headers and body of a GET.
async fn get_full(app: &Router, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let res = app.clone().oneshot(request(uri)).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn a_display_page_boots_the_renderer_under_a_strict_policy() {
    let app = app();
    post_setup(&app, "code=abcde+fgh23&start=sample-household").await;

    let (status, headers, body) = get_full(&app, "/d/kitchen-panel").await;
    assert_eq!(status, StatusCode::OK);
    let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
    assert!(csp.contains("default-src 'none'") && csp.contains("script-src 'self'"));
    // The renderer, its styles and the theme all come from this server; nothing inline but the
    // server-drawn scene inside #app, which the renderer replaces.
    assert!(body.contains("<script type=\"module\" src=\"/ui/app.js\"></script>"));
    assert!(body.contains("href=\"/ui/app.css\"") && body.contains("href=\"/theme.css\""));
    assert!(body.contains("<div id=\"app\">"));
    assert!(
        !body.contains("<style>"),
        "no inline style element under the policy"
    );
    assert!(
        body.contains("Feed the cat"),
        "the server-drawn scene is the first paint"
    );

    for (path, kind) in [
        ("/ui/app.js", "text/javascript"),
        ("/ui/app.css", "text/css"),
        ("/ui/base.css", "text/css"),
        ("/theme.css", "text/css"),
    ] {
        let (status, headers, body) = get_full(&app, path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(
            headers[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with(kind),
            "{path}"
        );
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{path}");
        assert!(!body.is_empty(), "{path}");
    }
    let (_, _, theme) = get_full(&app, "/theme.css").await;
    assert!(theme.contains("--dd-"), "the theme's tokens");
}

/// A screen tells a restart and an upgrade apart by two headers on /readyz, the one route its watch
/// asks: the version, and this process's start (random, the same on every ask until a restart). No
/// other route says either (#75: strangers learn nothing they needn't).
#[tokio::test]
async fn readyz_says_its_version_and_since_when_it_runs_and_nothing_else_does() {
    let app = app();
    let mut starts = vec![];
    for _ in 0..2 {
        let res = app.clone().oneshot(request("/readyz")).await.unwrap();
        let h = res.headers();
        assert_eq!(
            h.get("x-den-dash-version").unwrap().to_str().unwrap(),
            env!("CARGO_PKG_VERSION")
        );
        starts.push(
            h.get("x-den-dash-start")
                .unwrap()
                .to_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_eq!(starts[0], starts[1]);
    assert_eq!(starts[0], web::start_id());
    assert_eq!(starts[0].len(), 16);
    assert!(
        starts[0].bytes().all(|b| b.is_ascii_hexdigit()),
        "{}",
        starts[0]
    );
    for uri in ["/healthz", "/api/v0/displays", "/no-such-page", "/admin"] {
        let res = app.clone().oneshot(request(uri)).await.unwrap();
        assert!(res.headers().get("x-den-dash-version").is_none(), "{uri}");
        assert!(res.headers().get("x-den-dash-start").is_none(), "{uri}");
    }
}
