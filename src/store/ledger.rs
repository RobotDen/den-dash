//! The ledger's storage (D16): postings, append-only, and which rule has already proposed for
//! which event.
//!
//! A balance is the sum of a person's postings in a unit. A posting is never changed or removed;
//! a correction is another posting. What a rule proposes waits in `proposals` like any sensitive
//! intent until an adult approves it.

use super::{Result, Store, log_event, now_unix};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

/// One posting.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Posting {
    pub seq: i64,
    pub at: String,
    pub person: String,
    /// `pack-id/unit-id`.
    pub unit: String,
    /// Whole units; negative takes away.
    pub amount: i64,
    pub memo: String,
    /// The rule that proposed it (`pack-id/rule-id`), if one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// The adult who approved it, as the event log names actors.
    pub approved_by: String,
}

/// What a posting needs.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPosting<'a> {
    pub person: &'a str,
    pub unit: &'a str,
    pub amount: i64,
    pub memo: &'a str,
    pub rule: Option<&'a str>,
    /// The event a rule matched.
    pub event: Option<i64>,
    pub proposal: Option<&'a str>,
}

/// A person's balance in one unit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Balance {
    pub person: String,
    pub unit: String,
    pub balance: i64,
}

/// A logged event, as ledger rules see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub seq: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub subject: String,
    pub detail: serde_json::Value,
}

impl Store {
    /// Record a posting (after an adult's approval) and log it. Returns its number.
    pub fn post(&self, p: &NewPosting<'_>, approved_by: &str) -> Result<i64> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let seq = post_in(&tx, p, approved_by)?;
        tx.commit()?;
        Ok(seq)
    }

    /// Every person's balance in every unit they have postings in, by person then unit.
    pub fn balances(&self) -> Result<Vec<Balance>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT person, unit, SUM(amount) FROM ledger_entries GROUP BY person, unit ORDER BY person, unit",
        )?;
        let rows = q
            .query_map([], |r| {
                Ok(Balance {
                    person: r.get(0)?,
                    unit: r.get(1)?,
                    balance: r.get(2)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// The latest postings, newest first.
    pub fn postings(&self, limit: u32) -> Result<Vec<Posting>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT seq, at, person, unit, amount, memo, rule, approved_by FROM ledger_entries \
             ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = q
            .query_map([limit], |r| {
                Ok(Posting {
                    seq: r.get(0)?,
                    at: r.get(1)?,
                    person: r.get(2)?,
                    unit: r.get(3)?,
                    amount: r.get(4)?,
                    memo: r.get(5)?,
                    rule: r.get(6)?,
                    approved_by: r.get(7)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Up to `limit` events after the ledger's cursor, oldest first.
    pub fn ledger_events(&self, limit: u32) -> Result<Vec<Event>> {
        let conn = self.conn();
        let after: i64 = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'ledger_cursor'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut q = conn.prepare(
            "SELECT seq, at, actor, action, subject, detail FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = q
            .query_map(params![after, limit], |r| {
                Ok(Event {
                    seq: r.get(0)?,
                    at: r.get(1)?,
                    actor: r.get(2)?,
                    action: r.get(3)?,
                    subject: r.get(4)?,
                    detail: serde_json::from_str(&r.get::<_, String>(5)?)
                        .unwrap_or(serde_json::Value::Null),
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// Move the ledger's cursor past `seq`.
    pub fn set_ledger_cursor(&self, seq: i64) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('ledger_cursor', ?1)",
            [seq.to_string()],
        )?;
        Ok(())
    }

    /// Record that `rule` couldn't be worked out for `event` ([`crate::ledger::RuleFailure`]):
    /// logged as [`RULE_FAILED`] with the rule and the event (ids and numbers only), and noted as
    /// that rule's turn at that event, so it fails once per event however often the events are
    /// read, and never proposes for it later. False if that rule had its turn at that event
    /// already.
    pub fn rule_failed(&self, rule: &str, event: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let fresh = tx.execute(
            "INSERT OR IGNORE INTO ledger_matched (rule, event, at) VALUES (?1, ?2, ?3)",
            params![rule, event, now_unix()],
        )? == 1;
        if fresh {
            log_event(
                &tx,
                &format!("ledger:{rule}"),
                RULE_FAILED,
                rule,
                &serde_json::json!({ "rule": rule, "event": event }),
            )?;
        }
        tx.commit()?;
        Ok(fresh)
    }

    /// The rules that couldn't be worked out since `since` (unix seconds, as the event log's
    /// times have it: the store's clock), newest first, at most `limit`.
    pub fn rule_failures(&self, since: i64, limit: u32) -> Result<Vec<RuleFailed>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT json_extract(detail, '$.rule'), json_extract(detail, '$.event'), at \
             FROM events WHERE action = ?1 \
             AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', ?2, 'unixepoch') \
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = q.query_map(params![RULE_FAILED, since, limit], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            if let (Some(rule), Some(event), at) = row? {
                out.push(RuleFailed { rule, event, at });
            }
        }
        Ok(out)
    }

    /// Postings a display withdrew since `since` (unix seconds), newest first, at most `limit`:
    /// proposals an undo on the wall declined while they still waited for an adult
    /// ([`Store::undo_completion`]). A display never decides a proposal any other way, so a
    /// `ledger.post` declined by `display:<id>` is exactly that.
    pub fn withdrawn_postings(&self, since: i64, limit: u32) -> Result<Vec<Withdrawn>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT params, decided_by, strftime('%Y-%m-%dT%H:%M:%SZ', decided_at, 'unixepoch') \
             FROM proposals WHERE intent = 'ledger.post' AND status = 'declined' \
             AND decided_by LIKE 'display:%' AND decided_at >= ?1 \
             ORDER BY decided_at DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = q.query_map(params![since, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (params, by, at) = row?;
            let Ok(p) = serde_json::from_str::<serde_json::Value>(&params) else {
                continue;
            };
            let (Some(person), Some(unit), Some(amount)) = (
                p["person"].as_str(),
                p["unit"].as_str(),
                p["amount"].as_i64(),
            ) else {
                continue;
            };
            out.push(Withdrawn {
                person: person.to_string(),
                unit: unit.to_string(),
                amount,
                memo: p["memo"].as_str().unwrap_or_default().to_string(),
                display: by.strip_prefix("display:").unwrap_or(&by).to_string(),
                at,
            });
        }
        Ok(out)
    }

    /// The event of a completion of `item` on `list` (binding `binding`, or none for one of Den
    /// Dash's own chores) that `actor` made in the last `within_secs` seconds and that isn't undone
    /// yet: what a display may undo itself.
    pub fn recent_completion(
        &self,
        actor: &str,
        binding: Option<&str>,
        list: &str,
        item: &str,
        within_secs: i64,
    ) -> Result<Option<i64>> {
        let conn = self.conn();
        let seq: Option<i64> = conn
            .query_row(
                "SELECT seq FROM events WHERE actor = ?1 AND action = 'intent.executed'                  AND subject = 'tasks.complete_item'                  AND json_extract(detail, '$.binding') IS ?2                  AND json_extract(detail, '$.params.list') = ?3                  AND json_extract(detail, '$.params.item') = ?4                  AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', COALESCE((SELECT at FROM temp.fixed_clock), 'now'), ?5)                  ORDER BY seq DESC LIMIT 1",
                params![actor, binding, list, item, format!("-{within_secs} seconds")],
                |r| r.get(0),
            )
            .optional()?;
        match seq {
            Some(s) if !undone(&conn, s)? => Ok(Some(s)),
            _ => Ok(None),
        }
    }

    /// Record that completion `event` was undone by `by`, and decline the postings it proposed that
    /// still wait for an adult. One approved already stays: that is an adult's to reverse. Returns
    /// how many were declined.
    pub fn undo_completion(&self, event: i64, by: &str) -> Result<usize> {
        // On the store's clock, as naming who did a chore is: the report's "withdrawn in the last
        // day" is counted from it, so a fixed-clock install's undo is on its fixed day.
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = withdraw_completion(&tx, event, by, "tasks.complete_item", now)?;
        tx.commit()?;
        Ok(n)
    }

    /// Propose a posting for `rule` and `event`, unless that rule already has for that event: the
    /// note that it has and the proposal are one transaction, so a rule proposes once per event,
    /// however often the events are read. False if it already had.
    ///
    /// `key` names the chore and day the event completed, when it did (see
    /// [`crate::ledger::chore_day_key`]): while a proposal with that key waits for an adult or was
    /// approved, nothing more is proposed for it, by this rule or any other, so a chore re-ticked
    /// the same day pays once. One declined (by an adult, or withdrawn by an undo) or expired
    /// doesn't count: those coins aren't paid. False then too.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_posting(
        &self,
        rule: &str,
        event: i64,
        key: Option<&str>,
        id: &str,
        intent: &str,
        params: &serde_json::Map<String, serde_json::Value>,
        proposed_by: &str,
        ttl_secs: i64,
    ) -> Result<bool> {
        let now = now_unix();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        // A completion undone from the wall earns nothing, however late the ledger reads it. Checked
        // in this transaction, so an undo and a scan can't cross.
        if undone(&tx, event)? {
            tx.commit()?;
            return Ok(false);
        }
        let fresh = tx.execute(
            "INSERT OR IGNORE INTO ledger_matched (rule, event, at) VALUES (?1, ?2, ?3)",
            params![rule, event, now],
        )? == 1;
        // That chore's day has its coins coming already. Checked in this transaction too, so two
        // scans can't both propose.
        let claimed = match key {
            Some(k) if fresh => key_claimed(&tx, k, now)?,
            _ => false,
        };
        let fresh = fresh && !claimed;
        if fresh {
            tx.execute(
                "INSERT INTO proposals (id, intent, binding, params, proposed_by, created_at, expires_at, status, ledger_key) \
                 VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, 'proposed', ?7)",
                params![
                    id,
                    intent,
                    serde_json::Value::Object(params.clone()).to_string(),
                    proposed_by,
                    now,
                    now + ttl_secs,
                    key
                ],
            )?;
            log_event(
                &tx,
                proposed_by,
                "intent.proposed",
                intent,
                &serde_json::json!({ "proposal": id, "binding": null }),
            )?;
        }
        tx.commit()?;
        Ok(fresh)
    }
}

/// Record a posting in `conn`, part of the caller's transaction, and log it as `ledger.posted`
/// (the person, the unit, the amount and the number; never the memo). Returns its number. What
/// [`Store::post`] does, for a caller whose checks and posting must commit together (a reward's
/// yes, Give or take).
pub(crate) fn post_in(
    conn: &rusqlite::Connection,
    p: &NewPosting<'_>,
    approved_by: &str,
) -> Result<i64> {
    // The last guard before the append-only table: a balance is a SUM of these.
    if !crate::pack::ledger::amount_ok(p.amount) {
        return Err(super::StoreError::Invalid(format!(
            "a posting moves 1 to {m} units either way, not {}",
            p.amount,
            m = crate::pack::ledger::MAX_AMOUNT
        )));
    }
    conn.execute(
        "INSERT INTO ledger_entries (person, unit, amount, memo, rule, event, proposal, approved_by) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            p.person,
            p.unit,
            p.amount,
            p.memo,
            p.rule,
            p.event,
            p.proposal,
            approved_by
        ],
    )?;
    let seq = conn.last_insert_rowid();
    log_event(
        conn,
        approved_by,
        "ledger.posted",
        p.person,
        &serde_json::json!({ "posting": seq, "unit": p.unit, "amount": p.amount, "rule": p.rule }),
    )?;
    Ok(seq)
}

/// The event a rule that couldn't be worked out logs ([`Store::rule_failed`]).
pub const RULE_FAILED: &str = "ledger.rule_failed";

/// A rule that couldn't be worked out for an event (see [`Store::rule_failures`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleFailed {
    /// The rule, `pack-id/rule-id`.
    pub rule: String,
    /// The event it couldn't be worked out for.
    pub event: i64,
    /// When, as the event log has it (RFC 3339).
    pub at: String,
}

/// A posting a display withdrew (see [`Store::withdrawn_postings`]).
#[derive(Debug, Clone, Serialize)]
pub struct Withdrawn {
    pub person: String,
    pub unit: String,
    pub amount: i64,
    pub memo: String,
    /// The display it was undone on.
    pub display: String,
    /// When, as RFC 3339.
    pub at: String,
}

/// Record (in `conn`, part of a caller's transaction) that completion `event` was undone by `by`,
/// and decline the postings it proposed that still wait for an adult; logged as `intent.undone`
/// of `subject`. Once: a completion undone already changes nothing more. How many were declined.
pub(crate) fn withdraw_completion(
    conn: &rusqlite::Connection,
    event: i64,
    by: &str,
    subject: &str,
    now: i64,
) -> Result<usize> {
    // Once: a second undo of the same completion (two taps that crossed) logs nothing more.
    if undone(conn, event)? {
        return Ok(0);
    }
    log_event(
        conn,
        by,
        "intent.undone",
        subject,
        &serde_json::json!({ "event": event }),
    )?;
    let ids: Vec<String> = {
        let mut q = conn.prepare(
                "SELECT id FROM proposals WHERE status = 'proposed' AND expires_at > ?1                  AND intent = 'ledger.post' AND json_extract(params, '$.event') = ?2",
            )?;
        q.query_map(params![now, event], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?
    };
    for id in &ids {
        conn.execute(
                "UPDATE proposals SET status = 'declined', decided_by = ?2, decided_at = ?3                  WHERE id = ?1 AND status = 'proposed'",
                params![id, by, now],
            )?;
        log_event(
            conn,
            by,
            "intent.declined",
            "ledger.post",
            &serde_json::json!({ "proposal": id, "undone": event }),
        )?;
    }
    Ok(ids.len())
}

/// Whether a posting landed for event `event` (an adult approved what it proposed).
pub(crate) fn posted_for(conn: &rusqlite::Connection, event: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM ledger_entries WHERE event = ?1 LIMIT 1",
            [event],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Whether a `ledger.post` proposal with chore-day key `key` waits for an adult (and hasn't
/// expired) or was approved.
fn key_claimed(conn: &rusqlite::Connection, key: &str, now: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM proposals WHERE ledger_key = ?1 AND intent = 'ledger.post' \
             AND (status = 'confirmed' OR (status = 'proposed' AND expires_at > ?2)) LIMIT 1",
            params![key, now],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Whether completion `event` was undone (an `intent.undone` naming it).
fn undone(conn: &rusqlite::Connection, event: i64) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM events WHERE action = 'intent.undone' AND json_extract(detail, '$.event') = ?1",
            [event],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{Proposed, RuleFailure, RuleSource};
    use serde_json::{Value, json};

    /// Five coins for Juniper on every tick.
    struct Five;

    impl RuleSource for Five {
        fn postings(
            &self,
            event: &Value,
            _: &Value,
        ) -> Vec<std::result::Result<Proposed, RuleFailure>> {
            if event["subject"] != "tasks.complete_item" {
                return vec![];
            }
            vec![Ok(Proposed {
                per_sprint: false,
                rule: "test/five".into(),
                person: "juniper".into(),
                unit: "ledger/coins".into(),
                amount: 5,
                memo: String::new(),
            })]
        }
    }

    fn store(zone: &str) -> Store {
        let s = Store::open_in_memory().unwrap();
        s.install_fixture(
            &crate::fixture::parse(crate::samples::SAMPLE_HOUSEHOLD).unwrap(),
            "test",
        )
        .unwrap();
        s.set_time_zone(Some(zone), "test").unwrap();
        s
    }

    /// Log a tick of item `item` on bound list `jobs`, made at `at`.
    fn tick_at(s: &Store, item: &str, at: &str) {
        let detail = json!({ "outcome": "executed", "binding": "to-do", "proposal": null,
            "params": { "list": "jobs", "item": item }, "detail": null });
        s.conn()
            .execute(
                "INSERT INTO events (at, actor, action, subject, detail) \
                 VALUES (?1, 'person:juniper', 'intent.executed', 'tasks.complete_item', ?2)",
                params![at, detail.to_string()],
            )
            .unwrap();
    }

    fn scan(s: &Store) -> usize {
        crate::ledger::scan_with(
            s,
            &crate::pack::Registry::builtin_only(),
            &crate::integration_host::Integrations::inert(),
            &Five,
        )
        .unwrap()
    }

    #[test]
    fn a_bound_item_pays_once_a_day_in_the_household_s_zone() {
        // 23:30 and 00:30 UTC: two days in Lisbon (UTC in December), one in New York.
        for (zone, proposed) in [("Europe/Lisbon", 2), ("America/New_York", 1)] {
            let s = store(zone);
            tick_at(&s, "j1", "2026-12-14T23:30:00.000Z");
            tick_at(&s, "j1", "2026-12-14T23:45:00.000Z");
            tick_at(&s, "j1", "2026-12-15T00:30:00.000Z");
            assert_eq!(scan(&s), proposed, "{zone}");
            // The next day there, a tick proposes again; once.
            tick_at(&s, "j1", "2026-12-16T12:00:00.000Z");
            tick_at(&s, "j1", "2026-12-16T12:05:00.000Z");
            assert_eq!(scan(&s), 1, "{zone}");
            assert_eq!(s.waiting_proposals().unwrap().len(), proposed + 1);
        }
    }

    #[test]
    fn the_key_names_the_chore_and_its_day() {
        let tz: jiff::tz::TimeZone = jiff::tz::TimeZone::get("America/New_York").unwrap();
        let ev = |action: &str, subject: &str, detail: Value| Event {
            seq: 1,
            at: "2026-12-15T03:00:00.000Z".into(),
            actor: "person:ada".into(),
            action: action.into(),
            subject: subject.into(),
            detail,
        };
        let key = |e: &Event| crate::ledger::chore_day_key(e, &tz);
        let tick = |binding: Value, list: &str, item: &str| {
            ev(
                "intent.executed",
                "tasks.complete_item",
                json!({ "binding": binding, "params": { "list": list, "item": item } }),
            )
        };
        // Den Dash's chore: its task id has the day; naming who did it is the same chore and day.
        let own = key(&tick(Value::Null, "chores", "chore-sweep-2026-12-15"));
        assert_eq!(
            own.as_deref(),
            Some(r#"[null,"chores","chore-sweep-2026-12-15","2026-12-15"]"#)
        );
        let named = ev(
            crate::store::chores::DONE_BY,
            "sweep",
            json!({ "day": "2026-12-15", "item": "chore-sweep-2026-12-15", "person": "pip" }),
        );
        assert_eq!(key(&named), own);
        // A bound list's: the day of the tick in the household's zone (still the 14th there).
        assert_eq!(
            key(&tick(json!("to-do"), "jobs", "j1")).as_deref(),
            Some(r#"["to-do","jobs","j1","2026-12-14"]"#)
        );
        // Ids that look alike stay apart, and any text is fine.
        assert_ne!(
            key(&tick(json!("a"), "b,c", "d")),
            key(&tick(json!("a,b"), "c", "d"))
        );
        assert!(key(&tick(json!("tâches"), "lïste", "élément ☃")).is_some());
        // Not a completion, or not one of Den Dash's chores with nothing bound: no key.
        assert_eq!(
            key(&ev(
                "intent.executed",
                "tasks.reopen_item",
                json!({ "binding": "to-do", "params": { "list": "jobs", "item": "j1" } })
            )),
            None
        );
        assert_eq!(key(&tick(Value::Null, "jobs", "j1")), None);
        assert_eq!(key(&tick(Value::Null, "chores", "chore-x-not-a-day")), None);
        assert_eq!(
            key(&ev("intent.failed", "tasks.complete_item", json!({}))),
            None
        );
    }
}
