//! The ledger engine (D16): accounts per person, units from packs, and rule tables that propose
//! postings when logged events match. A posting lands only when an adult approves it (D44).
//!
//! - **Accounts** are a person and a unit: a balance is the sum of that person's postings in it.
//! - **Units** come from packs (`[[ledger.units]]`): coins, points, minutes, dollars.
//! - **Rules** come from packs (`[[ledger.rules]]`, see [`crate::pack::ledger`]). [`scan`] reads
//!   the event log past its cursor and, for each rule whose `when` holds, proposes the intent
//!   `ledger.post`, once per rule and event. Proposals made this way wait a week, not the 15
//!   minutes an agent's do, since chores are approved at the end of the day or the week.
//! - **One proposal per chore and day.** A completion (a tick, or an adult naming who did a Den
//!   Dash chore) proposes nothing while a proposal for the same chore and day, from any rule,
//!   waits for an adult or was approved ([`chore_day_key`]): a re-tick doesn't pay twice. One an
//!   undo withdrew, or an adult declined, doesn't count, so a later tick may propose again.
//! - **Approval** is the same as for any sensitive intent: an adult confirms or declines the
//!   proposal on the settings pages (and, with the agent surface, on a display or their own
//!   device). Confirmed, [`execute`] records the posting, naming the adult who approved it.
//! - **Postings** are append-only; a correction is another posting (`ledger.post` with a negative
//!   amount, also sensitive).
//! - **Ledger only** at 1.0: nothing here moves money.
//!
//! Rules with real logic (interest, tiered payouts) are components: a [`RuleSource`] that turns
//! an event into postings. The table rules here are one such source; the core has one more,
//! [`crate::chores::Coins`], since a Den Dash chore's coins belong to each chore rather than to one
//! rule. [`scan`] runs both.

use crate::capability::Data;
use crate::expr::{Deadline, Vars};
use crate::pack::Registry;
use crate::store::ledger::{Event, NewPosting};
use crate::store::{Store, StoreError};
use serde_json::{Value, json};

/// How long a posting a rule proposed waits for an adult.
pub const PROPOSAL_TTL_SECS: i64 = 7 * 24 * 60 * 60;
/// How many events one scan reads.
const BATCH: u32 = 200;
/// How long one rule's expressions may take on one event.
const RULE_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);
/// The longest memo, in characters.
pub const MAX_MEMO: usize = 200;
/// The intent that records a posting.
pub const POST: &str = "ledger.post";

/// A proposed posting, before an adult has seen it.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposed {
    pub rule: String,
    pub person: String,
    pub unit: String,
    pub amount: i64,
    pub memo: String,
    /// Paid once per item of a sprint, not once per chore and day (`per = "sprint"`).
    pub per_sprint: bool,
}

/// A rule that couldn't be worked out for an event: its evaluation itself failed (it ran out of
/// its time budget, or met a value of the wrong type, or a field the event or task doesn't have),
/// so it proposed nothing. Not the same as a rule that evaluated to false, or whose `person` isn't
/// a person's id: those simply don't match. [`scan`] logs a failure as `ledger.rule_failed` with
/// the rule and the event, and the report shows it to adults.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleFailure {
    /// The rule, `pack-id/rule-id`.
    pub rule: String,
}

/// Something that turns a logged event into proposed postings: the packs' rule tables, or a
/// component with real logic.
pub trait RuleSource {
    /// What this event should post, given the event and what it touched (`task`, for a task
    /// intent): a proposed posting for each rule that matched, and a [`RuleFailure`] for each
    /// rule that couldn't be worked out.
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>>;
}

/// Several rule sources as one: what each proposes, in turn. Each proposal still names its own
/// rule, so the ledger's once per rule and event holds for each.
impl<const N: usize> RuleSource for [&dyn RuleSource; N] {
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>> {
        self.iter().flat_map(|r| r.postings(event, task)).collect()
    }
}

/// The packs' rule tables.
pub struct Tables<'a>(pub &'a Registry);

impl RuleSource for Tables<'_> {
    fn postings(&self, event: &Value, task: &Value) -> Vec<Result<Proposed, RuleFailure>> {
        let mut vars = Vars::from_object(&json!({}));
        vars.set("event", event);
        vars.set("task", task);
        let text = |v: cel::Value| match v {
            cel::Value::String(s) => Some(s.to_string()),
            _ => None,
        };
        let mut out = Vec::new();
        for (id, unit, r) in self.0.ledger_rules() {
            let deadline = Deadline::after(RULE_BUDGET);
            let failed = |rule: String| Err(RuleFailure { rule });
            // An evaluation that fails is a failure, said; one that gives false is no match.
            match r.when.matches(&vars, deadline) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => {
                    out.push(failed(id));
                    continue;
                }
            }
            let person = match r.person.eval(&vars, deadline) {
                Ok(v) => text(v),
                Err(_) => {
                    out.push(failed(id));
                    continue;
                }
            };
            let Some(person) = person else {
                tracing::info!("ledger rule {id}: its person isn't a person's id; skipped");
                continue;
            };
            let memo = match r.memo.eval(&vars, deadline) {
                Ok(v) => text(v).unwrap_or_default(),
                Err(_) => {
                    out.push(failed(id));
                    continue;
                }
            };
            out.push(Ok(Proposed {
                per_sprint: r.entry.per == Some(crate::pack::ledger::Per::Sprint),
                rule: id,
                person,
                unit,
                amount: r.entry.amount,
                memo: memo.chars().take(MAX_MEMO).collect(),
            }));
        }
        out
    }
}

/// An event as rules see it: `seq`, `at`, `actor`, `action`, `subject`, `detail`.
fn event_json(e: &Event) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

/// For a task intent, the task it named, as the binding's data has it now (or as Den Dash keeps
/// it, for one of its own chores): `{id, text, done, due, assignee, list}`. Null otherwise.
fn task_of(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    e: &Event,
) -> Value {
    // An adult named who did one of Den Dash's chores (Settings → Chores): that day's task.
    if e.action == crate::store::chores::DONE_BY {
        return match e.detail["item"].as_str() {
            Some(item) => crate::chores::task(store, crate::chores::LIST, item),
            None => Value::Null,
        };
    }
    if !e.subject.starts_with("tasks.") {
        return Value::Null;
    }
    let d = &e.detail;
    // One of Den Dash's own chores (crate::chores): no binding; Den Dash has the task.
    if d["binding"].is_null()
        && let (Some(list), Some(item)) =
            (d["params"]["list"].as_str(), d["params"]["item"].as_str())
    {
        return crate::chores::task(store, list, item);
    }
    let (Some(binding), Some(list), Some(item)) = (
        d["binding"].as_str(),
        d["params"]["list"].as_str(),
        d["params"]["item"].as_str(),
    ) else {
        return Value::Null;
    };
    let Ok(Some(b)) = store.binding(binding) else {
        return Value::Null;
    };
    task(reg, ints, &b, list, item)
}

/// Item `item` of list `list`, as binding `b`'s data has it now: `{id, text, done, due,
/// assignee, list}`, or null when there is no such item.
pub fn task(
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    b: &crate::capability::Binding,
    list: &str,
    item: &str,
) -> Value {
    let data = match crate::capability::provider::read(reg, b) {
        Ok(d) => Some(ints.with_sample_ticks(b, d)),
        Err(_) => ints.read(b).and_then(|r| r.data),
    };
    let Some(Data::Tasks(t)) = data else {
        return Value::Null;
    };
    t.lists
        .iter()
        .filter(|l| l.id == list)
        .flat_map(|l| l.items.iter().map(move |i| (l, i)))
        .find(|(_, i)| i.id == item)
        .map(|(l, i)| {
            let mut v = serde_json::to_value(i).unwrap_or(Value::Null);
            // A bound list's task never carries what only Den Dash's chores do (coins among it).
            crate::chores::strip_own(&mut v);
            v["list"] = json!(l.id);
            v
        })
        .unwrap_or(Value::Null)
}

/// The chore and day a completion event is for, as a key: a tick (`tasks.complete_item`, carried
/// out) or an adult naming who did one of Den Dash's chores ([`crate::store::chores::DONE_BY`]).
/// None for any other event. For Den Dash's chores the task's id names the day already
/// (`chore-<id>-<YYYY-MM-DD>`); a bound list's item has no day, so the day is the tick's, in the
/// household's zone `tz`. The key is a JSON array, `[binding, list, item, day]` (binding null
/// for Den Dash's own), so no id can run into another.
///
/// The ledger proposes at most one posting per key while one waits or was approved
/// ([`Store::propose_posting`]): a chore re-ticked the same day doesn't pay twice.
pub fn chore_day_key(e: &Event, tz: &jiff::tz::TimeZone) -> Option<String> {
    let own = |item: &str| {
        crate::store::chores::parse_task_id(item)
            .map(|(_, day)| json!([Value::Null, crate::chores::LIST, item, day.to_string()]))
    };
    let key = if e.action == crate::store::chores::DONE_BY {
        own(e.detail["item"].as_str()?)?
    } else if e.action == "intent.executed" && e.subject == "tasks.complete_item" {
        let d = &e.detail;
        let (list, item) = (d["params"]["list"].as_str()?, d["params"]["item"].as_str()?);
        match d["binding"].as_str() {
            None if list == crate::chores::LIST => own(item)?,
            None => return None,
            Some(binding) => {
                let at: jiff::Timestamp = e.at.parse().ok()?;
                let day = at.to_zoned(tz.clone()).date();
                json!([binding, list, item, day.to_string()])
            }
        }
    } else {
        return None;
    };
    Some(key.to_string())
}

/// The key a posting is held to: its chore and day ([`chore_day_key`]) and its unit, so a chore and
/// day pays once in each unit (stars beside coins both pay; two coin rules on one tick don't).
pub fn posting_key(chore_day: &str, unit: &str) -> String {
    match serde_json::from_str::<Value>(chore_day) {
        Ok(Value::Array(mut k)) => {
            k.push(json!(unit));
            Value::Array(k).to_string()
        }
        _ => json!([chore_day, unit]).to_string(),
    }
}

/// The key a sprint's bonus is held to: the sprint, the item and the unit, so an item ticked, undone
/// and ticked again in one sprint pays one bonus. None for an event no sprint counted.
fn sprint_key(e: &Event, unit: &str) -> Option<String> {
    let d = &e.detail;
    let (sprint, item) = (d["sprint"].as_i64()?, d["params"]["item"].as_str()?);
    Some(json!(["sprint", sprint, d["params"]["list"], item, unit]).to_string())
}

/// Read the events past the ledger's cursor and propose what the rules say, each rule once per
/// event and at most one posting per chore, day and unit ([`chore_day_key`], [`posting_key`]): the packs' rule tables
/// and the core's chore coins ([`crate::chores::Coins`]). Returns how many postings were
/// proposed.
pub fn scan(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
) -> Result<usize, StoreError> {
    let sources: [&dyn RuleSource; 2] = [&Tables(reg), &crate::chores::Coins];
    scan_with(store, reg, ints, &sources)
}

/// [`scan`] with any rule source.
pub fn scan_with(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    rules: &dyn RuleSource,
) -> Result<usize, StoreError> {
    // Requests for rewards that waited a week release what they held (ADR 0005).
    store.expire_requests()?;
    let events = store.ledger_events(BATCH)?;
    let Some(last) = events.last().map(|e| e.seq) else {
        return Ok(0);
    };
    let units: Vec<String> = reg.ledger_units().into_iter().map(|(u, _)| u).collect();
    let tz = crate::zone::household(store)?.tz;
    let mut proposed = 0;
    for e in &events {
        // The ledger's own doings (and proposals of postings) never match: a rule can't feed
        // itself. Nor do rewards (ADR 0005): no rule may pay for asking, withdrawing or spending.
        if e.action.starts_with("ledger.")
            || e.subject.starts_with("ledger.")
            || e.action.starts_with("reward.")
            || e.subject.starts_with("rewards.")
        {
            continue;
        }
        let task = task_of(store, reg, ints, e);
        let key = chore_day_key(e, &tz);
        for outcome in rules.postings(&event_json(e), &task) {
            let p = match outcome {
                Ok(p) => p,
                // Said, not skipped quietly: logged (ids and numbers only) for the report. Once
                // per rule and event, like a proposal; the cursor still moves on.
                Err(f) => {
                    if store.rule_failed(&f.rule, e.seq)? {
                        tracing::warn!(
                            rule = %f.rule,
                            event = e.seq,
                            "a ledger rule couldn't be worked out for an event; it proposed nothing"
                        );
                    }
                    continue;
                }
            };
            if !units.contains(&p.unit) || store.person(&p.person)?.is_none() {
                tracing::info!(
                    "ledger rule {}: no person {:?} or unit {:?}; skipped",
                    p.rule,
                    p.person,
                    p.unit
                );
                continue;
            }
            let mut params = serde_json::Map::new();
            params.insert("person".into(), json!(p.person));
            params.insert("unit".into(), json!(p.unit));
            params.insert("amount".into(), json!(p.amount));
            params.insert("memo".into(), json!(p.memo));
            params.insert("rule".into(), json!(p.rule));
            params.insert("event".into(), json!(e.seq));
            let id = crate::settings::new_token()[..32].to_string();
            let held_to = if p.per_sprint {
                // Only for a tick a sprint counted, and beside the chore's own coins.
                match sprint_key(e, &p.unit) {
                    Some(k) => Some(k),
                    None => continue,
                }
            } else {
                key.as_deref().map(|k| posting_key(k, &p.unit))
            };
            if store.propose_posting(
                &p.rule,
                e.seq,
                held_to.as_deref(),
                &id,
                POST,
                &params,
                &format!("ledger:{}", p.rule),
                PROPOSAL_TTL_SECS,
            )? {
                proposed += 1;
            }
        }
    }
    store.set_ledger_cursor(last)?;
    Ok(proposed)
}

/// Carry out a ledger intent once it may run (an adult approved it, or it isn't sensitive here).
/// `who` is the actor it runs as, as the event log names them.
pub fn execute(
    store: &Store,
    reg: &Registry,
    intent: &str,
    params: &serde_json::Map<String, Value>,
    proposal: Option<&str>,
    who: &str,
) -> Result<Value, String> {
    if intent != POST {
        return Err(format!("{intent} is not a ledger intent"));
    }
    let s = |k: &str| params.get(k).and_then(Value::as_str);
    let person = s("person").ok_or("ledger.post needs person")?;
    let unit = s("unit").ok_or("ledger.post needs unit")?;
    let amount = params
        .get("amount")
        .and_then(Value::as_i64)
        .filter(|a| crate::pack::ledger::amount_ok(*a))
        .ok_or("ledger.post needs a whole, non-zero amount")?;
    let memo: String = s("memo").unwrap_or("").chars().take(MAX_MEMO).collect();
    if !reg.ledger_units().iter().any(|(u, _)| u == unit) {
        return Err(format!("no ledger unit {unit}"));
    }
    if store.person(person).map_err(|e| e.to_string())?.is_none() {
        return Err(format!("no person {person}"));
    }
    let seq = store
        .post(
            &NewPosting {
                person,
                unit,
                amount,
                memo: &memo,
                rule: s("rule"),
                event: params.get("event").and_then(Value::as_i64),
                proposal,
            },
            who,
        )
        .map_err(|e| e.to_string())?;
    Ok(json!({ "posting": seq }))
}

/// How long the report shows a posting an undo withdrew, and a rule that failed: a day.
pub const WITHDRAWN_SHOWN_SECS: i64 = 24 * 60 * 60;

/// Every unit the packs bring, (`pack-id/unit-id`, its name): the household's name for it where
/// an adult gave one in Settings (D63), else the pack's.
pub fn unit_names(store: &Store, reg: &Registry) -> Result<Vec<(String, String)>, StoreError> {
    let own = store.unit_names()?;
    Ok(reg
        .ledger_units()
        .into_iter()
        .map(|(id, name)| {
            let name = own.get(&id).cloned().unwrap_or(name);
            (id, name)
        })
        .collect())
}

/// The ledger as a card or a report sees it: units, each person's balances (with what requests
/// for rewards hold, and what is available), what waits for approval, the latest postings, what
/// an undo withdrew in the last day, with people's names, and the rules that couldn't be worked
/// out for an event in the last day (`failed`).
pub fn report(store: &Store, reg: &Registry, recent: u32) -> Result<Value, StoreError> {
    let names: std::collections::HashMap<String, String> = store
        .people()?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string());
    let units: Vec<(String, String)> = unit_names(store, reg)?;
    let unit_name = |u: &str| {
        units
            .iter()
            .find(|(id, _)| id == u)
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| u.to_string())
    };
    // What waits: rule and agent proposals of postings, by person and unit.
    let mut pending: std::collections::BTreeMap<(String, String), i64> = Default::default();
    for p in store.waiting_proposals()? {
        if p.intent != POST {
            continue;
        }
        if let (Some(person), Some(unit), Some(amount)) = (
            p.params.get("person").and_then(Value::as_str),
            p.params.get("unit").and_then(Value::as_str),
            p.params.get("amount").and_then(Value::as_i64),
        ) {
            // Only amounts a posting may move count; and the total can't overflow.
            if crate::pack::ledger::amount_ok(amount) {
                let e = pending
                    .entry((person.to_string(), unit.to_string()))
                    .or_default();
                *e = e.saturating_add(amount);
            }
        }
    }
    // Withdrawn: what an undo on the wall took back while it still waited, in the last day. Said,
    // so coins a child saw waiting don't just vanish.
    // On the store's clock: a fixed-clock install (DEN_DASH_NOW) counts the day from its fixed
    // moment, which is when its undos and its events are recorded.
    let now = store.now().as_second();
    let withdrawn_since = now - WITHDRAWN_SHOWN_SECS;
    let shown = recent.max(1);
    let withdrawn_list = store.withdrawn_postings(withdrawn_since, shown)?;
    let mut withdrawn: std::collections::BTreeMap<(String, String), i64> = Default::default();
    for w in store.withdrawn_postings(withdrawn_since, 1000)? {
        if crate::pack::ledger::amount_ok(w.amount) {
            let e = withdrawn.entry((w.person, w.unit)).or_default();
            *e = e.saturating_add(w.amount);
        }
    }
    let mut accounts: std::collections::BTreeMap<(String, String), (i64, i64, i64, i64)> =
        Default::default();
    for b in store.balances()? {
        accounts.entry((b.person, b.unit)).or_default().0 = b.balance;
    }
    // Held: what requests for rewards hold while they wait (ADR 0005).
    for h in store.held()? {
        accounts.entry((h.person, h.unit)).or_default().3 = h.held;
    }
    for (k, v) in &pending {
        accounts.entry(k.clone()).or_default().1 = *v;
    }
    for (k, v) in &withdrawn {
        accounts.entry(k.clone()).or_default().2 = *v;
    }
    // People in the household's order, then anyone else with an account.
    let order: Vec<String> = store.people()?.into_iter().map(|p| p.id).collect();
    let mut rows: Vec<_> = accounts.into_iter().collect();
    rows.sort_by_key(|((person, unit), _)| {
        (
            order.iter().position(|p| p == person).unwrap_or(usize::MAX),
            unit.clone(),
        )
    });
    let balances: Vec<Value> = rows
        .into_iter()
        .map(|((person, unit), (balance, pending, withdrawn, held))| {
            json!({
                "person": person, "name": name(&person),
                "unit": unit, "unit_name": unit_name(&unit),
                "balance": balance, "pending": pending, "withdrawn": withdrawn,
                "held": held, "available": balance - held,
            })
        })
        .collect();
    let recent: Vec<Value> = store
        .postings(recent)?
        .into_iter()
        .map(|posting| {
            let crate::store::ledger::Posting { at: when, .. } = &posting;
            let when = when.clone();
            json!({
                "at": when, "person": posting.person, "name": name(&posting.person),
                "unit": posting.unit, "unit_name": unit_name(&posting.unit),
                "amount": posting.amount, "memo": posting.memo,
            })
        })
        .collect();
    let withdrawn_list: Vec<Value> = withdrawn_list
        .into_iter()
        .map(|w| {
            let crate::store::ledger::Withdrawn {
                person,
                unit,
                amount,
                memo,
                display,
                at: when,
            } = w;
            json!({
                "at": when, "name": name(&person), "person": person,
                "unit_name": unit_name(&unit), "unit": unit,
                "amount": amount, "memo": memo, "display": display,
            })
        })
        .collect();
    // Rules that couldn't be worked out, by the name their pack gives them.
    let rule_names: std::collections::HashMap<String, String> = reg
        .ledger_rules()
        .into_iter()
        .map(|(id, _, r)| (id, r.entry.name.clone()))
        .collect();
    let failed: Vec<Value> = store
        .rule_failures(withdrawn_since, shown)?
        .into_iter()
        .map(|crate::store::ledger::RuleFailed { rule, event, at }| {
            let name = rule_names.get(&rule).cloned().unwrap_or(rule.clone());
            json!({ "rule": rule, "name": name, "event": event, "at": at })
        })
        .collect();
    Ok(json!({
        "units": units.iter().map(|(id, n)| json!({ "id": id, "name": n })).collect::<Vec<_>>(),
        "balances": balances,
        "pending": pending.values().filter(|v| **v != 0).count(),
        "recent": recent,
        "withdrawn": withdrawn_list,
        "failed": failed,
    }))
}
