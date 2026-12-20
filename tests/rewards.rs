//! Rewards that spend coins (D50, ADR 0005), the server's part: rewards kept on Settings, requests
//! that hold their price, an adult's yes or no, expiry on the store's clock, releases, Give or take
//! on `/ledger`, the export, and a log that keeps ids and numbers only. Asking at the wall (the
//! `rewards.*` intents and the card) comes later; these tests ask through the store, as the wall
//! will.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::integration_host::Integrations;
use den_dash::pack::{self, Registry};
use den_dash::store::ledger::NewPosting;
use den_dash::store::rewards::{Ask, Refusal, Release, RequestState};
use den_dash::store::{Store, StoreError};
use den_dash::{samples, web};
use http_body_util::BodyExt;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const COINS: &str = "ledger/coins";
/// Names and a memo no event may carry.
const PERSON: &str = "Marigold Quince";
const REWARD: &str = "Zeppelin ride";
const OTHER_REWARD: &str = "Velvet kite";
const MEMO: &str = "Envelope from the attic";
/// Words of the refusals, which go to the page only.
const WORDED: [&str; 4] = ["free now", "held for", "you have", "answer those first"];

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn units() -> Vec<String> {
    vec![COINS.to_string()]
}

/// The sample household, and a child of our own (with a name no event may carry). Their id.
fn household(s: &Store) -> String {
    s.install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    s.add_person(PERSON, Role::Child, None, "test").unwrap()
}

fn store() -> (Store, String) {
    let s = Store::open_in_memory().unwrap();
    let kid = household(&s);
    (s, kid)
}

/// An adult's posting for `person`, as an approved proposal would land.
fn post(s: &Store, person: &str, amount: i64) -> i64 {
    s.post(
        &NewPosting {
            person,
            unit: COINS,
            amount,
            memo: MEMO,
            rule: None,
            event: None,
            proposal: None,
        },
        "admin",
    )
    .unwrap()
}

fn ask(
    s: &Store,
    reward: i64,
    person: &str,
) -> Result<den_dash::store::rewards::RewardRequest, StoreError> {
    s.ask_reward(
        &Ask {
            reward,
            person,
            display: Some("kitchen-panel"),
            units: &units(),
        },
        &format!("person:{person}"),
    )
}

/// The refusal's code and words, or a panic.
fn refusal<T: std::fmt::Debug>(r: Result<T, StoreError>) -> (Refusal, String) {
    match r {
        Err(StoreError::Refused(x)) => (x.reason, x.message),
        other => panic!("not refused: {other:?}"),
    }
}

/// Every event in the log (the ledger's cursor goes back to the start).
fn events(s: &Store) -> Vec<den_dash::store::ledger::Event> {
    s.set_ledger_cursor(0).unwrap();
    s.ledger_events(100_000).unwrap()
}

fn actions(s: &Store, action: &str) -> Vec<Value> {
    events(s)
        .into_iter()
        .filter(|e| e.action == action)
        .map(|e| e.detail)
        .collect()
}

fn at(text: &str) -> jiff::Timestamp {
    text.parse().unwrap()
}

#[test]
fn each_refusal_of_an_ask_has_its_code_and_its_words() {
    let (s, kid) = store();
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let kite = s
        .add_reward(OTHER_REWARD, COINS, 10, &units(), "admin")
        .unwrap();

    // Too few coins: nothing yet.
    let (why, words) = refusal(ask(&s, ride.id, &kid));
    assert_eq!(why, Refusal::Balance);
    assert_eq!(why.code(), "balance");
    assert_eq!(words, "That needs 40 coins; you have 0 free.");

    // 35 coins, 10 held for the kite: 25 free.
    post(&s, &kid, 35);
    let held = ask(&s, kite.id, &kid).unwrap();
    assert_eq!((held.state, held.price), (RequestState::Waiting, 10));
    let (why, words) = refusal(ask(&s, ride.id, &kid));
    assert_eq!(why, Refusal::Balance);
    assert_eq!(
        words,
        "That needs 40 coins; you have 25 free (10 are held for a request)."
    );
    let a = s.account(&kid, COINS).unwrap();
    assert_eq!((a.balance, a.held, a.available), (35, 10, 25));

    // Three waiting, in any unit: the fourth is refused, though the coins are there.
    ask(&s, kite.id, &kid).unwrap();
    ask(&s, kite.id, &kid).unwrap();
    let (why, words) = refusal(ask(&s, kite.id, &kid));
    assert_eq!((why, why.code()), (Refusal::ThreeWaiting, "three_waiting"));
    assert_eq!(
        words,
        "You have three requests waiting; an adult answers them first."
    );

    // A removed reward, and a unit no pack declares any more.
    let (s, kid) = store();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let kite = s
        .add_reward(OTHER_REWARD, COINS, 10, &units(), "admin")
        .unwrap();
    s.remove_reward(ride.id, "admin").unwrap();
    let (why, _) = refusal(ask(&s, ride.id, &kid));
    assert_eq!(
        (why, why.code()),
        (Refusal::RewardRemoved, "reward_removed")
    );
    let (why, _) = refusal(s.ask_reward(
        &Ask {
            reward: kite.id,
            person: &kid,
            display: None,
            units: &[],
        },
        "test",
    ));
    assert_eq!((why, why.code()), (Refusal::UnitGone, "unit_gone"));
    // Nothing was held by any refusal.
    assert!(s.waiting_requests().unwrap().is_empty());
    // An agent isn't a person who asks; nor is someone who isn't there.
    for who in ["house-helper", "nobody"] {
        assert!(matches!(ask(&s, kite.id, who), Err(StoreError::Invalid(_))));
    }
}

/// Two screens ask at once, each through its own connection to the one database: the price fits
/// once, so exactly one ask passes.
#[test]
fn two_racing_asks_can_t_both_pass() {
    let dir = tempfile::tempdir().unwrap();
    let path = den_dash::store::prepare_data_dir(dir.path()).unwrap();
    let (kid, reward) = {
        let s = Store::open(&path).unwrap();
        let kid = household(&s);
        post(&s, &kid, 50);
        let r = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
        (kid, r.id)
    };
    for round in 0..10 {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let outcomes: Vec<_> = (0..2)
            .map(|_| {
                let (path, kid, barrier) = (path.clone(), kid.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let s = Store::open(&path).unwrap();
                    barrier.wait();
                    ask(&s, reward, &kid)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        let passed = outcomes.iter().filter(|o| o.is_ok()).count();
        assert_eq!(passed, 1, "round {round}: {outcomes:?}");
        let refused = outcomes
            .into_iter()
            .find(|o| o.is_err())
            .map(refusal)
            .unwrap();
        assert_eq!(refused.0, Refusal::Balance);
        // Free the coins for the next round: an adult says no.
        let s = Store::open(&path).unwrap();
        let w = s.waiting_requests().unwrap();
        assert_eq!(w.len(), 1);
        s.decide_request(w[0].id, false, "admin").unwrap();
    }
}

#[test]
fn a_yes_spends_the_price_and_a_no_posts_nothing() {
    let (s, kid) = store();
    post(&s, &kid, 50);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    let spent = s.decide_request(r.id, true, "admin").unwrap();
    assert_eq!(spent.state, RequestState::Spent);
    assert_eq!(spent.decided_by.as_deref(), Some("admin"));
    let p = &s.postings(1).unwrap()[0];
    assert_eq!(Some(p.seq), spent.posting);
    assert_eq!((p.amount, p.memo.as_str()), (-40, "Reward: Zeppelin ride"));
    assert_eq!((p.approved_by.as_str(), p.rule.as_deref()), ("admin", None));
    let a = s.account(&kid, COINS).unwrap();
    assert_eq!((a.balance, a.held, a.available), (10, 0, 10));
    // Answered once.
    let (why, _) = refusal(s.decide_request(r.id, false, "admin"));
    assert_eq!((why, why.code()), (Refusal::NotWaiting, "not_waiting"));

    let kite = s
        .add_reward(OTHER_REWARD, COINS, 5, &units(), "admin")
        .unwrap();
    let r = ask(&s, kite.id, &kid).unwrap();
    let postings = s.postings(100).unwrap().len();
    let no = s
        .decide_request(r.id, false, "display:kitchen-panel")
        .unwrap();
    assert_eq!(no.state, RequestState::Declined);
    assert_eq!(no.decided_by.as_deref(), Some("display:kitchen-panel"));
    assert_eq!(s.postings(100).unwrap().len(), postings);
    assert_eq!(s.account(&kid, COINS).unwrap().held, 0);
    let spent = actions(&s, "reward.spent");
    assert_eq!(spent.len(), 1);
    assert_eq!(spent[0]["posting"], p.seq);
    assert_eq!(actions(&s, "reward.declined").len(), 1);

    // A person withdraws their own; not someone else's.
    let r = ask(&s, kite.id, &kid).unwrap();
    assert!(s.withdraw_request(r.id, "pip", "person:pip").is_err());
    let w = s.withdraw_request(r.id, &kid, "person:x").unwrap();
    assert_eq!(w.state, RequestState::Withdrawn);
    let (why, _) = refusal(s.withdraw_request(r.id, &kid, "person:x"));
    assert_eq!(why, Refusal::NotWaiting);
}

#[test]
fn a_yes_that_no_longer_fits_is_refused_and_the_request_keeps_waiting() {
    let (s, kid) = store();
    post(&s, &kid, 50);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    // A fine, posted meanwhile.
    post(&s, &kid, -20);
    let postings = s.postings(100).unwrap().len();
    let (why, words) = refusal(s.decide_request(r.id, true, "admin"));
    assert_eq!(why, Refusal::Balance);
    assert_eq!(
        words,
        "Marigold Quince has 30 coins free now, less than 40: say no, or give coins first."
    );
    assert_eq!(s.postings(100).unwrap().len(), postings);
    assert_eq!(
        s.reward_request(r.id).unwrap().unwrap().state,
        RequestState::Waiting
    );
    // Coins given: the yes fits again.
    post(&s, &kid, 10);
    assert_eq!(
        s.decide_request(r.id, true, "admin").unwrap().state,
        RequestState::Spent
    );
}

#[test]
fn a_yes_never_leaves_the_other_requests_holding_more_than_there_is() {
    let (s, kid) = store();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let first = ask(&s, ride.id, &kid).unwrap();
    let second = ask(&s, ride.id, &kid).unwrap();
    // 70 left after a fine: either request alone fits, but a yes would leave the other holding
    // 40 of 30.
    post(&s, &kid, -30);
    let (why, words) = refusal(s.decide_request(first.id, true, "admin"));
    assert_eq!(why, Refusal::Balance);
    assert!(
        words.contains("has 30 coins free now, less than 40"),
        "{words}"
    );
    // A no to one frees the other's yes.
    s.decide_request(second.id, false, "admin").unwrap();
    assert_eq!(
        s.decide_request(first.id, true, "admin").unwrap().state,
        RequestState::Spent
    );
    let a = s.account(&kid, COINS).unwrap();
    assert_eq!((a.balance, a.held), (30, 0));
}

#[test]
fn a_price_change_leaves_waiting_requests_and_a_removal_releases_them() {
    let (s, kid) = store();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    let changed = s
        .change_reward(ride.id, "Zeppelin ride, long", 60, "admin")
        .unwrap();
    assert_eq!((changed.price, changed.unit.as_str()), (60, COINS));
    let still = s.reward_request(r.id).unwrap().unwrap();
    assert_eq!(
        (still.price, still.name.as_str(), still.state),
        (40, REWARD, RequestState::Waiting)
    );
    assert_eq!(s.account(&kid, COINS).unwrap().held, 40);
    // A new ask holds the new price.
    assert_eq!(ask(&s, ride.id, &kid).unwrap().price, 60);
    // The yes spends the price it was asked at, under the name it had.
    s.decide_request(r.id, true, "admin").unwrap();
    let p = &s.postings(1).unwrap()[0];
    assert_eq!((p.amount, p.memo.as_str()), (-40, "Reward: Zeppelin ride"));
    let logged = actions(&s, "reward.changed");
    assert_eq!(logged[0]["price"], 60);
    assert_eq!(logged[0]["old_price"], 40);

    // Removed: its waiting request is released at once; the reward is kept, soft.
    assert_eq!(s.remove_reward(ride.id, "admin").unwrap(), 1);
    assert!(s.waiting_requests().unwrap().is_empty());
    assert_eq!(s.account(&kid, COINS).unwrap().held, 0);
    assert!(s.reward(ride.id).unwrap().unwrap().removed_at.is_some());
    assert!(s.rewards().unwrap().is_empty());
    let released = actions(&s, "reward.released");
    assert_eq!(released.len(), 1);
    assert_eq!(released[0]["reason"], "reward_removed");
    // Gone means gone: it can't be changed or removed again.
    assert!(s.change_reward(ride.id, "X", 1, "admin").is_err());
    assert!(s.remove_reward(ride.id, "admin").is_err());
}

#[test]
fn a_removed_person_s_requests_are_released() {
    let (s, kid) = store();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    s.remove_person(&kid, "admin").unwrap();
    let gone = s.reward_request(r.id).unwrap().unwrap();
    assert_eq!(
        (gone.state, gone.reason),
        (RequestState::Released, Some(Release::PersonRemoved))
    );
    let removed = actions(&s, "people.removed");
    assert_eq!(removed.last().unwrap()["requests_released"], 1);
}

/// Someone made an agent or a robot, on Settings or by a household file, holds nothing: their
/// waiting requests are released, as for someone removed.
#[test]
fn someone_made_an_agent_or_a_robot_holds_nothing() {
    let (s, kid) = store();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    s.update_person(
        &kid,
        PERSON,
        Role::Service,
        Some(fixture::ServiceKind::Robot),
        "admin",
    )
    .unwrap();
    let gone = s.reward_request(r.id).unwrap().unwrap();
    assert_eq!(
        (gone.state, gone.reason),
        (RequestState::Released, Some(Release::PersonRemoved))
    );
    assert!(s.held().unwrap().is_empty());

    // By a household file: Pip, kept, is now an agent.
    let s = Store::open_in_memory().unwrap();
    let f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    s.install_fixture(&f, "test").unwrap();
    post(&s, "pip", 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, "pip").unwrap();
    let mut g = f.clone();
    for p in &mut g.people {
        if p.id == "pip" {
            p.role = Role::Service;
            p.kind = Some(fixture::ServiceKind::Agent);
        }
    }
    g.chores.iter_mut().for_each(|c| {
        c.assignee = None;
        c.turns.clear();
    });
    s.replace_household(&g, "test").unwrap();
    let gone = s.reward_request(r.id).unwrap().unwrap();
    assert_eq!(
        (gone.state, gone.reason),
        (RequestState::Released, Some(Release::PersonRemoved))
    );
}

/// Reading what is held takes no write lock (the card reads it on every render): it answers while
/// another connection holds one, when nothing has run out.
#[test]
fn reading_the_holds_takes_no_write_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = den_dash::store::prepare_data_dir(dir.path()).unwrap();
    let s = Store::open(&path).unwrap();
    let kid = household(&s);
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    let other = rusqlite::Connection::open(&path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let began = std::time::Instant::now();
    assert_eq!(s.held().unwrap().len(), 1);
    assert_eq!(s.account(&kid, COINS).unwrap().available, 60);
    assert_eq!(s.waiting_requests().unwrap().len(), 1);
    assert_eq!(
        s.reward_request(r.id).unwrap().unwrap().state,
        RequestState::Waiting
    );
    assert!(began.elapsed() < std::time::Duration::from_secs(1));
    other.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn a_request_runs_out_after_seven_days_on_the_store_s_clock() {
    let (s, kid) = store();
    s.fix_clock(at("2026-12-01T10:00:00Z")).unwrap();
    post(&s, &kid, 100);
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let r = ask(&s, ride.id, &kid).unwrap();
    assert_eq!(r.asked_at, at("2026-12-01T10:00:00Z").as_second());
    s.fix_clock(at("2026-12-08T09:59:59Z")).unwrap();
    assert_eq!(s.waiting_requests().unwrap().len(), 1);
    assert_eq!(s.account(&kid, COINS).unwrap().held, 40);
    // A week to the second: released at the next read, and nothing is held.
    s.fix_clock(at("2026-12-08T10:00:00Z")).unwrap();
    assert_eq!(s.account(&kid, COINS).unwrap().held, 0);
    let gone = s.reward_request(r.id).unwrap().unwrap();
    assert_eq!(
        (gone.state, gone.reason),
        (RequestState::Released, Some(Release::Expired))
    );
    assert_eq!(
        gone.decided_at,
        Some(at("2026-12-08T10:00:00Z").as_second())
    );
    let (why, _) = refusal(s.decide_request(r.id, true, "admin"));
    assert_eq!(why, Refusal::NotWaiting);
    let released = actions(&s, "reward.released");
    assert_eq!(released.len(), 1);
    assert_eq!(released[0]["reason"], "expired");

    // The ledger's regular pass releases them too, with nothing else reading.
    let r = ask(&s, ride.id, &kid).unwrap();
    s.fix_clock(at("2026-12-16T00:00:00Z")).unwrap();
    den_dash::ledger::scan(&s, &Registry::builtin_only(), &Integrations::inert()).unwrap();
    let state: String = {
        // Read the row as it is, not through a read that would release it itself.
        s.set_ledger_cursor(0).unwrap();
        let e = s.ledger_events(100_000).unwrap();
        e.iter()
            .filter(|e| e.action == "reward.released")
            .find(|e| e.detail["request"] == r.id)
            .map(|e| e.detail["reason"].as_str().unwrap().to_string())
            .unwrap()
    };
    assert_eq!(state, "expired");
}

#[test]
fn an_export_brings_back_waiting_requests_and_releases_those_that_ran_out_meanwhile() {
    let from = tempfile::tempdir().unwrap();
    let db = den_dash::store::prepare_data_dir(from.path()).unwrap();
    let (kid, early, late) = {
        let s = Store::open(&db).unwrap();
        let kid = household(&s);
        s.fix_clock(at("2026-12-01T10:00:00Z")).unwrap();
        post(&s, &kid, 100);
        let ride = s.add_reward(REWARD, COINS, 30, &units(), "admin").unwrap();
        let early = ask(&s, ride.id, &kid).unwrap();
        s.fix_clock(at("2026-12-05T10:00:00Z")).unwrap();
        let late = ask(&s, ride.id, &kid).unwrap();
        (kid, early, late)
    };
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("export.db");
    den_dash::ops::export(from.path(), &file).unwrap();
    // The readable export lists them beside the postings.
    let readable = out.path().join("readable");
    den_dash::readable::write(&file, &readable).unwrap();
    let ledger = std::fs::read_to_string(readable.join("ledger.md")).unwrap();
    assert!(
        ledger.contains("## Rewards") && ledger.contains("## Requests for rewards"),
        "{ledger}"
    );
    assert_eq!(ledger.matches(REWARD).count(), 3, "{ledger}");

    let restore = |now: &str| {
        let to = tempfile::tempdir().unwrap();
        let data = to.path().join("data");
        den_dash::ops::restore(&file, &data).unwrap();
        let s = Store::open(&data.join(den_dash::store::DB_FILE)).unwrap();
        s.fix_clock(at(now)).unwrap();
        (to, s)
    };
    // Restored the next day: both wait again, from when they were asked.
    let (_keep, s) = restore("2026-12-06T10:00:00Z");
    let w = s.waiting_requests().unwrap();
    assert_eq!(
        w.iter().map(|r| (r.id, r.asked_at)).collect::<Vec<_>>(),
        [(early.id, early.asked_at), (late.id, late.asked_at)]
    );
    assert_eq!(s.account(&kid, COINS).unwrap().held, 60);
    assert_eq!(s.rewards().unwrap()[0].name, REWARD);

    // Restored after the first one's week: it is released at the first read; the other waits.
    let (_keep, s) = restore("2026-12-09T10:00:00Z");
    assert_eq!(s.account(&kid, COINS).unwrap().held, 30);
    let gone = s.reward_request(early.id).unwrap().unwrap();
    assert_eq!(
        (gone.state, gone.reason),
        (RequestState::Released, Some(Release::Expired))
    );
    assert_eq!(
        s.reward_request(late.id).unwrap().unwrap().state,
        RequestState::Waiting
    );
}

/// An always-true rule, in a pack of its own: it would pay Pip for every event it is shown.
const ALWAYS_PACK: &str = r#"
format = "den-dash/pack@0"
id = "always"
name = "Always"
version = "0.1.0"
description = "A rule that holds for every event."
license = "Apache-2.0"

[[ledger.units]]
id = "points"
name = "Points"

[[ledger.rules]]
id = "anything"
name = "Anything"
when = "true"
person = '"pip"'
unit = "points"
amount = 1
memo = '"x"'
"#;

#[test]
fn no_rule_feeds_on_rewards() {
    let always = pack::Pack::load(pack::Source::Builtin, &|p| match p {
        "den-pack.toml" => Some(ALWAYS_PACK.as_bytes().to_vec()),
        _ => None,
    })
    .unwrap();
    let mut packs = pack::builtin();
    packs.push(always);
    let reg = Registry::from_packs(packs);
    let ints = Integrations::inert();
    let (s, kid) = store();
    let scan = |s: &Store| den_dash::ledger::scan(s, &reg, &ints).unwrap();
    let points = |s: &Store| {
        s.waiting_proposals()
            .unwrap()
            .into_iter()
            .filter(|p| p.params["unit"] == "always/points")
            .count()
    };
    // The install's own events first; they match, as anything would.
    scan(&s);
    let before = points(&s);
    assert!(before > 0, "the rule holds for other events");

    // Every reward event there is, and the intents' events of rewards.*.
    post(&s, &kid, 100);
    scan(&s);
    let before = points(&s);
    let ride = s.add_reward(REWARD, COINS, 10, &units(), "admin").unwrap();
    s.change_reward(ride.id, REWARD, 20, "admin").unwrap();
    let a = ask(&s, ride.id, &kid).unwrap();
    s.decide_request(a.id, true, "admin").unwrap();
    let b = ask(&s, ride.id, &kid).unwrap();
    s.decide_request(b.id, false, "admin").unwrap();
    let c = ask(&s, ride.id, &kid).unwrap();
    s.withdraw_request(c.id, &kid, "person:x").unwrap();
    let d = ask(&s, ride.id, &kid).unwrap();
    s.remove_reward(ride.id, "admin").unwrap();
    s.give_or_take(&kid, COINS, 5, MEMO, "admin").unwrap();
    s.give_or_take(&kid, COINS, -5, MEMO, "admin").unwrap();
    for (action, subject) in [
        ("intent.denied", "rewards.decide"),
        ("intent.executed", "rewards.request"),
        ("intent.proposed", "rewards.decide"),
        ("intent.executed", "rewards.withdraw"),
    ] {
        s.log(
            "admin",
            action,
            subject,
            &serde_json::json!({ "reason": "balance" }),
        )
        .unwrap();
    }
    let kinds: Vec<String> = events(&s)
        .into_iter()
        .filter(|e| e.action.starts_with("reward.") || e.subject.starts_with("rewards."))
        .map(|e| e.action)
        .collect();
    for want in [
        "reward.created",
        "reward.changed",
        "reward.requested",
        "reward.spent",
        "reward.declined",
        "reward.withdrawn",
        "reward.removed",
        "reward.released",
        "intent.denied",
    ] {
        assert!(kinds.iter().any(|k| k == want), "{want}: {kinds:?}");
    }
    assert_eq!(d.state, RequestState::Waiting);
    s.set_ledger_cursor(0).unwrap();
    // Every event read again: none of these proposes anything more.
    scan(&s);
    assert_eq!(points(&s), before);
}

// --- the pages -------------------------------------------------------------------------------------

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

fn get(uri: &str, signed_in: bool) -> Request<Body> {
    let mut r = Request::get(uri).header(header::HOST, "den.example");
    if signed_in {
        r = r.header(header::COOKIE, format!("dd_admin={ADMIN}"));
    }
    r.body(Body::empty()).unwrap()
}

fn form(uri: &str, body: &str) -> Request<Body> {
    Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::ORIGIN, "http://den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn app() -> (Arc<web::AppState>, Router, String) {
    let (s, kid) = store();
    s.add_admin_session(ADMIN, 3600).unwrap();
    let st = web::AppState::new(s, None);
    (st.clone(), web::router(st), kid)
}

/// The same POSTs, without the session and from another site: both refused.
async fn guarded(app: &Router, uri: &str, body: &str) {
    let r = send(
        app,
        Request::post(uri)
            .header(header::HOST, "den.example")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{uri} signed out");
    let mut cross = form(uri, body);
    cross
        .headers_mut()
        .insert(header::ORIGIN, "http://elsewhere.example".parse().unwrap());
    assert_eq!(
        send(app, cross).await.status,
        StatusCode::FORBIDDEN,
        "{uri} cross-site"
    );
}

#[tokio::test]
async fn give_or_take_on_the_ledger_page() {
    let (st, app, kid) = app();
    let s = &st.store;
    let body = |way: &str, amount: &str, memo: &str| {
        format!(
            "person={kid}&unit=ledger%2Fcoins&way={way}&amount={amount}&memo={}",
            enc(memo)
        )
    };
    guarded(&app, "/ledger/give-or-take", &body("give", "5", MEMO)).await;
    assert!(s.postings(10).unwrap().is_empty());

    // The form is on the page, with people but not agents.
    let r = send(&app, get("/ledger", true)).await;
    assert!(r.body.contains("<h2>Give or take</h2>"), "{}", r.body);
    assert!(r.body.contains(PERSON) && !r.body.contains("House helper"));

    // A give, then a take.
    let r = send(
        &app,
        form("/ledger/give-or-take", &body("give", "50", MEMO)),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = send(&app, form("/ledger/give-or-take", &body("take", "8", MEMO))).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let p = s.postings(10).unwrap();
    assert_eq!(
        p.iter().map(|p| p.amount).collect::<Vec<_>>(),
        [-8, 50],
        "newest first"
    );
    assert!(
        p.iter()
            .all(|p| p.approved_by == "admin" && p.rule.is_none() && p.memo == MEMO)
    );
    assert_eq!(actions(s, "ledger.given")[0]["posting"], p[1].seq);
    assert_eq!(actions(s, "ledger.taken")[0]["posting"], p[0].seq);
    assert_eq!(actions(s, "ledger.posted").len(), 2);

    // 42 now, 30 held: a take of 13 would take held coins.
    let ride = s.add_reward(REWARD, COINS, 30, &units(), "admin").unwrap();
    ask(s, ride.id, &kid).unwrap();
    let logged = events(s).len();
    let r = send(
        &app,
        form("/ledger/give-or-take", &body("take", "13", MEMO)),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body.contains(
            "30 of Marigold Quince&#39;s coins are held for requests; answer those first."
        ),
        "{}",
        r.body
    );
    // 12 is fine; then below zero is refused (nothing is held for Pip).
    let r = send(
        &app,
        form("/ledger/give-or-take", &body("take", "12", MEMO)),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = send(
        &app,
        form(
            "/ledger/give-or-take",
            "person=pip&unit=ledger%2Fcoins&way=take&amount=1&memo=x",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body
            .contains("Pip has 0 coins; a take can&#39;t go below zero."),
        "{}",
        r.body
    );
    // The refusals logged nothing (the take of 12 logged its two events).
    assert_eq!(events(s).len(), logged + 2);

    // Held and free on the balances, where they differ.
    let r = send(&app, get("/ledger", true)).await;
    assert!(
        r.body.contains(&format!(
            "<td>{PERSON}</td><td>Coins</td><td>30</td><td>30</td><td>0</td>"
        )),
        "{}",
        r.body
    );
    let r = send(&app, get("/api/v0/ledger", true)).await;
    let v: Value = serde_json::from_str(&r.body).unwrap();
    let mine = v["balances"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["person"] == kid.as_str())
        .unwrap()
        .clone();
    assert_eq!(
        (mine["held"].as_i64(), mine["available"].as_i64()),
        (Some(30), Some(0))
    );

    // Bad forms: each is refused with nothing posted.
    let posted = s.postings(100).unwrap().len();
    for bad in [
        body("give", "0", MEMO),
        body("give", "1000001", MEMO),
        body("give", "-5", MEMO),
        body("give", "two", MEMO),
        body("give", "5", ""),
        body("give", "5", "   "),
        body("give", "5", &"m".repeat(201)),
        body("give", "5", "a\u{7}bell"),
        body("lend", "5", MEMO),
        "person=house-helper&unit=ledger%2Fcoins&way=give&amount=5&memo=x".to_string(),
        "person=nobody&unit=ledger%2Fcoins&way=give&amount=5&memo=x".to_string(),
        format!("person={kid}&unit=ledger%2Fstars&way=give&amount=5&memo=x"),
        format!("person={kid}&way=give&amount=5&memo=x"),
    ] {
        let r = send(&app, form("/ledger/give-or-take", &bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.body);
    }
    // At the ends of the range.
    let r = send(
        &app,
        form("/ledger/give-or-take", &body("give", "1000000", MEMO)),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(s.postings(100).unwrap().len(), posted + 1);
    assert_log_has_no_free_text(s);
}

#[tokio::test]
async fn settings_rewards_adds_changes_removes_and_decides() {
    let (st, app, kid) = app();
    let s = &st.store;
    // The page is the signed-in admin's, and linked from Settings.
    let r = send(&app, get("/settings/rewards", false)).await;
    assert!(r.status.is_redirection(), "{}", r.status);
    let r = send(&app, get("/settings", true)).await;
    assert!(r.body.contains("href=\"/settings/rewards\""), "{}", r.body);
    let add = format!("name={}&unit=ledger%2Fcoins&price=40", enc(REWARD));
    guarded(&app, "/settings/rewards", &add).await;
    assert!(s.rewards().unwrap().is_empty());

    let r = send(&app, form("/settings/rewards", &add)).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let ride = s.rewards().unwrap().remove(0);
    assert_eq!(
        (ride.name.as_str(), ride.unit.as_str(), ride.price),
        (REWARD, COINS, 40)
    );
    // Refused: a bad price, a name too long or with a control character, an undeclared unit.
    for bad in [
        "name=X&unit=ledger%2Fcoins&price=0".to_string(),
        "name=X&unit=ledger%2Fcoins&price=1000001".to_string(),
        "name=X&unit=ledger%2Fcoins&price=lots".to_string(),
        format!("name={}&unit=ledger%2Fcoins&price=1", "n".repeat(81)),
        "name=a%0Ab&unit=ledger%2Fcoins&price=1".to_string(),
        "name=&unit=ledger%2Fcoins&price=1".to_string(),
        "name=X&unit=ledger%2Fstars&price=1".to_string(),
    ] {
        let r = send(&app, form("/settings/rewards", &bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(s.rewards().unwrap().len(), 1);

    // Changed: the name and price. Escaped on the page.
    let uri = format!("/settings/rewards/{}", ride.id);
    guarded(&app, &uri, "name=Y&price=5").await;
    let r = send(
        &app,
        form(&uri, &format!("name={}&price=45", enc("Ride <up>"))),
    )
    .await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = send(&app, get("/settings/rewards", true)).await;
    assert!(r.body.contains("Ride &lt;up&gt;") && !r.body.contains("Ride <up>"));

    // Two requests waiting; a fine; the yes for one no longer fits.
    post(s, &kid, 100);
    let first = ask(s, ride.id, &kid).unwrap();
    let second = ask(s, ride.id, &kid).unwrap();
    post(s, &kid, -20);
    let r = send(&app, get("/settings/rewards", true)).await;
    assert!(
        r.body.contains("<h2>Waiting</h2>") && r.body.contains(PERSON),
        "{}",
        r.body
    );
    let decide = |id: i64| format!("/settings/rewards/requests/{id}");
    guarded(&app, &decide(first.id), "answer=yes").await;
    let r = send(&app, form(&decide(first.id), "answer=yes")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(
        r.body.contains(
            "Marigold Quince has 35 coins free now, less than 45: say no, or give coins first."
        ),
        "{}",
        r.body
    );
    let denied = actions(s, "intent.denied");
    assert_eq!(denied.len(), 1);
    assert_eq!(
        denied[0],
        serde_json::json!({ "reason": "balance", "request": first.id })
    );
    let e = events(s)
        .into_iter()
        .find(|e| e.action == "intent.denied")
        .unwrap();
    assert_eq!(
        (e.subject.as_str(), e.actor.as_str()),
        ("rewards.decide", "admin")
    );
    // No to the second; then the first's yes fits.
    let r = send(&app, form(&decide(second.id), "answer=no")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let r = send(&app, form(&decide(first.id), "answer=yes")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(s.account(&kid, COINS).unwrap().balance, 35);
    // Answered already: refused, logged with its code only.
    let r = send(&app, form(&decide(first.id), "answer=no")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(actions(s, "intent.denied")[1]["reason"], "not_waiting");
    for bad in ["answer=maybe", ""] {
        let r = send(&app, form(&decide(first.id), bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    let r = send(&app, form("/settings/rewards/requests/x", "answer=yes")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Removed, with a request waiting: released.
    let third = ask(s, ride.id, &kid).unwrap_err();
    assert_eq!(refusal::<()>(Err(third)).0, Refusal::Balance);
    post(s, &kid, 100);
    let waiting = ask(s, ride.id, &kid).unwrap();
    let remove = format!("/settings/rewards/{}/remove", ride.id);
    guarded(&app, &remove, "").await;
    let r = send(&app, form(&remove, "")).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    assert_eq!(
        s.reward_request(waiting.id).unwrap().unwrap().reason,
        Some(Release::RewardRemoved)
    );
    let r = send(&app, form(&remove, "")).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_log_has_no_free_text(s);
}

/// No event's action, subject or detail carries a reward's name, a memo, a person's name or the
/// words of a refusal (ids, like a person's `marigold-quince`, may be there).
fn assert_log_has_no_free_text(s: &Store) {
    let all = events(s);
    assert!(
        all.iter()
            .any(|e| e.action.starts_with("reward.") || e.action.starts_with("ledger."))
    );
    for e in all {
        let text = format!("{} {} {}", e.action, e.subject, e.detail);
        for bad in [
            REWARD,
            OTHER_REWARD,
            "Ride",
            MEMO,
            PERSON,
            "Marigold",
            "Reward:",
        ]
        .into_iter()
        .chain(WORDED)
        {
            assert!(!text.contains(bad), "{bad} in {text}");
        }
    }
}

#[test]
fn the_log_keeps_ids_and_numbers_through_a_run_with_refusals() {
    let (s, kid) = store();
    let ride = s.add_reward(REWARD, COINS, 40, &units(), "admin").unwrap();
    let kite = s
        .add_reward(OTHER_REWARD, COINS, 1, &units(), "admin")
        .unwrap();
    let _ = ask(&s, ride.id, &kid);
    s.give_or_take(&kid, COINS, 45, MEMO, "admin").unwrap();
    let _ = s.give_or_take(&kid, COINS, -100, MEMO, "admin");
    let a = ask(&s, ride.id, &kid).unwrap();
    let _ = s.give_or_take(&kid, COINS, -10, MEMO, "admin");
    ask(&s, kite.id, &kid).unwrap();
    ask(&s, kite.id, &kid).unwrap();
    let _ = ask(&s, kite.id, &kid);
    s.change_reward(ride.id, OTHER_REWARD, 2, "admin").unwrap();
    post(&s, &kid, -5);
    let _ = s.decide_request(a.id, true, "admin");
    s.decide_request(a.id, false, "admin").unwrap();
    let _ = s.decide_request(a.id, true, "admin");
    s.remove_reward(kite.id, "admin").unwrap();
    let _ = ask(&s, kite.id, &kid);
    s.remove_person(&kid, "admin").unwrap();
    assert_log_has_no_free_text(&s);
}
