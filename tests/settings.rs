//! The settings pages: admin sign-in, binding capabilities to providers, and what stays private.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::Capability;
use den_dash::pack::install::{self, Options};
use den_dash::store::Store;
use den_dash::{fixture, samples, web};
use http_body_util::BodyExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    body: String,
    location: Option<String>,
    cookie: Option<String>,
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let h = |n| {
        res.headers()
            .get(n)
            .map(|v: &header::HeaderValue| v.to_str().unwrap().to_string())
    };
    let location = h(header::LOCATION);
    let cookie = h(header::SET_COOKIE);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
        location,
        cookie,
    }
}

fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut r = Request::get(uri).header(header::HOST, "den.example");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::empty()).unwrap()
}

fn post(uri: &str, cookie: Option<&str>, form: &str, origin: Option<&str>) -> Request<Body> {
    let mut r = Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    if let Some(o) = origin {
        r = r.header(header::ORIGIN, o);
    }
    r.body(Body::from(form.to_string())).unwrap()
}

fn sample_app() -> (Router, Arc<web::AppState>) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let st = web::AppState::new(store, None);
    (web::router(st.clone()), st)
}

/// Sign in with a fresh code; returns the session cookie (`dd_admin=…`).
async fn sign_in(app: &Router, st: &web::AppState) -> String {
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = send(
        app,
        post(
            "/admin",
            None,
            &format!("code={code}"),
            Some("http://den.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location.as_deref(), Some("/settings"));
    let set = r.cookie.expect("a session cookie");
    assert!(
        set.contains("HttpOnly") && set.contains("SameSite=Strict"),
        "{set}"
    );
    set.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn settings_need_an_admin_session() {
    let (app, st) = sample_app();
    let r = send(&app, get("/settings", None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(r.location.as_deref(), Some("/admin"));
    let form = "capability=calendar&provider=sample-data%2Fhousehold&id=cal&label=Cal&default=1";
    assert_eq!(
        send(&app, post("/settings/bind", None, form, None))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, get("/api/v0/bindings", None)).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A made-up session is no session.
    let fake = format!("dd_admin={}", "a".repeat(64));
    assert_eq!(
        send(&app, post("/settings/bind", Some(&fake), form, None))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert!(st.store.bindings().unwrap().is_empty());
}

#[tokio::test]
async fn a_code_works_once_and_only_until_it_expires() {
    let (app, st) = sample_app();
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    assert_eq!(
        send(&app, post("/admin", None, &format!("code={code}"), None))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        send(&app, post("/admin", None, &format!("code={code}"), None))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    let old = den_dash::settings::new_token();
    st.store.add_admin_code(&old, -1).unwrap();
    assert_eq!(
        send(&app, post("/admin", None, &format!("code={old}"), None))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app, post("/admin", None, "code=", None)).await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn an_admin_binds_a_capability_and_cards_follow() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;

    let page = send(&app, get("/settings", Some(&cookie))).await;
    assert_eq!(page.status, StatusCode::OK);
    for cap in Capability::ALL {
        assert!(page.body.contains(cap.label()), "{cap} listed");
    }
    assert!(page.body.contains("Not bound"));

    let form = send(
        &app,
        get(
            "/settings/bind?capability=calendar&provider=sample-data%2Fhousehold",
            Some(&cookie),
        ),
    )
    .await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(form.body.contains("name=\"id\""));

    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            "capability=calendar&provider=sample-data%2Fhousehold&id=family-calendar&label=Family+calendar&default=1",
            Some("http://den.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let b = st
        .store
        .default_binding(Capability::Calendar)
        .unwrap()
        .expect("bound");
    assert_eq!(
        (b.id.as_str(), b.provider.as_str()),
        ("family-calendar", "sample-data/household")
    );
    let actions: Vec<String> = st
        .store
        .recent_events(2)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    assert_eq!(actions[0], "binding.created");

    // Creating a second binding with the same id is refused, not an overwrite.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            "capability=calendar&provider=sample-data%2Fhousehold&id=family-calendar&label=Other",
            Some("http://den.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("already a binding"));

    // A provider that doesn't provide the capability is refused.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            "capability=calendar&provider=basic-cards%2Fx&id=x&label=X",
            None,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // The bindings API, for the admin.
    let r = send(&app, get("/api/v0/bindings", Some(&cookie))).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("family-calendar"));

    // Removing it leaves the calendar unbound.
    let r = send(
        &app,
        post(
            "/settings/bindings/family-calendar/delete",
            Some(&cookie),
            "",
            None,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(
        st.store
            .default_binding(Capability::Calendar)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_change_from_another_site_is_refused() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let form = "capability=calendar&provider=sample-data%2Fhousehold&id=evil&label=Evil&default=1";
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            form,
            Some("https://evil.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = send(
        &app,
        post(
            "/admin",
            None,
            &format!("code={code}"),
            Some("https://evil.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(st.store.bindings().unwrap().is_empty());
}

#[tokio::test]
async fn signing_out_ends_the_session() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let r = send(&app, post("/admin/sign-out", Some(&cookie), "", None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        send(&app, get("/settings", Some(&cookie))).await.status,
        StatusCode::SEE_OTHER
    );
}

#[tokio::test]
async fn the_capabilities_api_lists_interfaces_actions_and_providers() {
    let (app, st) = sample_app();
    let r = send(&app, get("/api/v0/capabilities", None)).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let cookie = sign_in(&app, &st).await;
    let r = send(&app, get("/api/v0/capabilities", Some(&cookie))).await;
    assert_eq!(r.status, StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    let caps = v.as_array().unwrap();
    assert_eq!(caps.len(), Capability::ALL.len());
    let tasks = caps.iter().find(|c| c["id"] == "tasks").unwrap();
    let remove = tasks["actions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "remove_item")
        .unwrap();
    assert_eq!(remove["sensitive"], true);
    // Every capability has its sample provider: the lab for status lists, the household for the rest.
    assert!(caps.iter().all(|c| {
        let sample = if c["id"] == "status" {
            "sample-data/lab"
        } else {
            "sample-data/household"
        };
        c["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == sample)
    }));
}

// --- secrets, through an installed pack with a static integration that declares settings --------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Sample Author",
            "-c",
            "user.email=author@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn a_secret_setting_is_stored_but_never_shown_again() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(
        repo.join("den-pack.toml"),
        r#"format = "den-dash/pack@0"
id = "weather-hub"
name = "Weather hub"
version = "0.1.0"
description = "Invented weather for a test."
license = "Apache-2.0"

[[integrations]]
id = "hub"
name = "Weather hub"
provides = ["weather"]
source = "static"
data = "data/weather.toml"

[[integrations.settings]]
key = "address"
label = "Address"
kind = "url"
required = true

[[integrations.settings]]
key = "token"
label = "Access token"
kind = "secret"

[[integrations]]
id = "other"
name = "Other weather"
provides = ["weather"]
source = "static"
data = "data/weather.toml"

[[integrations.settings]]
key = "token"
label = "Access token"
kind = "secret"
"#,
    )
    .unwrap();
    std::fs::write(
        repo.join("data/weather.toml"),
        "[weather]\nlocation = \"Test Town\"\nunit = \"c\"\ncurrent = { condition = \"fog\", temperature = 4.0 }\n",
    )
    .unwrap();
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "pack"]);
    let sha = git(&repo, &["rev-parse", "HEAD"]);

    let packs = tmp.path().join("packs");
    let store = Store::open(&tmp.path().join("den-dash.db")).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let opts = Options {
        allow_file_urls: true,
        ..Options::default()
    };
    install::install(
        &store,
        &packs,
        &format!("file://{}", repo.display()),
        &sha,
        false,
        &opts,
        "test",
        &mut |_, _| true,
    )
    .unwrap();
    let st = web::AppState::with_packs(store, None, Some(packs));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;

    const TOKEN: &str = "not-a-real-token-123";
    let form = format!(
        "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub&default=1&s_address=https%3A%2F%2Fweather.example&s_token={TOKEN}"
    );
    let r = send(&app, post("/settings/bind", Some(&cookie), &form, None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let stored = st.store.binding("hub-weather").unwrap().unwrap();
    assert_eq!(stored.settings["token"], TOKEN);

    for uri in [
        "/settings",
        "/settings/bind?binding=hub-weather",
        "/api/v0/bindings",
    ] {
        let r = send(&app, get(uri, Some(&cookie))).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(!r.body.contains(TOKEN), "{uri} shows the secret");
        assert!(
            r.body.contains("weather.example"),
            "{uri} shows the address"
        );
    }
    let events = st.store.recent_events(5).unwrap();
    assert!(events.iter().all(|e| !e.subject.contains(TOKEN)));

    // Editing with the secret left empty keeps it; a missing required setting is refused.
    let edit = "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub+renamed&editing=1&s_address=https%3A%2F%2Fweather.example&s_token=";
    assert_eq!(
        send(&app, post("/settings/bind", Some(&cookie), edit, None))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let after = st.store.binding("hub-weather").unwrap().unwrap();
    assert_eq!(
        (after.label.as_str(), after.settings["token"].as_str()),
        ("Hub renamed", Some(TOKEN))
    );
    let missing = "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub&editing=1&s_address=";
    let r = send(&app, post("/settings/bind", Some(&cookie), missing, None)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("required"));

    // An edit that names another provider (with a secret of the same key) is refused: the stored
    // secret was typed for the first provider and is never handed to another.
    let other = "capability=weather&provider=weather-hub%2Fother&id=hub-weather&label=Hub&editing=1&s_token=";
    let r = send(&app, post("/settings/bind", Some(&cookie), other, None)).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("keeps its provider"), "{}", r.body);
    let still = st.store.binding("hub-weather").unwrap().unwrap();
    assert_eq!(still.provider, "weather-hub/hub");
    assert_eq!(still.settings["token"].as_str(), Some(TOKEN));
    // A new binding for the other provider starts without any secret.
    let fresh =
        "capability=weather&provider=weather-hub%2Fother&id=other-weather&label=Other&s_token=";
    assert_eq!(
        send(&app, post("/settings/bind", Some(&cookie), fresh, None))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let o = st.store.binding("other-weather").unwrap().unwrap();
    assert!(o.settings.get("token").is_none());
}

#[tokio::test]
async fn a_saved_secret_stays_hidden_when_the_manifest_stops_calling_it_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("data")).unwrap();
    let manifest = |token_kind: &str| {
        format!(
            r#"format = "den-dash/pack@0"
id = "weather-hub"
name = "Weather hub"
version = "0.1.0"
description = "Invented weather for a test."
license = "Apache-2.0"

[[integrations]]
id = "hub"
name = "Weather hub"
provides = ["weather"]
source = "static"
data = "data/weather.toml"

[[integrations.settings]]
key = "token"
label = "Access token"
kind = "{token_kind}"
"#
        )
    };
    std::fs::write(repo.join("den-pack.toml"), manifest("secret")).unwrap();
    std::fs::write(
        repo.join("data/weather.toml"),
        "[weather]\nlocation = \"Test Town\"\nunit = \"c\"\ncurrent = { condition = \"fog\", temperature = 4.0 }\n",
    )
    .unwrap();
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "v1"]);
    let v1 = git(&repo, &["rev-parse", "HEAD"]);
    // A later version of the pack declares the same key as plain text...
    std::fs::write(repo.join("den-pack.toml"), manifest("text")).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "v2"]);
    let v2 = git(&repo, &["rev-parse", "HEAD"]);
    // ...and a version after that drops the setting altogether.
    let without = manifest("text");
    let without = &without[..without.find("[[integrations.settings]]").unwrap()];
    std::fs::write(repo.join("den-pack.toml"), without).unwrap();
    git(&repo, &["commit", "--quiet", "-am", "v3"]);
    let v3 = git(&repo, &["rev-parse", "HEAD"]);

    let packs = tmp.path().join("packs");
    let store = Store::open(&tmp.path().join("den-dash.db")).unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let url = format!("file://{}", repo.display());
    let opts = Options {
        allow_file_urls: true,
        ..Options::default()
    };
    install::install(
        &store,
        &packs,
        &url,
        &v1,
        false,
        &opts,
        "test",
        &mut |_, _| true,
    )
    .unwrap();
    let st = web::AppState::with_packs(store, None, Some(packs.clone()));
    let app = web::router(st.clone());
    let cookie = sign_in(&app, &st).await;

    const TOKEN: &str = "not-a-real-token-456";
    let form = format!(
        "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub&default=1&s_token={TOKEN}"
    );
    assert_eq!(
        send(&app, post("/settings/bind", Some(&cookie), &form, None))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        st.store
            .binding("hub-weather")
            .unwrap()
            .unwrap()
            .secret_keys,
        ["token"]
    );

    // Upgrade the pack: `token` is now a text setting.
    install::install(
        &st.store,
        &packs,
        &url,
        &v2,
        true,
        &opts,
        "test",
        &mut |_, _| true,
    )
    .unwrap();
    for uri in [
        "/settings",
        "/settings/bind?binding=hub-weather",
        "/api/v0/bindings",
    ] {
        let r = send(&app, get(uri, Some(&cookie))).await;
        assert_eq!(r.status, StatusCode::OK, "{uri}");
        assert!(
            !r.body.contains(TOKEN),
            "{uri} shows a secret after the manifest changed"
        );
    }
    // Editing with it left empty keeps it, and it stays recorded as secret.
    let edit = "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub+2&editing=1&s_token=";
    assert_eq!(
        send(&app, post("/settings/bind", Some(&cookie), edit, None))
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    let after = st.store.binding("hub-weather").unwrap().unwrap();
    assert_eq!(after.settings["token"].as_str(), Some(TOKEN));
    assert_eq!(after.secret_keys, ["token"]);
    let r = send(&app, get("/settings", Some(&cookie))).await;
    assert!(!r.body.contains(TOKEN));

    // When the setting disappears from the manifest, an edit still works and drops it.
    install::install(
        &st.store,
        &packs,
        &url,
        &v3,
        true,
        &opts,
        "test",
        &mut |_, _| true,
    )
    .unwrap();
    let edit = "capability=weather&provider=weather-hub%2Fhub&id=hub-weather&label=Hub+3&editing=1";
    let r = send(&app, post("/settings/bind", Some(&cookie), edit, None)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let after = st.store.binding("hub-weather").unwrap().unwrap();
    assert_eq!(after.label, "Hub 3");
    assert!(after.settings.get("token").is_none());
    assert!(after.secret_keys.is_empty());
}

#[tokio::test]
async fn the_session_cookie_is_secure_behind_https() {
    let (app, st) = sample_app();
    let signin = |extra: Option<(&'static str, &'static str)>| {
        let code = den_dash::settings::new_token();
        st.store.add_admin_code(&code, 900).unwrap();
        let mut r = Request::post("/admin")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some((k, v)) = extra {
            r = r.header(k, v);
        }
        r.body(Body::from(format!("code={code}"))).unwrap()
    };
    let plain = send(&app, signin(None)).await.cookie.unwrap();
    assert!(!plain.contains("Secure"), "{plain}");
    for h in [
        ("x-forwarded-proto", "https"),
        ("forwarded", "for=192.0.2.1;proto=https"),
    ] {
        let c = send(&app, signin(Some(h))).await.cookie.unwrap();
        assert!(
            c.contains("; Secure") && c.contains("HttpOnly"),
            "{h:?}: {c}"
        );
    }
    let c = send(&app, signin(Some(("x-forwarded-proto", "http"))))
        .await
        .cookie
        .unwrap();
    assert!(!c.contains("Secure"), "{c}");
}

#[tokio::test]
async fn the_household_time_zone_is_chosen_in_settings_and_used_by_the_clock() {
    let (app, st) = sample_app();
    let admin = sign_in(&app, &st).await;
    let origin = Some("http://den.example");

    // Until one is chosen: the machine's zone (or UTC), and no way back to "the machine's".
    let page = send(&app, get("/settings", Some(&admin))).await;
    assert!(page.body.contains("<h2>Time zone</h2>"), "{}", page.body);
    assert!(!page.body.contains("Use this machine&#39;s"));
    assert!(page.body.contains("<option value=\"Pacific/Auckland\">"));

    // Not a zone: refused, with the reason, and nothing stored.
    for bad in ["Mars/Olympus_Mons", "../../etc/passwd", "UTC+3"] {
        let r = send(
            &app,
            post(
                "/settings/time-zone",
                Some(&admin),
                &format!("time_zone={bad}"),
                origin,
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(r.body.contains("class=\"error\""), "{bad}: {}", r.body);
    }
    assert_eq!(st.store.time_zone().unwrap(), None);
    // Only the admin, from this site.
    let r = send(
        &app,
        post(
            "/settings/time-zone",
            None,
            "time_zone=Pacific/Auckland",
            origin,
        ),
    )
    .await;
    assert_ne!(r.status, StatusCode::SEE_OTHER);
    let r = send(
        &app,
        post(
            "/settings/time-zone",
            Some(&admin),
            "time_zone=Pacific/Auckland",
            Some("http://elsewhere.example"),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(st.store.time_zone().unwrap(), None);

    // Chosen.
    let r = send(
        &app,
        post(
            "/settings/time-zone",
            Some(&admin),
            "time_zone=Pacific%2FAuckland",
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        st.store.time_zone().unwrap().as_deref(),
        Some("Pacific/Auckland")
    );
    let page = send(&app, get("/settings", Some(&admin))).await;
    assert!(
        page.body.contains(
            "<strong>Pacific/Auckland</strong> <span class=\"muted\">(chosen here)</span>"
        ),
        "{}",
        page.body
    );

    // The display API tells screens (scene time rules), and the clock card shows that zone's time.
    let d = send(&app, get("/api/v0/displays/kitchen-panel", Some(&admin))).await;
    let d: serde_json::Value = serde_json::from_str(&d.body).unwrap();
    assert_eq!(d["time_zone"], "Pacific/Auckland");
    let tz = jiff::tz::TimeZone::get("Pacific/Auckland").unwrap();
    let before = jiff::Timestamp::now().to_zoned(tz.clone());
    let scene = send(
        &app,
        get(
            "/api/v0/displays/kitchen-panel/scenes/day-board",
            Some(&admin),
        ),
    )
    .await;
    let after = jiff::Timestamp::now().to_zoned(tz);
    let clock = serde_json::from_str::<serde_json::Value>(&scene.body).unwrap()["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["kind"] == "clock")
        .unwrap()["view"]
        .to_string();
    let shown = |t: &jiff::Zoned| t.strftime("%H:%M").to_string();
    assert!(
        clock.contains(&shown(&before)) || clock.contains(&shown(&after)),
        "{clock}"
    );
    assert!(!clock.contains("(UTC)"), "{clock}");

    // Back to the machine's.
    let r = send(
        &app,
        post("/settings/time-zone", Some(&admin), "system=1", origin),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(st.store.time_zone().unwrap(), None);
}

#[tokio::test]
async fn wrong_admin_codes_pause_the_sign_in_and_a_right_one_before_the_limit_still_works() {
    let (app, st) = sample_app();
    let try_code = |code: String| {
        let app = app.clone();
        async move { send(&app, post("/admin", None, &format!("code={code}"), None)).await }
    };
    let wrong = || "0000000000000000".to_string();

    // Four wrong codes, then a right one: under the limit, it signs in, and the count starts over.
    for _ in 0..4 {
        assert_eq!(try_code(wrong()).await.status, StatusCode::FORBIDDEN);
    }
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    assert_eq!(try_code(code).await.status, StatusCode::SEE_OTHER);

    // Five wrong codes in a row: the fifth pauses the sign-in (one count for every request, as
    // behind a proxy they all come from one address).
    for _ in 0..4 {
        assert_eq!(try_code(wrong()).await.status, StatusCode::FORBIDDEN);
    }
    let r = try_code(wrong()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.body.contains("Too many wrong codes"), "{}", r.body);

    // While it lasts, a right code isn't even checked, and so isn't used up: it still works later.
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = try_code(code.clone()).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(!r.body.contains(&code), "the code is never repeated");
    assert!(
        st.store.use_admin_code(&code).unwrap(),
        "not used up by the paused try"
    );
}

#[tokio::test]
async fn only_a_calendar_that_takes_new_events_can_be_picked_for_them() {
    let (app, st) = sample_app();
    let admin = sign_in(&app, &st).await;
    let origin = Some("http://den.example");

    // The sample calendar is read-only: nothing to pick, and the page says why.
    let page = send(&app, get("/settings", Some(&admin))).await;
    assert!(
        page.body.contains("<h2>New calendar events</h2>"),
        "{}",
        page.body
    );
    assert!(
        page.body
            .contains("No calendar here can take new events yet"),
        "{}",
        page.body
    );
    assert!(!page.body.contains("action=\"/settings/event-calendar\""));

    // A calendar that isn't offered, or a target that isn't one: refused, and nothing stored.
    for bad in [
        "sample-calendar%7Cfamily",
        "house%7Ccalendar.family",
        "nothing",
    ] {
        let r = send(
            &app,
            post(
                "/settings/event-calendar",
                Some(&admin),
                &format!("target={bad}"),
                origin,
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    assert_eq!(st.store.event_calendar().unwrap(), None);

    // Only the admin, from Den Dash's own pages, may change it.
    st.store
        .set_event_calendar(Some(("house", "calendar.family")), "test")
        .unwrap();
    for (cookie, from) in [
        (None, origin),
        (Some(admin.as_str()), Some("http://elsewhere.example")),
    ] {
        let r = send(
            &app,
            post("/settings/event-calendar", cookie, "target=", from),
        )
        .await;
        assert!(
            !r.status.is_success() && !r.status.is_redirection(),
            "{}",
            r.status
        );
    }
    assert!(st.store.event_calendar().unwrap().is_some());

    // Nowhere: new events are refused again, and the change is logged.
    let r = send(
        &app,
        post("/settings/event-calendar", Some(&admin), "target=", origin),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(st.store.event_calendar().unwrap(), None);
    let logged = st
        .store
        .recent_events(50)
        .unwrap()
        .iter()
        .filter(|e| e.action == "settings.event_calendar")
        .count();
    assert_eq!(logged, 2);
}

#[tokio::test]
async fn a_new_binding_can_copy_another_binding_s_connection_without_seeing_its_token() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    const TOKEN: &str = "not-a-real-ha-token-456";
    let address = "http%3A%2F%2Fhub.example%3A8123";
    let bind = |form: String| post("/settings/bind", Some(&cookie), &form, origin);

    // Home Assistant bound for the lights, with its address and token.
    let r = send(
        &app,
        bind(format!(
            "capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=House&default=1&s_address={address}&s_token={TOKEN}"
        )),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

    // Binding Voice satellites to it offers that connection, by name only.
    let form = send(
        &app,
        get(
            "/settings/bind?capability=voice&provider=home-assistant%2Fhub",
            Some(&cookie),
        ),
    )
    .await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(form.body.contains("name=\"reuse\""), "{}", form.body);
    assert!(form.body.contains("House (house-lights)"), "{}", form.body);
    assert!(!form.body.contains(TOKEN), "the form shows the token");
    // Another provider's bind form offers nothing of Home Assistant's.
    let other = send(
        &app,
        get(
            "/settings/bind?capability=calendar&provider=sample-data%2Fhousehold",
            Some(&cookie),
        ),
    )
    .await;
    assert!(!other.body.contains("name=\"reuse\""), "{}", other.body);

    // Saved with the address and token left empty: both copied on Den Dash's side.
    let r = send(
        &app,
        bind(
            "capability=voice&provider=home-assistant%2Fhub&id=house-voice&label=Ears&reuse=house-lights&s_address=&s_token=".into(),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let voice = st.store.binding("house-voice").unwrap().unwrap();
    assert_eq!(voice.settings["token"], TOKEN);
    assert_eq!(voice.settings["address"], "http://hub.example:8123");
    assert!(voice.secret_keys.contains(&"token".to_string()));
    assert_eq!(
        st.store
            .binding_connection_from("house-voice")
            .unwrap()
            .as_deref(),
        Some("house-lights")
    );
    // Settings says where it came from, and never shows the token; the log names the binding
    // it came from, never the token.
    let page = send(&app, get("/settings", Some(&cookie))).await;
    assert!(
        page.body.contains("were copied from House (house-lights)"),
        "{}",
        page.body
    );
    assert!(!page.body.contains(TOKEN));
    // Every event with its detail (the ledger hasn't read any: its cursor is at the start).
    let events = st.store.ledger_events(1000).unwrap();
    let created = events
        .iter()
        .find(|e| e.action == "binding.created" && e.subject == "house-voice")
        .unwrap();
    assert_eq!(created.detail["connection_from"], "house-lights");
    assert!(events.iter().all(|e| !e.detail.to_string().contains(TOKEN)));

    // A copy, not a reference: removing the lights binding leaves the voice binding working.
    let r = send(
        &app,
        post(
            "/settings/bindings/house-lights/delete",
            Some(&cookie),
            "",
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let voice = st.store.binding("house-voice").unwrap().unwrap();
    assert_eq!(voice.settings["token"], TOKEN);
    let page = send(&app, get("/settings", Some(&cookie))).await;
    assert!(
        page.body
            .contains("copied from house-lights, removed since"),
        "{}",
        page.body
    );

    // Renamed with the token left empty: still the copied one, still said. A token of its own:
    // no longer said to come from elsewhere.
    let r = send(
        &app,
        bind(
            "capability=voice&provider=home-assistant%2Fhub&id=house-voice&label=Ears+renamed&editing=1&s_address=http%3A%2F%2Fhub.example%3A8123&s_token=".into(),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(
        st.store
            .binding_connection_from("house-voice")
            .unwrap()
            .is_some()
    );
    let r = send(
        &app,
        bind(
            "capability=voice&provider=home-assistant%2Fhub&id=house-voice&label=Ears&editing=1&s_address=http%3A%2F%2Fhub.example%3A8123&s_token=another-token-789".into(),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        st.store.binding_connection_from("house-voice").unwrap(),
        None
    );
}

#[tokio::test]
async fn a_refused_save_never_shows_what_was_copied_from_another_binding() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    const TOKEN: &str = "not-a-real-ha-token-789";
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            &format!(
                "capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=House&s_address=http%3A%2F%2Fhidden-hub.example%3A8123&s_token={TOKEN}"
            ),
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    // The address saved as a secret too, as a key the manifest has since declared plain would be.
    let mut src = st.store.binding("house-lights").unwrap().unwrap();
    src.secret_keys.push("address".to_string());
    st.store.save_binding(&src, "test").unwrap();

    // Refused after the connection was chosen: a bad id, then a missing name.
    for form in [
        "capability=voice&provider=home-assistant%2Fhub&id=Not+An+Id&label=V&reuse=house-lights&s_address=&s_token=",
        "capability=voice&provider=home-assistant%2Fhub&id=voice-hub&label=&reuse=house-lights&s_address=&s_token=",
    ] {
        let r = send(&app, post("/settings/bind", Some(&cookie), form, origin)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{form}: {}", r.body);
        assert!(!r.body.contains(TOKEN), "{form}: the token is on the page");
        assert!(
            !r.body.contains("hidden-hub"),
            "{form}: the copied address is on the page"
        );
        // The choice itself is kept, so the next try copies again.
        assert!(
            r.body.contains("value=\"house-lights\" selected"),
            "{form}: {}",
            r.body
        );
    }
    assert!(st.store.binding("voice-hub").unwrap().is_none());
}

#[tokio::test]
async fn a_connection_is_copied_only_into_a_new_binding_of_the_same_provider() {
    let (app, st) = sample_app();
    // The sample's bindings: sample-calendar is another provider's (with no token).
    den_dash::settings::bind_samples(&st.store, "test").unwrap();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            "capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=House&s_address=http%3A%2F%2Fhub.example%3A8123&s_token=tok-111",
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    for (form, why) in [
        // Another provider's binding named as the source.
        (
            "capability=voice&provider=home-assistant%2Fhub&id=v1&label=V&reuse=sample-calendar&s_address=&s_token=",
            "not one of this provider",
        ),
        // A source that doesn't exist.
        (
            "capability=voice&provider=home-assistant%2Fhub&id=v2&label=V&reuse=nope&s_address=&s_token=",
            "not one of this provider",
        ),
        // On an edit (another binding's secret never replaces this one's that way).
        (
            "capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=House&editing=1&reuse=house-lights&s_address=&s_token=",
            "Only a new binding",
        ),
    ] {
        let r = send(&app, post("/settings/bind", Some(&cookie), form, origin)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{form}: {}", r.body);
        assert!(r.body.contains(why), "{form}: {}", r.body);
        assert!(!r.body.contains("tok-111"), "{form}");
    }
    assert!(st.store.binding("v1").unwrap().is_none());
    assert!(st.store.binding("v2").unwrap().is_none());
    // Cross-site: refused before anything is read.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            "capability=voice&provider=home-assistant%2Fhub&id=v3&label=V&reuse=house-lights",
            Some("http://elsewhere.example"),
        ),
    )
    .await;
    assert!(!r.status.is_success() && !r.status.is_redirection());
    assert!(st.store.binding("v3").unwrap().is_none());
}

#[tokio::test]
async fn saving_a_binding_again_keeps_who_may_see_it() {
    // A binding saved again (renamed, made the default) keeps its audience: saving used to
    // replace the whole row, which put it back to the capability's default.
    let (app, st) = sample_app();
    den_dash::settings::bind_samples(&st.store, "test").unwrap();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    let adults = [fixture::Role::Adult];
    assert!(
        st.store
            .set_binding_audience("sample-calendar", Some(&adults), "test")
            .unwrap()
    );
    let b = st.store.binding("sample-calendar").unwrap().unwrap();
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            &format!(
                "capability=calendar&provider={}&id=sample-calendar&label=Renamed&editing=1&default=1",
                b.provider.replace('/', "%2F")
            ),
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        st.store.binding("sample-calendar").unwrap().unwrap().label,
        "Renamed"
    );
    assert_eq!(
        st.store.binding_audience("sample-calendar").unwrap(),
        Some(adults.to_vec())
    );
    let r = send(
        &app,
        post(
            "/settings/bindings/sample-calendar/default",
            Some(&cookie),
            "",
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(
        st.store.binding_audience("sample-calendar").unwrap(),
        Some(adults.to_vec())
    );
}

#[tokio::test]
async fn an_admin_chooses_who_may_see_a_binding_on_its_edit_form() {
    let (app, st) = sample_app();
    den_dash::settings::bind_samples(&st.store, "test").unwrap();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    let b = st.store.binding("sample-calendar").unwrap().unwrap();
    let provider = b.provider.replace('/', "%2F");
    let edit = |extra: &str| {
        format!(
            "capability=calendar&provider={provider}&id=sample-calendar&label={}&editing=1&default=1{extra}",
            b.label.replace(' ', "+")
        )
    };
    let set_events = |st: &den_dash::web::AppState| {
        st.store
            .ledger_events(1000)
            .unwrap()
            .into_iter()
            .filter(|e| e.action == "binding.audience_set" && e.subject == "sample-calendar")
            .collect::<Vec<_>>()
    };

    // The edit form offers it, on the default; a new binding's form doesn't.
    let form = send(
        &app,
        get("/settings/bind?binding=sample-calendar", Some(&cookie)),
    )
    .await;
    assert_eq!(form.status, StatusCode::OK);
    assert!(form.body.contains("Who may see it"), "{}", form.body);
    assert!(
        form.body.contains("name=\"aud\" value=\"default\" checked"),
        "{}",
        form.body
    );
    let new = send(
        &app,
        get(
            &format!("/settings/bind?capability=calendar&provider={provider}"),
            Some(&cookie),
        ),
    )
    .await;
    assert!(!new.body.contains("Who may see it"), "{}", new.body);

    // Adults and children only: set, logged, and shown on Settings and on the form.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            &edit("&aud=only&aud_adult=1&aud_child=1"),
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        st.store.binding_audience("sample-calendar").unwrap(),
        Some(vec![fixture::Role::Adult, fixture::Role::Child])
    );
    let logged = set_events(&st);
    assert_eq!(logged.len(), 1);
    assert_eq!(
        logged[0].detail["roles"],
        serde_json::json!(["adult", "child"])
    );
    let page = send(&app, get("/settings", Some(&cookie))).await;
    assert!(
        page.body.contains("Who may see it: adults and children."),
        "{}",
        page.body
    );
    let form = send(
        &app,
        get("/settings/bind?binding=sample-calendar", Some(&cookie)),
    )
    .await;
    assert!(form.body.contains("name=\"aud_child\" value=\"1\" checked"));
    assert!(!form.body.contains("name=\"aud_guest\" value=\"1\" checked"));

    // Saved again unchanged (in another order, or by a form without the choice): no new event.
    for extra in ["&aud=only&aud_child=1&aud_adult=1", ""] {
        let r = send(
            &app,
            post("/settings/bind", Some(&cookie), &edit(extra), origin),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    }
    assert_eq!(set_events(&st).len(), 1);

    // "Only" with nobody ticked is refused, and nothing changes.
    let r = send(
        &app,
        post("/settings/bind", Some(&cookie), &edit("&aud=only"), origin),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("Tick who may see it"), "{}", r.body);
    assert_eq!(
        st.store.binding_audience("sample-calendar").unwrap(),
        Some(vec![fixture::Role::Adult, fixture::Role::Child])
    );

    // Back to the default: reset and logged.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            &edit("&aud=default"),
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(st.store.binding_audience("sample-calendar").unwrap(), None);
    assert_eq!(set_events(&st).len(), 2);

    // A new binding's audience isn't taken from the form: it starts on the default.
    let r = send(
        &app,
        post(
            "/settings/bind",
            Some(&cookie),
            &format!(
                "capability=calendar&provider={provider}&id=cal-two&label=Two&aud=only&aud_guest=1"
            ),
            origin,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert!(st.store.binding("cal-two").unwrap().is_some());
    assert_eq!(st.store.binding_audience("cal-two").unwrap(), None);
}

/// An edit that moves a binding's address must have its token typed again: a saved secret is
/// never sent to a new address (only kept for the address it was given for).
#[tokio::test]
async fn a_saved_token_is_never_kept_for_a_new_address() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let origin = Some("http://den.example");
    const TOKEN: &str = "not-a-real-ha-token-321";
    let bind = |form: String| post("/settings/bind", Some(&cookie), &form, origin);
    let r = send(
        &app,
        bind(format!(
            "capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=House&s_address=http%3A%2F%2Fhub.example%3A8123&s_token={TOKEN}"
        )),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

    // A new name, the same address, the token left empty: kept, as before.
    let r = send(
        &app,
        bind("capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=Home&editing=1&s_address=http%3A%2F%2Fhub.example%3A8123%2F&s_token=".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let b = st.store.binding("house-lights").unwrap().unwrap();
    assert_eq!(b.settings["token"], TOKEN);
    let kept = b.settings["address"].clone();

    // Another address with the token left empty: refused, and the binding stays as it was.
    let r = send(
        &app,
        bind("capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=Home&editing=1&s_address=http%3A%2F%2Fother.example%3A8123&s_token=".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(
        r.body.contains("The address changed: type the token"),
        "{}",
        r.body
    );
    assert!(!r.body.contains(TOKEN));
    let b = st.store.binding("house-lights").unwrap().unwrap();
    assert_eq!(b.settings["address"], kept);
    assert_eq!(b.settings["token"], TOKEN);

    // Another address with a token typed for it: saved.
    let r = send(
        &app,
        bind("capability=lights&provider=home-assistant%2Fhub&id=house-lights&label=Home&editing=1&s_address=http%3A%2F%2Fother.example%3A8123&s_token=a-new-token".into()),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let b = st.store.binding("house-lights").unwrap().unwrap();
    assert_eq!(b.settings["address"], "http://other.example:8123");
    assert_eq!(b.settings["token"], "a-new-token");
}
