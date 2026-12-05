//! Who may read the JSON API (`/api/v0/...`). Every route needs a caller: the signed-in admin, an
//! agent with its token, or a paired screen. Anyone else gets 401 with no data, and the same
//! answer whether what they asked for exists or not. A paired screen reads only what its
//! display's audience may see (D37); an agent, itself and the person it acts for.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::samples;
use den_dash::settings;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    cookies: Vec<String>,
    body: String,
}

impl Resp {
    fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.iter().find_map(|c| {
            let (kv, _) = c.split_once(';').unwrap_or((c, ""));
            let (k, v) = kv.split_once('=')?;
            (k == name).then(|| v.to_string())
        })
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }

    /// The `id` of each item of a JSON array answer.
    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .json()
            .as_array()
            .unwrap_or_else(|| panic!("an array: {}", self.body))
            .iter()
            .map(|v| v["id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids
    }
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect();
    let body =
        String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
    Resp {
        status,
        cookies,
        body,
    }
}

/// Who sends the request.
#[derive(Clone, Copy)]
enum As<'a> {
    Nobody,
    Cookie(&'a str),
    Bearer(&'a str),
    /// A bearer token and a cookie together.
    Both(&'a str, &'a str),
    /// A cookie, with a reverse proxy's Basic credentials beside it.
    Basic(&'a str),
    /// A cookie, with a reverse proxy's own bearer token (not an agent's) beside it.
    ProxyBearer(&'a str),
    /// An agent token, sent with the scheme in lower case.
    LowerBearer(&'a str),
}

fn request(method: &str, uri: &str, who: As<'_>, body: Option<Value>) -> Request<Body> {
    let mut r = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "den.example");
    match who {
        As::Nobody => {}
        As::Cookie(c) => r = r.header(header::COOKIE, c),
        As::Bearer(t) => r = r.header(header::AUTHORIZATION, format!("Bearer {t}")),
        As::Both(t, c) => {
            r = r
                .header(header::AUTHORIZATION, format!("Bearer {t}"))
                .header(header::COOKIE, c)
        }
        As::Basic(c) => {
            r = r
                .header(header::AUTHORIZATION, "Basic aW52ZW50ZWQ6cGFzc3dvcmQ=")
                .header(header::COOKIE, c)
        }
        As::ProxyBearer(c) => {
            r = r
                .header(
                    header::AUTHORIZATION,
                    "Bearer eyJpbnZlbnRlZCI6InByb3h5In0.e30.c2ln",
                )
                .header(header::COOKIE, c)
        }
        As::LowerBearer(t) => r = r.header(header::AUTHORIZATION, format!("bearer {t}")),
    }
    match body {
        Some(b) => r
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => r.body(Body::empty()).unwrap(),
    }
}

async fn get(app: &Router, uri: &str, who: As<'_>) -> Resp {
    send(app, request("GET", uri, who, None)).await
}

fn form(uri: &str, cookie: &str, body: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// The sample household, with the kitchen panel for children and guests alone: it sees them and
/// nobody else. The hall glance keeps its own audience.
fn household() -> (Router, Arc<AppState>) {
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
    settings::bind_samples(&store, "test").unwrap();
    let st = AppState::new(store, None);
    (web::router(st.clone()), st)
}

/// The admin signs in with a one-time code; the session cookie.
async fn sign_in(app: &Router, st: &AppState) -> String {
    let code = settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let r = send(
        app,
        Request::post("/admin")
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("code={code}")))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    format!("dd_admin={}", r.cookie("dd_admin").unwrap())
}

/// A new screen opens the display, the admin enters its code; the screen's device cookie.
async fn pair(app: &Router, admin: &str, display: &str) -> String {
    let first = get(app, &format!("/d/{display}"), As::Nobody).await;
    let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
    let code = pairing.split_once('.').unwrap().1.to_string();
    let ok = send(
        app,
        form(
            &format!("/settings/displays/{display}/pair"),
            admin,
            &format!("code={code}"),
        ),
    )
    .await;
    assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
    let claimed = get(
        app,
        &format!("/d/{display}"),
        As::Cookie(&format!("dd_pairing={pairing}")),
    )
    .await;
    format!(
        "dd_display={}",
        claimed.cookie("dd_display").expect("a device token")
    )
}

/// The admin issues an agent token on the settings page; the token, read off the page once.
async fn issue(app: &Router, admin: &str, body: &str) -> String {
    let r = send(app, form("/settings/agents/tokens", admin, body)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let start = r.body.find("dd_agent_").expect("the token is shown once");
    r.body[start..start + "dd_agent_".len() + 64].to_string()
}

/// Every JSON API route, with a request that would be well-formed from a caller who may make it.
/// Display routes come in pairs: a display that exists and one that doesn't.
fn every_route() -> Vec<(&'static str, String, Option<Value>)> {
    let rules = "?scene=day-board&idle=0&hour=12&minute=0&weekday=1";
    let mut v: Vec<(&'static str, String, Option<Value>)> = [
        "/api/v0/people",
        "/api/v0/places",
        "/api/v0/displays",
        "/api/v0/packs",
        "/api/v0/capabilities",
        "/api/v0/intents",
        "/api/v0/bindings",
        "/api/v0/ledger",
    ]
    .into_iter()
    .map(|u| ("GET", u.to_string(), None))
    .collect();
    v.push((
        "POST",
        "/api/v0/intents".into(),
        Some(json!({ "intent": "lights.turn_on", "params": { "light": "x" } })),
    ));
    for d in ["kitchen-panel", "nowhere"] {
        v.push(("GET", format!("/api/v0/displays/{d}"), None));
        v.push((
            "GET",
            format!("/api/v0/displays/{d}/scenes/day-board"),
            None,
        ));
        v.push(("GET", format!("/api/v0/displays/{d}/rules{rules}"), None));
        v.push((
            "POST",
            format!("/api/v0/displays/{d}/intents"),
            Some(json!({ "intent": "timers.cancel", "params": { "timer": "pasta" } })),
        ));
        v.push((
            "POST",
            format!("/api/v0/displays/{d}/unlock"),
            Some(json!({ "pin": "2468" })),
        ));
        v.push((
            "POST",
            format!("/api/v0/displays/{d}/lock"),
            Some(json!({})),
        ));
        v.push((
            "POST",
            format!("/api/v0/displays/{d}/assistant"),
            Some(json!({ "message": "hi" })),
        ));
    }
    v
}

#[tokio::test]
async fn nobody_gets_401_and_nothing_from_every_api_route() {
    let (app, _) = household();
    let mut bodies = Vec::new();
    for (method, uri, body) in every_route() {
        let r = send(&app, request(method, &uri, As::Nobody, body)).await;
        assert_eq!(
            r.status,
            StatusCode::UNAUTHORIZED,
            "{method} {uri}: {}",
            r.body
        );
        for word in ["Ada", "Juniper", "kitchen", "Kitchen", "sample", "lights"] {
            assert!(
                !r.body.contains(word),
                "{method} {uri} gives away {word}: {}",
                r.body
            );
        }
        bodies.push((uri, r.body));
    }
    // A display that exists and one that doesn't get the same answer.
    for (uri, body) in &bodies {
        if let Some(rest) = uri.strip_prefix("/api/v0/displays/kitchen-panel") {
            let twin = format!("/api/v0/displays/nowhere{rest}");
            let other = &bodies.iter().find(|(u, _)| *u == twin).unwrap().1;
            assert_eq!(body, other, "{uri} and {twin}");
        }
    }
}

#[tokio::test]
async fn a_bad_or_revoked_agent_token_is_refused_even_beside_a_session() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let unknown = format!("dd_agent_{}", "0".repeat(64));
    for who in [As::Bearer(&unknown), As::Both(&unknown, &admin)] {
        let r = get(&app, "/api/v0/people", who).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    }
    let token = issue(&app, &admin, "person=house-helper&label=x").await;
    assert_eq!(
        get(&app, "/api/v0/people", As::Bearer(&token)).await.status,
        StatusCode::OK
    );
    let id = st.store.agent_tokens().unwrap()[0].id.clone();
    st.store.revoke_agent_token(&id, "test").unwrap();
    assert_eq!(
        get(&app, "/api/v0/people", As::Bearer(&token)).await.status,
        StatusCode::UNAUTHORIZED
    );
    // A made-up session is no caller either.
    let fake = format!("dd_admin={}", "a".repeat(64));
    assert_eq!(
        get(&app, "/api/v0/people", As::Cookie(&fake)).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_childrens_display_reads_only_its_audience_its_place_and_itself() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let screen = pair(&app, &admin, "kitchen-panel").await;
    let me = As::Cookie(&screen);

    // People: the children and the guest, not the adults or the service actor.
    let r = get(&app, "/api/v0/people", me).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.ids(), ["juniper", "pip", "teo"]);
    assert!(!r.body.contains("Ada") && !r.body.contains("House helper"));
    // Its own place and its own display.
    assert_eq!(get(&app, "/api/v0/places", me).await.ids(), ["kitchen"]);
    assert_eq!(
        get(&app, "/api/v0/displays", me).await.ids(),
        ["kitchen-panel"]
    );
    assert_eq!(
        get(&app, "/api/v0/displays/kitchen-panel", me).await.status,
        StatusCode::OK
    );
    // Another display, or one that doesn't exist: the same refusal.
    let other = get(&app, "/api/v0/displays/hall-glance", me).await;
    let missing = get(&app, "/api/v0/displays/nowhere", me).await;
    assert_eq!(other.status, StatusCode::UNAUTHORIZED);
    assert_eq!((other.status, other.body), (missing.status, missing.body));
    // What says nothing about the house: listed.
    for uri in ["/api/v0/packs", "/api/v0/capabilities", "/api/v0/intents"] {
        assert_eq!(get(&app, uri, me).await.status, StatusCode::OK, "{uri}");
    }
    // The admin's own: refused.
    for uri in ["/api/v0/bindings", "/api/v0/ledger"] {
        assert_eq!(
            get(&app, uri, me).await.status,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
    }
    let r = send(
        &app,
        request(
            "POST",
            "/api/v0/intents",
            me,
            Some(json!({ "intent": "lights.turn_on", "params": { "light": "x" } })),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

#[tokio::test]
async fn the_admin_reads_everything() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let me = As::Cookie(&admin);
    assert_eq!(
        get(&app, "/api/v0/people", me).await.ids(),
        ["ada", "house-helper", "juniper", "pip", "rowan", "teo"]
    );
    assert_eq!(
        get(&app, "/api/v0/places", me).await.ids(),
        ["hallway", "kitchen", "living-room"]
    );
    assert_eq!(
        get(&app, "/api/v0/displays", me).await.ids(),
        ["hall-glance", "kitchen-panel"]
    );
    for uri in [
        "/api/v0/packs",
        "/api/v0/capabilities",
        "/api/v0/intents",
        "/api/v0/bindings",
        "/api/v0/ledger",
        "/api/v0/displays/hall-glance",
        "/api/v0/displays/kitchen-panel",
    ] {
        assert_eq!(get(&app, uri, me).await.status, StatusCode::OK, "{uri}");
    }
    // The admin learns a display doesn't exist.
    assert_eq!(
        get(&app, "/api/v0/displays/nowhere", me).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_agent_reads_itself_the_person_it_acts_for_and_no_display() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let token = issue(
        &app,
        &admin,
        "person=house-helper&for_person=juniper&label=x",
    )
    .await;
    let me = As::Bearer(&token);
    let r = get(&app, "/api/v0/people", me).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.ids(), ["house-helper", "juniper"]);
    // Rooms, with nobody in them.
    assert_eq!(
        get(&app, "/api/v0/places", me).await.ids(),
        ["hallway", "kitchen", "living-room"]
    );
    // No displays: an agent reaches the house through /mcp.
    assert_eq!(get(&app, "/api/v0/displays", me).await.json(), json!([]));
    assert_eq!(
        get(&app, "/api/v0/displays/kitchen-panel", me).await.status,
        StatusCode::UNAUTHORIZED
    );
    for uri in ["/api/v0/packs", "/api/v0/capabilities", "/api/v0/intents"] {
        assert_eq!(get(&app, uri, me).await.status, StatusCode::OK, "{uri}");
    }
    for uri in ["/api/v0/bindings", "/api/v0/ledger"] {
        assert_eq!(
            get(&app, uri, me).await.status,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
    }
    // An agent acts through /mcp, held to its grants; this route is the admin's.
    let r = send(
        &app,
        request(
            "POST",
            "/api/v0/intents",
            me,
            Some(json!({ "intent": "lights.turn_on", "params": { "light": "x" } })),
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // Without a person to act for, only itself.
    let solo = issue(&app, &admin, "person=house-helper&label=y").await;
    assert_eq!(
        get(&app, "/api/v0/people", As::Bearer(&solo)).await.ids(),
        ["house-helper"]
    );
}

/// The display routes and pictures follow the same rule as the rest: a request that presents a
/// bearer token is an agent's, refused unless the token is good, and an agent is never a display's
/// caller, whatever cookie comes with it.
#[tokio::test]
async fn a_bearer_token_beside_a_cookie_is_refused_on_display_routes_and_pictures() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let screen = pair(&app, &admin, "kitchen-panel").await;
    let good = issue(&app, &admin, "person=house-helper&label=x").await;
    let unknown = format!("dd_agent_{}", "0".repeat(64));
    let routes = [
        "/api/v0/displays/kitchen-panel".to_string(),
        "/api/v0/displays/kitchen-panel/scenes/day-board".to_string(),
        "/api/v0/displays/kitchen-panel/rules?scene=day-board&idle=0&hour=12&minute=0&weekday=1"
            .to_string(),
    ];
    for uri in &routes {
        // Each cookie alone is let in.
        for c in [&admin, &screen] {
            assert_eq!(
                get(&app, uri, As::Cookie(c)).await.status,
                StatusCode::OK,
                "{uri}"
            );
        }
        // With a bearer token beside it, unknown or good: refused, as nobody is.
        let nobody = get(&app, uri, As::Nobody).await;
        for (t, c) in [
            (&unknown, &admin),
            (&unknown, &screen),
            (&good, &admin),
            (&good, &screen),
        ] {
            let r = get(&app, uri, As::Both(t, c)).await;
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{uri}: {}", r.body);
            assert_eq!(r.body, nobody.body, "{uri}");
        }
    }

    // Pictures: the same guard. The admin's cookie may see a binding; not with a bearer beside it.
    let photos = st
        .store
        .binding("sample-photos")
        .unwrap()
        .expect("the sample binds photos");
    let headers = |auth: Option<String>, cookie: &str| {
        let mut h = axum::http::HeaderMap::new();
        h.insert(header::COOKIE, cookie.parse().unwrap());
        if let Some(a) = auth {
            h.insert(header::AUTHORIZATION, a.parse().unwrap());
        }
        h
    };
    let may = |h: &axum::http::HeaderMap| {
        den_dash::display_web::request_may_see(&st, h, &photos).unwrap()
    };
    assert!(may(&headers(None, &admin)));
    assert!(may(&headers(None, &screen)));
    for c in [&admin, &screen] {
        assert!(!may(&headers(Some(format!("Bearer {unknown}")), c)));
        assert!(
            !may(&headers(Some(format!("bearer {good}")), c)),
            "any case"
        );
    }
}

/// A reverse proxy in front of Den Dash may add credentials of its own, Basic or its own bearer
/// token: they aren't Den Dash's, and neither let anyone in nor shut the admin or a screen out.
#[tokio::test]
async fn a_proxys_own_credentials_are_ignored() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let screen = pair(&app, &admin, "kitchen-panel").await;
    for uri in ["/api/v0/people", "/api/v0/displays/kitchen-panel"] {
        for who in [
            As::Basic(&admin),
            As::Basic(&screen),
            As::ProxyBearer(&admin),
            As::ProxyBearer(&screen),
        ] {
            assert_eq!(get(&app, uri, who).await.status, StatusCode::OK, "{uri}");
        }
        for who in [As::Basic("dd_none=1"), As::ProxyBearer("dd_none=1")] {
            assert_eq!(
                get(&app, uri, who).await.status,
                StatusCode::UNAUTHORIZED,
                "{uri}"
            );
        }
    }
}

/// The scheme is matched in any case, as HTTP says: a good agent token sent as "bearer" is the
/// agent's, on the API and on /mcp alike.
#[tokio::test]
async fn an_agent_token_is_taken_whatever_the_schemes_case() {
    let (app, st) = household();
    let admin = sign_in(&app, &st).await;
    let token = issue(&app, &admin, "person=house-helper&label=x").await;
    let r = get(&app, "/api/v0/people", As::LowerBearer(&token)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.ids(), ["house-helper"]);
    let r = send(
        &app,
        Request::post("/mcp")
            .header(header::HOST, "den.example")
            .header(header::AUTHORIZATION, format!("bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .body(Body::from(
                json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
