//! Practice (D55, ADR 0008): through the router as a paired screen unlocked as a person, the boxes and a
//! day's caps, who sees what, editing a deck, and an export and restore.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture::{self, Role, WhileLocked};
use den_dash::intent::{self, Actor};
use den_dash::store::Store;
use den_dash::store::practice::{NewDeck, read_lines};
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
        panel.scenes[0].cards = vec![card("practice", "practice", 0)];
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

/// The store's clock, `days` after the start and `secs` into that day's practice.
fn at(s: &Store, days: i64, secs: i64) {
    let t = "2026-12-05T18:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_second();
    let t = jiff::Timestamp::from_second(t + days * 86_400 + secs).unwrap();
    s.fix_clock(t).unwrap();
}

fn deck(lines: &str, per_day: i64, new_per_day: i64, people: Option<&[&str]>) -> NewDeck {
    NewDeck {
        name: "Nines".into(),
        people: people.map(|p| p.iter().map(|p| p.to_string()).collect()),
        per_day,
        new_per_day,
        items: read_lines(lines).unwrap(),
    }
}

const NINES: &str = "9 x 2 = 18 | Times tables\n9 x 3 = 27\n\n9 x 4 = 36\nLook before you leap";

impl Home {
    fn left(&self, who: &str) -> Vec<i64> {
        let d = &self.st.store.decks().unwrap()[0];
        let today = den_dash::chores::today_here(&self.st.store).unwrap();
        self.st.store.practice_day(d, who, today).unwrap().left
    }
    async fn say(&self, item: i64, knew: &str) -> Res {
        let p = json!({ "deck": "1", "item": item.to_string(), "knew": knew });
        self.ask("practice.review", p).await
    }
}

#[test]
fn a_deck_is_written_as_lines() {
    let c = read_lines(NINES).unwrap();
    assert_eq!(c.len(), 4);
    assert_eq!(c[0].prompt.as_deref(), Some("9 x 2"));
    assert_eq!(
        (c[0].text.as_str(), c[0].source.as_deref()),
        ("18", Some("Times tables"))
    );
    assert_eq!(
        (c[3].prompt.as_deref(), c[3].text.as_str()),
        (None, "Look before you leap")
    );
    assert!(read_lines("\n \n").is_err());
    assert!(
        read_lines(&"x".repeat(501))
            .unwrap_err()
            .starts_with("line 1")
    );
}

#[tokio::test]
async fn only_the_person_unlocked_sees_and_answers() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    at(s, 0, 0);
    s.add_deck(&deck(NINES, 5, 2, Some(&["pip"])), "test")
        .unwrap();

    // Locked, or unlocked with the display's PIN: no name, no words, no count.
    for unlock in [None, Some(json!({ "pin": PIN }))] {
        if let Some(u) = unlock {
            h.unlock(u).await;
        }
        let c = h.card("practice").await;
        assert!(c.contains("Unlock as yourself"), "{c}");
        assert!(
            !c.contains("Nines") && !c.contains("9 x") && !c.contains("today"),
            "{c}"
        );
        assert_eq!(h.say(1, "yes").await.status, StatusCode::FORBIDDEN);
    }
    h.unlock(json!({ "pin": PIP_PIN, "person": "pip" })).await;
    let c = h.card("practice").await;
    assert!(
        c.contains("9 x 2") && c.contains("Nines") && c.contains("0 of 2 today"),
        "{c}"
    );
    // Not one of today's, or not an answer.
    assert_eq!(h.say(3, "yes").await.status, StatusCode::FORBIDDEN);
    assert_eq!(h.say(1, "maybe").await.status, StatusCode::FORBIDDEN);
    let r = h.say(1, "yes").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["undo"]["intent"], "practice.undo");
    assert!(h.card("practice").await.contains("1 of 2 today"));
    // Twice in a day: no.
    assert_eq!(h.say(1, "yes").await.status, StatusCode::FORBIDDEN);

    // Undo, for ten seconds.
    let undo = || h.ask("practice.undo", json!({ "deck": "1", "item": "1" }));
    assert_eq!(undo().await.status, StatusCode::OK);
    assert_eq!(h.left("pip"), [1, 2]);
    h.say(1, "yes").await;
    at(s, 0, 11);
    assert_eq!(undo().await.status, StatusCode::FORBIDDEN);
    h.say(2, "no").await;
    let c = h.card("practice").await;
    assert!(c.contains("Done for today"), "{c}");

    // Not theirs.
    s.change_deck(1, &deck(NINES, 5, 2, Some(&["juniper"])), "test")
        .unwrap();
    let c = h.card("practice").await;
    assert!(
        c.contains("No deck is yours") && !c.contains("Nines"),
        "{c}"
    );

    // The log has numbers, never words.
    let log = h.log();
    assert!(log.contains("practice.review") && log.contains("practice.deck_added"));
    for word in ["Nines", "9 x 2", "leap", "Times tables"] {
        assert!(!log.contains(word), "{word}");
    }

    // An agent never, whatever it was granted.
    let reg = h.st.registry().unwrap();
    let robot = s
        .people()
        .unwrap()
        .into_iter()
        .find(|p| p.role == "service")
        .unwrap()
        .id;
    s.set_grants(&format!("person:{robot}"), &["*".to_string()], "test")
        .unwrap();
    let agent = Actor::Service {
        person: robot,
        token: "t".into(),
        for_person: Some("juniper".into()),
    };
    let r = intent::Request {
        actor: &agent,
        intent: "practice.review",
        binding: None,
        params: json!({ "deck": "1", "item": "1", "knew": "yes" })
            .as_object()
            .unwrap()
            .clone(),
    };
    let o = intent::request(s, &reg, h.st.executor.as_ref(), r).unwrap();
    assert!(matches!(o, intent::Outcome::Denied { .. }), "{o:?}");
}

#[tokio::test]
async fn an_item_comes_back_later_the_better_it_is_known() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    at(s, 0, 0);
    s.add_deck(&deck("a = b", 5, 1, None), "test").unwrap();
    let today = || den_dash::chores::today_here(s).unwrap();
    let say = |knew| s.review(1, 1, knew, "pip", PANEL, today()).unwrap();
    // Known each time: after 1, 2, 4, 8, 16 and again 16 days.
    let mut day = 0;
    for wait in [1, 2, 4, 8, 16, 16] {
        say(true);
        at(s, day + wait - 1, 0);
        assert!(h.left("pip").is_empty(), "too early: {wait}");
        day += wait;
        at(s, day, 0);
        assert_eq!(h.left("pip"), [1], "{wait}");
    }
    assert_eq!(
        s.progress(1, "pip", today()).unwrap().boxes,
        [0, 0, 0, 0, 1]
    );
    // Not known: tomorrow.
    say(false);
    at(s, day + 1, 0);
    assert_eq!(h.left("pip"), [1]);
    // Nobody else's changed.
    assert_eq!(s.progress(1, "juniper", today()).unwrap().boxes, [0; 5]);
}

#[tokio::test]
async fn a_day_holds_its_caps_and_days_away_dont_pile_up() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    at(s, 0, 0);
    let lines: String = (1..=12).map(|n| format!("q{n} = a{n}\n")).collect();
    s.add_deck(&deck(&lines, 3, 2, None), "test").unwrap();
    let say = |i, knew| {
        let today = den_dash::chores::today_here(s).unwrap();
        s.review(1, i, knew, "pip", PANEL, today).unwrap()
    };
    for d in 0..3 {
        at(s, d, 0);
        for i in h.left("pip") {
            say(i, i == 1);
        }
        assert!(h.left("pip").is_empty());
    }
    // A fortnight away: still three, the least known first, and no new one before them.
    at(s, 16, 0);
    let left = h.left("pip");
    assert_eq!(left.len(), 3);
    assert!(!left.contains(&1), "{left:?}");
}

#[tokio::test]
async fn an_edited_deck_keeps_what_is_known() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let s = &h.st.store;
    at(s, 0, 0);
    s.add_deck(
        &deck("one = 1\ntwo = 3\nthree = 3\nfour = 4", 5, 5, None),
        "test",
    )
    .unwrap();
    let today = den_dash::chores::today_here(s).unwrap();
    for i in 1..=4 {
        s.review(1, i, true, "pip", PANEL, today).unwrap();
    }
    // Moved, corrected, removed and added.
    s.change_deck(
        1,
        &deck("three = 3\ntwo = 2\none = 1\nfive = 5", 5, 5, None),
        "test",
    )
    .unwrap();
    let ids: Vec<i64> = s
        .deck(1)
        .unwrap()
        .unwrap()
        .items
        .iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids, [3, 2, 1, 5]);
    assert_eq!(s.progress(1, "pip", today).unwrap().boxes[0], 3);
    // The removed one's number is never another's.
    s.change_deck(1, &deck("one = 1", 5, 5, None), "test")
        .unwrap();
    s.change_deck(1, &deck("one = 1\nsix = 6", 5, 5, None), "test")
        .unwrap();
    assert_eq!(s.deck(1).unwrap().unwrap().items[1].id, 6);

    s.reset_practice(1, "pip", "test").unwrap();
    assert_eq!(s.progress(1, "pip", today).unwrap().boxes, [0; 5]);
    // Whoever leaves takes theirs along, and a deck that was only theirs is nobody's.
    s.change_deck(1, &deck("one = 1", 5, 5, Some(&["pip"])), "test")
        .unwrap();
    s.review(1, 1, true, "pip", PANEL, today).unwrap();
    s.remove_person("pip", "test").unwrap();
    assert_eq!(s.deck(1).unwrap().unwrap().people, Some(vec![]));
    assert_eq!(s.progress(1, "pip", today).unwrap().boxes, [0; 5]);
}

#[tokio::test]
async fn settings_adds_changes_and_removes_decks() {
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let page = "/settings/practice";
    let r = form(
        &h.router,
        "/settings/practice/copy",
        "deck=basic-cards%2Ftimes-tables",
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(h.st.store.decks().unwrap()[0].items.len(), 45);
    let body = "name=Poem&person=pip&person=juniper&per_day=5&new_per_day=1&items=Roses+are+red%0D%0AViolets+%3Cb%3E";
    let r = form(&h.router, page, body).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let d = h.st.store.deck(2).unwrap().unwrap();
    assert_eq!(d.people, Some(vec!["pip".into(), "juniper".into()]));
    assert_eq!(d.items.len(), 2);
    let admin = format!("dd_admin={ADMIN}");
    let p = send(&h.router, page, &admin, "text/plain", None).await.body;
    assert!(p.contains("Poem") && p.contains("Violets &lt;b&gt;"), "{p}");
    // Nobody chosen, no items, a cap out of range: refused, and what was typed stays.
    for bad in [
        "name=Mine&per_day=5&new_per_day=1&items=a",
        "name=Mine&everyone=yes&per_day=5&new_per_day=1&items=",
        "name=Mine&everyone=yes&per_day=99&new_per_day=1&items=a",
        "name=&everyone=yes&per_day=5&new_per_day=1&items=a",
    ] {
        let r = form(&h.router, page, bad).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(
        form(&h.router, "/settings/practice/2/remove", "")
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(h.st.store.decks().unwrap().len(), 1);
    // Signed out: nothing.
    let r = send(&h.router, page, "", "text/plain", None).await;
    assert_ne!(r.status, StatusCode::OK);
}

#[test]
fn an_export_carries_the_decks_and_a_restore_checks_them() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    {
        let s = Store::open(&db).unwrap();
        s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        for _ in 0..2 {
            s.add_deck(&deck(NINES, 5, 4, None), "test").unwrap();
        }
        let today = den_dash::chores::today_here(&s).unwrap();
        s.review(1, 1, true, "pip", PANEL, today).unwrap();
        s.review(1, 2, true, "pip", PANEL, today).unwrap();
    }
    // A box there isn't, and a deck that asks for too much.
    let c = rusqlite::Connection::open(&db).unwrap();
    c.execute("UPDATE practice_state SET box = 9 WHERE item = 2", [])
        .unwrap();
    c.execute("UPDATE practice_decks SET per_day = 999 WHERE id = 2", [])
        .unwrap();
    drop(c);
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("den.export");
    ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    let r = ops::restore(&file, to.path()).unwrap();
    assert_eq!(r.dropped_practice, 2);
    let s = Store::open(&den_dash::store::prepare_data_dir(to.path()).unwrap()).unwrap();
    assert_eq!(s.decks().unwrap().len(), 1);
    let today = den_dash::chores::today_here(&s).unwrap();
    assert_eq!(s.progress(1, "pip", today).unwrap().boxes, [1, 0, 0, 0, 0]);
    assert_eq!(s.progress(1, "pip", today).unwrap().reviews, 2);
}

#[tokio::test]
async fn settings_picks_what_the_house_does_in_a_sprint() {
    use den_dash::store::sprints::{House, Target};
    let h = Home::new(WhileLocked::Everyday, &FAMILY).await;
    let page = "/settings/sprint";
    let admin = format!("dd_admin={ADMIN}");
    // Behind the admin session, and nothing to pick from in a sample.
    let r = send(&h.router, page, "", "text/plain", None).await;
    assert_ne!(r.status, StatusCode::OK);
    let p = send(&h.router, page, &admin, "text/plain", None).await.body;
    assert!(p.contains("No speakers") && p.contains("No players") && p.contains("No scenes"));
    // Only what is offered, or chosen before, can be picked.
    let r = form(&h.router, page, "speaker=ears%7Cattic").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let t = |b: &str, id: &str, name: &str| Target {
        binding: b.into(),
        id: id.into(),
        name: name.into(),
    };
    let house = House {
        speakers: vec![t("ears", "den", "Den <b>")],
        start_scene: Some(t("lamps", "scene.bright", "Bright")),
        ..House::default()
    };
    h.st.store.set_sprint_house(&house, "test").unwrap();
    // What isn't there now stays on the page, and saving keeps it.
    let p = send(&h.router, page, &admin, "text/plain", None).await.body;
    assert!(p.contains("Den &lt;b&gt; (not there now)") && p.contains("Bright (not there now)"));
    let same = "speaker=ears%7Cden&start_scene=lamps%7Cscene.bright&end_scene=";
    let r = form(&h.router, page, same).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(h.st.store.sprint_house().unwrap(), house);
    // The speaker's binding is gone: trying it says so.
    let r = form(&h.router, "/settings/sprint/try", "").await;
    assert!(r.body.contains("bound any more"), "{}", r.body);
    let r = form(&h.router, page, "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert_eq!(h.st.store.sprint_house().unwrap(), House::default());
}
