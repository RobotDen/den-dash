//! Recurrence rules, expanded in wall time and held to hard limits: the rule text is capped, rules
//! more frequent than daily are refused, and every expansion counts its steps against a cap of its
//! own and a budget the whole feed shares, however far back the rule starts.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use std::cell::Cell;

/// The longest RRULE value accepted.
pub const MAX_RULE: usize = 500;
/// Steps one rule may take, counted from its start.
pub const MAX_STEPS: u32 = 50_000;
/// Steps every rule in one feed may take together.
pub const FEED_STEPS: u32 = 2_000_000;

thread_local! {
    static BUDGET: Cell<u32> = const { Cell::new(FEED_STEPS) };
}

/// Turns a rule's UNTIL value into wall time.
pub type UntilToWall<'a> = &'a dyn Fn(&str) -> Option<NaiveDateTime>;

/// Reset the shared budget (once per feed).
pub fn reset_budget() {
    BUDGET.with(|b| b.set(FEED_STEPS));
}

/// Whether the shared budget ran out.
pub fn budget_spent() -> bool {
    BUDGET.with(|b| b.get() == 0)
}

/// The instances of 'rule' starting at 'start', from 'after' to 'before' inclusive, all in wall
/// time, at most 'limit' of them. 'until' turns the rule's UNTIL value into wall time (None drops
/// the rule). Returns None if the rule can't be used; the caller then keeps the first instance.
pub fn wall_instances(
    start: NaiveDateTime,
    rule: &str,
    until: Option<UntilToWall<'_>>,
    after: NaiveDateTime,
    before: NaiveDateTime,
    limit: u16,
) -> Option<Vec<NaiveDateTime>> {
    let rule = rule.trim();
    let rule = rule.strip_prefix("RRULE:").unwrap_or(rule);
    if rule.len() > MAX_RULE {
        return None;
    }
    let mut parts = Vec::new();
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=')?;
        let k = k.trim().to_ascii_uppercase();
        match k.as_str() {
            "FREQ"
                if !["DAILY", "WEEKLY", "MONTHLY", "YEARLY"]
                    .contains(&v.trim().to_ascii_uppercase().as_str()) =>
            {
                return None;
            }
            "UNTIL" => {
                let wall = match until {
                    Some(f) => f(v.trim())?,
                    None => default_until(v.trim())?,
                };
                parts.push(format!("UNTIL={}", wall.format("%Y%m%dT%H%M%SZ")));
                continue;
            }
            _ => {}
        }
        parts.push(format!("{k}={}", v.trim()));
    }
    let text = parts.join(";");
    let tz = rrule::Tz::UTC;
    let dt = tz.from_utc_datetime(&start);
    let parsed: rrule::RRule<rrule::Unvalidated> = text.parse().ok()?;
    let set = rrule::RRuleSet::new(dt)
        .rrule(parsed.validate(dt).ok()?)
        .limit();
    let mut out = Vec::new();
    let mut steps = 0u32;
    for d in set.into_iter() {
        steps += 1;
        let spent = BUDGET.with(|b| {
            let left = b.get();
            b.set(left.saturating_sub(1));
            left == 0
        });
        if spent || steps > MAX_STEPS {
            break;
        }
        let w = d.naive_utc();
        if w > before {
            break;
        }
        if w >= after {
            out.push(w);
            if out.len() >= limit as usize {
                break;
            }
        }
    }
    Some(out)
}

/// An UNTIL value read as wall time: a DATE means the end of that day.
pub fn default_until(v: &str) -> Option<NaiveDateTime> {
    if v.len() == 8 {
        let d = NaiveDate::parse_from_str(v, "%Y%m%d").ok()?;
        return Some(d.and_time(NaiveTime::from_hms_opt(23, 59, 59)?));
    }
    crate::zone::parse_local(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        crate::zone::parse_local(s).unwrap()
    }

    #[test]
    fn expands_within_the_window() {
        reset_budget();
        let got = wall_instances(
            at("20261201T090000"),
            "FREQ=WEEKLY;BYDAY=MO,WE",
            None,
            at("20261207T000000"),
            at("20261213T235959"),
            100,
        )
        .unwrap();
        assert_eq!(got, vec![at("20261207T090000"), at("20261209T090000")]);
        let until = wall_instances(
            at("20261201T090000"),
            "FREQ=DAILY;UNTIL=20261203",
            None,
            at("20261201T000000"),
            at("20261231T000000"),
            100,
        )
        .unwrap();
        assert_eq!(until.len(), 3);
    }

    #[test]
    fn hostile_rules_are_bounded() {
        reset_budget();
        for bad in [
            "FREQ=SECONDLY",
            "FREQ=MINUTELY;BYSECOND=1",
            "FREQ=HOURLY;BYMINUTE=1",
            "FREQ=DAILY;INTERVAL=1;X",
        ] {
            assert!(
                wall_instances(
                    at("20261201T090000"),
                    bad,
                    None,
                    at("20261201T000000"),
                    at("20261231T000000"),
                    100
                )
                .is_none(),
                "{bad}"
            );
        }
        assert!(
            wall_instances(
                at("20261201T090000"),
                &format!("FREQ=DAILY;{}", "BYDAY=MO;".repeat(100)),
                None,
                at("20261201T000000"),
                at("20261231T000000"),
                100
            )
            .is_none()
        );
        // A daily rule from the year 1 doesn't walk 740 000 days to reach the window: it stops at
        // its step cap and yields nothing rather than running on.
        let started = std::time::Instant::now();
        let far = wall_instances(
            at("00010101T090000"),
            "FREQ=DAILY",
            None,
            at("20261201T000000"),
            at("20261231T000000"),
            100,
        )
        .unwrap();
        assert!(far.is_empty());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        // The feed's shared budget runs out across many such rules.
        reset_budget();
        for _ in 0..(FEED_STEPS / MAX_STEPS + 1) {
            let _ = wall_instances(
                at("00010101T090000"),
                "FREQ=DAILY",
                None,
                at("20261201T000000"),
                at("20261231T000000"),
                100,
            );
        }
        assert!(budget_spent());
        reset_budget();
    }
}
