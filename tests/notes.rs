//! Notes Den Dash keeps (D53, ADR 0006): the sketch card and typed notes, through the router as a
//! paired screen, and the store's caps, retention, export and restore.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture::{self, Role, WhileLocked};
use den_dash::intent::{self, Actor};
use den_dash::store::notes::{MAX_SKETCH_BYTES, MAX_STROKES, SKETCH_FULL, Stroke};
use den_dash::store::{Store, StoreError};
use den_dash::web::{self, AppState};
use den_dash::{ops, samples};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PANEL: &str = "kitchen-panel";
const PIN: &str = "2468";
const PIP_PIN: &str = "1357";

struct Res {
    status: StatusCode,
    cookies: Vec<String>,
    body: String,
}

impl Res {
    fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.iter().find_map(|c| {
            let (k, v) = c.split(';').next()?.split_once('=')?;
            (k == name).then(|| v.to_string())
        })
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

async fn send(app: &Router, uri: &str, cookie: &str, kind: &str, body: Option<String>) -> Res {
    let r = if body.is_some() {
        Request::post(uri)
    } else {
        Request::get(uri)
    };
    let req = r
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, kind)
        .body(Body::from(body.unwrap_or_default()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        cookies,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn form(app: &Router, uri: &str, body: &str) -> Res {
    let kind = "application/x-www-form-urlencoded";
    send(
        app,
        uri,
        &format!("dd_admin={ADMIN}"),
        kind,
        Some(body.into()),
    )
    .await
}

struct Home {
    st: Arc<AppState>,
    router: Router,
    screen: String,
    scene: String,
}

impl Home {
    async fn new(locked: WhileLocked, see: &[Role]) -> Self {
        let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
        let panel = f.displays.iter_mut().find(|d| d.id == PANEL).unwrap();
        panel.audience.see = see.to_vec();
        panel.audience.act = see.iter().copied().filter(|r| *r != Role::Guest).collect();
        panel.safe_mode = true;
        panel.while_locked = locked;
        let scene = panel.scenes[0].id.clone();
        let card = |id: &str, kind: &str, x: u32| -> fixture::Card {
            serde_json::from_value(
                json!({ "id": id, "kind": kind, "x": x, "y": 0, "w": 2, "h": 2, "settings": {} }),
            )
            .unwrap()
        };
        panel.scenes[0].cards = vec![card("pad", "sketch", 0), card("notes", "notes", 2)];
        let store = Store::open_in_memory().unwrap();
        store.install_fixture(&f, "test").unwrap();
        store.add_admin_session(ADMIN, 3600).unwrap();
        let st = AppState::new(store, None);
        let app = web::router(st.clone());
        let pin = format!("/settings/displays/{PANEL}/pin");
        assert_eq!(
            form(&app, &pin, &format!("pin={PIN}")).await.status,
            StatusCode::OK
        );
        let pip = "/settings/household/people/pip/pin";
        form(&app, pip, &format!("pin={PIP_PIN}")).await;
        let uri = format!("/d/{PANEL}");
        let first = send(&app, &uri, "", "text/plain", None).await;
        let pairing = first.cookie("dd_pairing").unwrap();
        let code = pairing.split_once('.').unwrap().1;
        form(
            &app,
            &format!("/settings/displays/{PANEL}/pair"),
            &format!("code={code}"),
        )
        .await;
        let screen = send(
            &app,
            &uri,
            &format!("dd_pairing={pairing}"),
            "text/plain",
            None,
        )
        .await
        .cookie("dd_display")
        .unwrap();
        Home {
            st,
            router: app,
            screen,
            scene,
        }
    }

    async fn post(&self, path: &str, body: Value) -> Res {
        send(
            &self.router,
            &format!("/api/v0/displays/{PANEL}/{path}"),
            &format!("dd_display={}", self.screen),
            "application/json",
            Some(body.to_string()),
        )
        .await
    }

    async fn ask(&self, intent: &str, params: Value) -> Res {
        self.post("intents", json!({ "intent": intent, "params": params }))
            .await
    }

    async fn unlock(&self, body: Value) {
        let r = self.post("unlock", body).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    }

    async fn card(&self, id: &str) -> String {
        let r = send(
            &self.router,
            &format!("/api/v0/displays/{PANEL}/scenes/{}", self.scene),
            &format!("dd_display={}", self.screen),
            "text/plain",
            None,
        )
        .await;
        let v = r.json();
        v["cards"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["view"]
            .to_string()
    }

    fn log(&self) -> String {
        self.st.store.set_ledger_cursor(0).unwrap();
        self.st
            .store
            .ledger_events(10_000)
            .unwrap()
            .iter()
            .map(|e| format!("{} {} {:?}\n", e.action, e.subject, e.detail))
            .collect()
    }
}

const FAMILY: [Role; 2] = [Role::Adult, Role::Child];

fn stroke() -> Value {
    json!({ "c": 1, "w": 2, "p": [10, 20, 777, 888] })
}

#[tokio::test]
async fn a_finger_draws_clears_and_takes_the_clear_back() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let draw = || json!({ "sketch": "pad", "stroke": stroke() });
    let r = h.ask(intent_stroke(), draw()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(h.card("pad").await.contains("777"));

    let r = h
        .ask("notes.sketch_clear", json!({ "sketch": "pad" }))
        .await;
    let undo = r.json()["undo"].clone();
    assert_eq!(undo["intent"], "notes.sketch_undo", "{}", r.body);
    assert!(!h.card("pad").await.contains("777"));
    let r = h.ask("notes.sketch_undo", undo["params"].clone()).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(h.card("pad").await.contains("777"));

    // Too late once its 10 seconds are over.
    h.ask("notes.sketch_clear", json!({ "sketch": "pad" }))
        .await;
    let later = h.st.store.now().as_second() + 11;
    h.st.store
        .fix_clock(jiff::Timestamp::from_second(later).unwrap())
        .unwrap();
    let r = h.ask("notes.sketch_undo", json!({ "sketch": "pad" })).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    // The log says it was cleared, and nothing of what was drawn.
    let log = h.log();
    assert!(log.contains("intent.executed notes.sketch_clear"), "{log}");
    assert!(
        !log.contains("sketch_stroke") && !log.contains("777"),
        "{log}"
    );
}

fn intent_stroke() -> &'static str {
    den_dash::notes::STROKE
}

#[tokio::test]
async fn a_bad_stroke_or_another_card_is_refused() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    for bad in [
        json!({ "c": 6, "w": 0, "p": [1, 1] }),
        json!({ "c": 0, "w": 3, "p": [1, 1] }),
        json!({ "c": 0, "w": 0, "p": [1, 1001] }),
        json!({ "c": 0, "w": 0, "p": [1, -1] }),
        json!({ "c": 0, "w": 0, "p": [1, 1, 1] }),
        json!({ "c": 0, "w": 0, "p": [] }),
        json!({ "c": 0, "w": 0, "p": vec![1; 802] }),
        json!({ "c": 0, "w": 0, "p": [1, 1], "style": "red" }),
        json!({ "c": "red", "w": 0, "p": [1, 1] }),
    ] {
        let r = h
            .ask(intent_stroke(), json!({ "sketch": "pad", "stroke": bad }))
            .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{bad}: {}", r.body);
    }
    let r = h
        .ask(
            intent_stroke(),
            json!({ "sketch": "notes", "stroke": stroke() }),
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
}

#[tokio::test]
async fn safe_mode_with_nothing_until_the_pin_draws_nothing() {
    let h = Home::new(WhileLocked::Pin, &FAMILY).await;
    let draw = json!({ "sketch": "pad", "stroke": stroke() });
    let r = h.ask(intent_stroke(), draw.clone()).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(r.json()["unlock"], true);
    h.unlock(json!({ "pin": PIN })).await;
    assert_eq!(h.ask(intent_stroke(), draw).await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_note_is_written_by_someone_and_a_private_one_read_by_its_person() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let note = |to: &str, private: &str| json!({ "to": to, "text": "the kite is mended", "private": private });
    // Locked, even where everyday taps work: the pad first.
    let r = h.ask("notes.write", note("pip", "no")).await;
    assert_eq!(r.json()["unlock"], true, "{}", r.body);
    // With the display's PIN: from the display. A private one shows only who it is for.
    h.unlock(json!({ "pin": PIN })).await;
    let r = h.ask("notes.write", note("pip", "yes")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let c = h.card("notes").await;
    assert!(c.contains("A note for Pip") && !c.contains("kite"), "{c}");
    // Unlocked as Pip: the words.
    h.unlock(json!({ "pin": PIP_PIN, "person": "pip" })).await;
    assert!(h.card("notes").await.contains("Pip: the kite is mended"));
    // Pip writes one, as Pip; not to an agent, nor to nobody.
    let r = h.ask("notes.write", note("ada", "no")).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(h.st.store.open_notes().unwrap()[0].from, "person:pip");
    assert_ne!(
        h.ask("notes.write", note("", "no")).await.status,
        StatusCode::OK
    );
    assert_ne!(
        h.ask("notes.write", note("nobody", "no")).await.status,
        StatusCode::OK
    );
    let long = json!({ "to": "ada", "text": "a".repeat(281), "private": "no" });
    assert_ne!(h.ask("notes.write", long).await.status, StatusCode::OK);
    let log = h.log();
    assert!(log.contains("note.written"), "{log}");
    assert!(!log.contains("kite"), "never the words: {log}");
}

#[tokio::test]
async fn a_note_is_dismissed_by_its_person_its_writer_or_an_adult() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    let not_pips = s
        .write_note("juniper", "admin", "tea is ready", false, "admin")
        .unwrap();
    let pips = s
        .write_note("pip", "admin", "feed the cat", false, "admin")
        .unwrap();
    let by_pip = s
        .write_note("juniper", "person:pip", "thank you", false, "test")
        .unwrap();
    let id = |n: i64| json!({ "note": n.to_string() });
    assert_eq!(
        h.ask("notes.dismiss", id(pips)).await.json()["unlock"],
        true
    );
    h.unlock(json!({ "pin": PIP_PIN, "person": "pip" })).await;
    assert_eq!(
        h.ask("notes.dismiss", id(not_pips)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        h.ask("notes.dismiss", id(by_pip)).await.status,
        StatusCode::OK
    );
    let r = h.ask("notes.dismiss", id(pips)).await;
    assert_eq!(r.json()["undo"]["intent"], "notes.undismiss", "{}", r.body);
    assert_eq!(s.open_notes().unwrap().len(), 1);
    assert_eq!(
        h.ask("notes.undismiss", id(pips)).await.status,
        StatusCode::OK
    );
    assert_eq!(s.open_notes().unwrap().len(), 2);
    // The display's PIN is an adult's.
    h.unlock(json!({ "pin": PIN })).await;
    assert_eq!(
        h.ask("notes.dismiss", id(not_pips)).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn notes_stay_off_a_display_guests_see_until_an_adult_says() {
    let h = Home::new(
        WhileLocked::Everyday,
        &[Role::Adult, Role::Child, Role::Guest],
    )
    .await;
    let s = &h.st.store;
    let n = s
        .write_note("pip", "admin", "feed the cat", false, "admin")
        .unwrap();
    let c = h.card("notes").await;
    assert!(c.contains("Not shown on a display guests see"), "{c}");
    assert!(!c.contains("cat") && !c.contains("Pip"), "{c}");
    h.unlock(json!({ "pin": PIN })).await;
    let r = h
        .ask("notes.dismiss", json!({ "note": n.to_string() }))
        .await;
    assert_eq!(
        r.status,
        StatusCode::FORBIDDEN,
        "not one it shows: {}",
        r.body
    );
    let uri = format!("/settings/displays/{PANEL}/notes");
    assert_eq!(
        form(&h.router, &uri, "show_notes=on").await.status,
        StatusCode::OK
    );
    assert!(h.card("notes").await.contains("feed the cat"));
    form(&h.router, &uri, "show_notes=off").await;
    assert!(h.card("notes").await.contains("turned off"));
}

#[tokio::test]
async fn a_note_to_someone_a_display_does_not_show_to_is_not_on_it() {
    let h = Home::new(WhileLocked::Everyday, &[Role::Child]).await;
    let s = &h.st.store;
    s.write_note("ada", "admin", "about the present", false, "admin")
        .unwrap();
    s.write_note("pip", "admin", "feed the cat", false, "admin")
        .unwrap();
    let c = h.card("notes").await;
    assert!(c.contains("cat") && !c.contains("present"), "{c}");
}

#[tokio::test]
async fn an_agent_only_proposes_a_note_and_never_draws() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    let robot = s
        .people()
        .unwrap()
        .into_iter()
        .find(|p| p.role == "service")
        .unwrap()
        .id;
    s.set_grants(&format!("person:{robot}"), &["*".into()], "test")
        .unwrap();
    let actor = Actor::Service {
        person: robot.clone(),
        token: "t1".into(),
        for_person: None,
    };
    let reg = h.st.registry().unwrap();
    let ask = |name: &str, params: Value| {
        let r = intent::Request {
            actor: &actor,
            intent: name,
            binding: None,
            params: params.as_object().unwrap().clone(),
        };
        intent::request(s, &reg, h.st.executor.as_ref(), r).unwrap()
    };
    let o = ask("notes.write", json!({ "to": "pip", "text": "charge me" }));
    let intent::Outcome::Proposed { id, .. } = o else {
        panic!("{o:?}")
    };
    assert!(s.open_notes().unwrap().is_empty());
    intent::decide(s, &reg, h.st.executor.as_ref(), &Actor::Admin, &id, true).unwrap();
    // From the robot, not from the adult who said yes.
    assert_eq!(s.open_notes().unwrap()[0].from, format!("person:{robot}"));
    for (name, params) in [
        ("notes.sketch_clear", json!({ "sketch": "pad" })),
        ("notes.dismiss", json!({ "note": "1" })),
    ] {
        assert!(matches!(ask(name, params), intent::Outcome::Denied { .. }));
    }
}

#[tokio::test]
async fn settings_writes_and_dismisses_and_keeps_a_private_note_private() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let page = "/settings/notes";
    let r = form(&h.router, page, "to=pip&text=a+surprise&private=yes").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let admin = format!("dd_admin={ADMIN}");
    let p = send(&h.router, page, &admin, "text/plain", None).await.body;
    assert!(p.contains("Pip") && !p.contains("a surprise"), "{p}");
    let r = form(&h.router, page, "to=pip&text=").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let id = h.st.store.open_notes().unwrap()[0].id;
    form(&h.router, &format!("{page}/{id}/dismiss"), "").await;
    assert!(h.st.store.open_notes().unwrap().is_empty());
    // Signed out: nothing.
    let r = send(&h.router, page, "", "text/plain", None).await;
    assert_ne!(r.status, StatusCode::OK);
}

fn line(points: usize) -> Stroke {
    Stroke {
        c: 0,
        w: 0,
        p: vec![999; points * 2],
    }
}

#[tokio::test]
async fn a_sketch_holds_its_caps_and_goes_with_its_card() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    for _ in 0..MAX_STROKES {
        s.add_stroke(PANEL, "pad", &line(1)).unwrap();
    }
    let full =
        |r: Result<(), StoreError>| matches!(r, Err(StoreError::Invalid(e)) if e == SKETCH_FULL);
    assert!(full(s.add_stroke(PANEL, "pad", &line(1))));
    s.clear_sketch(PANEL, "pad").unwrap();
    let mut n = 0;
    while s.add_stroke(PANEL, "pad", &line(400)).is_ok() {
        n += 1;
    }
    let size = serde_json::to_string(&s.sketch(PANEL, "pad").unwrap())
        .unwrap()
        .len();
    assert!(n > 30 && n < 100 && size <= MAX_SKETCH_BYTES, "{n} {size}");
    // The card goes, and its sketch with it.
    s.set_scene_cards(PANEL, &h.scene, &[], "test").unwrap();
    assert!(s.sketch(PANEL, "pad").unwrap().is_empty());
}

#[test]
fn notes_go_after_two_weeks_and_with_their_person() {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let day = |n: i64| jiff::Timestamp::from_second(1_900_000_000 + n * 86_400).unwrap();
    s.fix_clock(day(0)).unwrap();
    let id = s
        .write_note("pip", "admin", "feed the cat", false, "admin")
        .unwrap();
    s.fix_clock(day(13)).unwrap();
    s.tidy_notes().unwrap();
    assert_eq!(s.open_notes().unwrap().len(), 1);
    s.fix_clock(day(14)).unwrap();
    s.tidy_notes().unwrap();
    assert!(s.open_notes().unwrap().is_empty());
    assert!(s.note(id).unwrap().is_some(), "kept one more day");
    s.fix_clock(day(15)).unwrap();
    s.tidy_notes().unwrap();
    assert!(s.note(id).unwrap().is_none());
    let events = s.recent_events(50).unwrap();
    assert!(events.iter().any(|e| e.action == "note.expired"));

    s.write_note("pip", "admin", "feed the cat", false, "admin")
        .unwrap();
    s.remove_person("pip", "admin").unwrap();
    assert!(s.open_notes().unwrap().is_empty());
}

/// An export carries what is current, and a restore checks each row as a live write is checked.
#[test]
fn an_export_carries_notes_and_a_restore_drops_what_fails_its_checks() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    let mut f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    let panel = f.displays.iter_mut().find(|d| d.id == PANEL).unwrap();
    panel.scenes[0].cards = ["pad", "wall"]
        .iter()
        .zip([0, 2])
        .map(|(id, x)| {
            serde_json::from_value(
                json!({ "id": id, "kind": "sketch", "x": x, "y": 0, "w": 2, "h": 2, "settings": {} }),
            )
            .unwrap()
        })
        .collect();
    {
        let s = Store::open(&db).unwrap();
        s.install_fixture(&f, "test").unwrap();
        s.add_stroke(PANEL, "pad", &line(3)).unwrap();
        s.add_stroke(PANEL, "wall", &line(3)).unwrap();
        s.write_note("pip", "admin", "feed the cat", false, "admin")
            .unwrap();
        s.write_note("ada", "admin", "will be too long", false, "admin")
            .unwrap();
        let gone = s
            .write_note("ada", "admin", "already read", false, "admin")
            .unwrap();
        s.dismiss_note(gone, None, "admin").unwrap();
    }
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute(
        "UPDATE sketches SET strokes = '[{\"c\":99,\"w\":0,\"p\":[1,1]}]' WHERE card = 'wall'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE notes SET text = ?1 WHERE text = 'will be too long'",
        ["x".repeat(400)],
    )
    .unwrap();
    drop(c);
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("den.export");
    ops::export(from.path(), &file).unwrap();

    let read = out.path().join("readable");
    den_dash::readable::write(&file, &read).unwrap();
    let notes = std::fs::read_to_string(read.join("notes.md")).unwrap();
    assert!(notes.contains("feed the cat") && !notes.contains("already read"));
    let svg = std::fs::read_to_string(read.join(format!("sketch-1-{PANEL}-pad.svg"))).unwrap();
    assert!(svg.contains("999,999"), "{svg}");

    let to = tempfile::tempdir().unwrap();
    let r = ops::restore(&file, to.path()).unwrap();
    assert_eq!((r.dropped_sketches, r.dropped_notes), (1, 1));
    let s = Store::open(&den_dash::store::prepare_data_dir(to.path()).unwrap()).unwrap();
    assert_eq!(s.sketch(PANEL, "pad").unwrap(), vec![line(3)]);
    assert!(s.sketch(PANEL, "wall").unwrap().is_empty());
    assert_eq!(s.open_notes().unwrap().len(), 1);
}
