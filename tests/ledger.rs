//! The ledger engine (D16) on the sample household: a chore ticked off proposes coins for whoever
//! it was assigned to; an adult approves or declines; balances and the card follow. Most tests tick
//! off a chore on a bound to-do list (a small static pack of their own, as Home Assistant's list
//! would be), where the Chore coins pack's flat 5-coin rule pays; one ticks off the sample's own
//! chores, which Den Dash keeps with their own coins. Only the tasks provider's actions are stood in
//! for; everything else is the real path: the intent, the event log, the rule, the proposal, the
//! adult's decision, the posting.

use den_dash::capability::Binding;
use den_dash::integration_host::Integrations;
use den_dash::intent::{self, Actor, Executor, Intent, Outcome, Request};
use den_dash::ledger::{self, Proposed, RuleFailure, RuleSource};
use den_dash::pack::{self, Registry, View};
use den_dash::store::Store;
use den_dash::{fixture, samples};
use serde_json::{Map, Value, json};

/// A tasks provider that carries out what it's asked, as a real to-do service would.
struct Done;

impl Executor for Done {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        _: &Intent,
        _: &Map<String, Value>,
    ) -> Result<Value, String> {
        Ok(json!({}))
    }
}

/// A tasks provider that can't be reached: every request fails.
struct Unreachable;

impl Executor for Unreachable {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        _: &Intent,
        _: &Map<String, Value>,
    ) -> Result<Value, String> {
        Err("the to-do service didn't answer".into())
    }
}

/// A bound to-do list, as a household's Home Assistant would have one: a static pack with a
/// list of jobs for the sample's children, and groceries.
const TODO_PACK: &str = r#"
format = "den-dash/pack@0"
id = "to-do"
name = "To-do lists"
version = "0.1.0"
description = "A to-do list for the ledger tests."
license = "Apache-2.0"

# A second unit, for a reward in stars beside the coins.
[[ledger.units]]
id = "stars"
name = "Stars"

[[integrations]]
id = "lists"
name = "To-do lists"
provides = ["tasks"]
source = "static"
data = "data/lists.toml"
"#;

const TODO_DATA: &str = r#"
[tasks]
lists = [
  { id = "jobs", name = "Jobs", items = [
    { id = "j1", text = "Sweep the porch", assignee = "juniper", due = "2026-12-03" },
    { id = "j2", text = "Tidy the shoes", assignee = "pip" },
  ] },
  { id = "groceries", name = "Groceries", items = [
    { id = "g1", text = "Oats" },
  ] },
]
"#;

/// The built-in packs and the to-do pack.
fn registry() -> Registry {
    let todo = pack::Pack::load(pack::Source::Builtin, &|p| match p {
        "den-pack.toml" => Some(TODO_PACK.as_bytes().to_vec()),
        "data/lists.toml" => Some(TODO_DATA.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    let mut packs = pack::builtin();
    packs.push(todo);
    Registry::from_packs(packs)
}

/// The sample household, its tasks bound to the to-do pack's lists.
fn household() -> (Store, Registry, Integrations) {
    let (store, _, ints) = sample();
    store
        .save_binding(
            &Binding {
                id: "sample-tasks".into(),
                capability: den_dash::capability::Capability::Tasks,
                provider: "to-do/lists".into(),
                label: "To-do lists".into(),
                settings: Default::default(),
                is_default: true,
                secret_keys: vec![],
            },
            "test",
        )
        .unwrap();
    (store, registry(), ints)
}

/// The sample household as it comes, bound to the sample data, with the chores it keeps.
fn sample() -> (Store, Registry, Integrations) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    (store, Registry::builtin_only(), Integrations::inert())
}

fn today(store: &Store) -> jiff::civil::Date {
    den_dash::chores::today_here(store).unwrap()
}

fn params(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn complete(store: &Store, reg: &Registry, who: &str, item: &str) -> Outcome {
    intent::request(
        store,
        reg,
        &Done,
        Request {
            actor: &Actor::Person(who.into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(json!({ "list": "jobs", "item": item })),
        },
    )
    .unwrap()
}

/// A tick of `item` on list `list` of the bound to-do lists, by `who`.
fn complete_on(store: &Store, reg: &Registry, who: &str, list: &str, item: &str) -> Outcome {
    intent::request(
        store,
        reg,
        &Done,
        Request {
            actor: &Actor::Person(who.into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(json!({ "list": list, "item": item })),
        },
    )
    .unwrap()
}

fn waiting_postings(store: &Store) -> Vec<den_dash::store::Proposal> {
    store
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .filter(|p| p.intent == "ledger.post")
        .collect()
}

fn balance(report: &Value, person: &str) -> (i64, i64) {
    report["balances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["person"] == person)
        .map(|b| {
            (
                b["balance"].as_i64().unwrap(),
                b["pending"].as_i64().unwrap(),
            )
        })
        .unwrap_or((0, 0))
}

#[test]
fn a_chore_done_proposes_coins_and_an_adult_approves_them() {
    let (store, reg, ints) = household();

    // Juniper (a child) ticks off her chore on the kitchen panel.
    assert!(matches!(
        complete(&store, &reg, "juniper", "j1"),
        Outcome::Executed { .. }
    ));
    // The rule proposes 5 coins for her, once however often the log is read.
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    let w = waiting_postings(&store);
    assert_eq!(w.len(), 1);
    let p = &w[0];
    assert_eq!(p.params["person"], "juniper");
    assert_eq!(p.params["unit"], "ledger/coins");
    assert_eq!(p.params["amount"], 5);
    assert_eq!(p.params["memo"], "Chore: Sweep the porch");
    assert_eq!(p.params["rule"], "ledger/chore-done");
    assert_eq!(p.proposed_by, "ledger:ledger/chore-done");
    // It waits a week, not the 15 minutes an agent's proposal does.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(p.expires_at > now + 6 * 24 * 3600);
    // Nothing has landed yet: it shows as waiting.
    let r = ledger::report(&store, &reg, 10).unwrap();
    assert_eq!(balance(&r, "juniper"), (0, 5));
    assert_eq!(r["pending"], 1);

    // Neither the child nor the household's agent can approve it (D44).
    for who in ["juniper", "house-helper"] {
        let out =
            intent::decide(&store, &reg, &Done, &Actor::Person(who.into()), &p.id, true).unwrap();
        assert!(matches!(out, Outcome::Denied { .. }), "{who}: {out:?}");
    }
    assert!(store.postings(10).unwrap().is_empty());

    // An adult approves: it lands, naming who approved it.
    let out = intent::decide(
        &store,
        &reg,
        &Done,
        &Actor::Person("ada".into()),
        &p.id,
        true,
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    let posted = store.postings(10).unwrap();
    assert_eq!(posted.len(), 1);
    assert_eq!(
        (
            posted[0].person.as_str(),
            posted[0].amount,
            posted[0].approved_by.as_str()
        ),
        ("juniper", 5, "person:ada")
    );
    let r = ledger::report(&store, &reg, 10).unwrap();
    assert_eq!(balance(&r, "juniper"), (5, 0));
    assert_eq!(r["recent"][0]["memo"], "Chore: Sweep the porch");
    assert_eq!(r["recent"][0]["name"], "Juniper");

    // Pip's chore is declined: nothing lands.
    assert!(matches!(
        complete(&store, &reg, "pip", "j2"),
        Outcome::Executed { .. }
    ));
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    let pip = waiting_postings(&store).pop().unwrap();
    assert_eq!(pip.params["person"], "pip");
    let out = intent::decide(
        &store,
        &reg,
        &Done,
        &Actor::Person("rowan".into()),
        &pip.id,
        false,
    )
    .unwrap();
    assert!(matches!(out, Outcome::Denied { .. }));
    assert_eq!(
        balance(&ledger::report(&store, &reg, 10).unwrap(), "pip"),
        (0, 0)
    );
    assert_eq!(store.postings(10).unwrap().len(), 1);
}

#[test]
fn the_sample_s_own_chores_earn_their_own_coins_not_the_flat_five() {
    let (store, reg, ints) = sample();
    let day = today(&store);
    let tick = |who: &str, chore: &str| {
        intent::request(
            &store,
            &reg,
            &Done,
            Request {
                actor: &Actor::Person(who.into()),
                intent: "tasks.complete_item",
                binding: None,
                params: params(json!({ "list": "chores", "item": format!("chore-{chore}-{day}") })),
            },
        )
        .unwrap()
    };
    // Pip feeds the cat (2 coins); Ada folds the laundry on a weekday (no coins).
    assert!(matches!(
        tick("pip", "feed-the-cat"),
        Outcome::Executed { .. }
    ));
    if !matches!(
        day.weekday(),
        jiff::civil::Weekday::Saturday | jiff::civil::Weekday::Sunday
    ) {
        assert!(matches!(
            tick("ada", "fold-the-laundry"),
            Outcome::Executed { .. }
        ));
    }
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    let w = waiting_postings(&store);
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].params["person"], "pip");
    assert_eq!(w[0].params["amount"], 2);
    assert_eq!(w[0].params["memo"], "Chore: Feed the cat");
    assert_eq!(w[0].params["rule"], "den-dash/chore-coins");
}

#[test]
fn only_what_was_done_earns_and_the_ledger_never_feeds_itself() {
    let (store, reg, ints) = household();
    // A completion that fails earns nothing.
    let out = intent::request(
        &store,
        &reg,
        &Unreachable,
        Request {
            actor: &Actor::Person("juniper".into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(json!({ "list": "jobs", "item": "j1" })),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Failed { .. }), "{out:?}");
    // Groceries have no assignee: ticking one off earns nothing either.
    let out = intent::request(
        &store,
        &reg,
        &Done,
        Request {
            actor: &Actor::Person("ada".into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(json!({ "list": "groceries", "item": "g1" })),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }));
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    assert!(waiting_postings(&store).is_empty());
}

#[test]
fn a_posting_by_hand_is_sensitive_and_agents_need_a_grant() {
    let (store, reg, ints) = household();
    let post = |who: Actor, amount: i64| {
        intent::request(
            &store,
            &reg,
            &Done,
            Request {
                actor: &who,
                intent: "ledger.post",
                binding: None,
                params: params(json!({
                    "person": "pip", "unit": "ledger/coins", "amount": amount, "memo": "Birthday bonus",
                })),
            },
        )
        .unwrap()
    };
    // The household's agent has no grant for it.
    assert!(matches!(
        post(Actor::Person("house-helper".into()), 10),
        Outcome::Denied { .. }
    ));
    // An adult's posting is proposed, like any ledger posting (D44), and lands when confirmed.
    let Outcome::Proposed { id, .. } = post(Actor::Person("ada".into()), 10) else {
        panic!("proposed");
    };
    assert!(store.postings(10).unwrap().is_empty());
    let out = intent::decide(&store, &reg, &Done, &Actor::Admin, &id, true).unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    // A correction is another posting, with a negative amount.
    let Outcome::Proposed { id, .. } = post(Actor::Person("rowan".into()), -3) else {
        panic!("proposed");
    };
    intent::decide(&store, &reg, &Done, &Actor::Person("ada".into()), &id, true).unwrap();
    assert_eq!(
        balance(&ledger::report(&store, &reg, 10).unwrap(), "pip"),
        (7, 0)
    );
    // A zero, an unknown unit or person is refused.
    assert!(matches!(
        post(Actor::Person("ada".into()), 0),
        Outcome::Denied { .. }
    ));
    for (k, v) in [("unit", "ledger/stars"), ("person", "nobody")] {
        let mut p =
            params(json!({ "person": "pip", "unit": "ledger/coins", "amount": 1, "memo": "x" }));
        p.insert(k.into(), json!(v));
        let Outcome::Proposed { id, .. } = intent::request(
            &store,
            &reg,
            &Done,
            Request {
                actor: &Actor::Person("ada".into()),
                intent: "ledger.post",
                binding: None,
                params: p,
            },
        )
        .unwrap() else {
            panic!("proposed");
        };
        let out = intent::decide(&store, &reg, &Done, &Actor::Admin, &id, true).unwrap();
        assert!(matches!(out, Outcome::Failed { .. }), "{k}: {out:?}");
    }
    let _ = ints;
}

/// A rule with real logic is a component behind the same interface: here, a stand-in that pays
/// a tiered bonus.
struct Tiered;

impl RuleSource for Tiered {
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>> {
        if event["subject"] != "tasks.complete_item" || task["assignee"].is_null() {
            return vec![];
        }
        vec![Ok(Proposed {
            per_sprint: false,
            rule: "tiered/bonus".into(),
            person: task["assignee"].as_str().unwrap().into(),
            unit: "ledger/coins".into(),
            amount: if task["due"].is_null() { 1 } else { 3 },
            memo: "Bonus".into(),
        })]
    }
}

#[test]
fn a_component_rule_proposes_through_the_same_door() {
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    complete(&store, &reg, "pip", "j2");
    assert_eq!(ledger::scan_with(&store, &reg, &ints, &Tiered).unwrap(), 2);
    let mut amounts: Vec<(String, i64)> = waiting_postings(&store)
        .iter()
        .map(|p| {
            (
                p.params["person"].as_str().unwrap().to_string(),
                p.params["amount"].as_i64().unwrap(),
            )
        })
        .collect();
    amounts.sort();
    // Juniper's chore had a due date: the tiered bonus.
    assert_eq!(amounts, [("juniper".into(), 3), ("pip".into(), 1)]);
}

#[test]
fn a_bound_list_s_chore_ticked_again_the_same_day_proposes_once() {
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    // Ticked again (the provider may have reopened it, or two screens crossed): nothing more
    // while Juniper's 5 coins wait, whether read separately or together.
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    complete(&store, &reg, "ada", "j1");
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    assert_eq!(waiting_postings(&store).len(), 1);
    // Another item on the list is another chore.
    complete(&store, &reg, "pip", "j2");
    complete(&store, &reg, "pip", "j2");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    assert_eq!(waiting_postings(&store).len(), 2);
    // Approved, it still holds the day.
    let j1 = waiting_postings(&store)
        .into_iter()
        .find(|p| p.params["person"] == "juniper")
        .unwrap();
    let out = intent::decide(
        &store,
        &reg,
        &Done,
        &Actor::Person("ada".into()),
        &j1.id,
        true,
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    assert_eq!(store.postings(10).unwrap().len(), 1);
}

#[test]
fn one_chore_and_day_pays_once_whichever_rules_match() {
    // Two rule sources match the same tick (the pack's flat 5 and a component's bonus): the chore
    // and day get one proposal, the first rule's; and none more on a re-tick.
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    let both: [&dyn RuleSource; 2] = [&ledger::Tables(&reg), &Tiered];
    assert_eq!(ledger::scan_with(&store, &reg, &ints, &both).unwrap(), 1);
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan_with(&store, &reg, &ints, &both).unwrap(), 0);
    let w = waiting_postings(&store);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0].params["rule"], "ledger/chore-done");
}

/// A reward in another unit (stars beside coins).
struct Stars;

impl RuleSource for Stars {
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>> {
        if event["subject"] != "tasks.complete_item" || task["assignee"].is_null() {
            return vec![];
        }
        vec![Ok(Proposed {
            per_sprint: false,
            rule: "stars/bonus".into(),
            person: task["assignee"].as_str().unwrap().into(),
            unit: "to-do/stars".into(),
            amount: 1,
            memo: "A star".into(),
        })]
    }
}

#[test]
fn a_chore_and_day_pays_once_in_each_unit() {
    // Coins (the pack's flat 5, and a second coin rule) and stars match the same tick: one coin
    // proposal and one star proposal; a re-tick adds neither.
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    let all: [&dyn RuleSource; 3] = [&ledger::Tables(&reg), &Tiered, &Stars];
    assert_eq!(ledger::scan_with(&store, &reg, &ints, &all).unwrap(), 2);
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan_with(&store, &reg, &ints, &all).unwrap(), 0);
    let mut units: Vec<String> = waiting_postings(&store)
        .iter()
        .map(|p| p.params["unit"].as_str().unwrap().to_string())
        .collect();
    units.sort();
    assert_eq!(units, ["ledger/coins", "to-do/stars"]);
}

#[test]
fn the_balances_card_shows_everyone_and_what_waits() {
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    ledger::scan(&store, &reg, &ints).unwrap();
    let id = waiting_postings(&store)[0].id.clone();
    intent::decide(&store, &reg, &Done, &Actor::Admin, &id, true).unwrap();
    complete(&store, &reg, "pip", "j2");
    ledger::scan(&store, &reg, &ints).unwrap();

    let card = reg.card("ledger/balances").expect("the ledger pack's card");
    let data = pack::card_data(
        "coins",
        &json!({ "title": "Coins" }),
        json!({ "ledger": ledger::report(&store, &reg, 5).unwrap() }),
    );
    let mut out = Vec::new();
    fn walk(v: &View, out: &mut Vec<String>) {
        match v {
            View::Stack { children, .. } => children.iter().for_each(|c| walk(c, out)),
            View::Text { text, .. } | View::Badge { text, .. } => out.push(text.clone()),
            View::List { items } | View::Slides { items, .. } => {
                items.iter().for_each(|c| walk(c, out))
            }
            View::Image { .. }
            | View::Icon { .. }
            | View::Chime { .. }
            | View::Countdown { .. }
            | View::Chat { .. }
            | View::Button { .. }
            | View::Slider { .. }
            | View::Entry { .. }
            | View::Plan { .. }
            | View::Sketch { .. }
            | View::Choose { .. } => {}
        }
    }
    walk(&card.template.render(&data), &mut out);
    assert_eq!(
        out.join(" | "),
        "Coins | 1 waiting for an adult | Juniper | 5 | Coins | Pip | 0 | Coins | +5 waiting"
    );
}

#[test]
fn an_export_carries_the_ledger() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    {
        let store = Store::open(&db).unwrap();
        store
            .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        let reg = Registry::builtin_only();
        let Outcome::Proposed { id, .. } = intent::request(
            &store,
            &reg,
            &Done,
            Request {
                actor: &Actor::Person("ada".into()),
                intent: "ledger.post",
                binding: None,
                params: params(json!({ "person": "juniper", "unit": "ledger/coins", "amount": 4, "memo": "Tidy room" })),
            },
        )
        .unwrap() else {
            panic!("proposed");
        };
        intent::decide(&store, &reg, &Done, &Actor::Admin, &id, true).unwrap();
    }
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    den_dash::ops::export(from.path(), &file).unwrap();
    let to = tempfile::tempdir().unwrap();
    let data = to.path().join("data");
    den_dash::ops::restore(&file, &data).unwrap();
    let s = Store::open(&data.join(den_dash::store::DB_FILE)).unwrap();
    let p = s.postings(10).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!((p[0].person.as_str(), p[0].amount), ("juniper", 4));
}

#[tokio::test]
async fn the_report_is_for_the_admin_and_the_chores_scene_shows_the_coins() {
    use axum::body::Body;
    use axum::http::{Request as HttpRequest, StatusCode, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let (store, reg, _) = household();
    let Outcome::Proposed { id, .. } = intent::request(
        &store,
        &reg,
        &Done,
        Request {
            actor: &Actor::Person("ada".into()),
            intent: "ledger.post",
            binding: None,
            params: params(
                json!({ "person": "juniper", "unit": "ledger/coins", "amount": 4, "memo": "Tidy room" }),
            ),
        },
    )
    .unwrap() else {
        panic!("proposed");
    };
    intent::decide(&store, &reg, &Done, &Actor::Admin, &id, true).unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = den_dash::web::router(den_dash::web::AppState::new(store, None));
    let get = |uri: &str, admin: bool| {
        let mut r = HttpRequest::get(uri);
        if admin {
            r = r.header(header::COOKIE, format!("dd_admin={ADMIN}"));
        }
        let app = app.clone();
        let req = r.body(Body::empty()).unwrap();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let body = res.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&body).into_owned())
        }
    };
    // Signed out: no report, no JSON.
    for uri in ["/ledger", "/api/v0/ledger"] {
        let (status, body) = get(uri, false).await;
        assert_ne!(status, StatusCode::OK, "{uri}");
        assert!(!body.contains("Tidy room"), "{uri}");
    }
    let (status, page) = get("/ledger", true).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        page.contains("<h2>Balances</h2>") && page.contains("Juniper"),
        "{page}"
    );
    assert!(
        page.contains("Tidy room") && page.contains("A chore done"),
        "{page}"
    );
    let (status, json) = get("/api/v0/ledger", true).await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["balances"][0]["balance"], 4);
    assert_eq!(v["rules"][0]["id"], "ledger/chore-done");

    // The sample kitchen panel's Chores scene: the chores beside everyone's coins.
    let (status, json) = get("/api/v0/displays/kitchen-panel/scenes/chores", true).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        json.contains("Feed the cat") && json.contains("Juniper"),
        "{json}"
    );
    assert!(json.contains("\"text\":\"4\""), "{json}");
}

#[test]
fn the_event_log_keeps_ids_and_numbers_never_free_text() {
    let (store, reg, _) = household();
    let out = intent::request(
        &store,
        &reg,
        &Done,
        Request {
            actor: &Actor::Person("ada".into()),
            intent: "tasks.add_item",
            binding: None,
            params: params(json!({ "list": "groceries", "text": "A private note" })),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    let logged = store.ledger_events(1000).unwrap();
    let e = logged
        .iter()
        .rev()
        .find(|e| e.subject == "tasks.add_item")
        .unwrap();
    assert_eq!(e.detail["params"], json!({ "list": "groceries" }));
    assert!(
        !serde_json::to_string(&logged)
            .unwrap()
            .contains("A private note")
    );
}

#[test]
fn amounts_are_held_to_their_range_even_at_the_ends_of_i64() {
    let (store, reg, _) = household();
    let ask = |amount: i64| {
        intent::request(
            &store,
            &reg,
            &Done,
            Request {
                actor: &Actor::Person("ada".into()),
                intent: "ledger.post",
                binding: None,
                params: params(
                    json!({ "person": "pip", "unit": "ledger/coins", "amount": amount, "memo": "x" }),
                ),
            },
        )
        .unwrap()
    };
    // Through the intent path (an agent over MCP gets the same check): refused, never proposed.
    for bad in [i64::MIN, i64::MIN + 1, i64::MAX, 1_000_001, -1_000_001, 0] {
        assert!(
            matches!(ask(bad), Outcome::Denied { .. }),
            "{bad} must be refused"
        );
    }
    for ok in [1_000_000, -1_000_000, 1, -1] {
        assert!(matches!(ask(ok), Outcome::Proposed { .. }), "{ok}");
    }

    // A proposal that got in some other way still can't land it, and doesn't skew what waits.
    let mut forged =
        params(json!({ "person": "pip", "unit": "ledger/coins", "amount": i64::MIN, "memo": "x" }));
    store
        .add_proposal("forged", "ledger.post", None, &forged, "test", 600)
        .unwrap();
    let out = intent::decide(&store, &reg, &Done, &Actor::Admin, "forged", true).unwrap();
    assert!(matches!(out, Outcome::Failed { .. }), "{out:?}");
    assert!(store.postings(10).unwrap().is_empty());
    store
        .add_proposal("forged-2", "ledger.post", None, &forged, "test", 600)
        .unwrap();
    let r = ledger::report(&store, &reg, 10).unwrap();
    assert_eq!(balance(&r, "pip"), (0, 0), "{r}");

    // Directly: the ledger's executor and the store refuse it too.
    forged.insert("amount".into(), json!(i64::MIN));
    assert!(ledger::execute(&store, &reg, "ledger.post", &forged, None, "admin").is_err());
    let p = den_dash::store::ledger::NewPosting {
        person: "pip",
        unit: "ledger/coins",
        amount: i64::MIN,
        memo: "x",
        rule: None,
        event: None,
        proposal: None,
    };
    assert!(store.post(&p, "admin").is_err());
    assert!(
        store
            .post(
                &den_dash::store::ledger::NewPosting {
                    amount: i64::MAX,
                    ..p.clone()
                },
                "admin"
            )
            .is_err()
    );
    assert!(
        store
            .post(
                &den_dash::store::ledger::NewPosting { amount: 7, ..p },
                "admin"
            )
            .is_ok()
    );
    assert_eq!(
        balance(&ledger::report(&store, &reg, 10).unwrap(), "pip").0,
        7
    );
}

/// Ledger rules that can't always be worked out: two whose evaluation fails on a tick (one in its
/// `when`, one in its `memo`), one that never holds, and one whose person isn't a person's id.
const PICKY_PACK: &str = r#"
format = "den-dash/pack@0"
id = "picky"
name = "Picky rules"
version = "0.1.0"
description = "Ledger rules that can't always be worked out, for the ledger tests."
license = "Apache-2.0"

[[ledger.units]]
id = "points"
name = "Points"

# Holds on a tick, then reads a field no task has: the evaluation fails.
[[ledger.rules]]
id = "missing-field"
name = "Reads a missing field"
when = 'event.subject == "tasks.complete_item" && task.nope == 1'
person = "task.assignee"
unit = "points"
amount = 1
memo = '"x"'

# Holds on a tick with an assignee; its memo adds a number to text: the evaluation fails.
[[ledger.rules]]
id = "text-plus-number"
name = "Adds a number to text"
when = 'event.subject == "tasks.complete_item" && has(task.assignee)'
person = "task.assignee"
unit = "points"
amount = 1
memo = '"Points: " + event.seq'

# Never holds: no match, and nothing to say.
[[ledger.rules]]
id = "never"
name = "Never"
when = 'event.subject == "no.such.intent"'
person = "task.assignee"
unit = "points"
amount = 1
memo = '"x"'

# Holds, but its person is a number, not a person's id: no match either.
[[ledger.rules]]
id = "nobody"
name = "Nobody"
when = 'event.subject == "tasks.complete_item"'
person = "event.seq"
unit = "points"
amount = 1
memo = '"x"'
"#;

/// The household of [`household`], with the picky rules beside the built-in ones.
fn picky_household() -> (Store, Registry, Integrations) {
    let (store, _, ints) = household();
    let todo = pack::Pack::load(pack::Source::Builtin, &|p| match p {
        "den-pack.toml" => Some(TODO_PACK.as_bytes().to_vec()),
        "data/lists.toml" => Some(TODO_DATA.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    let picky = pack::Pack::load(pack::Source::Builtin, &|p| match p {
        "den-pack.toml" => Some(PICKY_PACK.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    let mut packs = pack::builtin();
    packs.push(todo);
    packs.push(picky);
    (store, Registry::from_packs(packs), ints)
}

/// What `f` logged (tracing, at info and above), as text.
fn logged<T>(f: impl FnOnce() -> T) -> (T, String) {
    #[derive(Clone, Default)]
    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let writer = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let out = tracing::subscriber::with_default(sub, f);
    let text = String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned();
    (out, text)
}

/// Every `ledger.rule_failed` in the event log, oldest first. (Reads the whole log: it moves the
/// ledger's cursor back, so call it last.)
fn rule_failed_events(store: &Store) -> Vec<den_dash::store::ledger::Event> {
    store.set_ledger_cursor(0).unwrap();
    store
        .ledger_events(10_000)
        .unwrap()
        .into_iter()
        .filter(|e| e.action == "ledger.rule_failed")
        .collect()
}

#[tokio::test]
async fn a_rule_that_can_t_be_worked_out_is_said_not_skipped_quietly() {
    use axum::body::Body;
    use axum::http::{Request as HttpRequest, StatusCode, header};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    let (store, reg, ints) = picky_household();
    // Two ticks in one read, and a grocery with no assignee.
    complete(&store, &reg, "juniper", "j1");
    complete(&store, &reg, "pip", "j2");
    complete_on(&store, &reg, "ada", "groceries", "g1");
    let (proposed, logs) = logged(|| ledger::scan(&store, &reg, &ints).unwrap());
    // The other rules aren't held up: the flat 5 is proposed for both chores.
    assert_eq!(proposed, 2, "{logs}");
    let w = waiting_postings(&store);
    assert!(
        w.iter().all(|p| p.params["rule"] == "ledger/chore-done"),
        "{w:?}"
    );

    // Each failing rule warns once per event it failed on, naming the rule and the event.
    let warnings: Vec<&str> = logs.lines().filter(|l| l.contains("WARN")).collect();
    // The missing field fails on all three ticks; adding a number to text on the two with an
    // assignee. The rule that never holds and the one with no person say nothing.
    assert_eq!(warnings.len(), 5, "{logs}");
    assert!(
        warnings
            .iter()
            .all(|l| l.contains("rule=picky/") && l.contains("event=")),
        "{logs}"
    );
    assert!(!logs.contains("picky/never"), "{logs}");
    assert!(
        !warnings.iter().any(|l| l.contains("picky/nobody")),
        "{logs}"
    );
    assert!(!logs.contains("Sweep the porch"), "no free text: {logs}");

    // Read again: nothing more proposed, nothing more failed; and a rule fails once per event.
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 0);
    let report = ledger::report(&store, &reg, 50).unwrap();
    let failed = report["failed"].as_array().unwrap().clone();
    assert_eq!(failed.len(), 5, "{report}");
    let first = failed.last().unwrap();
    assert_eq!(first["rule"], "picky/missing-field");
    assert_eq!(first["name"], "Reads a missing field");
    let seq = first["event"].as_i64().unwrap();
    assert!(!store.rule_failed("picky/missing-field", seq).unwrap());
    assert!(
        failed
            .iter()
            .all(|f| f["rule"] != "picky/never" && f["rule"] != "picky/nobody")
    );

    // Adults see it: /ledger and /api/v0/ledger.
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = den_dash::web::AppState::new(store, None);
    let store = &st.store;
    let app = den_dash::web::router(st.clone());
    let get = |uri: &str| {
        let req = HttpRequest::get(uri)
            .header(header::COOKIE, format!("dd_admin={ADMIN}"))
            .body(Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let body = res.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&body).into_owned())
        }
    };
    let (status, page) = get("/ledger").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("<h2>Rules that failed</h2>"), "{page}");
    assert!(
        page.contains(&format!(
            "A rule couldn't be worked out for event {seq}; its posting wasn't proposed"
        )) && page.contains("picky/missing-field"),
        "{page}"
    );
    let (status, json) = get("/api/v0/ledger").await;
    assert_eq!(status, StatusCode::OK);
    let v: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["failed"].as_array().unwrap().len(), 5, "{v}");
    assert_eq!(v["failed"][4]["event"], seq, "{v}");
    assert!(v["failed"][4]["at"].is_string(), "{v}");

    // The event log has one ledger.rule_failed per rule and event: ids and numbers only.
    let events = rule_failed_events(store);
    assert_eq!(events.len(), 5);
    for e in &events {
        let rule = e.detail["rule"].as_str().unwrap();
        assert!(rule.starts_with("picky/"), "{e:?}");
        assert_eq!(e.subject, rule);
        assert_eq!(e.actor, format!("ledger:{rule}"));
        assert_eq!(
            e.detail,
            json!({ "rule": rule, "event": e.detail["event"].as_i64().unwrap() })
        );
    }
    // The ledger's own events never match a rule, its failures included.
    assert_eq!(ledger::scan(store, &reg, &ints).unwrap(), 0);
    assert_eq!(rule_failed_events(store).len(), 5);
}

#[test]
fn a_rule_that_doesn_t_hold_says_nothing() {
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "j1");
    complete_on(&store, &reg, "ada", "groceries", "g1");
    let (proposed, logs) = logged(|| ledger::scan(&store, &reg, &ints).unwrap());
    assert_eq!(proposed, 1);
    assert!(!logs.contains("WARN"), "{logs}");
    let report = ledger::report(&store, &reg, 50).unwrap();
    assert_eq!(report["failed"], json!([]), "{report}");
    assert!(rule_failed_events(&store).is_empty());
}

#[test]
fn a_tick_whose_task_can_t_be_read_is_a_quiet_no_match() {
    // A tick of an item the list doesn't have (removed before the ledger read it, say): there is
    // no task to pay for, so the flat 5 doesn't match (its `task != null` guard), and that is not
    // a failure for an adult to act on: no posting, no warning, no ledger.rule_failed.
    let (store, reg, ints) = household();
    complete(&store, &reg, "juniper", "gone");
    let (proposed, logs) = logged(|| ledger::scan(&store, &reg, &ints).unwrap());
    assert_eq!(proposed, 0);
    assert!(!logs.contains("WARN"), "{logs}");
    let report = ledger::report(&store, &reg, 50).unwrap();
    assert_eq!(report["failed"], serde_json::json!([]), "{report}");
    assert!(rule_failed_events(&store).is_empty());
    // A tick that can be read still pays, through the same rule.
    complete(&store, &reg, "juniper", "j1");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
}

#[test]
fn the_withdrawn_line_follows_the_store_s_clock() {
    // A fixed-clock install (DEN_DASH_NOW) a long while back: an undo there is on the fixed day,
    // and the report counts "the last day" from the fixed moment, not the real one.
    let store = Store::open_in_memory().unwrap();
    store
        .fix_clock("2025-06-13T12:00:00Z".parse().unwrap())
        .unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    let (reg, ints) = (Registry::builtin_only(), Integrations::inert());
    let day = today(&store);
    assert_eq!(day.to_string(), "2025-06-13");
    let out = intent::request(
        &store,
        &reg,
        &Done,
        Request {
            actor: &Actor::Person("pip".into()),
            intent: "tasks.complete_item",
            binding: None,
            params: params(
                json!({ "list": "chores", "item": format!("chore-feed-the-cat-{day}") }),
            ),
        },
    )
    .unwrap();
    assert!(matches!(out, Outcome::Executed { .. }), "{out:?}");
    assert_eq!(ledger::scan(&store, &reg, &ints).unwrap(), 1);
    let tick = store
        .recent_events(20)
        .unwrap()
        .into_iter()
        .find(|e| e.subject == "tasks.complete_item")
        .unwrap();
    assert_eq!(
        store
            .undo_completion(tick.seq, "display:kitchen-panel")
            .unwrap(),
        1
    );
    let report = ledger::report(&store, &reg, 10).unwrap();
    let w = report["withdrawn"].as_array().unwrap();
    assert_eq!(w.len(), 1, "{report}");
    assert_eq!(w[0]["at"], "2025-06-13T12:00:00Z");
    let pip = report["balances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["person"] == "pip")
        .unwrap();
    assert_eq!(pip["withdrawn"], 2, "{report}");
    // Two days on, on that install's clock: it has left the window.
    store
        .fix_clock("2025-06-15T12:00:00Z".parse().unwrap())
        .unwrap();
    let report = ledger::report(&store, &reg, 10).unwrap();
    assert_eq!(report["withdrawn"], json!([]), "{report}");
}
