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
        // The last guard before the append-only table: a balance is a SUM of these.
        if !crate::pack::ledger::amount_ok(p.amount) {
            return Err(super::StoreError::Invalid(format!(
                "a posting moves 1 to {m} units either way, not {}",
                p.amount,
                m = crate::pack::ledger::MAX_AMOUNT
            )));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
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
        let seq = tx.last_insert_rowid();
        log_event(
            &tx,
            approved_by,
            "ledger.posted",
            p.person,
            &serde_json::json!({ "posting": seq, "unit": p.unit, "amount": p.amount, "rule": p.rule }),
        )?;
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
                "SELECT seq FROM events WHERE actor = ?1 AND action = 'intent.executed'                  AND subject = 'tasks.complete_item'                  AND json_extract(detail, '$.binding') IS ?2                  AND json_extract(detail, '$.params.list') = ?3                  AND json_extract(detail, '$.params.item') = ?4                  AND at >= strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?5)                  ORDER BY seq DESC LIMIT 1",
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
        let now = now_unix();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = withdraw_completion(&tx, event, by, "tasks.complete_item", now)?;
        tx.commit()?;
        Ok(n)
    }

    /// Propose a posting for `rule` and `event`, unless that rule already has for that event: the
    /// note that it has and the proposal are one transaction, so a rule proposes once per event,
    /// however often the events are read. False if it already had.
    #[allow(clippy::too_many_arguments)]
    pub fn propose_posting(
        &self,
        rule: &str,
        event: i64,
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
        if fresh {
            tx.execute(
                "INSERT INTO proposals (id, intent, binding, params, proposed_by, created_at, expires_at, status) \
                 VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, 'proposed')",
                params![
                    id,
                    intent,
                    serde_json::Value::Object(params.clone()).to_string(),
                    proposed_by,
                    now,
                    now + ttl_secs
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
