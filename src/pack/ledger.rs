//! What a pack brings to the ledger (D16): units, and rule tables that propose postings when
//! logged events match.
//!
//! ```toml
//! [[ledger.units]]
//! id = "coins"
//! name = "Coins"
//!
//! [[ledger.rules]]
//! id = "chore-done"
//! name = "A chore done"
//! when = 'event.action == "intent.executed" && event.subject == "tasks.complete_item" && has(task.assignee)'
//! person = "task.assignee"
//! unit = "coins"
//! amount = 5
//! memo = '"Chore: " + task.text'
//! ```
//!
//! `when`, `person` and `memo` are CEL (D43), evaluated with the same cost limit as a card's
//! `when`, over `event` (the logged event) and `task` (for a task intent, the task it named). A
//! rule only *proposes* a posting: it lands when an adult approves it (D44). Anything with real
//! logic, such as interest or tiered payouts, belongs in a component, not a table.

use crate::expr::Expr;
use serde::{Deserialize, Serialize};

/// The names a rule's expressions may start from.
pub const ROOTS: &[&str] = &["event", "task"];
/// The largest amount one posting moves, in whole units.
pub const MAX_AMOUNT: i64 = 1_000_000;

/// Whether `n` is an amount one posting may move: whole, non-zero, at most [`MAX_AMOUNT`] either
/// way. A range check, not `abs()`: `i64::MIN.abs()` overflows (and wraps in a release build).
pub fn amount_ok(n: i64) -> bool {
    n != 0 && (-MAX_AMOUNT..=MAX_AMOUNT).contains(&n)
}

/// Whether `s` has a unit's shape, `pack-id/unit-id` (such as `ledger/coins`). Whether a pack
/// declares it is for the registry to say. Any text: never a panic.
pub fn unit_shape_ok(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(p, u)| super::is_id(p) && super::is_id(u))
}
const MAX_UNITS: usize = 16;
const MAX_RULES: usize = 64;

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerEntry {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RuleEntry>,
}

/// A unit of account: coins, points, minutes, dollars. Amounts are whole units; a unit with
/// cents counts cents.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UnitEntry {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleEntry {
    pub id: String,
    pub name: String,
    /// When the rule matches: a CEL condition over `event` and `task`.
    pub when: String,
    /// Whose account: a CEL expression giving a person's id.
    pub person: String,
    /// A unit this pack declares.
    pub unit: String,
    /// Whole units, positive or negative (not zero).
    pub amount: i64,
    /// What the posting says: a CEL expression giving text.
    pub memo: String,
    /// How often it pays: once per chore, day and unit, whichever rule (the default), or once per
    /// item of a clean-up sprint, beside what the chore itself earns (D54).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per: Option<Per>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Per {
    Sprint,
}

/// A rule ready to run: its expressions parsed.
#[derive(Debug, Clone)]
pub struct Rule {
    pub entry: RuleEntry,
    pub when: Expr,
    pub person: Expr,
    pub memo: Expr,
}

impl LedgerEntry {
    /// Check a pack's ledger entries: ids, names, units declared here, amounts, and expressions
    /// that parse. Returns the rules, parsed.
    pub fn load(&self) -> Result<Vec<Rule>, String> {
        let text_ok = |s: &str, max: usize| {
            !s.trim().is_empty() && s.chars().count() <= max && !s.contains(char::is_control)
        };
        if self.units.len() > MAX_UNITS || self.rules.len() > MAX_RULES {
            return Err(format!(
                "ledger: at most {MAX_UNITS} units and {MAX_RULES} rules"
            ));
        }
        let mut units = std::collections::HashSet::new();
        for u in &self.units {
            if !super::is_id(&u.id) || !text_ok(&u.name, 40) {
                return Err(format!(
                    "ledger unit {:?}: an id (a-z, 0-9, -) and a name of 1 to 40 characters",
                    u.id
                ));
            }
            if !units.insert(u.id.as_str()) {
                return Err(format!("ledger unit {} appears twice", u.id));
            }
        }
        let mut ids = std::collections::HashSet::new();
        let mut rules = Vec::new();
        for r in &self.rules {
            let at = |e: String| format!("ledger rule {}: {e}", r.id);
            if !super::is_id(&r.id) || !text_ok(&r.name, 80) {
                return Err(at(
                    "an id (a-z, 0-9, -) and a name of 1 to 80 characters".into()
                ));
            }
            if !ids.insert(r.id.as_str()) {
                return Err(at("appears twice".into()));
            }
            if !units.contains(r.unit.as_str()) {
                return Err(at(format!(
                    "unit {:?} is not one this pack declares",
                    r.unit
                )));
            }
            if !amount_ok(r.amount) {
                return Err(at(format!(
                    "amount must be a whole number from 1 to {MAX_AMOUNT}, or -1 to -{MAX_AMOUNT}"
                )));
            }
            let parse = |what: &str, src: &str| {
                if src.len() > 1000 {
                    return Err(at(format!("{what} is longer than 1000 characters")));
                }
                Expr::parse(src, ROOTS).map_err(|e| at(format!("{what}: {e}")))
            };
            rules.push(Rule {
                entry: r.clone(),
                when: parse("when", &r.when)?,
                person: parse("person", &r.person)?,
                memo: parse("memo", &r.memo)?,
            });
        }
        Ok(rules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(rule: &str) -> Result<Vec<Rule>, String> {
        let e: LedgerEntry = toml::from_str(&format!(
            "[[units]]\nid = \"coins\"\nname = \"Coins\"\n[[rules]]\n{rule}"
        ))
        .map_err(|e| e.to_string())?;
        e.load()
    }

    #[test]
    fn rules_are_checked_when_the_pack_loads() {
        let ok = "id = \"r\"\nname = \"R\"\nwhen = 'event.action == \"x\"'\nperson = \"task.assignee\"\nunit = \"coins\"\namount = 5\nmemo = '\"m\"'";
        assert_eq!(entry(ok).unwrap().len(), 1);
        for (bad, needle) in [
            (
                ok.replace("unit = \"coins\"", "unit = \"stars\""),
                "not one this pack",
            ),
            (ok.replace("amount = 5", "amount = 0"), "amount"),
            (ok.replace("amount = 5", "amount = 2000000"), "amount"),
            (ok.replace("== \"x\"", "=="), "when"),
            (ok.replace("task.assignee", "settings.x"), "person"),
            (ok.replace("id = \"r\"", "id = \"R!\""), "an id"),
        ] {
            let err = entry(&bad).unwrap_err();
            assert!(err.contains(needle), "{bad}: {err}");
        }
        // The ends of i64 too: i64::MIN.abs() would overflow.
        for amount in [i64::MIN, i64::MAX] {
            let err = entry(&ok.replace("amount = 5", &format!("amount = {amount}"))).unwrap_err();
            assert!(err.contains("amount"), "{amount}: {err}");
        }
        assert!(amount_ok(MAX_AMOUNT) && amount_ok(-MAX_AMOUNT) && !amount_ok(0));
        assert!(!amount_ok(i64::MIN) && !amount_ok(MAX_AMOUNT + 1));
        // Negative amounts take away (a fine, say).
        assert!(entry(&ok.replace("amount = 5", "amount = -3")).is_ok());
    }
}
