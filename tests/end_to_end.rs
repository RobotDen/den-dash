//! Two installs driven end to end over HTTP, the way a person sets one up: the setup page, the
//! admin signed in with a one-time code, services bound on the settings pages, displays started
//! from templates, and screens paired by the code they show. Nothing is written to the store by
//! hand after setup.
//!
//! - A fresh install binds all four integrations against fake servers (Home Assistant for the
//!   weather and timers, an iCal feed, Immich, Music Assistant), starts a display from the day
//!   board template, pairs a screen by code, and the screen's board shows data on every card:
//!   from the fakes wherever an integration is bound, and the sample chores for the rest.
//! - One install runs a day board and a lab command center side by side. The day board acts (a
//!   timer paused reaches Home Assistant). The command center, unlocked with its PIN so safe mode
//!   isn't the reason, has every intent refused: nothing runs, nothing is proposed.
//!
//! The fake services and their data are invented, and differ from the sample household's, so a
//! card showing them proves the binding, not the sample data.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::egress::Resolve;
use den_dash::integration_host::{Fetch, Fetched, Integrations};
use den_dash::integration_socket::Timing;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;
use tower::ServiceExt;

const SETUP_CODE: &str = "0123456789abcdef";
const HOST: &str = "den-dash.example";
/// How long to wait for a service's first answer. The first poll of an integration waits for its
/// component to be compiled, which takes seconds on a busy machine or a slow CI runner.
const FIRST_ANSWER: Duration = Duration::from_secs(120);

// --- fake services -------------------------------------------------------------------------------

const HA_TOKEN: &str = "invented-end-to-end-token";
const IMMICH_KEY: &str = "invented-end-to-end-key";
const FEED: &str = "https://calendar.example/private-end-to-end/family.ics";
const PHOTO: &[u8] = include_bytes!("fixtures/walkthrough-photo.png");

fn now_plus(secs: i64) -> String {
    let t = time::OffsetDateTime::now_utc() + time::Duration::seconds(secs);
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn today_plus(days: i64) -> String {
    let d = time::OffsetDateTime::now_utc().date() + time::Duration::days(days);
    format!("{d}T00:00:00+00:00")
}

async fn listener() -> (tokio::net::TcpListener, u16) {
    let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// A fake Home Assistant with a weather entity and a running timer. It keeps every service call
/// it is asked to make, so a test can see what reached it.
async fn fake_home_assistant(calls: Arc<Mutex<Vec<Value>>>) -> u16 {
    let (listener, port) = listener().await;
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let calls = calls.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let msg = |v: Value| Message::text(v.to_string());
                ws.send(msg(json!({ "type": "auth_required" })))
                    .await
                    .unwrap();
                let Some(Ok(Message::Text(auth))) = ws.next().await else {
                    return;
                };
                let auth: Value = serde_json::from_str(&auth).unwrap();
                if auth["access_token"] != HA_TOKEN {
                    let _ = ws
                        .send(msg(
                            json!({ "type": "auth_invalid", "message": "Invalid access token" }),
                        ))
                        .await;
                    return;
                }
                ws.send(msg(json!({ "type": "auth_ok" }))).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let f: Value = serde_json::from_str(&text).unwrap();
                    let id = f["id"].clone();
                    let answer = match (f["type"].as_str(), f["service"].as_str()) {
                        (Some("get_states"), _) => json!([
                            { "entity_id": "weather.harbour_road", "state": "rainy",
                              "attributes": { "friendly_name": "Harbour Road", "temperature": 11.0,
                                              "temperature_unit": "°C", "humidity": 81 } },
                            { "entity_id": "timer.soup", "state": "active",
                              "attributes": { "friendly_name": "Soup", "duration": "0:20:00",
                                              "finishes_at": now_plus(12 * 60) } },
                        ]),
                        (Some("call_service"), Some("get_forecasts")) => json!({ "response": {
                            "weather.harbour_road": { "forecast": [
                                { "datetime": today_plus(0), "condition": "rainy", "temperature": 12.0, "templow": 7.0 },
                                { "datetime": today_plus(1), "condition": "cloudy", "temperature": 13.0, "templow": 8.0 },
                            ] } } }),
                        (Some("call_service"), _) => {
                            calls.lock().unwrap().push(f.clone());
                            Value::Null
                        }
                        _ => Value::Null,
                    };
                    let reply =
                        json!({ "id": id, "type": "result", "success": true, "result": answer });
                    if ws.send(msg(reply)).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

fn ics_day(days: i64) -> String {
    let d = time::OffsetDateTime::now_utc().date() + time::Duration::days(days);
    format!("{:04}{:02}{:02}", d.year(), u8::from(d.month()), d.day())
}

fn family_feed() -> String {
    let event = |uid: &str, day: i64, title: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261201T000000Z\r\nDTSTART:{d}T120000Z\r\nDTEND:{d}T130000Z\r\nSUMMARY:{title}\r\nEND:VEVENT\r\n",
            d = ics_day(day)
        )
    };
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//invented//end-to-end//EN\r\nX-WR-CALNAME:Family\r\n{}{}END:VCALENDAR\r\n",
        event("bikes", 1, "Bike repair afternoon"),
        event("choir", 2, "Choir practice"),
    )
}

/// A fake Immich: one album, "Pond", with one picture.
async fn fake_immich() -> u16 {
    use axum::extract::Path as UrlPath;
    use axum::http::HeaderMap;
    use axum::routing::get as route;
    fn authed(h: &HeaderMap) -> bool {
        h.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(IMMICH_KEY)
    }
    let app = Router::new()
        .route(
            "/api/albums",
            route(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                (
                    StatusCode::OK,
                    json!([{ "id": "a-pond", "albumName": "Pond" }]).to_string(),
                )
            }),
        )
        .route(
            "/api/albums/{id}",
            route(|h: HeaderMap, UrlPath(id): UrlPath<String>| async move {
                if !authed(&h) || id != "a-pond" {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                let asset = json!({ "id": "p-lanterns", "type": "IMAGE",
                    "fileCreatedAt": "2026-08-02T21:10:00.000Z",
                    "exifInfo": { "exifImageWidth": 640, "exifImageHeight": 480,
                                  "description": "Lanterns by the pond" } });
                (StatusCode::OK, json!({ "assets": [asset] }).to_string())
            }),
        )
        .route("/api/memories", route(|| async { "[]" }))
        .route(
            "/api/assets/{id}/thumbnail",
            route(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, Vec::new());
                }
                (StatusCode::OK, PHOTO.to_vec())
            }),
        );
    let (listener, port) = listener().await;
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

const MA_TOKEN: &str = "invented-end-to-end-music-token";

/// A fake Music Assistant with one speaker playing, signing in as 2.7 and later do: nothing is
/// answered before `auth` with the right token.
async fn fake_music_assistant() -> u16 {
    let (listener, port) = listener().await;
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let msg = |v: Value| Message::text(v.to_string());
                let hello = json!({ "server_id": "invented", "server_version": "2.10.0", "schema_version": 65 });
                if ws.send(msg(hello)).await.is_err() {
                    return;
                }
                let mut signed_in = false;
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let f: Value = serde_json::from_str(&text).unwrap();
                    let id = f["message_id"].clone();
                    if f["command"] == "auth" || !signed_in {
                        let ok = f["command"] == "auth" && f["args"]["token"] == MA_TOKEN;
                        signed_in |= ok;
                        let answer = if ok {
                            json!({ "message_id": id, "result": { "authenticated": true } })
                        } else {
                            json!({ "message_id": id, "error_code": if f["command"] == "auth" { 23 } else { 20 },
                                    "details": "invented refusal" })
                        };
                        if ws.send(msg(answer)).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    let result = match f["command"].as_str() {
                        Some("players/all") => json!([{
                            "player_id": "porch", "display_name": "Porch speaker", "state": "playing",
                            "powered": true, "available": true, "volume_level": 30,
                            "current_media": { "title": "Sunday Crossword Waltz",
                                               "artist": "The Made-Up Quartet", "album": "Slow Mornings" } }]),
                        _ => Value::Null,
                    };
                    if ws
                        .send(msg(json!({ "message_id": id, "result": result })))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Points each fake service's host name at the port it listens on, on this machine.
#[derive(Default)]
struct Hosts(HashMap<String, u16>);

impl Resolve for Hosts {
    fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        let port = self.0.get(host).copied().unwrap_or(port);
        Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
    }
}

/// Serves the fixture iCal feed by its address; nothing else is reachable.
struct Feeds(HashMap<String, String>);

impl Fetch for Feeds {
    fn get<'a>(
        &'a self,
        url: &'a str,
        _: &'a [(String, String)],
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, String>> + Send + 'a>> {
        Box::pin(async move {
            match self.0.get(url) {
                Some(body) => Ok(Fetched {
                    status: 200,
                    body: body.clone().into_bytes(),
                }),
                None => Err("could not connect".into()),
            }
        })
    }
}

// --- HTTP ----------------------------------------------------------------------------------------

struct Resp {
    status: StatusCode,
    location: Option<String>,
    cookies: Vec<String>,
    body: String,
}

impl Resp {
    /// The value a `Set-Cookie` header gives `name`, if any.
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
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let location = res
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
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
        location,
        cookies,
        body,
    }
}

fn get(uri: &str, cookie: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::HOST, HOST)
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A form posted from a page of this install (same origin).
fn post_form(uri: &str, cookie: &str, form: &[(&str, &str)]) -> Request<Body> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    Request::post(uri)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, format!("http://{HOST}"))
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .unwrap()
}

/// JSON a paired screen posts, from its own page.
fn post_json(uri: &str, cookie: &str, body: &Value) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, HOST)
        .header(header::ORIGIN, format!("http://{HOST}"))
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

// --- an install ----------------------------------------------------------------------------------

struct Install {
    _dir: tempfile::TempDir,
    state: Arc<AppState>,
    router: Router,
    admin: String,
    ha_calls: Arc<Mutex<Vec<Value>>>,
}

/// A paired screen: its display and the device cookie it was given.
struct Screen {
    display: String,
    cookie: String,
}

impl Install {
    /// A fresh install with the four fake services running: set up with the sample household on
    /// the setup page, then the admin signed in with a one-time code (what `den-dash admin code`
    /// prints). Nothing is bound to the fakes yet.
    async fn new() -> Install {
        let ha_calls = Arc::new(Mutex::new(Vec::new()));
        let mut hosts = Hosts::default();
        hosts.0.insert(
            "homeassistant.example".into(),
            fake_home_assistant(ha_calls.clone()).await,
        );
        hosts.0.insert("photos.example".into(), fake_immich().await);
        hosts
            .0
            .insert("music.example".into(), fake_music_assistant().await);
        let feeds = Feeds(HashMap::from([(FEED.to_string(), family_feed())]));

        let dir = tempfile::tempdir().unwrap();
        let ints = Integrations::new(
            &dir.path().join("components"),
            Path::new(env!("CARGO_BIN_EXE_den-dash")),
            Arc::new(feeds),
        )
        .unwrap()
        .with_resolver(Arc::new(hosts))
        .with_socket_timing(Timing {
            backoff_start: Duration::from_millis(50),
            backoff_max: Duration::from_millis(200),
            ..Timing::default()
        });
        let ints = Arc::new(ints);
        let state = AppState::with_integrations(
            Store::open_in_memory().unwrap(),
            Some(SETUP_CODE.into()),
            None,
            Box::new(den_dash::intent::Providers::new(ints.clone())),
            ints,
        );
        // What the server does in the background (src/main.rs): poll and connect what is bound.
        {
            let state = state.clone();
            tokio::spawn(async move {
                loop {
                    if let (Ok(reg), Ok(b)) = (state.registry(), state.store.bindings()) {
                        state.integrations.poll_due(&reg, &b);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
        }
        let app = web::router(state.clone());

        let r = send(
            &app,
            post_form(
                "/setup",
                "",
                &[("code", SETUP_CODE), ("start", "sample-household")],
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);

        state.store.add_admin_code("fedcba9876543210", 60).unwrap();
        let r = send(
            &app,
            post_form("/admin", "", &[("code", "fedcba9876543210")]),
        )
        .await;
        assert_eq!(r.location.as_deref(), Some("/settings"), "{}", r.body);
        let admin = format!("dd_admin={}", r.cookie("dd_admin").expect("signed in"));
        Install {
            _dir: dir,
            state,
            router: app,
            admin,
            ha_calls,
        }
    }

    /// Bind a capability on the settings pages, as the default for it: open the provider's form,
    /// keep the id and label it suggests, fill in the fields by their labels, and save.
    async fn bind(&self, capability: &str, provider: &str, fields: &[(&str, &str)]) {
        let form = send(
            &self.router,
            get(
                &format!(
                    "/settings/bind?capability={capability}&provider={}",
                    enc(provider)
                ),
                &self.admin,
            ),
        )
        .await;
        assert_eq!(form.status, StatusCode::OK, "{}", form.body);
        let mut fill: Vec<(String, String)> = vec![
            ("capability".into(), capability.into()),
            ("provider".into(), provider.into()),
            ("editing".into(), String::new()),
            ("default".into(), "1".into()),
        ];
        for name in ["id", "label"] {
            fill.push((name.into(), input_value(&form.body, name)));
        }
        for (label, value) in fields {
            fill.push((field_named(&form.body, label), value.to_string()));
        }
        let fill: Vec<(&str, &str)> = fill.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let r = send(
            &self.router,
            post_form("/settings/bind", &self.admin, &fill),
        )
        .await;
        assert_eq!(
            (r.status, r.location.as_deref()),
            (StatusCode::SEE_OTHER, Some("/settings")),
            "binding {capability} to {provider}: {}",
            r.body
        );
    }

    /// Bind the four integrations to the fakes, through the settings pages.
    async fn bind_all_four(&self) {
        let ha = [
            (
                "Home Assistant address",
                "http://homeassistant.example:8123",
            ),
            ("Access token", HA_TOKEN),
        ];
        self.bind("weather", "home-assistant/hub", &ha).await;
        self.bind("timers", "home-assistant/hub", &ha).await;
        self.bind(
            "calendar",
            "ical/feeds",
            &[
                ("Feed addresses", FEED),
                ("Time zone", "Europe/Berlin"),
                ("Days ahead", "14"),
            ],
        )
        .await;
        self.bind(
            "photos",
            "immich/photos",
            &[
                ("Immich address", "http://photos.example:2283"),
                ("API key", IMMICH_KEY),
                ("Albums", "Pond"),
                ("Time zone", "Europe/Berlin"),
            ],
        )
        .await;
        self.bind(
            "media_player",
            "music-assistant/server",
            &[
                ("Music Assistant address", "http://music.example:8095"),
                ("Access token", MA_TOKEN),
            ],
        )
        .await;
    }

    /// Start a display from a template on Settings → Displays; returns the display's id.
    async fn start_display(&self, name: &str, place: &str, template: &str) -> String {
        let page = send(&self.router, get("/settings/displays", &self.admin)).await;
        assert!(
            page.body.contains(&format!("value=\"{template}\"")),
            "the displays page offers {template}"
        );
        let before: Vec<String> = self.display_ids();
        let r = send(
            &self.router,
            post_form(
                "/settings/displays/new",
                &self.admin,
                &[("name", name), ("place", place), ("template", template)],
            ),
        )
        .await;
        assert!(
            r.status.is_success() || r.status.is_redirection(),
            "starting {name} from {template}: {} {}",
            r.status,
            r.body
        );
        let mut new: Vec<String> = self
            .display_ids()
            .into_iter()
            .filter(|d| !before.contains(d))
            .collect();
        assert_eq!(new.len(), 1, "one new display: {new:?}");
        new.pop().unwrap()
    }

    fn display_ids(&self) -> Vec<String> {
        self.state
            .store
            .displays()
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect()
    }

    /// A new screen opens the display and shows a code; the admin types it on the display's
    /// settings page; the screen, still on its page, is paired.
    async fn pair(&self, display: &str) -> Screen {
        let first = send(&self.router, get(&format!("/d/{display}"), "")).await;
        assert_eq!(first.status, StatusCode::OK, "{}", first.body);
        let pairing = first.cookie("dd_pairing").expect("a pairing cookie");
        let code = pairing.split_once('.').expect("id.code").1.to_string();
        let ok = send(
            &self.router,
            post_form(
                &format!("/settings/displays/{display}/pair"),
                &self.admin,
                &[("code", &code)],
            ),
        )
        .await;
        assert_eq!(ok.status, StatusCode::SEE_OTHER, "{}", ok.body);
        let claimed = send(
            &self.router,
            get(&format!("/d/{display}"), &format!("dd_pairing={pairing}")),
        )
        .await;
        assert_eq!(claimed.status, StatusCode::SEE_OTHER, "{}", claimed.body);
        let device = claimed.cookie("dd_display").expect("a device token");
        Screen {
            display: display.into(),
            cookie: format!("dd_display={device}"),
        }
    }

    /// The admin sets the display's PIN, and the screen unlocks with it.
    async fn unlock(&self, s: &Screen, pin: &str) {
        let r = send(
            &self.router,
            post_form(
                &format!("/settings/displays/{}/pin", s.display),
                &self.admin,
                &[("pin", pin)],
            ),
        )
        .await;
        assert!(r.status.is_success(), "{}", r.body);
        let r = send(
            &self.router,
            post_json(
                &format!("/api/v0/displays/{}/unlock", s.display),
                &s.cookie,
                &json!({ "pin": pin }),
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    /// The scene as the paired screen gets it.
    async fn scene(&self, s: &Screen, scene: &str) -> Value {
        let r = send(
            &self.router,
            get(
                &format!("/api/v0/displays/{}/scenes/{scene}", s.display),
                &s.cookie,
            ),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        r.json()
    }

    /// The screen asks to carry out an intent.
    async fn act(&self, s: &Screen, intent: &str, params: Value) -> Resp {
        send(
            &self.router,
            post_json(
                &format!("/api/v0/displays/{}/intents", s.display),
                &s.cookie,
                &json!({ "intent": intent, "params": params }),
            ),
        )
        .await
    }
}

/// The `value` of the input named `name` on a form page.
fn input_value(html: &str, name: &str) -> String {
    html.split("<input ")
        .skip(1)
        .find(|p| p.contains(&format!("name=\"{name}\"")))
        .and_then(|p| p.split_once("value=\""))
        .and_then(|(_, r)| r.split_once('"'))
        .map(|(v, _)| v.to_string())
        .unwrap_or_default()
}

/// A form field's name, by the label the form shows for it.
fn field_named(html: &str, label: &str) -> String {
    let at = html
        .find(&format!("<label>{label}"))
        .unwrap_or_else(|| panic!("the form has no field labelled {label:?}\n{html}"));
    html[at..]
        .split_once("name=\"")
        .and_then(|(_, r)| r.split_once('"'))
        .unwrap()
        .0
        .to_string()
}

/// Every text of one card's view, in order, joined with " | ".
fn texts(scene: &Value, card: &str) -> String {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                if let Some(t) = m.get("text").and_then(|t| t.as_str()) {
                    out.push(t.to_string());
                }
                for (k, x) in m {
                    if k != "text" {
                        walk(x, out);
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let c = scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == card)
        .unwrap_or_else(|| panic!("no card {card} in {scene}"));
    let mut out = vec![];
    walk(&c["view"], &mut out);
    out.join(" | ")
}

fn card_ids(scene: &Value) -> Vec<String> {
    scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

// --- the tests -----------------------------------------------------------------------------------

/// What each card of the day board's board scene must show, once the four are bound: the fakes'
/// data where an integration is bound, the sample chores (the sample data keeps the tasks), and
/// the date for the clock.
fn board_expectations() -> Vec<(&'static str, Vec<String>)> {
    let year = time::OffsetDateTime::now_utc().year().to_string();
    vec![
        ("clock", vec![year]),
        ("weather", vec!["Harbour Road".into()]),
        ("now-playing", vec!["Sunday Crossword Waltz".into()]),
        (
            "agenda",
            vec!["Bike repair afternoon".into(), "Choir practice".into()],
        ),
        (
            "chores",
            vec!["Feed the cat".into(), "Water the plants".into()],
        ),
        ("coins", vec!["Coins".into()]),
        // Started from the template without choosing (the form's choices are tested elsewhere): each
        // asks for one.
        ("dinner", vec!["Choose a calendar for this card.".into()]),
        ("countdown", vec!["Choose a calendar for this card.".into()]),
        ("groceries", vec!["Choose a list for this card.".into()]),
        ("timers", vec!["Soup".into()]),
        ("photo", vec!["Lanterns by the pond".into()]),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_install_binds_four_services_and_a_paired_day_board_shows_them_all() {
    let house = Install::new().await;
    house.bind_all_four().await;
    let board = house
        .start_display("Kitchen wall", "kitchen", "day-board/day-board")
        .await;
    let screen = house.pair(&board).await;

    // The template's board scene has exactly the cards checked here, so none goes unchecked.
    let want = board_expectations();
    let first = house.scene(&screen, "board").await;
    let mut ids = card_ids(&first);
    ids.sort();
    let mut expected: Vec<String> = want.iter().map(|(c, _)| c.to_string()).collect();
    expected.sort();
    assert_eq!(ids, expected, "the board's cards");

    // The services answer within a few polls (see FIRST_ANSWER); then every card shows its data.
    let deadline = Instant::now() + FIRST_ANSWER;
    let mut scene = first;
    let mut missing = vec![];
    while Instant::now() < deadline {
        missing = want
            .iter()
            .flat_map(|(card, words)| {
                let t = texts(&scene, card);
                words
                    .iter()
                    .filter(move |w| !t.contains(w.as_str()))
                    .map(move |w| format!("{card}: {w}"))
            })
            .collect();
        if missing.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        scene = house.scene(&screen, "board").await;
    }
    assert!(missing.is_empty(), "not shown: {missing:?}\n{scene}");

    // The sample data's timers are no longer what the board shows.
    assert!(!texts(&scene, "timers").contains("Bread proving"));
    // No card is held back from this display's audience.
    let all = scene.to_string();
    assert!(!all.contains("Not shown on this display"), "{all}");
    // The night scene is drawn dark and dim; the board as the theme has it.
    assert_eq!(scene["dim"], json!(false));
    assert_eq!(house.scene(&screen, "night").await["dim"], json!(true));

    // The photo comes from Den Dash itself, and the screen can load it.
    let src = all
        .split("\"/media/")
        .nth(1)
        .and_then(|r| r.split_once('"'))
        .map(|(p, _)| format!("/media/{p}"))
        .unwrap_or_else(|| panic!("the photo card has a /media address: {all}"));
    let img = send(&house.router, get(&src, &screen.cookie)).await;
    assert_eq!(img.status, StatusCode::OK, "{src}");

    // Each of the five bindings says it's working on the settings page.
    let settings = send(&house.router, get("/settings", &house.admin))
        .await
        .body;
    for id in [
        "weather-hub",
        "timers-hub",
        "calendar-feeds",
        "photos-photos",
        "media-player-server",
    ] {
        let line = settings
            .split("<li>")
            .find(|l| l.contains(&format!("({id})")))
            .unwrap_or_else(|| panic!("no binding {id} on the settings page"));
        assert!(line.contains("Working"), "{id}: {line}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_install_runs_a_day_board_and_a_read_only_command_center() {
    let house = Install::new().await;
    house.bind_all_four().await;
    let board = house
        .start_display("Kitchen wall", "kitchen", "day-board/day-board")
        .await;
    let center = house
        .start_display("Study wall", "living-room", "lab/command-center")
        .await;
    let board = house.pair(&board).await;
    let center = house.pair(&center).await;

    // Both show their scenes from the same install: the command center has the lab's status
    // lists, which the household gets from the sample lab, and the board the household's day.
    let o = house.scene(&center, "overview").await;
    let ids = card_ids(&o);
    for id in [
        "clock",
        "alerts",
        "sensors",
        "kubernetes",
        "proxmox",
        "gpus",
        "jobs",
        "cameras",
    ] {
        assert!(ids.iter().any(|i| i == id), "{id} in {ids:?}");
    }
    assert!(texts(&o, "gpus").contains("atlas GPU 0 | 94%"), "{o}");
    assert!(texts(&o, "kubernetes").contains("node dune"), "{o}");
    for s in ["overview", "incident"] {
        let v = house.scene(&center, s).await.to_string();
        assert!(
            !v.contains("\"action\"") && !v.contains("\"intent\""),
            "the command center offers nothing to press: {v}"
        );
    }
    let b = house.scene(&board, "board").await;
    assert!(texts(&b, "chores").contains("Feed the cat"), "{b}");

    // Both unlocked with their PINs, so safe mode is not what refuses.
    house.unlock(&board, "2468").await;
    house.unlock(&center, "1357").await;

    // The day board acts: pausing the timer reaches Home Assistant.
    let deadline = Instant::now() + FIRST_ANSWER;
    let mut paused = None;
    while Instant::now() < deadline {
        let r = house
            .act(&board, "timers.pause", json!({ "timer": "timer.soup" }))
            .await;
        if r.status == StatusCode::OK {
            paused = Some(r);
            break;
        }
        // Until Home Assistant is connected the provider fails; anything else is wrong.
        assert_eq!(r.status, StatusCode::BAD_GATEWAY, "{}", r.body);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let paused = paused.expect("the day board paused the timer");
    assert_eq!(paused.json()["status"], "executed", "{}", paused.body);
    // The frame goes out on the connection after the answer; give it a moment.
    let reached = |calls: &[Value]| {
        calls.iter().any(|c| {
            c["domain"] == "timer"
                && c["service"] == "pause"
                && c["target"]["entity_id"] == "timer.soup"
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if reached(&house.ha_calls.lock().unwrap()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let calls = house.ha_calls.lock().unwrap().clone();
    assert!(reached(&calls), "Home Assistant got: {calls:?}");

    // "Set a timer for five minutes": Den Dash keeps it itself, so Home Assistant isn't asked, and
    // the board shows it beside Home Assistant's timer.
    let before = house.ha_calls.lock().unwrap().len();
    let r = house
        .act(
            &board,
            "timers.start",
            json!({ "name": "Tea", "seconds": 300 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["status"], "executed", "{}", r.body);
    let t = texts(&house.scene(&board, "board").await, "timers");
    assert!(t.contains("Soup") && t.contains("Tea"), "{t}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        house.ha_calls.lock().unwrap().len(),
        before,
        "Home Assistant was not asked"
    );

    // Naming Home Assistant's own timer (in any case) starts that one there, as before.
    let r = house
        .act(
            &board,
            "timers.start",
            json!({ "name": "soup", "seconds": 300 }),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let started = |calls: &[Value]| {
        calls.iter().any(|c| {
            c["domain"] == "timer"
                && c["service"] == "start"
                && c["target"]["entity_id"] == "timer.soup"
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !started(&house.ha_calls.lock().unwrap()) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let calls = house.ha_calls.lock().unwrap().clone();
    assert!(started(&calls), "Home Assistant got: {calls:?}");
    let t = texts(&house.scene(&board, "board").await, "timers");
    assert_eq!(
        t.to_lowercase().matches("soup").count(),
        1,
        "no Den Dash soup: {t}"
    );

    // The command center: every intent there is, with well-formed parameters, is refused, and
    // nothing reaches a service or waits for an adult.
    let calls_before = house.ha_calls.lock().unwrap().len();
    let proposals_before = house.state.store.waiting_proposals().unwrap().len();
    let intents = den_dash::intent::all();
    assert!(intents.len() > 20, "{} intents", intents.len());
    for i in &intents {
        let params: serde_json::Map<String, Value> = i
            .params
            .iter()
            .map(|(p, kind)| {
                let v = match kind.as_str() {
                    "integer" => json!(5),
                    "number" => json!(5),
                    "bool" | "boolean" => json!(true),
                    _ => json!("x"),
                };
                (p.clone(), v)
            })
            .collect();
        let r = house.act(&center, &i.name, Value::Object(params)).await;
        assert_eq!(
            r.status,
            StatusCode::FORBIDDEN,
            "{} from the command center: {}",
            i.name,
            r.body
        );
        assert_eq!(r.json()["status"], "denied", "{}: {}", i.name, r.body);
    }
    assert_eq!(house.ha_calls.lock().unwrap().len(), calls_before);
    assert_eq!(
        house.state.store.waiting_proposals().unwrap().len(),
        proposals_before,
        "the command center proposed nothing"
    );
    // Every event in the log, not a window of the latest.
    let events = house.state.store.recent_events(u32::MAX).unwrap();
    let from_center = |action: &str| {
        events
            .iter()
            .filter(|e| e.actor == format!("display:{}", center.display) && e.action == action)
            .count()
    };
    assert_eq!(from_center("intent.denied"), intents.len());
    assert_eq!(from_center("intent.executed"), 0);
    // A provider call that failed would log intent.failed; only Home Assistant records its calls.
    assert_eq!(from_center("intent.failed"), 0);

    // And the day board still works after all that.
    let r = house
        .act(&board, "timers.pause", json!({ "timer": "timer.soup" }))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
}
