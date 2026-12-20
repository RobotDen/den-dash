//! Intents (D44): named, granted (failing closed), sensitive ones held for an adult, all logged.

use den_dash::capability::Binding;
use den_dash::intent::{self, Actor, Executor, Intent, Outcome, Request};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::{fixture, samples, settings};
use serde_json::{Map, Value, json};
use std::sync::Mutex;

/// Records what it was asked to execute, and succeeds.
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl Executor for Recorder {
    fn execute(
        &self,
        _reg: &Registry,
        binding: Option<&Binding>,
        i: &Intent,
        params: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0.lock().unwrap().push(format!(
            "{} via {} {}",
            i.name,
            binding.map(|b| b.id.as_str()).unwrap_or("-"),
            Value::Object(params.clone())
        ));
        Ok(json!({ "ok": true }))
    }

    /// The bound provider has one timer of its own, the kettle.
    fn has_timer(&self, _reg: &Registry, _b: &Binding, name: &str) -> bool {
        name.eq_ignore_ascii_case("kettle")
    }

    /// The family calendar has one event, the dentist.
    fn calendar_events(
        &self,
        _reg: &Registry,
        _b: &Binding,
    ) -> Vec<den_dash::capability::model::Event> {
        vec![den_dash::capability::model::Event {
            id: "calendar.family/dentist@family".into(),
            calendar: "calendar.family".into(),
            title: "Dentist".into(),
            start: "2026-12-07T09:00:00-07:00".into(),
            end: "2026-12-07T10:00:00-07:00".into(),
            all_day: false,
            location: None,
        }]
    }
}

impl Recorder {
    fn ran(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// The sample household (ada and rowan adults, juniper and pip children, teo a guest,
/// house-helper an agent), bound to the sample data.
fn household() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    settings::bind_samples(&s, "test").unwrap();
    s
}

fn params(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn ask(s: &Store, exec: &Recorder, actor: &Actor, intent: &str, p: Value) -> Outcome {
    intent::request(
        s,
        &Registry::builtin_only(),
        exec,
        Request {
            actor,
            intent,
            binding: None,
            params: params(p),
        },
    )
    .unwrap()
}

fn person(id: &str) -> Actor {
    Actor::Person(id.into())
}

fn denied(o: &Outcome) -> &str {
    match o {
        Outcome::Denied { reason } => reason,
        other => panic!("expected a denial, got {other:?}"),
    }
}

fn last_actions(s: &Store, n: u32) -> Vec<(String, String, String)> {
    s.recent_events(n)
        .unwrap()
        .into_iter()
        .map(|e| (e.actor, e.action, e.subject))
        .collect()
}

#[test]
fn a_granted_everyday_intent_runs_and_is_logged() {
    let s = household();
    let exec = Recorder::default();
    let o = ask(
        &s,
        &exec,
        &person("juniper"),
        "lights.turn_on",
        json!({ "light": "sofa-lamp" }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(
        exec.ran(),
        [r#"lights.turn_on via sample-lights {"light":"sofa-lamp"}"#]
    );
    assert_eq!(
        last_actions(&s, 1)[0],
        (
            "person:juniper".into(),
            "intent.executed".into(),
            "lights.turn_on".into()
        )
    );
}

#[test]
fn grants_fail_closed() {
    let s = household();
    let exec = Recorder::default();
    let light = json!({ "light": "sofa-lamp" });
    // An actor Den Dash doesn't know.
    assert_eq!(
        denied(&ask(
            &s,
            &exec,
            &person("stranger"),
            "lights.turn_on",
            light.clone()
        )),
        "not granted"
    );
    // A service actor (an agent) has nothing until granted.
    assert_eq!(
        denied(&ask(
            &s,
            &exec,
            &person("house-helper"),
            "lights.turn_on",
            light.clone()
        )),
        "not granted"
    );
    // A guest may use the lights but not the task lists.
    assert!(matches!(
        ask(&s, &exec, &person("teo"), "lights.turn_on", light.clone()),
        Outcome::Executed { .. }
    ));
    assert_eq!(
        denied(&ask(
            &s,
            &exec,
            &person("teo"),
            "tasks.add_item",
            json!({ "list": "groceries", "text": "Tea" })
        )),
        "not granted"
    );
    // A child may not change settings (nobody may through this path; see below), and an unknown
    // intent is refused for everyone.
    assert!(
        denied(&ask(
            &s,
            &exec,
            &person("pip"),
            "settings.bind",
            json!({ "binding": "x" })
        ))
        .contains("made on the settings pages")
    );
    assert_eq!(
        denied(&ask(&s, &exec, &Actor::Admin, "doors.open", json!({}))),
        "no such intent"
    );
    // Nothing of these ran, and every denial is in the log.
    assert_eq!(exec.ran().len(), 1, "only the guest's light ran");
    let denials = s
        .recent_events(10)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "intent.denied")
        .count();
    assert_eq!(denials, 5);
}

#[test]
fn stored_grants_replace_a_roles_defaults_and_add_to_a_person() {
    let s = household();
    let exec = Recorder::default();
    let light = json!({ "light": "sofa-lamp" });
    // An empty set for children means nothing at all, not the defaults.
    s.set_grants("role:child", &[], "admin").unwrap();
    assert_eq!(
        denied(&ask(
            &s,
            &exec,
            &person("pip"),
            "lights.turn_on",
            light.clone()
        )),
        "not granted"
    );
    // A person's own grant adds to their role's.
    s.set_grants("person:pip", &["lights.turn_on".into()], "admin")
        .unwrap();
    assert!(matches!(
        ask(&s, &exec, &person("pip"), "lights.turn_on", light.clone()),
        Outcome::Executed { .. }
    ));
    assert_eq!(
        denied(&ask(&s, &exec, &person("pip"), "lights.turn_off", light)),
        "not granted"
    );
    // The agent, granted the timers.
    s.set_grants("person:house-helper", &["timers.*".into()], "admin")
        .unwrap();
    let o = ask(
        &s,
        &exec,
        &person("house-helper"),
        "timers.start",
        json!({ "name": "Tea", "seconds": 180 }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
}

#[test]
fn parameters_are_checked() {
    let s = household();
    let exec = Recorder::default();
    let a = person("ada");
    for (p, needle) in [
        (json!({}), "needs light"),
        (json!({ "light": "" }), "must be id"),
        (
            json!({ "light": "a", "colour": "red" }),
            "no parameter colour",
        ),
        (json!({ "light": 3 }), "must be id"),
    ] {
        assert!(
            denied(&ask(&s, &exec, &a, "lights.turn_on", p.clone())).contains(needle),
            "{p}"
        );
    }
    assert!(
        denied(&ask(
            &s,
            &exec,
            &a,
            "lights.set_brightness",
            json!({ "light": "a", "brightness": 101 })
        ))
        .contains("0-100")
    );
    assert!(exec.ran().is_empty());
}

#[test]
fn a_sensitive_intent_waits_for_an_adult_and_runs_once() {
    let s = household();
    let exec = Recorder::default();
    let remove = json!({ "list": "groceries", "item": "g1" });
    // Deletions are sensitive (D44): a request, here from a child granted the task lists, is only
    // a proposal.
    s.set_grants("role:child", &["tasks.*".into()], "admin")
        .unwrap();
    let Outcome::Proposed { id, .. } =
        ask(&s, &exec, &person("juniper"), "tasks.remove_item", remove)
    else {
        panic!("a deletion must be proposed");
    };
    assert!(exec.ran().is_empty(), "nothing ran on the request");
    assert_eq!(s.waiting_proposals().unwrap().len(), 1);

    let reg = Registry::builtin_only();
    // A child can't confirm, not even their own proposal; nor can a guest or an agent.
    for who in ["juniper", "pip", "teo", "house-helper", "stranger"] {
        let o = intent::decide(&s, &reg, &exec, &person(who), &id, true).unwrap();
        assert!(denied(&o).contains("only an adult"), "{who}");
    }
    assert!(exec.ran().is_empty());

    // An adult confirms: it runs, once.
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, true).unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(exec.ran().len(), 1);
    // A second confirmation (a replay, or a second adult) finds nothing waiting.
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(denied(&o).contains("no such waiting proposal"));
    assert_eq!(exec.ran().len(), 1);

    // The log tells the whole story, with each actor.
    let log: Vec<(String, String)> = s
        .recent_events(20)
        .unwrap()
        .into_iter()
        .rev()
        .filter(|e| e.action.starts_with("intent."))
        .map(|e| (e.actor, e.action))
        .collect();
    assert!(log.contains(&("person:juniper".into(), "intent.proposed".into())));
    assert!(log.contains(&("person:ada".into(), "intent.confirmed".into())));
    assert!(log.contains(&("person:ada".into(), "intent.executed".into())));
    assert!(log.contains(&("person:pip".into(), "intent.decision_refused".into())));
}

#[test]
fn an_adult_without_the_grant_cannot_confirm_and_the_proposal_keeps_waiting() {
    let s = household();
    let exec = Recorder::default();
    let reg = Registry::builtin_only();
    let Outcome::Proposed { id, .. } = ask(
        &s,
        &exec,
        &person("ada"),
        "tasks.remove_item",
        json!({ "list": "groceries", "item": "g1" }),
    ) else {
        panic!()
    };
    // Rowan is an adult, but this install's adults may only use the lights.
    s.set_grants("role:adult", &["lights.*".into()], "admin")
        .unwrap();
    s.set_grants("person:ada", &["tasks.*".into()], "admin")
        .unwrap();
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(denied(&o).contains("not granted"), "{o:?}");
    assert_eq!(s.waiting_proposals().unwrap().len(), 1, "still waiting");
    // Ada, who is granted it, can confirm in a later request.
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, true).unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(exec.ran().len(), 1);
}

#[test]
fn a_declined_or_expired_proposal_never_runs() {
    let s = household();
    let exec = Recorder::default();
    let reg = Registry::builtin_only();
    let remove = json!({ "list": "chores", "item": "c1" });
    let Outcome::Proposed { id, .. } = ask(
        &s,
        &exec,
        &person("rowan"),
        "tasks.remove_item",
        remove.clone(),
    ) else {
        panic!()
    };
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, false).unwrap();
    assert_eq!(denied(&o), "declined");
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, true).unwrap();
    assert!(
        denied(&o).contains("no such waiting proposal"),
        "a declined proposal can't be confirmed later"
    );

    // An expired proposal can't be confirmed either.
    s.add_proposal(
        "expired0",
        "tasks.remove_item",
        Some("sample-tasks"),
        &params(remove),
        "person:rowan",
        -1,
    )
    .unwrap();
    let o = intent::decide(&s, &reg, &exec, &person("ada"), "expired0", true).unwrap();
    assert!(denied(&o).contains("no such waiting proposal"));
    assert!(s.waiting_proposals().unwrap().is_empty());
    assert!(exec.ran().is_empty());
}

#[test]
fn an_admin_can_move_an_intent_either_way() {
    let s = household();
    let exec = Recorder::default();
    // Lights become sensitive: a child's request now waits.
    s.set_intent_sensitivity("lights.turn_on", Some(true), "admin")
        .unwrap();
    let o = ask(
        &s,
        &exec,
        &person("pip"),
        "lights.turn_on",
        json!({ "light": "sofa-lamp" }),
    );
    assert!(matches!(o, Outcome::Proposed { .. }), "{o:?}");
    // Removing a grocery item becomes everyday: an adult's request runs at once.
    s.set_intent_sensitivity("tasks.remove_item", Some(false), "admin")
        .unwrap();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "tasks.remove_item",
        json!({ "list": "groceries", "item": "g1" }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    // Back to the D44 default.
    s.set_intent_sensitivity("tasks.remove_item", None, "admin")
        .unwrap();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "tasks.remove_item",
        json!({ "list": "groceries", "item": "g2" }),
    );
    assert!(matches!(o, Outcome::Proposed { .. }), "{o:?}");
}

#[test]
fn an_intent_needs_a_binding_and_the_real_providers_take_no_actions_yet() {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let exec = Recorder::default();
    // Nothing bound: refused before anything runs.
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "lights.turn_on",
        json!({ "light": "x" }),
    );
    assert!(denied(&o).contains("no lights binding"));
    // Bound to the sample data, through the server's own executor: the static provider declines.
    settings::bind_samples(&s, "test").unwrap();
    let o = intent::request(
        &s,
        &Registry::builtin_only(),
        &intent::Providers::default(),
        Request {
            actor: &person("ada"),
            intent: "lights.turn_on",
            binding: None,
            params: params(json!({ "light": "x" })),
        },
    )
    .unwrap();
    match o {
        Outcome::Failed { error } => assert!(error.contains("takes no actions"), "{error}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_cores_own_changes_are_refused_here_not_proposed_and_left_to_fail() {
    let s = household();
    let exec = Recorder::default();
    for (actor, name) in [
        (person("ada"), "grants.change"),
        (Actor::Admin, "settings.bind"),
        (person("ada"), "plugins.install"),
    ] {
        let p = match name {
            "grants.change" => json!({ "subject": "role:child", "intent": "*" }),
            "plugins.install" => json!({ "url": "https://example.com/p", "commit": "0" }),
            _ => json!({ "binding": "x" }),
        };
        let o = ask(&s, &exec, &actor, name, p);
        assert!(
            denied(&o).contains("made on the settings pages"),
            "{name}: {o:?}"
        );
    }
    assert!(s.waiting_proposals().unwrap().is_empty());
    assert!(exec.ran().is_empty());
}

#[test]
fn what_a_requester_can_write_in_the_log_is_bounded() {
    let s = household();
    let exec = Recorder::default();
    let long = "x".repeat(5000);
    denied(&ask(&s, &exec, &person("ada"), &long, json!({})));
    let key = format!("k{long}");
    denied(&ask(
        &s,
        &exec,
        &person("ada"),
        "lights.turn_on",
        json!({ "light": "a", key: 1 }),
    ));
    let reg = Registry::builtin_only();
    denied(&intent::decide(&s, &reg, &exec, &person("ada"), &long, true).unwrap());
    for e in s.recent_events(3).unwrap() {
        assert!(
            e.subject.chars().count() <= 101,
            "{} chars",
            e.subject.chars().count()
        );
    }
}

#[test]
fn a_proposal_whose_binding_is_gone_keeps_waiting() {
    let s = household();
    let exec = Recorder::default();
    let reg = Registry::builtin_only();
    let Outcome::Proposed { id, .. } = ask(
        &s,
        &exec,
        &person("ada"),
        "tasks.remove_item",
        json!({ "list": "groceries", "item": "g1" }),
    ) else {
        panic!()
    };
    let b = s.binding("sample-tasks").unwrap().unwrap();
    s.delete_binding("sample-tasks", "test").unwrap();
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(denied(&o).contains("binding is gone"), "{o:?}");
    assert_eq!(
        s.waiting_proposals().unwrap().len(),
        1,
        "still waiting, not marked confirmed"
    );
    // Bound again, it can be confirmed.
    s.save_binding(&b, "test").unwrap();
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
}

#[test]
fn the_same_proposal_waits_once_and_a_retry_gets_its_id() {
    let s = household();
    let exec = Recorder::default();
    s.set_grants("role:child", &["tasks.*".into()], "admin")
        .unwrap();
    let remove = || json!({ "list": "groceries", "item": "g1" });
    let Outcome::Proposed {
        id: first,
        already: false,
        ..
    } = ask(&s, &exec, &person("juniper"), "tasks.remove_item", remove())
    else {
        panic!("a deletion must be proposed");
    };
    // The same request again (an assistant retrying): that same proposal, said to be waiting.
    let Outcome::Proposed { id, already, .. } =
        ask(&s, &exec, &person("juniper"), "tasks.remove_item", remove())
    else {
        panic!("still a proposal");
    };
    assert_eq!((id.as_str(), already), (first.as_str(), true));
    assert_eq!(s.waiting_proposals().unwrap().len(), 1);
    // Other arguments, or another proposer, are other proposals.
    let other = ask(
        &s,
        &exec,
        &person("juniper"),
        "tasks.remove_item",
        json!({ "list": "groceries", "item": "g2" }),
    );
    assert!(
        matches!(other, Outcome::Proposed { already: false, .. }),
        "{other:?}"
    );
    let pip = ask(&s, &exec, &person("pip"), "tasks.remove_item", remove());
    assert!(
        matches!(pip, Outcome::Proposed { already: false, .. }),
        "{pip:?}"
    );
    assert_eq!(s.waiting_proposals().unwrap().len(), 3);
    // Asked for on a display, it is that display's, and not the same as one asked for elsewhere.
    let reg = Registry::builtin_only();
    let on = |display: Option<&str>| {
        intent::request_on(
            &s,
            &reg,
            &exec,
            Request {
                actor: &person("juniper"),
                intent: "tasks.remove_item",
                binding: None,
                params: params(remove()),
            },
            display,
        )
        .unwrap()
    };
    let Outcome::Proposed {
        id: kitchen,
        already: false,
        ..
    } = on(Some("kitchen-panel"))
    else {
        panic!("another display's is another proposal");
    };
    assert_eq!(
        s.proposal_display(&kitchen).unwrap().as_deref(),
        Some("kitchen-panel")
    );
    assert!(
        matches!(on(Some("kitchen-panel")), Outcome::Proposed { ref id, already: true, .. } if *id == kitchen)
    );
    // Once decided, it no longer counts: the same request is a new proposal.
    let o = intent::decide(&s, &reg, &exec, &Actor::Admin, &first, false).unwrap();
    assert!(matches!(o, Outcome::Denied { .. }), "{o:?}");
    let again = ask(&s, &exec, &person("juniper"), "tasks.remove_item", remove());
    assert!(
        matches!(&again, Outcome::Proposed { id, already: false, .. } if *id != first),
        "{again:?}"
    );
}

/// Den Dash keeps timers itself: `timers.start` works with no timers provider bound at all, and
/// never reaches a provider. Pausing a provider's timer (not one of Den Dash's) still needs one.
#[test]
fn a_timer_starts_with_nothing_bound_and_never_reaches_a_provider() {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let exec = Recorder::default();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.start",
        json!({ "name": "Eggs", "seconds": 420.5 }),
    );
    let Outcome::Executed { result } = o else {
        panic!("{o:?}")
    };
    // Rounded up to whole seconds.
    assert_eq!(result["timer"]["duration_seconds"], 421, "{result}");
    assert!(exec.ran().is_empty(), "{:?}", exec.ran());
    let now = jiff::Timestamp::now().as_second();
    let kept = s.timers(now).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].name, "Eggs");
    // Out of range: refused by the core, logged as failed.
    for seconds in [0, 2 * 24 * 60 * 60] {
        let o = ask(
            &s,
            &exec,
            &person("ada"),
            "timers.start",
            json!({ "name": "Too much", "seconds": seconds }),
        );
        assert!(matches!(o, Outcome::Failed { .. }), "{seconds}: {o:?}");
    }
    // A provider's timer needs the provider: with nothing bound, refused before anything runs.
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.pause",
        json!({ "timer": "timer.soup" }),
    );
    assert!(denied(&o).contains("no timers binding"), "{o:?}");
    assert!(exec.ran().is_empty());
    // A Den Dash timer is paused here, never by the provider.
    let id = kept[0].id.clone();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.pause",
        json!({ "timer": id }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert!(exec.ran().is_empty());
    assert!(s.timer(&id).unwrap().unwrap().remaining_seconds.is_some());
    // And resumed here: it ends what it had left from now.
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.resume",
        json!({ "timer": id }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert!(exec.ran().is_empty());
    let t = s.timer(&id).unwrap().unwrap();
    assert!(
        t.ends_at.is_some() && t.remaining_seconds.is_none(),
        "{t:?}"
    );

    // Made sensitive by the admin, a start with nothing bound waits for an adult, and an adult
    // can confirm it: a Den Dash timer needs no binding.
    s.set_intent_sensitivity("timers.start", Some(true), "admin")
        .unwrap();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.start",
        json!({ "name": "Roast", "seconds": 3600 }),
    );
    let Outcome::Proposed { id, .. } = o else {
        panic!("{o:?}")
    };
    let o = intent::decide(
        &s,
        &Registry::builtin_only(),
        &exec,
        &person("rowan"),
        &id,
        true,
    )
    .unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let now = jiff::Timestamp::now().as_second();
    assert!(s.timers(now).unwrap().iter().any(|t| t.name == "Roast"));
}

/// A start naming a timer the bound provider already has (in any case) starts that one there, as
/// before Den Dash kept timers itself; any other name is a Den Dash timer.
#[test]
fn a_start_naming_the_provider_s_own_timer_goes_to_the_provider() {
    let s = household();
    let exec = Recorder::default();
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.start",
        json!({ "name": "KETTLE", "seconds": 120 }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let ran = exec.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].starts_with("timers.start via "), "{ran:?}");
    assert!(
        s.timers(jiff::Timestamp::now().as_second())
            .unwrap()
            .is_empty()
    );

    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "timers.start",
        json!({ "name": "Kettle for the tea", "seconds": 120 }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(exec.ran().len(), 1, "not the provider's");
    assert_eq!(
        s.timers(jiff::Timestamp::now().as_second()).unwrap().len(),
        1
    );
}

/// D47: play_item's item is an item from a catalog, never an address: a URL would have the media
/// server fetch whatever it names. Refused before anything runs, from any caller.
#[test]
fn play_item_never_takes_an_address() {
    let s = household();
    let exec = Recorder::default();
    for url in [
        "http://192.0.2.1/x.mp3",
        "https://media.example/a.mp3",
        "file:///etc/passwd",
        "spotify://track/x@host",
    ] {
        let o = ask(
            &s,
            &exec,
            &person("ada"),
            "media_player.play_item",
            json!({ "player": "kitchen-speaker", "item": url }),
        );
        assert!(denied(&o).contains("item must be item"), "{url}: {o:?}");
    }
    assert!(exec.ran().is_empty(), "{:?}", exec.ran());
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "media_player.play_item",
        json!({ "player": "kitchen-speaker", "item": "spotify://playlist/abc" }),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
}

#[test]
fn an_event_is_removed_only_from_the_picked_calendar_and_only_once_an_adult_confirms() {
    let s = household();
    let exec = Recorder::default();
    let reg = Registry::builtin_only();
    let gone = json!({ "event": "calendar.family/dentist@family" });
    // Nothing picked for new events: refused in plain words.
    let o = ask(
        &s,
        &exec,
        &person("ada"),
        "calendar.remove_event",
        gone.clone(),
    );
    assert_eq!(denied(&o), intent::NO_EVENT_CALENDAR);

    s.save_binding(
        &Binding {
            id: "house-calendar".into(),
            capability: den_dash::capability::Capability::Calendar,
            provider: "home-assistant/hub".into(),
            label: "House".into(),
            settings: Default::default(),
            is_default: false,
            secret_keys: vec![],
        },
        "test",
    )
    .unwrap();
    s.set_event_calendar(Some(("house-calendar", "calendar.family")), "test")
        .unwrap();

    // Refused, and nothing proposed: an event with no uid (a repeating one, or from a Home
    // Assistant before 2026.5), another calendar, a calendar or uid other than the event's.
    for (p, why) in [
        (json!({ "event": "calendar.family#0" }), "2026.5"),
        (json!({ "event": "bins" }), "2026.5"),
        (
            json!({ "event": "calendar.work/x" }),
            "only from the calendar picked",
        ),
        (
            json!({ "event": "calendar.family/gone@family" }),
            "isn't on the calendar now",
        ),
        // The title and start are Den Dash's to read, never the asker's to say.
        (
            json!({ "event": "calendar.family/dentist@family", "title": "Bins" }),
            "takes no parameter title",
        ),
        (
            json!({ "event": "calendar.family/x", "calendar": "calendar.work" }),
            "comes from the event",
        ),
        (
            json!({ "event": "calendar.family/x", "uid": "y" }),
            "comes from the event",
        ),
    ] {
        let o = ask(
            &s,
            &exec,
            &person("ada"),
            "calendar.remove_event",
            p.clone(),
        );
        assert!(denied(&o).contains(why), "{p}: {o:?}");
    }
    // Through another calendar binding: refused.
    let o = intent::request(
        &s,
        &reg,
        &exec,
        Request {
            actor: &person("ada"),
            intent: "calendar.remove_event",
            binding: Some("sample-calendar"),
            params: params(gone.clone()),
        },
    )
    .unwrap();
    assert!(denied(&o).contains("picked on Settings"), "{o:?}");
    assert!(s.waiting_proposals().unwrap().is_empty());

    // Sensitive: proposed, then carried out once an adult confirms, on the picked calendar.
    let Outcome::Proposed { id, .. } = ask(
        &s,
        &exec,
        &person("ada"),
        "calendar.remove_event",
        gone.clone(),
    ) else {
        panic!("a removal must be proposed");
    };
    assert!(exec.ran().is_empty());
    // What the confirming adult reads: the event's title and start, from the calendar.
    let waiting = s.waiting_proposals().unwrap();
    let words = intent::proposal_words(&s, &waiting[0]).unwrap();
    assert!(
        words.contains("title \u{201c}Dentist\u{201d}")
            && words.contains("start \u{201c}2026-12-07T09:00:00-07:00\u{201d}"),
        "{words}"
    );
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(
        exec.ran(),
        [format!(
            "calendar.remove_event via house-calendar {}",
            json!({ "calendar": "calendar.family", "event": "calendar.family/dentist@family", "start": "2026-12-07T09:00:00-07:00", "title": "Dentist", "uid": "dentist@family" })
        )]
    );

    // An adult picked another calendar after it was proposed: confirming it is refused, and it
    // still waits (to be declined, or to expire).
    let Outcome::Proposed { id, .. } =
        ask(&s, &exec, &person("ada"), "calendar.remove_event", gone)
    else {
        panic!("a removal must be proposed");
    };
    s.set_event_calendar(Some(("house-calendar", "calendar.work")), "test")
        .unwrap();
    let o = intent::decide(&s, &reg, &exec, &person("rowan"), &id, true).unwrap();
    assert!(denied(&o).contains("has changed"), "{o:?}");
    assert_eq!(exec.ran().len(), 1);
    assert_eq!(s.waiting_proposals().unwrap().len(), 1);
}

/// An intent as an assistant answering on `display` asks for it (crate::mcp), or with none.
fn ask_on(s: &Store, exec: &Recorder, actor: &Actor, p: Value, display: Option<&str>) -> Outcome {
    intent::request_on(
        s,
        &Registry::builtin_only(),
        exec,
        Request {
            actor,
            intent: "calendar.add_event",
            binding: None,
            params: params(p),
        },
        display,
    )
    .unwrap()
}

#[test]
fn a_dinner_goes_to_the_asking_display_s_dinner_calendar_and_only_there() {
    let s = household();
    s.set_event_calendar(Some(("sample-calendar", "family")), "test")
        .unwrap();
    s.set_grants("person:house-helper", &["calendar.*".to_string()], "test")
        .unwrap();
    let exec = Recorder::default();
    let soup = json!({ "title": "Soup", "start": "2026-12-05", "calendar": "dinners" });
    let helper = person("house-helper");
    let kitchen = Actor::Display("kitchen-panel".into());

    // The kitchen panel's dinner card shows "dinners": asked there, by the assistant answering on
    // it or by the screen itself, "dinner tonight is soup" goes to that calendar.
    let o = ask_on(&s, &exec, &helper, soup.clone(), Some("kitchen-panel"));
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let o = ask_on(&s, &exec, &kitchen, soup.clone(), None);
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let ran = exec.ran();
    assert_eq!(ran.len(), 2, "{ran:?}");
    for r in &ran {
        assert!(
            r.starts_with("calendar.add_event via sample-calendar "),
            "{r}"
        );
        assert!(
            r.contains(r#""calendar":"dinners""#) && r.contains(r#""end":"2026-12-06""#),
            "{r}"
        );
    }

    // Refused, and nothing sent: an agent with no display; a display without a dinner card; a
    // calendar that is neither the picked one nor the display's dinner calendar.
    for (actor, p, display) in [
        (&helper, soup.clone(), None),
        (&helper, soup.clone(), Some("hall-glance")),
        (
            &helper,
            json!({ "title": "Swim", "start": "2026-12-05", "calendar": "school" }),
            Some("kitchen-panel"),
        ),
    ] {
        let o = ask_on(&s, &exec, actor, p, display);
        assert!(
            denied(&o).contains("calendar picked on Settings, or, asked on a display"),
            "{o:?}"
        );
    }
    assert_eq!(exec.ran().len(), 2);

    // The picked calendar, named or not, as before, with or without a display.
    let o = ask_on(
        &s,
        &exec,
        &helper,
        json!({ "title": "Dentist", "start": "2026-12-07" }),
        None,
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let o = ask_on(
        &s,
        &exec,
        &helper,
        json!({ "title": "Swim", "start": "2026-12-07", "calendar": "family" }),
        Some("kitchen-panel"),
    );
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert!(
        exec.ran()[2..]
            .iter()
            .all(|r| r.contains(r#""calendar":"family""#))
    );

    // With no calendar picked for new events, a display's dinner still goes to its dinner calendar.
    s.set_event_calendar(None, "test").unwrap();
    let o = ask_on(&s, &exec, &helper, soup.clone(), Some("kitchen-panel"));
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert_eq!(
        denied(&ask_on(
            &s,
            &exec,
            &helper,
            json!({ "title": "x", "start": "2026-12-07" }),
            None
        )),
        intent::NO_EVENT_CALENDAR
    );
}

#[test]
fn a_proposed_dinner_says_its_calendar_and_is_confirmed_while_it_is_still_that_display_s() {
    let s = household();
    s.set_event_calendar(Some(("sample-calendar", "family")), "test")
        .unwrap();
    s.set_grants("person:house-helper", &["calendar.*".to_string()], "test")
        .unwrap();
    // A household that holds new events for an adult.
    s.set_intent_sensitivity("calendar.add_event", Some(true), "test")
        .unwrap();
    let exec = Recorder::default();
    let soup = json!({ "title": "Soup", "start": "2026-12-05", "calendar": "dinners" });
    let Outcome::Proposed { id, .. } = ask_on(
        &s,
        &exec,
        &person("house-helper"),
        soup.clone(),
        Some("kitchen-panel"),
    ) else {
        panic!("a proposal")
    };
    // What the adult sees names the calendar it goes to.
    let p = s
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap();
    assert_eq!(p.params["calendar"], "dinners");
    assert_eq!(p.binding.as_deref(), Some("sample-calendar"));
    let reg = Registry::builtin_only();
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, true).unwrap();
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    assert!(exec.ran()[0].contains(r#""calendar":"dinners""#));

    // Once that display shows another dinner calendar, a proposal for the old one is refused.
    let Outcome::Proposed { id, .. } = ask_on(
        &s,
        &exec,
        &person("house-helper"),
        soup,
        Some("kitchen-panel"),
    ) else {
        panic!("a proposal")
    };
    let mut d = s.display("kitchen-panel").unwrap().unwrap();
    for sc in &mut d.scenes {
        for c in &mut sc.layout.cards {
            if c.kind == "dinner" {
                c.settings["calendar"] = json!("school");
            }
        }
    }
    for sc in &d.scenes {
        s.set_scene_cards("kitchen-panel", &sc.id, &sc.layout.cards, "test")
            .unwrap();
    }
    let o = intent::decide(&s, &reg, &exec, &person("ada"), &id, true).unwrap();
    assert!(
        denied(&o).contains("has changed since this was proposed"),
        "{o:?}"
    );
    assert_eq!(exec.ran().len(), 1);
}

/// A person unlocked at a display with their own PIN (D49) asks as that display: their dinner goes
/// to its dinner calendar too, as the screen's own would (never by a catch-all arm).
#[test]
fn a_person_at_a_display_adds_the_dinner_to_its_dinner_calendar() {
    let s = household();
    s.set_event_calendar(Some(("sample-calendar", "family")), "test")
        .unwrap();
    let exec = Recorder::default();
    let soup = json!({ "title": "Soup", "start": "2026-12-05", "calendar": "dinners" });
    let ada = Actor::AtDisplay {
        display: "kitchen-panel".into(),
        person: "ada".into(),
    };
    let o = ask_on(&s, &exec, &ada, soup.clone(), None);
    assert!(matches!(o, Outcome::Executed { .. }), "{o:?}");
    let ran = exec.ran();
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert!(ran[0].contains(r#""calendar":"dinners""#), "{}", ran[0]);
    // At a display where nobody may act (the hall's glance, act = []), refused whoever is there,
    // and nothing sent.
    let hall = Actor::AtDisplay {
        display: "hall-glance".into(),
        person: "ada".into(),
    };
    let o = ask_on(&s, &exec, &hall, soup, None);
    assert_eq!(denied(&o), "not granted");
    assert_eq!(exec.ran().len(), 1);
}
