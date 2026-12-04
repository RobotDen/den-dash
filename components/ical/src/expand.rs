//! Recurrence rules (RFC 5545 RRULE), expanded in wall time and held to hard limits: the rule
//! text is capped, rules more frequent than daily are refused, and every expansion counts its
//! steps against a cap of its own and a budget the whole feed shares. A rule with no COUNT starts
//! at the window rather than walking from its first date, however far back that is.

use crate::zone::{Wall, add_days, date_days};
use jiff::Span;
use jiff::civil::{Date, Time, Weekday};
use std::cell::Cell;

/// The longest RRULE value accepted.
pub const MAX_RULE: usize = 500;
/// Steps (periods, days scanned and candidates) one rule may take.
pub const MAX_STEPS: u32 = 200_000;
/// Steps every rule in one call may take together, all feeds included.
pub const CALL_STEPS: u32 = 2_000_000;
/// The most times of day one rule may produce per day (BYHOUR x BYMINUTE x BYSECOND).
const MAX_TIMES: usize = 100;
/// The most values one BYxxx list may hold.
const MAX_LIST: usize = 64;

/// The fewest steps a rule is allowed while the budget lasts, however many rules share it.
pub const MIN_SHARE: u32 = 5_000;

thread_local! {
    static BUDGET: Cell<u32> = const { Cell::new(CALL_STEPS) };
    static CUT: Cell<bool> = const { Cell::new(false) };
    static RULE_CAP: Cell<u32> = const { Cell::new(MAX_STEPS) };
}

/// Share what is left of the budget fairly before each rule: 'rules_left' rules (this one
/// included) are still to be expanded, so a few costly rules early in a feed can't starve the
/// ones after them.
pub fn share_for(rules_left: usize) {
    let left = BUDGET.with(|b| b.get());
    let share = left / rules_left.max(1) as u32;
    RULE_CAP.with(|c| c.set(share.clamp(MIN_SHARE, MAX_STEPS)));
}

/// Reset the shared budget to a whole call's and clear the cut-short flag.
pub fn reset_budget() {
    set_budget(CALL_STEPS);
}

/// Give the rules that follow 'steps' steps in all (a feed's share of the call), and clear the
/// cut-short flag.
pub fn set_budget(steps: u32) {
    BUDGET.with(|b| b.set(steps));
    CUT.with(|c| c.set(false));
    RULE_CAP.with(|c| c.set(MAX_STEPS));
}

/// Whether a rule was cut short by a limit since the last call to this (or to [`reset_budget`]):
/// some of its instances may be missing.
pub fn take_cut_short() -> bool {
    CUT.with(|c| c.replace(false))
}

fn cut_short() {
    CUT.with(|c| c.set(true));
}

/// Whether the shared budget ran out.
pub fn budget_spent() -> bool {
    BUDGET.with(|b| b.get() == 0)
}

/// Turns a rule's UNTIL value into wall time.
pub type UntilToWall<'a> = &'a dyn Fn(&str) -> Option<Wall>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug)]
struct Rule {
    freq: Freq,
    interval: i64,
    count: Option<u64>,
    until: Option<Wall>,
    by_month: Vec<i8>,
    by_month_day: Vec<i8>,
    by_year_day: Vec<i16>,
    by_week_no: Vec<i8>,
    by_day: Vec<(i8, Weekday)>,
    by_hour: Vec<i8>,
    by_minute: Vec<i8>,
    by_second: Vec<i8>,
    by_set_pos: Vec<i16>,
    wkst: Weekday,
}

fn weekday(s: &str) -> Option<Weekday> {
    Some(match s {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

/// A list of numbers, each within lo..=hi or, if 'negative', -hi..=-lo too.
fn nums<T: std::str::FromStr + Copy + Into<i32>>(
    v: &str,
    lo: i32,
    hi: i32,
    negative: bool,
) -> Option<Vec<T>> {
    let out: Vec<T> = v
        .split(',')
        .map(|n| n.trim().parse::<T>().ok())
        .collect::<Option<_>>()?;
    let ok = out.len() <= MAX_LIST
        && out.iter().all(|n| {
            let n: i32 = (*n).into();
            (lo..=hi).contains(&n) || (negative && (-hi..=-lo).contains(&n))
        });
    ok.then_some(out)
}

fn parse(text: &str, start: Wall, until: Option<UntilToWall<'_>>) -> Option<Rule> {
    let text = text.trim();
    let text = text.strip_prefix("RRULE:").unwrap_or(text);
    if text.len() > MAX_RULE {
        return None;
    }
    let mut r = Rule {
        freq: Freq::Daily,
        interval: 1,
        count: None,
        until: None,
        by_month: vec![],
        by_month_day: vec![],
        by_year_day: vec![],
        by_week_no: vec![],
        by_day: vec![],
        by_hour: vec![],
        by_minute: vec![],
        by_second: vec![],
        by_set_pos: vec![],
        wkst: Weekday::Monday,
    };
    let mut freq = None;
    for part in text.split(';').filter(|p| !p.is_empty()) {
        let (k, v) = part.split_once('=')?;
        let (k, v) = (k.trim().to_ascii_uppercase(), v.trim().to_ascii_uppercase());
        match k.as_str() {
            "FREQ" => {
                freq = Some(match v.as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    // HOURLY, MINUTELY and SECONDLY are refused: a calendar has no use for them.
                    _ => return None,
                })
            }
            "INTERVAL" => r.interval = v.parse().ok().filter(|n| (1..=10_000).contains(n))?,
            "COUNT" => r.count = Some(v.parse().ok().filter(|n| *n >= 1)?),
            "UNTIL" => {
                r.until = Some(match until {
                    Some(f) => f(&v)?,
                    None => default_until(&v)?,
                })
            }
            "BYMONTH" => r.by_month = nums(&v, 1, 12, false)?,
            "BYMONTHDAY" => r.by_month_day = nums(&v, 1, 31, true)?,
            "BYYEARDAY" => r.by_year_day = nums(&v, 1, 366, true)?,
            "BYWEEKNO" => r.by_week_no = nums(&v, 1, 53, true)?,
            "BYHOUR" => r.by_hour = nums(&v, 0, 23, false)?,
            "BYMINUTE" => r.by_minute = nums(&v, 0, 59, false)?,
            "BYSECOND" => {
                // A leap second (60) is read as 59.
                r.by_second = nums::<i8>(&v, 0, 60, false)?
                    .into_iter()
                    .map(|s| s.min(59))
                    .collect()
            }
            "BYSETPOS" => r.by_set_pos = nums(&v, 1, 366, true)?,
            "WKST" => r.wkst = weekday(&v)?,
            "BYDAY" => {
                for d in v.split(',') {
                    let d = d.trim();
                    if d.len() < 2 || r.by_day.len() >= MAX_LIST {
                        return None;
                    }
                    let (n, day) = d.split_at(d.len() - 2);
                    let n: i8 = if n.is_empty() {
                        0
                    } else {
                        n.parse()
                            .ok()
                            .filter(|n: &i8| (1..=53).contains(&n.abs()))?
                    };
                    r.by_day.push((n, weekday(day)?));
                }
            }
            // Extensions and anything this reader doesn't know are refused rather than guessed.
            _ => return None,
        }
    }
    r.freq = freq?;
    r.by_month.sort_unstable();
    r.by_month.dedup();
    // The rule's defaults come from its start (RFC 5545 3.3.10, as python-dateutil reads it).
    if r.by_week_no.is_empty()
        && r.by_year_day.is_empty()
        && r.by_month_day.is_empty()
        && r.by_day.is_empty()
    {
        match r.freq {
            Freq::Yearly => {
                if r.by_month.is_empty() {
                    r.by_month = vec![start.month()];
                }
                r.by_month_day = vec![start.day()];
            }
            Freq::Monthly => r.by_month_day = vec![start.day()],
            Freq::Weekly => r.by_day = vec![(0, start.weekday())],
            Freq::Daily => {}
        }
    }
    if r.by_hour.is_empty() {
        r.by_hour = vec![start.hour()];
    }
    if r.by_minute.is_empty() {
        r.by_minute = vec![start.minute()];
    }
    if r.by_second.is_empty() {
        r.by_second = vec![start.second()];
    }
    if r.by_hour.len() * r.by_minute.len() * r.by_second.len() > MAX_TIMES {
        return None;
    }
    Some(r)
}

/// The first day of the period (day, week from WKST, month, year) holding 'd'.
fn period_start(r: &Rule, d: Date) -> Option<Date> {
    match r.freq {
        Freq::Daily => Some(d),
        Freq::Weekly => {
            let back = (d.weekday().to_monday_zero_offset() - r.wkst.to_monday_zero_offset())
                .rem_euclid(7);
            add_days(d, -(back as i64))
        }
        Freq::Monthly => Some(d.first_of_month()),
        Freq::Yearly => Date::new(d.year(), 1, 1).ok(),
    }
}

/// The period 'n' periods (of the rule's frequency, not its interval) after 'p'.
fn advance(r: &Rule, p: Date, n: i64) -> Option<Date> {
    match r.freq {
        Freq::Daily => add_days(p, n),
        Freq::Weekly => add_days(p, 7 * n),
        Freq::Monthly => p.checked_add(Span::new().months(n)).ok(),
        Freq::Yearly => Date::new(i16::try_from(p.year() as i64 + n).ok()?, 1, 1).ok(),
    }
}

/// How many whole periods lie between two period starts.
fn periods_between(r: &Rule, from: Date, to: Date) -> i64 {
    let months = |d: Date| d.year() as i64 * 12 + d.month() as i64;
    match r.freq {
        Freq::Daily => date_days(to) - date_days(from),
        Freq::Weekly => (date_days(to) - date_days(from)).div_euclid(7),
        Freq::Monthly => months(to) - months(from),
        Freq::Yearly => to.year() as i64 - from.year() as i64,
    }
}

fn days_in_period(r: &Rule, p: Date) -> Vec<Date> {
    let span = |from: Date, n: i64| (0..n).filter_map(move |i| add_days(from, i));
    match r.freq {
        Freq::Daily => vec![p],
        Freq::Weekly => span(p, 7).collect(),
        // A month the rule leaves out has nothing to scan.
        Freq::Monthly if !r.by_month.is_empty() && !r.by_month.contains(&p.month()) => vec![],
        Freq::Monthly => span(p, p.days_in_month() as i64).collect(),
        // A yearly rule limited to some months (a birthday, say) scans only those, unless week
        // numbers or days of the year cut across months.
        Freq::Yearly
            if !r.by_month.is_empty() && r.by_week_no.is_empty() && r.by_year_day.is_empty() =>
        {
            r.by_month
                .iter()
                .filter_map(|m| Date::new(p.year(), *m, 1).ok())
                .flat_map(|first| span(first, first.days_in_month() as i64))
                .collect()
        }
        Freq::Yearly => span(p, p.days_in_year() as i64).collect(),
    }
}

fn matches(r: &Rule, d: Date) -> bool {
    let (day, dim) = (d.day() as i16, d.days_in_month() as i16);
    let (doy, diy) = (d.day_of_year(), d.days_in_year());
    let signed = |n: i16, at: i16, len: i16| if n > 0 { n == at } else { len + n + 1 == at };
    if !r.by_month.is_empty() && !r.by_month.contains(&d.month()) {
        return false;
    }
    if !r.by_week_no.is_empty() {
        let iso = d.iso_week_date();
        let weeks = Date::new(iso.year(), 12, 28)
            .map(|x| x.iso_week_date().week())
            .unwrap_or(52) as i16;
        if !r
            .by_week_no
            .iter()
            .any(|n| signed(*n as i16, iso.week() as i16, weeks))
        {
            return false;
        }
    }
    if !r.by_year_day.is_empty() && !r.by_year_day.iter().any(|n| signed(*n, doy, diy)) {
        return false;
    }
    if !r.by_month_day.is_empty() && !r.by_month_day.iter().any(|n| signed(*n as i16, day, dim)) {
        return false;
    }
    if !r.by_day.is_empty() {
        // An ordinal counts within the month (MONTHLY, or YEARLY with BYMONTH), else the year.
        let in_month =
            r.freq == Freq::Monthly || (r.freq == Freq::Yearly && !r.by_month.is_empty());
        let (at, len) = if in_month { (day, dim) } else { (doy, diy) };
        let ordinal_ok = |n: i8| {
            n == 0
                || matches!(r.freq, Freq::Daily | Freq::Weekly)
                || (n > 0 && (at - 1) / 7 + 1 == n as i16)
                || (n < 0 && -((len - at) / 7 + 1) == n as i16)
        };
        if !r
            .by_day
            .iter()
            .any(|(n, w)| *w == d.weekday() && ordinal_ok(*n))
        {
            return false;
        }
    }
    true
}

/// Take one step from the rule's own cap and the feed's budget; false when either is spent.
fn step(steps: &mut u32) -> bool {
    *steps += 1;
    let spent = BUDGET.with(|b| {
        let left = b.get();
        b.set(left.saturating_sub(1));
        left == 0
    });
    !spent && *steps <= RULE_CAP.with(|c| c.get()).min(MAX_STEPS)
}

/// The instances of 'rule' starting at 'start', from 'after' to 'before' inclusive, all in wall
/// time, at most 'limit' of them. 'until' turns the rule's UNTIL value into wall time. Returns
/// None if the rule can't be used; the caller then keeps the first instance.
pub fn wall_instances(
    start: Wall,
    rule: &str,
    until: Option<UntilToWall<'_>>,
    after: Wall,
    before: Wall,
    limit: u16,
) -> Option<Vec<Wall>> {
    let r = parse(rule, start, until)?;
    let mut times: Vec<Time> = Vec::new();
    for h in &r.by_hour {
        for m in &r.by_minute {
            for s in &r.by_second {
                times.push(Time::new(*h, *m, *s, 0).ok()?);
            }
        }
    }
    times.sort();
    times.dedup();
    let first = period_start(&r, start.date())?;
    // Without a COUNT, nothing before the window needs counting: start one period before it.
    let mut k: i64 = 0;
    if r.count.is_none() && after > start {
        let target = period_start(&r, after.date())?;
        k = (periods_between(&r, first, target) / r.interval - 1).max(0);
    }
    let mut out = Vec::new();
    // DTSTART is always the first instance, whether or not the rule matches it (RFC 5545 3.8.5.3),
    // and it counts toward COUNT.
    let mut seen: u64 = 1;
    if start >= after && start <= before {
        out.push(start);
    }
    if r.count == Some(1) {
        return Some(out);
    }
    let mut steps = 0u32;
    loop {
        if !step(&mut steps) {
            cut_short();
            break;
        }
        let Some(p) = advance(&r, first, k * r.interval) else {
            break;
        };
        k += 1;
        // Every day scanned and every candidate made is a step, so a rule that matches little, or
        // makes many times a day, costs what it does.
        let mut candidates: Vec<Wall> = Vec::new();
        for d in days_in_period(&r, p) {
            if !step(&mut steps) {
                cut_short();
                return Some(out);
            }
            if matches(&r, d) {
                for t in &times {
                    if !step(&mut steps) {
                        cut_short();
                        return Some(out);
                    }
                    candidates.push(d.to_datetime(*t));
                }
            }
        }
        if !r.by_set_pos.is_empty() {
            let n = candidates.len();
            let mut picked: Vec<Wall> = r
                .by_set_pos
                .iter()
                .filter_map(|pos| {
                    let back = pos.unsigned_abs() as usize;
                    let i = if *pos > 0 {
                        back.checked_sub(1)?
                    } else {
                        n.checked_sub(back)?
                    };
                    candidates.get(i).copied()
                })
                .collect();
            picked.sort();
            picked.dedup();
            candidates = picked;
        }
        for c in candidates {
            if c <= start {
                continue;
            }
            if r.until.is_some_and(|u| c > u) || c > before {
                return Some(out);
            }
            seen += 1;
            if r.count.is_some_and(|n| seen > n) {
                return Some(out);
            }
            if c >= after {
                out.push(c);
                if out.len() >= limit as usize {
                    cut_short();
                    return Some(out);
                }
            }
        }
        if p.to_datetime(Time::midnight()) > before {
            break;
        }
    }
    Some(out)
}

/// An UNTIL value read as wall time: a DATE means the end of that day.
pub fn default_until(v: &str) -> Option<Wall> {
    let v = v.trim();
    if v.len() == 8 {
        return crate::zone::parse_date(v)
            .map(|d| d.to_datetime(Time::new(23, 59, 59, 0).expect("a valid time")));
    }
    crate::zone::parse_local(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Wall {
        crate::zone::parse_local(s).unwrap()
    }

    fn all(start: &str, rule: &str, from: &str, to: &str) -> Vec<Wall> {
        reset_budget();
        wall_instances(at(start), rule, None, at(from), at(to), 500).unwrap()
    }

    fn days(v: &[Wall]) -> Vec<String> {
        v.iter().map(|w| w.date().to_string()).collect()
    }

    #[test]
    fn common_rules_expand_as_rfc_5545_says() {
        assert_eq!(
            all(
                "20261201T090000",
                "FREQ=WEEKLY;BYDAY=MO,WE",
                "20261207T000000",
                "20261213T235959"
            ),
            vec![at("20261207T090000"), at("20261209T090000")]
        );
        assert_eq!(
            all(
                "20261201T090000",
                "FREQ=DAILY;UNTIL=20261203",
                "20261201T000000",
                "20261231T000000"
            )
            .len(),
            3
        );
        // The second Tuesday of every month, and the last Friday.
        assert_eq!(
            days(&all(
                "20260101T180000",
                "FREQ=MONTHLY;BYDAY=2TU",
                "20260101T000000",
                "20260430T000000"
            )),
            // DTSTART (a Thursday) is the first instance even though the rule doesn't match it.
            [
                "2026-01-01",
                "2026-01-13",
                "2026-02-10",
                "2026-03-10",
                "2026-04-14"
            ]
        );
        assert_eq!(
            days(&all(
                "20260101T180000",
                "FREQ=MONTHLY;BYDAY=-1FR;COUNT=3",
                "20260101T000000",
                "20261231T000000"
            )),
            // DTSTART counts toward COUNT.
            ["2026-01-01", "2026-01-30", "2026-02-27"]
        );
        // The last weekday of the month (BYSETPOS).
        assert_eq!(
            days(&all(
                "20260101T090000",
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                "20260101T000000",
                "20260331T235959"
            )),
            ["2026-01-01", "2026-01-30", "2026-02-27", "2026-03-31"]
        );
        // The 31st skips short months; a yearly birthday; every other week.
        assert_eq!(
            days(&all(
                "20260131T080000",
                "FREQ=MONTHLY",
                "20260101T000000",
                "20260601T000000"
            )),
            ["2026-01-31", "2026-03-31", "2026-05-31"]
        );
        assert_eq!(
            days(&all(
                "19800229T000000",
                "FREQ=YEARLY",
                "20230101T000000",
                "20291231T000000"
            )),
            ["2024-02-29", "2028-02-29"]
        );
        assert_eq!(
            days(&all(
                "20261201T090000",
                "FREQ=WEEKLY;INTERVAL=2;BYDAY=TU",
                "20261201T000000",
                "20261231T000000"
            )),
            ["2026-12-01", "2026-12-15", "2026-12-29"]
        );
        // Thanksgiving in the US: the fourth Thursday of November.
        assert_eq!(
            days(&all(
                "20201126T120000",
                "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
                "20260101T000000",
                "20271231T000000"
            )),
            ["2026-11-26", "2027-11-25"]
        );
        // COUNT counts from the start, even when the window starts later.
        assert_eq!(
            days(&all(
                "20261201T090000",
                "FREQ=DAILY;COUNT=5",
                "20261204T000000",
                "20261231T000000"
            )),
            ["2026-12-04", "2026-12-05"]
        );
    }

    #[test]
    fn an_old_birthday_with_a_count_fits_a_small_share() {
        reset_budget();
        share_for(1000); // many rules in the feed: the floor applies
        let got = wall_instances(
            at("19500314T000000"),
            "FREQ=YEARLY;COUNT=200",
            None,
            at("20260101T000000"),
            at("20261231T235959"),
            10,
        )
        .unwrap();
        assert_eq!(got, vec![at("20260314T000000")]);
        assert!(!take_cut_short());
        reset_budget();
    }

    #[test]
    fn bysetpos_over_a_huge_candidate_set_is_exact() {
        // 365 days x 100 times is 36 500 candidates a year: more than an i16 counts.
        let got = all(
            "20260101T090000",
            "FREQ=YEARLY;BYDAY=MO,TU,WE,TH,FR,SA,SU;BYHOUR=0,1,2,3,4,5,6,7,8,9;BYMINUTE=0,1,2,3,4,5,6,7,8,9;BYSETPOS=1,-1",
            "20260101T000000",
            "20271231T235959",
        );
        assert_eq!(
            got,
            vec![
                at("20260101T090000"),
                at("20261231T090900"),
                at("20270101T000000"),
                at("20271231T090900")
            ]
        );
    }

    #[test]
    fn a_rule_that_started_long_ago_starts_at_the_window() {
        let got = all(
            "00010101T090000",
            "FREQ=DAILY",
            "20261201T000000",
            "20261203T235959",
        );
        assert_eq!(days(&got), ["2026-12-01", "2026-12-02", "2026-12-03"]);
        let got = all(
            "19000101T090000",
            "FREQ=WEEKLY;INTERVAL=3;BYDAY=MO",
            "20261201T000000",
            "20261231T235959",
        );
        assert!(!got.is_empty() && got.iter().all(|w| w.weekday() == Weekday::Monday));
    }

    #[test]
    fn hostile_rules_are_bounded() {
        for bad in [
            "FREQ=SECONDLY",
            "FREQ=MINUTELY",
            "FREQ=HOURLY",
            "FREQ=DAILY;INTERVAL=1;X",
            "FREQ=DAILY;INTERVAL=0",
            "FREQ=DAILY;BYHOUR=0,1,2,3,4,5,6,7,8,9,10,11;BYMINUTE=0,1,2,3,4,5,6,7,8,9,10",
            "FREQ=DAILY;BYMONTHDAY=32",
            "FREQ=MONTHLY;BYDAY=99MO",
            "FREQ=DAILY;X-NAME=1",
            "BYDAY=MO",
        ] {
            reset_budget();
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
        reset_budget();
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
        // A huge COUNT from long ago must walk from its start: its step cap stops it.
        let started = std::time::Instant::now();
        reset_budget();
        let far = wall_instances(
            at("00010101T090000"),
            "FREQ=DAILY;COUNT=1000000000",
            None,
            at("20261201T000000"),
            at("20261231T000000"),
            100,
        )
        .unwrap();
        assert!(far.is_empty());
        assert!(take_cut_short(), "a rule stopped by its cap says so");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        // A rule that matches nothing (Feb 30) still stops: every day it scans is a step.
        reset_budget();
        let started = std::time::Instant::now();
        assert_eq!(
            wall_instances(
                at("20260101T090000"),
                "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30;COUNT=999999999",
                None,
                at("20260101T000000"),
                at("99991231T000000"),
                100
            )
            .unwrap(),
            vec![at("20260101T090000")]
        );
        assert!(take_cut_short());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        // The call's shared budget runs out across many such rules.
        reset_budget();
        for _ in 0..(CALL_STEPS / MAX_STEPS + 1) {
            let _ = wall_instances(
                at("00010101T090000"),
                "FREQ=DAILY;COUNT=1000000000",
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
