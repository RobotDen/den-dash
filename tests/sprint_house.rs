//! What the house does in a clean-up sprint (D54, ADR 0007): what an adult picked on Settings → Sprint,
//! once at each moment, held to what whoever started the sprint may do then.

use den_dash::capability::{Binding, Capability};
use den_dash::fixture::{Role, ServiceKind};
use den_dash::intent::{self, Actor, Executor, Intent, Outcome, Request};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::store::chores::{NewChore, Repeats};
use den_dash::store::sprints::{House, Target};
use den_dash::{fixture, samples, sprint};
use serde_json::{Map, Value, json};
use std::sync::Mutex;

const PANEL: &str = "kitchen-panel";
const BEGIN: i64 = 1_800_000_000;

/// A house that notes what it is told, and can't do what `broken` names.
#[derive(Default)]
struct Told {
    all: Mutex<Vec<String>>,
    broken: Option<&'static str>,
}

impl Executor for Told {
    fn execute(
        &self,
        _: &Registry,
        b: Option<&Binding>,
        i: &Intent,
        p: &Map<String, Value>,
    ) -> Result<Value, String> {
        let b = b.map_or("", |b| b.id.as_str());
        let words: Vec<&str> = p.values().filter_map(Value::as_str).collect();
        let line = format!("{} {b} {}", i.name, words.join(" / "));
        self.all.lock().unwrap().push(line);
        match self.broken {
            Some(x) if x == i.name => Err("out of order".into()),
            _ => Ok(json!({})),
        }
    }
}

struct Home {
    store: Store,
    reg: Registry,
    told: Told,
}

impl Home {
    fn new() -> Self {
        let store = Store::open_in_memory().unwrap();
        store
            .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        for (id, capability, provider) in [
            ("ears", Capability::Voice, "home-assistant/hub"),
            ("music", Capability::MediaPlayer, "music-assistant/server"),
            ("lamps", Capability::Lights, "home-assistant/hub"),
        ] {
            let b = Binding {
                id: id.into(),
                capability,
                provider: provider.into(),
                label: id.into(),
                settings: Map::new(),
                is_default: false,
                secret_keys: Vec::new(),
            };
            store.save_binding(&b, "test").unwrap();
        }
        let h = Self {
            store,
            reg: Registry::builtin_only(),
            told: Told::default(),
        };
        h.at(0);
        h.store
            .add_chore(
                &NewChore {
                    id: None,
                    name: "Sweep the porch",
                    repeats: Repeats::Daily,
                    days: &[],
                    by: None,
                    assignee: None,
                    turns: &[],
                    coins: None,
                    paused: false,
                    since: den_dash::chores::today_here(&h.store).unwrap(),
                },
                "test",
            )
            .unwrap();
        h.store.set_sprint_house(&all(), "test").unwrap();
        h
    }

    fn at(&self, secs: i64) {
        let t = jiff::Timestamp::from_second(BEGIN + secs).unwrap();
        self.store.fix_clock(t).unwrap();
    }

    /// The loop's turn at `secs`: what the house was told in it.
    fn turn(&self, secs: i64) -> Vec<String> {
        self.at(secs);
        sprint::run_house(&self.store, &self.reg, &self.told).unwrap();
        std::mem::take(&mut *self.told.all.lock().unwrap())
    }

    fn ask(&self, actor: &Actor, name: &str, params: Value) -> Outcome {
        let r = Request {
            actor,
            intent: name,
            binding: None,
            params: params.as_object().unwrap().clone(),
        };
        intent::request(&self.store, &self.reg, &self.told, r).unwrap()
    }

    fn start(&self, actor: &Actor, minutes: i64) {
        let o = self.ask(actor, sprint::START, json!({ "minutes": minutes }));
        assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    }

    /// The log's `action` events: each one's subject and reason.
    fn logged(&self, action: &str) -> Vec<(String, String)> {
        let events = self.store.ledger_events(10_000).unwrap();
        events
            .into_iter()
            .filter(|e| e.action == action)
            .map(|e| {
                let why = e.detail["reason"].as_str().unwrap_or_default();
                (e.subject, why.to_string())
            })
            .collect()
    }
}

fn target(binding: &str, id: &str) -> Target {
    Target {
        binding: binding.into(),
        id: id.into(),
        name: id.into(),
    }
}

fn all() -> House {
    House {
        speakers: vec![target("ears", "den")],
        player: Some(target("music", "stereo")),
        item: Some(target("music", "library://playlist/7")),
        start_scene: Some(target("lamps", "scene.bright")),
        end_scene: Some(target("lamps", "scene.calm")),
    }
}

fn panel() -> Actor {
    Actor::Display(PANEL.into())
}

fn said(words: &str) -> String {
    format!("voice.announce ears {words} / den")
}

#[test]
fn the_house_marks_each_moment_once() {
    let h = Home::new();
    assert!(h.turn(0).is_empty(), "no sprint, nothing");
    h.start(&panel(), 10);
    h.told.all.lock().unwrap().clear();
    assert_eq!(
        h.turn(1),
        [
            "lights.activate_scene lamps scene.bright".to_string(),
            said("A 10 minute clean-up sprint starts now."),
            "media_player.play_item music library://playlist/7 / stereo".to_string(),
        ]
    );
    for quiet in [2, 30, 299] {
        assert!(h.turn(quiet).is_empty(), "{quiet}");
    }
    let five = said("Five minutes left in the clean-up sprint.");
    assert_eq!(h.turn(300), [five]);
    assert!(h.turn(301).is_empty());
    let one = said("One minute left in the clean-up sprint.");
    assert_eq!(h.turn(541), [one]);
    assert!(h.turn(599).is_empty());
    assert_eq!(
        h.turn(600),
        [
            "media_player.pause music stereo".to_string(),
            "lights.activate_scene lamps scene.calm".to_string(),
            said("Time's up. The clean-up sprint is done. Well done, everyone."),
        ]
    );
    assert!(h.turn(601).is_empty() && h.turn(700).is_empty());
    // As the board that started it, in the log.
    let events = h.store.recent_events(1000).unwrap();
    let mut scenes = events
        .iter()
        .filter(|e| e.subject == "lights.activate_scene");
    assert!(scenes.all(|e| e.actor == "display:kitchen-panel"));
}

#[test]
fn a_short_sprint_a_stop_and_a_server_that_was_down() {
    let h = Home::new();
    // Five minutes: the start says so already.
    h.start(&panel(), 5);
    assert_eq!(h.turn(1).len(), 3);
    assert!(h.turn(20).is_empty());
    h.ask(&panel(), sprint::STOP, json!({}));
    let end = h.turn(21);
    assert_eq!(end.last(), Some(&said("The clean-up sprint has stopped.")));
    // Down from the start until long after the end: nothing is said late.
    h.at(100);
    h.start(&panel(), 10);
    assert!(h.turn(100 + 600 + 60).is_empty());
    assert!(h.store.running_sprint().unwrap().is_none());
    // Down for a while in the middle: only the moment it is.
    h.start(&panel(), 10);
    assert!(h.turn(760 + 200).is_empty());
    assert_eq!(h.turn(760 + 550).len(), 1);
}

#[test]
fn nothing_picked_nothing_done() {
    let h = Home::new();
    h.store.set_sprint_house(&House::default(), "test").unwrap();
    h.start(&panel(), 10);
    for t in [1, 300, 540, 600] {
        assert!(h.turn(t).is_empty());
    }
}

#[test]
fn it_is_held_to_what_the_starter_may_do_at_that_moment() {
    let h = Home::new();
    let pip = Actor::Person("pip".into());
    // A child who may start sprints, but not switch lights.
    let role = |patterns: &[&str]| {
        let p: Vec<String> = patterns.iter().map(|s| s.to_string()).collect();
        h.store.set_grants("role:child", &p, "test").unwrap();
    };
    role(&[
        "chores.start_sprint",
        "chores.stop_sprint",
        "media_player.*",
    ]);
    h.start(&pip, 10);
    let done = h.turn(1);
    assert!(
        done.len() == 2 && !done.iter().any(|d| d.contains("lights")),
        "{done:?}"
    );
    let skipped = |s: &str, r: &str| (s.to_string(), r.to_string());
    assert_eq!(
        h.logged("sprint.effect_skipped"),
        [skipped("start-scene", "not granted")]
    );
    // The grant goes in the middle of it: the house does nothing more.
    role(&["media_player.*", "lights.*"]);
    assert!(h.turn(300).is_empty() && h.turn(600).is_empty());

    // What waits for an adult isn't proposed: the moment would have passed.
    let h = Home::new();
    h.store
        .set_intent_sensitivity("lights.activate_scene", Some(true), "test")
        .unwrap();
    h.start(&panel(), 10);
    assert_eq!(h.turn(1).len(), 2);
    assert!(h.store.waiting_proposals().unwrap().is_empty());
    assert_eq!(
        h.logged("sprint.effect_skipped"),
        [skipped("start-scene", "needs an adult")]
    );
}

#[test]
fn a_revoked_agent_s_sprint_goes_quiet() {
    let h = Home::new();
    let helper = h
        .store
        .add_person("Helper", Role::Service, Some(ServiceKind::Agent), "test")
        .unwrap();
    let all = ["*".to_string()];
    h.store
        .set_grants(&format!("person:{helper}"), &all, "test")
        .unwrap();
    h.store
        .add_agent_token("t1", "a-token", &helper, None, "", "test")
        .unwrap();
    let agent = Actor::Service {
        person: helper,
        token: "t1".into(),
        for_person: None,
    };
    h.start(&agent, 10);
    assert_eq!(h.turn(1).len(), 3);
    h.store.revoke_agent_token("t1", "test").unwrap();
    assert!(h.turn(300).is_empty() && h.turn(600).is_empty());
}

#[test]
fn a_failure_is_noted_and_the_sprint_goes_on() {
    let mut h = Home::new();
    h.told.broken = Some("lights.activate_scene");
    h.start(&panel(), 10);
    assert_eq!(h.turn(1).len(), 3, "the rest still happens");
    assert_eq!(h.logged("sprint.effect_failed")[0].0, "start-scene");
    assert!(h.turn(2).is_empty(), "never tried again");
    assert!(h.store.running_sprint().unwrap().is_some());
    // A binding that is gone.
    h.store.delete_binding("ears", "test").unwrap();
    assert!(h.turn(300).is_empty());
    assert_eq!(h.logged("sprint.effect_failed")[1].0, "announce");
}

#[test]
fn nobody_can_ask_for_an_announcement() {
    let h = Home::new();
    let p = json!({ "satellite": "den", "message": "Anything I like" });
    for a in [Actor::Admin, panel(), Actor::Person("pip".into())] {
        let o = h.ask(&a, "voice.announce", p.clone());
        assert!(matches!(o, Outcome::Denied { .. }), "{a:?}: {o:?}");
        assert!(!intent::allowed(&h.store, &a, "voice.announce").unwrap());
    }
    assert!(h.told.all.lock().unwrap().is_empty());
    assert!(!intent::all().iter().any(|i| i.name.starts_with("voice.")));
    assert!(!intent::valid_pattern("voice.announce") && !intent::valid_pattern("voice.*"));
}
