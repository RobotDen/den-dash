//! A clean-up sprint (D54, ADR 0007): one at a time, on Den Dash's own chores, with a bonus proposed
//! for each chore done in it.

use den_dash::intent::{self, Actor, Outcome, Request};
use den_dash::store::Store;
use den_dash::store::chores::{Coins, NewChore, Repeats};
use den_dash::web::AppState;
use den_dash::{fixture, ledger, samples, sprint};
use serde_json::{Value, json};
use std::sync::Arc;

const PANEL: &str = "kitchen-panel";

fn home() -> Arc<AppState> {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    at(&s, 0);
    AppState::new(s, None)
}

/// The store's clock, `secs` into the test's sprint. From the real time on, as proposals expire by it.
fn at(s: &Store, secs: i64) {
    static START: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    let start = START.get_or_init(|| jiff::Timestamp::now().as_second());
    let t = jiff::Timestamp::from_second(start + secs).unwrap();
    s.fix_clock(t).unwrap();
}

fn ask(st: &AppState, actor: &Actor, name: &str, params: Value) -> Outcome {
    let reg = st.registry().unwrap();
    let r = Request {
        actor,
        intent: name,
        binding: None,
        params: params.as_object().unwrap().clone(),
    };
    intent::request(&st.store, &reg, st.executor.as_ref(), r).unwrap()
}

fn panel() -> Actor {
    Actor::Display(PANEL.into())
}

fn ok(o: Outcome) -> Value {
    match o {
        Outcome::Executed { result } => result,
        o => panic!("{o:?}"),
    }
}

fn failed(o: Outcome) -> String {
    match o {
        Outcome::Failed { error } => error,
        Outcome::Denied { reason } => reason,
        o => panic!("{o:?}"),
    }
}

/// The open chores of today, as `(id, text)`.
fn open(st: &AppState) -> Vec<(String, String)> {
    let today = den_dash::chores::today_here(&st.store).unwrap();
    let l = den_dash::chores::list(&st.store, today).unwrap();
    l.map(|l| {
        l["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["done"] != true)
            .map(|c| {
                (
                    c["id"].as_str().unwrap().into(),
                    c["text"].as_str().unwrap().into(),
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

fn chore(st: &AppState, name: &str, who: Option<&str>, coins: Option<i64>) {
    st.store
        .add_chore(
            &NewChore {
                id: None,
                name,
                repeats: Repeats::Daily,
                days: &[],
                by: None,
                assignee: who,
                turns: &[],
                coins: coins.map(|amount| Coins {
                    amount,
                    unit: "ledger/coins".into(),
                }),
                paused: false,
                since: den_dash::chores::today_here(&st.store).unwrap(),
            },
            "test",
        )
        .unwrap();
}

fn tick(st: &AppState, actor: &Actor, item: &str) {
    ok(ask(
        st,
        actor,
        "tasks.complete_item",
        json!({ "list": "chores", "item": item }),
    ));
}

/// The coins the ledger proposes: `(person, amount, memo)`, in order of the memo.
fn waiting(st: &AppState) -> Vec<(String, i64, String)> {
    ledger::scan(&st.store, &st.registry().unwrap(), &st.integrations).unwrap();
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let mut out: Vec<_> = st
        .store
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .map(|p| {
            (
                text(&p.params["person"]),
                p.params["amount"].as_i64().unwrap(),
                text(&p.params["memo"]),
            )
        })
        .collect();
    out.sort_by(|a, b| a.2.cmp(&b.2));
    out
}

#[test]
fn a_sprint_runs_once_at_a_time_and_ends_by_itself() {
    let st = home();
    let start = |m: Value| ask(&st, &panel(), sprint::START, json!({ "minutes": m }));
    // Nothing to do: nothing to start.
    if open(&st).is_empty() {
        assert!(failed(start(json!(10))).contains("no open chores"));
    }
    chore(&st, "Sweep the porch", Some("pip"), None);
    chore(&st, "Water the ferns", None, None);
    for bad in [json!(4), json!(61), json!(7.5), json!(-10), json!("ten")] {
        failed(start(bad));
    }
    ok(start(json!(10)));
    assert!(failed(start(json!(10))).contains("running already"));
    assert_eq!(sprint::for_rules(&st.store).unwrap(), (true, 600));

    let v = sprint::shown(&st.store).unwrap();
    assert_eq!(v["state"], "running");
    let names: Vec<&str> = v["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"Pip") && names.last() == Some(&"Anyone"),
        "{names:?}"
    );

    let sweep = open(&st).into_iter().find(|c| c.1 == "Sweep the porch");
    tick(&st, &panel(), &sweep.unwrap().0);
    let v = sprint::shown(&st.store).unwrap();
    assert_eq!(v["done"], 1);

    // Its time is up: over at once, shown a minute, whether or not the loop has noted it.
    at(&st.store, 600);
    assert_eq!(sprint::for_rules(&st.store).unwrap(), (true, 0));
    assert!(st.store.end_due_sprint().unwrap());
    assert!(!st.store.end_due_sprint().unwrap());
    let v = sprint::shown(&st.store).unwrap();
    assert_eq!(
        (&v["state"], &v["stopped"]),
        (&json!("ended"), &json!(false))
    );
    assert_eq!(
        v["people"].as_array().unwrap().len(),
        1,
        "who did something"
    );
    assert_eq!(v["people"][0]["did"], json!(["Sweep the porch"]));
    at(&st.store, 660);
    assert_eq!(sprint::for_rules(&st.store).unwrap(), (false, 0));
    assert_eq!(sprint::shown(&st.store).unwrap()["state"], "idle");

    // Another, stopped.
    ok(start(json!(5)));
    ok(ask(&st, &panel(), sprint::STOP, json!({})));
    assert_eq!(sprint::shown(&st.store).unwrap()["stopped"], true);
    assert!(failed(ask(&st, &panel(), sprint::STOP, json!({}))).contains("no sprint"));
}

#[test]
fn who_may_start_one() {
    let st = home();
    chore(&st, "Sweep the porch", Some("pip"), None);
    let m = json!({ "minutes": 10 });
    let person = |role: &str| {
        let people = st.store.people().unwrap();
        Actor::Person(people.into_iter().find(|p| p.role == role).unwrap().id)
    };
    ok(ask(&st, &person("child"), sprint::START, m.clone()));
    ok(ask(&st, &person("child"), sprint::STOP, json!({})));
    ok(ask(&st, &person("adult"), sprint::START, m.clone()));
    st.store.stop_sprint("test").unwrap();
    assert_eq!(
        failed(ask(&st, &person("guest"), sprint::START, m)),
        "not granted"
    );
}

#[test]
fn a_chore_done_in_a_sprint_proposes_its_coins_and_one_bonus() {
    let st = home();
    chore(&st, "Sweep the porch", Some("pip"), Some(5));
    chore(&st, "Water the ferns", Some("pip"), None);
    let id = |name: &str| open(&st).into_iter().find(|c| c.1 == name).unwrap().0;
    let (sweep, water) = (id("Sweep the porch"), id("Water the ferns"));
    let before = waiting(&st).len();
    ok(ask(&st, &panel(), sprint::START, json!({ "minutes": 10 })));

    tick(&st, &panel(), &sweep);
    let pip = |n: i64, m: &str| ("pip".to_string(), n, m.to_string());
    let both = [
        pip(5, "Chore: Sweep the porch"),
        pip(2, "Sprint: Sweep the porch"),
    ];
    assert_eq!(waiting(&st)[before..], both);

    // Undone: both go. Ticked again: both once more, not twice.
    let undo = || {
        let e = st
            .store
            .recent_completion("display:kitchen-panel", None, "chores", &sweep, 3600)
            .unwrap()
            .unwrap();
        ok(ask(
            &st,
            &panel(),
            "tasks.reopen_item",
            json!({ "list": "chores", "item": sweep }),
        ));
        st.store
            .undo_completion(e, "display:kitchen-panel")
            .unwrap();
    };
    undo();
    assert_eq!(waiting(&st).len(), before);
    assert_eq!(sprint::shown(&st.store).unwrap()["done"], 0);
    tick(&st, &panel(), &sweep);
    assert_eq!(waiting(&st)[before..], both);

    // After the end, no bonus; and this chore has no coins of its own.
    at(&st.store, 601);
    tick(&st, &panel(), &water);
    assert_eq!(waiting(&st)[before..], both);
}

#[test]
fn a_person_s_own_tick_is_theirs() {
    let st = home();
    chore(&st, "Sweep the porch", Some("pip"), None);
    ok(ask(&st, &panel(), sprint::START, json!({ "minutes": 10 })));
    let juniper = Actor::AtDisplay {
        display: PANEL.into(),
        person: "juniper".into(),
    };
    let item = open(&st).into_iter().find(|c| c.1 == "Sweep the porch");
    // Who may tick someone else's chore is the display's to say; the sprint counts who did.
    if let Outcome::Executed { .. } = ask(
        &st,
        &juniper,
        "tasks.complete_item",
        json!({ "list": "chores", "item": item.unwrap().0 }),
    ) {
        let v = sprint::shown(&st.store).unwrap();
        let did = v["people"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["count"] == 1);
        assert_eq!(did.unwrap()["name"], "Juniper");
        assert!(waiting(&st).iter().any(|w| w.0 == "juniper" && w.1 == 2));
    } else {
        panic!("juniper is a child, with tasks.complete_item");
    }
}

#[test]
fn a_restored_sprint_is_over() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    {
        let s = Store::open(&db).unwrap();
        s.start_sprint(60, 3, None, "test").unwrap();
    }
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("den.export");
    den_dash::ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    den_dash::ops::restore(&file, to.path()).unwrap();
    let s = Store::open(&den_dash::store::prepare_data_dir(to.path()).unwrap()).unwrap();
    assert!(s.running_sprint().unwrap().is_none());
    let last = s.last_sprint().unwrap().unwrap();
    assert_eq!(last.end_reason.as_deref(), Some("restored"));
    assert_eq!(sprint::for_rules(&s).unwrap(), (false, 0));
}
