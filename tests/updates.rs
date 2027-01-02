//! Automatic updates, the web app's side (D66, ADR 0009): the busy file, Settings -> Updates (the
//! updater's settings and request files, its state, the notify target), the banner, and each of
//! the updater's lines forwarded once.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability, Data};
use den_dash::integration_host::Integrations;
use den_dash::intent::{Actor, Executor, Intent, Outcome};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::store::updates::NotifyTarget;
use den_dash::updates::{Paths, busy, forward};
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PAGE: &str = "/settings/updates";
const LINE: &str = "Den Dash updated to v0.1.0-beta.34 (from v0.1.0-beta.33)";

type Sent = Vec<(String, Option<String>, Map<String, Value>)>;

/// Home Assistant, as far as the intent path sees it: what it is asked, and whether it fails.
#[derive(Clone, Default)]
struct Hub {
    sent: Arc<Mutex<Sent>>,
    fail: Arc<AtomicBool>,
}

impl Executor for Hub {
    fn execute(
        &self,
        _: &Registry,
        b: Option<&Binding>,
        i: &Intent,
        p: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.sent
            .lock()
            .unwrap()
            .push((i.name.clone(), b.map(|b| b.id.clone()), p.clone()));
        if self.fail.load(Ordering::SeqCst) {
            return Err("Home Assistant didn't answer".into());
        }
        Ok(json!({ "sent": 1 }))
    }
}

struct Home {
    st: Arc<AppState>,
    router: Router,
    hub: Hub,
    paths: Paths,
    ints: Arc<Integrations>,
    voice: Binding,
    _dir: tempfile::TempDir,
}

fn voice_binding() -> Binding {
    Binding {
        id: "ha-voice".into(),
        capability: Capability::Voice,
        provider: "home-assistant/hub".into(),
        label: "Home Assistant".into(),
        settings: Map::new(),
        is_default: true,
        secret_keys: Vec::new(),
    }
}

fn lists(ints: &Integrations, b: &Binding, notify: &[&str]) {
    let data = json!({ "satellites": [], "notify": notify });
    ints.accept_push(b, Data::parse(Capability::Voice, data).unwrap());
}

fn home_in(dir: tempfile::TempDir, store: Store) -> Home {
    store.add_admin_session(ADMIN, 3600).unwrap();
    let voice = voice_binding();
    store.save_binding(&voice, "test").unwrap();
    let ints = Arc::new(Integrations::inert());
    lists(&ints, &voice, &["mobile_app_pixel", "mobile_app_tablet"]);
    let hub = Hub::default();
    let st = AppState::with_integrations(store, None, None, Box::new(hub.clone()), ints.clone());
    let paths = Paths::under(dir.path());
    st.updates.set_paths(paths.clone());
    Home {
        router: web::router(st.clone()),
        st,
        hub,
        paths,
        ints,
        voice,
        _dir: dir,
    }
}

fn home() -> Home {
    home_in(
        tempfile::tempdir().unwrap(),
        Store::open_in_memory().unwrap(),
    )
}

fn line(n: u64, kind: &str, reason: Option<&str>, text: &str) -> Value {
    json!({ "n": n, "at": 1767312000 + n as i64, "kind": kind, "from": "0.1.0-beta.33",
            "to": "0.1.0-beta.34", "reason": reason, "text": text })
}

fn state(lines: Vec<Value>) -> Value {
    json!({
        "format": 1, "channel": "prerelease", "mode": "automatic", "settings_ok": true,
        "last_check": { "at": 1767312000, "ok": true, "result": "v0.1.0-beta.34 is available" },
        "available": { "version": "0.1.0-beta.34", "notes": "Faster photos.", "steps": null, "verified": true },
        "installed": { "version": "0.1.0-beta.33", "at": 1767300000 },
        "skipped": [], "phase": null, "last_result": "checked", "lines": lines,
    })
}

/// Write `state.json` as the updater does (a new file, so its modification time moves).
fn write_state(p: &Path, v: &Value) {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, v.to_string()).unwrap();
    std::fs::rename(&tmp, p).unwrap();
    // A modification time the last read can't have seen, even within the same tick.
    let t = std::fs::metadata(p).unwrap().modified().unwrap()
        + std::time::Duration::from_millis((v.to_string().len() as u64 % 997) + 1);
    std::fs::File::options()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

struct Res {
    status: StatusCode,
    body: String,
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

async fn get(app: &Router, uri: &str, cookie: &str) -> Res {
    send(
        app,
        Request::get(uri)
            .header(header::COOKIE, cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

async fn post(app: &Router, uri: &str, cookie: &str, body: &str) -> Res {
    send(
        app,
        Request::post(uri)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

fn admin() -> String {
    format!("dd_admin={ADMIN}")
}

// --- Settings -> Updates --------------------------------------------------------------------------

#[tokio::test]
async fn without_the_updater_the_page_says_so_and_how_to_set_it_up() {
    let h = home();
    let p = get(&h.router, PAGE, &admin()).await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(
        p.body.contains("The updater isn't set up on this machine"),
        "{}",
        p.body
    );
    assert!(p.body.contains("sudo den-dash-admin updates on"));
    assert!(!p.body.contains("Check now"));
    let r = post(&h.router, "/settings/updates/check", &admin(), "").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(!h.paths.request.exists());
    // Settings links to it.
    assert!(
        get(&h.router, "/settings", &admin())
            .await
            .body
            .contains("href=\"/settings/updates\"")
    );
}

#[tokio::test]
async fn the_page_shows_the_updater_s_state_and_writes_exactly_its_two_files() {
    let h = home();
    let mut s = state(vec![]);
    s["skipped"] = json!([{ "version": "0.1.0-beta.32", "reason": "self_test_failed", "text": "its updater failed its self-test" }]);
    write_state(&h.paths.state, &s);
    let p = get(&h.router, PAGE, &admin()).await;
    for want in [
        "v0.1.0-beta.33",
        "v0.1.0-beta.34 is available",
        "Available: v0.1.0-beta.34",
        "Faster photos.",
        "v0.1.0-beta.32: its updater failed its self-test",
        "Check now",
        "Install now",
        "<option value=\"automatic\" selected>",
    ] {
        assert!(p.body.contains(want), "{want}: {}", p.body);
    }

    // The settings file: exactly the updater's format.
    let r = post(
        &h.router,
        PAGE,
        &admin(),
        "channel=stable&mode=notify&notify=",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        std::fs::read_to_string(&h.paths.settings).unwrap(),
        r#"{"channel":"stable","mode":"notify"}"#
    );
    assert!(
        get(&h.router, PAGE, &admin())
            .await
            .body
            .contains("<option value=\"notify\" selected>")
    );
    for bad in [
        "channel=nightly&mode=off",
        "channel=stable&mode=sometimes",
        "channel=stable",
    ] {
        let r = post(&h.router, PAGE, &admin(), bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(
        std::fs::read_to_string(&h.paths.settings).unwrap(),
        r#"{"channel":"stable","mode":"notify"}"#,
        "a bad form writes nothing"
    );

    // Check now and Install now: the request file, one word.
    let r = post(&h.router, "/settings/updates/check", &admin(), "").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        r.body
            .contains("Asked; the updater runs within a few seconds")
    );
    assert_eq!(std::fs::read(&h.paths.request).unwrap(), b"check");
    post(&h.router, "/settings/updates/install", &admin(), "").await;
    assert_eq!(std::fs::read(&h.paths.request).unwrap(), b"install");

    let changed = h.st.store.events_of("update.settings_changed").unwrap();
    assert_eq!(changed.len(), 1);
    assert_eq!(
        changed[0].1,
        json!({ "channel": "stable", "mode": "notify" })
    );
    let asked: Vec<Value> =
        h.st.store
            .events_of("update.requested")
            .unwrap()
            .into_iter()
            .map(|e| e.1)
            .collect();
    assert_eq!(
        asked,
        [
            json!({ "request": "check" }),
            json!({ "request": "install" })
        ]
    );
}

#[tokio::test]
async fn only_the_admin_from_this_install_s_own_pages_writes_them() {
    let h = home();
    write_state(&h.paths.state, &state(vec![]));
    assert_eq!(get(&h.router, PAGE, "").await.status, StatusCode::SEE_OTHER);
    for (uri, body) in [
        (PAGE, "channel=stable&mode=off"),
        ("/settings/updates/check", ""),
        ("/settings/updates/install", ""),
    ] {
        assert_eq!(
            post(&h.router, uri, "", body).await.status,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
        let cross = send(
            &h.router,
            Request::post(uri)
                .header(header::COOKIE, admin())
                .header(header::HOST, "den.example")
                .header(header::ORIGIN, "https://elsewhere.example")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
        assert_eq!(
            cross.status,
            StatusCode::FORBIDDEN,
            "{uri} from another site"
        );
    }
    assert!(!h.paths.settings.exists() && !h.paths.request.exists());
}

/// ADR 0009 (amended): a version that failed here is not offered again. No Install now, and a request
/// is refused, with or without the old "anyway" field; a newer release, or the installer by hand, is
/// the way past it.
#[tokio::test]
async fn a_version_that_failed_here_is_not_offered_again() {
    let h = home();
    for reason in [
        "no_answer",
        "migration_failed",
        "self_test_failed",
        "wont_start",
    ] {
        let mut s = state(vec![]);
        s["skipped"] =
            json!([{ "version": "0.1.0-beta.34", "reason": reason, "text": "failed here" }]);
        write_state(&h.paths.state, &s);
        let p = get(&h.router, PAGE, &admin()).await;
        assert!(
            p.body.contains("isn&#39;t offered again"),
            "{reason}: {}",
            p.body
        );
        assert!(
            p.body.contains("the installer by hand"),
            "{reason}: {}",
            p.body
        );
        assert!(
            !p.body.contains("/settings/updates/install"),
            "{reason}: {}",
            p.body
        );
        assert!(!p.body.contains("anyway"), "{reason}: {}", p.body);
        for body in ["", "anyway=0.1.0-beta.34"] {
            let r = post(&h.router, "/settings/updates/install", &admin(), body).await;
            assert_eq!(
                r.status,
                StatusCode::BAD_REQUEST,
                "{reason} {body}: {}",
                r.body
            );
            assert!(!h.paths.request.exists(), "{reason} {body}: nothing asked");
        }
    }
}

/// A release held because it needs a newer updater: root refuses it even when asked, so the page
/// offers no Install now and refuses the request. A release held for its steps is still offered.
#[tokio::test]
async fn a_release_for_a_newer_updater_is_not_offered_and_one_with_steps_is() {
    let h = home();
    let mut s = state(vec![]);
    s["available"]["held"] = json!("updater_too_old");
    write_state(&h.paths.state, &s);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body
            .contains("v0.1.0-beta.34 needs a newer updater: update by hand with the installer"),
        "{}",
        p.body
    );
    assert!(!p.body.contains("/settings/updates/install"), "{}", p.body);
    let r = post(&h.router, "/settings/updates/install", &admin(), "").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(!h.paths.request.exists());
    // Held for its steps: an adult pressing Install now has read them.
    s["available"]["held"] = json!("steps");
    s["available"]["steps"] = json!("Run kiosk-setup.sh again.");
    write_state(&h.paths.state, &s);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(p.body.contains("Run kiosk-setup.sh again."), "{}", p.body);
    assert!(p.body.contains("/settings/updates/install"), "{}", p.body);
    post(&h.router, "/settings/updates/install", &admin(), "").await;
    assert_eq!(std::fs::read(&h.paths.request).unwrap(), b"install");
}

/// ADR 0009 (as #283 tightened it): a release whose provenance can't be checked is never installed
/// from this page, with no form and a refusal if asked anyway.
#[tokio::test]
async fn install_now_is_never_offered_nor_accepted_for_a_release_that_can_t_be_checked() {
    let h = home();
    let mut s = state(vec![]);
    s["available"]["verified"] = false.into();
    write_state(&h.paths.state, &s);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(p.body.contains("can&#39;t be checked here"), "{}", p.body);
    assert!(
        p.body.contains("update by hand with the installer"),
        "{}",
        p.body
    );
    assert!(!p.body.contains("/settings/updates/install"), "{}", p.body);
    for body in ["", "anyway=0.1.0-beta.34"] {
        let r = post(&h.router, "/settings/updates/install", &admin(), body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
        assert!(!h.paths.request.exists(), "{body}: nothing asked");
    }
    // Skipped for a failure here, but unverified: still never.
    s["skipped"] = json!([{ "version": "0.1.0-beta.34", "reason": "no_answer", "text": "didn't answer within 60 s" }]);
    write_state(&h.paths.state, &s);
    let r = post(
        &h.router,
        "/settings/updates/install",
        &admin(),
        "anyway=0.1.0-beta.34",
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(!h.paths.request.exists());
}

/// A version skipped as tampered (its provenance, or its checksum twice) or for a code this build
/// doesn't know is never offered, not even "anyway".
#[tokio::test]
async fn a_version_skipped_as_tampered_is_never_offered_even_anyway() {
    let h = home();
    for (reason, text) in [
        ("provenance_failed", "its provenance didn't check out"),
        (
            "checksum_twice",
            "its download didn't match its checksum twice",
        ),
        ("from_a_newer_updater", "something new"),
    ] {
        let mut s = state(vec![]);
        s["skipped"] = json!([{ "version": "0.1.0-beta.34", "reason": reason, "text": text }]);
        write_state(&h.paths.state, &s);
        let p = get(&h.router, PAGE, &admin()).await;
        assert!(
            p.body.contains("isn&#39;t offered again"),
            "{reason}: {}",
            p.body
        );
        assert!(
            !p.body.contains("/settings/updates/install"),
            "{reason}: {}",
            p.body
        );
        for body in ["", "anyway=0.1.0-beta.34"] {
            let r = post(&h.router, "/settings/updates/install", &admin(), body).await;
            assert_eq!(
                r.status,
                StatusCode::BAD_REQUEST,
                "{reason} {body}: {}",
                r.body
            );
            assert!(!r.body.contains("install it anyway?"), "{reason}");
            assert!(!h.paths.request.exists(), "{reason} {body}: nothing asked");
        }
    }
}

#[tokio::test]
async fn a_newer_updater_or_an_unreadable_state_is_said_and_not_acted_on() {
    let h = home();
    let mut s = state(vec![]);
    s["format"] = 2.into();
    write_state(&h.paths.state, &s);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body.contains("The updater is newer than this page"),
        "{}",
        p.body
    );
    std::fs::write(&h.paths.state, "{").unwrap();
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body.contains("The updater's state can't be read"),
        "{}",
        p.body
    );
    let mut off = state(vec![]);
    off["settings_ok"] = false.into();
    off["mode"] = "off".into();
    write_state(&h.paths.state, &off);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body.contains("off (couldn't read the settings)"),
        "{}",
        p.body
    );
}

// --- The notify target and update.notify (ruling n3) -------------------------------------------

#[tokio::test]
async fn the_notify_target_is_one_of_home_assistant_s_notify_services_or_nobody() {
    let h = home();
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body.contains("notify.mobile_app_pixel") && p.body.contains("notify.mobile_app_tablet"),
        "{}",
        p.body
    );
    let r = post(
        &h.router,
        PAGE,
        &admin(),
        "notify=ha-voice%7Cnotify.mobile_app_pixel",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        h.st.store.update_notify_target().unwrap(),
        Some(NotifyTarget {
            binding: "ha-voice".into(),
            service: "notify.mobile_app_pixel".into()
        })
    );
    assert!(
        !h.paths.settings.exists(),
        "no updater: its settings aren't written"
    );
    for bad in [
        "notify=ha-voice%7Cnotify.mobile_app_phone",
        "notify=ha-voice%7Clight.turn_on",
        "notify=ha-voice%7Cnotify.send_message",
        "notify=other%7Cnotify.mobile_app_pixel",
        "notify=notify.mobile_app_pixel",
    ] {
        assert_eq!(
            post(&h.router, PAGE, &admin(), bad).await.status,
            StatusCode::BAD_REQUEST,
            "{bad}"
        );
    }
    // Home Assistant stops listing it: it is kept, and said, until changed.
    lists(&h.ints, &h.voice, &["mobile_app_tablet"]);
    let p = get(&h.router, PAGE, &admin()).await;
    assert!(
        p.body
            .contains("notify.mobile_app_pixel (Home Assistant doesn't list it now)"),
        "{}",
        p.body
    );
    let r = post(&h.router, PAGE, &admin(), "notify=").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(h.st.store.update_notify_target().unwrap(), None);
    assert_eq!(
        h.st.store.events_of("update.notify_target").unwrap().len(),
        2
    );
}

fn notify(h: &Home, line: &str) -> Result<(), String> {
    let reg = h.st.registry().unwrap();
    den_dash::intent::update_notify(&h.st.store, &reg, h.st.executor.as_ref(), &h.ints, line)
        .unwrap()
}

fn target(h: &Home, binding: &str, service: &str) {
    h.st.store
        .set_update_notify_target(
            Some(&NotifyTarget {
                binding: binding.into(),
                service: service.into(),
            }),
            "admin",
        )
        .unwrap();
}

#[test]
fn update_notify_calls_only_the_stored_notify_service_that_home_assistant_lists_now() {
    let h = home();
    assert!(notify(&h, LINE).is_err(), "no target");
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    assert_eq!(notify(&h, LINE), Ok(()));
    let sent = h.hub.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "update.notify");
    assert_eq!(sent[0].1.as_deref(), Some("ha-voice"));
    assert_eq!(
        Value::Object(sent[0].2.clone()),
        json!({ "service": "mobile_app_pixel", "message": LINE })
    );

    // Not the notify domain, or not a plain notify service: refused, nothing sent.
    for service in [
        "light.turn_on",
        "notify.send_message",
        "notify.a.b",
        "notify.",
        "notify.Pixel",
        "mobile_app_pixel",
    ] {
        target(&h, "ha-voice", service);
        assert!(notify(&h, LINE).is_err(), "{service}");
    }
    // A target Home Assistant doesn't list now.
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    lists(&h.ints, &h.voice, &["mobile_app_tablet"]);
    assert!(notify(&h, LINE).unwrap_err().contains("doesn't list"));
    lists(&h.ints, &h.voice, &["mobile_app_pixel"]);
    // A target whose binding changed since it was stored: another provider, or gone.
    let mut other = h.voice.clone();
    other.provider = "music-assistant/server".into();
    h.st.store.save_binding(&other, "test").unwrap();
    assert!(notify(&h, LINE).is_err(), "not Home Assistant any more");
    h.st.store.save_binding(&h.voice, "test").unwrap();
    // Another pack's Voice satellites binding, whose data lists the same name: only Home
    // Assistant's is ever asked.
    let mut elsewhere = h.voice.clone();
    elsewhere.id = "other-voice".into();
    elsewhere.provider = "other-pack/voice".into();
    h.st.store.save_binding(&elsewhere, "test").unwrap();
    lists(&h.ints, &elsewhere, &["mobile_app_pixel"]);
    target(&h, "other-voice", "notify.mobile_app_pixel");
    assert!(notify(&h, LINE).is_err(), "not Home Assistant's binding");
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    h.st.store.delete_binding(&h.voice.id, "test").unwrap();
    assert!(notify(&h, LINE).is_err(), "the binding is gone");
    h.st.store.save_binding(&h.voice, "test").unwrap();
    // More than one line, or too long.
    assert!(notify(&h, "two\nlines").is_err());
    assert!(notify(&h, &"x".repeat(301)).is_err());
    assert_eq!(notify(&h, LINE), Ok(()));
    assert_eq!(
        h.hub.sent.lock().unwrap().len(),
        2,
        "only the two good sends went out"
    );
    let logged = h.st.store.events_of("update.notify").unwrap();
    assert_eq!(
        logged.len(),
        14,
        "every send with a target is logged, refused or not"
    );
    assert_eq!(logged.last().unwrap().1["sent"], true);
}

#[test]
fn no_agent_display_or_grant_can_name_update_notify() {
    assert!(den_dash::intent::find("update.notify").is_none());
    assert!(
        den_dash::intent::all()
            .iter()
            .all(|i| !i.name.starts_with("update."))
    );
    let h = home();
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    let reg = h.st.registry().unwrap();
    h.st.store
        .set_grants("role:adult", &["*".to_string()], "admin")
        .ok();
    let params = json!({ "service": "mobile_app_pixel", "message": LINE })
        .as_object()
        .cloned()
        .unwrap();
    for actor in [
        Actor::Admin,
        Actor::Display("hall-wall".into()),
        Actor::Person("someone".into()),
        Actor::Service {
            person: "agent".into(),
            token: "t".into(),
            for_person: None,
        },
    ] {
        let o = den_dash::intent::request_on(
            &h.st.store,
            &reg,
            h.st.executor.as_ref(),
            den_dash::intent::Request {
                actor: &actor,
                intent: "update.notify",
                binding: Some("ha-voice"),
                params: params.clone(),
            },
            None,
        )
        .unwrap();
        assert!(!matches!(o, Outcome::Executed { .. }), "{actor:?}: {o:?}");
    }
    assert!(h.hub.sent.lock().unwrap().is_empty());
}

// --- Forwarding the updater's lines once (ruling n2) ---------------------------------------------

#[test]
fn each_line_is_forwarded_once_as_an_event_a_banner_line_and_a_notification() {
    let h = home();
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    // A first start: the lines already there are old, and nothing is sent.
    write_state(
        &h.paths.state,
        &state(vec![
            line(1, "installed", None, "old one"),
            line(2, "held", Some("steps"), "old two"),
        ]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert!(d.forwarded.is_empty(), "{d:?}");
    assert_eq!(
        std::fs::read_to_string(&h.paths.forwarded).unwrap().trim(),
        "2"
    );
    assert!(h.hub.sent.lock().unwrap().is_empty());

    // New lines: each once.
    write_state(
        &h.paths.state,
        &state(vec![
            line(2, "held", Some("steps"), "old two"),
            line(3, "installed", None, LINE),
            line(
                4,
                "rolled_back",
                Some("self_test_failed"),
                "Den Dash v0.1.0-beta.34 didn't start; back on v0.1.0-beta.33",
            ),
            line(
                5,
                "failed",
                Some("a_code_from_a_newer_updater"),
                "something\u{7} new",
            ),
        ]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert_eq!(d.forwarded, [3, 4, 5]);
    assert_eq!(d.sent, [3, 4, 5]);
    assert_eq!(
        std::fs::read_to_string(&h.paths.forwarded).unwrap().trim(),
        "5"
    );
    let installed = h.st.store.events_of("update.installed").unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].0, "0.1.0-beta.34");
    assert_eq!(
        installed[0].1,
        json!({ "n": 3, "from": "0.1.0-beta.33", "to": "0.1.0-beta.34", "reason": null })
    );
    assert_eq!(
        h.st.store.events_of("update.rolled_back").unwrap()[0].1["reason"],
        "self_test_failed"
    );
    let failed = h.st.store.events_of("update.failed").unwrap();
    assert_eq!(
        failed[0].1["reason"], "other",
        "a code this build doesn't know"
    );
    assert!(
        !failed[0].1.to_string().contains("something"),
        "the event never carries the text"
    );
    let sent: Vec<Value> = h
        .hub
        .sent
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.2["message"].clone())
        .collect();
    assert_eq!(sent[0], LINE);
    assert_eq!(
        sent[2], "something new",
        "one line, without control characters"
    );
    let banner: Vec<u64> =
        h.st.store
            .update_banner()
            .unwrap()
            .iter()
            .map(|l| l.n)
            .collect();
    assert_eq!(banner, [3, 4, 5]);

    // Read again, or rewritten with nothing new: nothing repeats.
    assert!(forward::read_once(&h.st).unwrap().forwarded.is_empty());
    let mut same = state(vec![line(3, "installed", None, LINE)]);
    same["last_result"] = "checked again".into();
    write_state(&h.paths.state, &same);
    assert!(forward::read_once(&h.st).unwrap().forwarded.is_empty());
    assert_eq!(h.hub.sent.lock().unwrap().len(), 3);
}

#[test]
fn a_restart_or_a_restored_database_never_repeats_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let kept = dir.path().to_path_buf();
    let h = home_in(dir, Store::open_in_memory().unwrap());
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    std::fs::write(&h.paths.forwarded, "0\n").unwrap();
    write_state(
        &h.paths.state,
        &state(vec![line(1, "installed", None, LINE)]),
    );
    assert_eq!(forward::read_once(&h.st).unwrap().sent, [1]);
    let Home { _dir, .. } = h;
    // A new run on a fresh database (a restore brings back an older one): the file says line 1
    // went, so it isn't sent again.
    let h2 = home_in(_dir, Store::open_in_memory().unwrap());
    assert_eq!(h2.paths, Paths::under(&kept));
    target(&h2, "ha-voice", "notify.mobile_app_pixel");
    assert!(forward::read_once(&h2.st).unwrap().forwarded.is_empty());
    assert!(h2.hub.sent.lock().unwrap().is_empty());
    assert!(
        h2.st
            .store
            .events_of("update.installed")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn lines_written_after_a_first_start_without_the_updater_are_all_new() {
    let h = home();
    assert!(forward::read_once(&h.st).unwrap().forwarded.is_empty());
    assert_eq!(
        std::fs::read_to_string(&h.paths.forwarded).unwrap().trim(),
        "0"
    );
    write_state(
        &h.paths.state,
        &state(vec![line(1, "installed", None, LINE)]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert_eq!(d.forwarded, [1]);
    assert!(
        d.sent.is_empty(),
        "no target: nothing sent, the banner and the event have it"
    );
    assert_eq!(h.st.store.update_banner().unwrap().len(), 1);
}

#[test]
fn a_failed_send_is_tried_once_more_then_dropped() {
    let h = home();
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    std::fs::write(&h.paths.forwarded, "0\n").unwrap();
    h.hub.fail.store(true, Ordering::SeqCst);
    write_state(
        &h.paths.state,
        &state(vec![line(1, "installed", None, LINE)]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert_eq!(
        (d.forwarded.as_slice(), d.failed.as_slice()),
        (&[1][..], &[1][..])
    );
    let d = forward::read_once(&h.st).unwrap();
    assert_eq!(d.failed, [1], "tried once more");
    let d = forward::read_once(&h.st).unwrap();
    assert!(
        d.failed.is_empty() && d.sent.is_empty(),
        "then dropped: {d:?}"
    );
    assert_eq!(h.hub.sent.lock().unwrap().len(), 2);
    // A failure that clears: the second try sends it.
    write_state(
        &h.paths.state,
        &state(vec![line(2, "installed", None, LINE)]),
    );
    forward::read_once(&h.st).unwrap();
    h.hub.fail.store(false, Ordering::SeqCst);
    assert_eq!(forward::read_once(&h.st).unwrap().sent, [2]);
    assert_eq!(
        h.st.store.update_banner().unwrap().len(),
        2,
        "the banner has both anyway"
    );
}

#[test]
fn lines_numbered_below_the_last_forwarded_are_a_new_start_and_nothing_old_is_sent() {
    let h = home();
    target(&h, "ha-voice", "notify.mobile_app_pixel");
    std::fs::write(&h.paths.forwarded, "9\n").unwrap();
    // The updater's state started again: its lines are numbered 1 and 2, below 9.
    write_state(
        &h.paths.state,
        &state(vec![
            line(1, "installed", None, "one"),
            line(2, "held", Some("steps"), "two"),
        ]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert!(d.forwarded.is_empty(), "{d:?}");
    assert_eq!(
        std::fs::read_to_string(&h.paths.forwarded).unwrap().trim(),
        "2"
    );
    // Lines after them are new.
    write_state(
        &h.paths.state,
        &state(vec![
            line(2, "held", Some("steps"), "two"),
            line(3, "installed", None, LINE),
        ]),
    );
    let d = forward::read_once(&h.st).unwrap();
    assert_eq!(
        (d.forwarded.as_slice(), d.sent.as_slice()),
        (&[3][..], &[3][..])
    );
    // And an empty list after lines were forwarded is a new start too.
    write_state(&h.paths.state, &state(vec![]));
    forward::read_once(&h.st).unwrap();
    assert_eq!(
        std::fs::read_to_string(&h.paths.forwarded).unwrap().trim(),
        "0"
    );
    write_state(
        &h.paths.state,
        &state(vec![line(1, "installed", None, LINE)]),
    );
    assert_eq!(forward::read_once(&h.st).unwrap().sent, [1]);
    assert_eq!(h.hub.sent.lock().unwrap().len(), 2);
}

#[test]
fn a_newer_updater_s_lines_are_not_forwarded() {
    let h = home();
    std::fs::write(&h.paths.forwarded, "0\n").unwrap();
    let mut s = state(vec![line(1, "installed", None, LINE)]);
    s["format"] = 2.into();
    write_state(&h.paths.state, &s);
    assert!(forward::read_once(&h.st).unwrap().forwarded.is_empty());
    assert!(h.st.store.update_banner().unwrap().is_empty());
}

#[tokio::test]
async fn the_banner_shows_at_the_top_of_settings_until_an_admin_dismisses_it() {
    let h = home();
    std::fs::write(&h.paths.forwarded, "0\n").unwrap();
    write_state(
        &h.paths.state,
        &state(vec![line(1, "installed", None, LINE)]),
    );
    forward::read_once(&h.st).unwrap();
    let p = get(&h.router, "/settings", &admin()).await;
    let at = p.body.find(LINE).expect("the line is on Settings");
    assert!(at < p.body.find("<h1>Settings</h1>").unwrap(), "at the top");
    assert_eq!(
        post(&h.router, "/settings/updates/dismiss", "", "")
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let r = post(&h.router, "/settings/updates/dismiss", &admin(), "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(
        !get(&h.router, "/settings", &admin())
            .await
            .body
            .contains(LINE)
    );
    assert_eq!(
        h.st.store
            .events_of("update.banner_dismissed")
            .unwrap()
            .len(),
        1
    );
}

// --- The busy file ------------------------------------------------------------------------------

#[test]
fn the_busy_file_lists_a_running_sprint_a_running_timer_and_an_open_voice_turn() {
    let h = home();
    let st = &h.st;
    assert!(busy::now(st).unwrap().is_empty());
    let now = st.store.now().as_second();
    let t = st.store.start_timer("Pasta", 600, now, "test").unwrap();
    assert_eq!(busy::now(st).unwrap(), ["timer"]);
    st.store.pause_timer(&t.id, now).unwrap();
    assert!(
        busy::now(st).unwrap().is_empty(),
        "a paused timer interrupts nothing"
    );
    st.store.resume_timer(&t.id, now).unwrap();
    st.store.start_sprint(15, 3, None, "test").unwrap();
    let turn = st.updates.voice_turn();
    assert_eq!(busy::now(st).unwrap(), ["sprint", "timer", "voice"]);
    drop(turn);
    st.store.cancel_timer(&t.id).unwrap();
    assert_eq!(busy::now(st).unwrap(), ["sprint"]);
}
