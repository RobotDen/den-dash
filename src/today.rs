//! What day it is, for the cards. Providers send times with whatever offset they like (`Z`,
//! `+01:00`) and all-day dates without one, so a template can't tell "already over" or "today"
//! by comparing strings. Before a card on a capability is rendered, its data gets a few derived
//! fields, worked out in the household's time zone at the server's clock:
//!
//! - calendar events: `ended` (its end has passed; an all-day event's end date is exclusive),
//!   `today` (it is on today: it starts today, or started earlier and is still on) and
//!   `tomorrow` (it starts tomorrow);
//! - forecast days: `past` (a day before today), `today` and `tomorrow`;
//! - tasks: `overdue` (not done, and due before today, or before now for a due time),
//!   `assignee_name` (the person's name, when the assignee is one of the household's people) and
//!   `list` (the id of the list it is on, for a button that ticks it off); and on a list whose
//!   items are two or more people's, `groups`: one per person, in the order the list first names
//!   them, then "Anyone" for items nobody is down for, each with the person's `name`, how many of
//!   their items are `done` of the `total`, their `open` items, and `open_text`, the open ones
//!   as one line with "(late)" after a late one (the chores card shows a row
//!   per person; a list with one person's items, or nobody's, has no `groups`);
//! - presence: `since_today` (the person has been home or away since a time today, so the time
//!   alone says when).
//!
//! A value that doesn't parse gets no field, and templates read every one of them through
//! `has(...)`, so a card still renders as before without them.

use crate::capability::Capability;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::Value;
use std::collections::HashMap;

/// Add the derived fields to a capability card's data (`{ "<capability id>": ..., "source": ... }`).
/// `names` maps person ids to names, for task assignees.
pub fn annotate(
    cap: Capability,
    data: &mut Value,
    tz: &TimeZone,
    now: Timestamp,
    names: &HashMap<String, String>,
) {
    let today = now.to_zoned(tz.clone()).date();
    let Some(d) = data.get_mut(cap.id()) else {
        return;
    };
    match cap {
        Capability::Calendar => {
            for e in items(d, "events") {
                event(e, tz, now, today);
            }
        }
        Capability::Weather => {
            for f in items(d, "forecast") {
                if let Some(day) = parse(f.get("day")).map(|w| w.date(tz)) {
                    set(f, "past", day < today);
                    set(f, "today", day == today);
                    set(f, "tomorrow", Some(day) == today.tomorrow().ok());
                }
            }
        }
        Capability::Tasks => {
            for list in items(d, "lists") {
                let id = list.get("id").cloned();
                for t in items(list, "items") {
                    task(t, now, today, names);
                    // Which list it is on, for a button that ticks it off.
                    if let Some(id) = &id {
                        set(t, "list", id.clone());
                    }
                }
                group_by_person(list, names);
            }
        }
        Capability::Presence => {
            // Since today (only the time is worth showing), or an earlier day.
            for p in items(d, "people") {
                if let Some(day) = parse(p.get("since")).map(|w| w.date(tz)) {
                    set(p, "since_today", day == today);
                }
            }
        }
        _ => {}
    }
}

/// Move every date (YYYY-MM-DD) and moment (RFC 3339) in `v` by `days` whole days: the data of a
/// static integration with `dates_from`, so an invented sample stays current. A moment keeps its
/// offset and time of day; any other string, and every other value, is left as it is.
pub fn shift_dates(v: &mut Value, days: i64) {
    if days == 0 {
        return;
    }
    match v {
        Value::String(s) => {
            if let Some(moved) = shifted(s, days) {
                *s = moved;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| shift_dates(x, days)),
        Value::Object(o) => o.values_mut().for_each(|x| shift_dates(x, days)),
        _ => {}
    }
}

fn shifted(s: &str, days: i64) -> Option<String> {
    let span = jiff::Span::new().try_days(days).ok()?;
    if s.len() == 10 {
        let d = s.parse::<Date>().ok()?;
        return d.checked_add(span).ok().map(|d| d.to_string());
    }
    // A moment: its wall-clock part moves, and its offset (`Z`, `+01:00`) stays as written.
    s.parse::<Timestamp>().ok()?;
    let t = s.find('T')?;
    let off = t + s[t..].find(['Z', 'z', '+', '-'])?;
    let wall = s[..off].parse::<jiff::civil::DateTime>().ok()?;
    let moved = wall.checked_add(span).ok()?;
    Some(format!("{moved}{}", &s[off..]))
}

/// How many days to move a static integration's dates (`dates_from`) so that day is `today`.
pub fn days_since(from: &str, today: Date) -> i64 {
    from.parse::<Date>()
        .ok()
        .and_then(|f| f.until((jiff::Unit::Day, today)).ok())
        .map(|s| i64::from(s.get_days()))
        .unwrap_or(0)
}

fn event(e: &mut Value, tz: &TimeZone, now: Timestamp, today: Date) {
    let ended = match parse(e.get("end")) {
        Some(When::At(t)) => Some(t <= now),
        // An all-day event ends at the start of its end date.
        Some(When::On(d)) => Some(d <= today),
        None => None,
    };
    if let Some(ended) = ended {
        set(e, "ended", ended);
    }
    if let Some(start) = parse(e.get("start")).map(|w| w.date(tz)) {
        set(e, "today", start <= today && ended != Some(true));
        set(e, "tomorrow", Some(start) == today.tomorrow().ok());
        // Whole days from today to the day it starts, for a countdown: "12 days until …".
        if start > today
            && let Ok(span) = today.until(start)
        {
            set(e, "days_until", i64::from(span.get_days()));
        }
    }
}

fn task(t: &mut Value, now: Timestamp, today: Date, names: &HashMap<String, String>) {
    let done = t.get("done").and_then(Value::as_bool).unwrap_or(false);
    let overdue = match parse(t.get("due")) {
        Some(When::At(at)) => Some(at < now),
        Some(When::On(d)) => Some(d < today),
        None => None,
    };
    if let Some(overdue) = overdue {
        set(t, "overdue", overdue && !done);
    }
    let name = t
        .get("assignee")
        .and_then(Value::as_str)
        .and_then(|id| names.get(id))
        .cloned();
    if let Some(name) = name {
        set(t, "assignee_name", name);
    }
}

/// The days of an event, first and last (inclusive), in the household's zone: an all-day event's end
/// date is exclusive, and a timed one that ends at midnight ends the day before.
fn event_days(e: &Value, tz: &TimeZone) -> Option<(Date, Date)> {
    let first = parse(e.get("start"))?.date(tz);
    let last = match parse(e.get("end")) {
        Some(When::On(d)) => d.yesterday().ok().filter(|d| *d >= first).unwrap_or(first),
        Some(When::At(t)) => {
            let z = t.to_zoned(tz.clone());
            let d = if z.time() == jiff::civil::Time::midnight() {
                z.date().yesterday().ok().unwrap_or(z.date())
            } else {
                z.date()
            };
            d.max(first)
        }
        None => first,
    };
    Some((first, last))
}

/// Which of a calendar's views a card reads: the week's days or the month's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarView {
    Week,
    Month,
}

/// The most events a day of a week or a month carries.
const MAX_PER_DAY: usize = 12;

/// How many weeks a month grid has at most (a month across six weeks).
const MONTH_WEEKS: i64 = 6;

/// Whether a calendar card's settings leave out events of `calendar`: `skip_calendar` (one id) or
/// `skip_calendars` (a list), as the agenda card's template reads them.
pub(crate) fn skipped(settings: &Value, calendar: Option<&str>) -> bool {
    let Some(c) = calendar else {
        return false;
    };
    settings.get("skip_calendar").and_then(Value::as_str) == Some(c)
        || settings
            .get("skip_calendars")
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(|x| x.as_str() == Some(c)))
}

/// When an event starts, for ordering: a time as it is, a day at its start in the household's zone.
fn start_key(e: &Value, tz: &TimeZone) -> Option<Timestamp> {
    match parse(e.get("start"))? {
        When::At(t) => Some(t),
        When::On(d) => d.to_zoned(tz.clone()).ok().map(|z| z.timestamp()),
    }
}

/// A calendar card's days, for the week and month cards, in `d` (a calendar card's data, already
/// [`annotate`]d): `week`, the seven days from today, and `month`, this month as whole weeks from
/// Monday. Each day has its `day` (YYYY-MM-DD), `today`, `tomorrow`, `past`, `style` (`today`,
/// `quiet` for a day before today or outside the month, else `plain`) and the `events` on it: all-day
/// ones first, then by start; one over several days on each, with `continues` on the days after its
/// first; none from a calendar the card's `settings` leave out. A month's days say whether they are
/// `in_month`. Worked out here, once, so a template's conditions stay simple: a month is 42 days.
pub fn calendar_days(
    d: &mut Value,
    tz: &TimeZone,
    now: Timestamp,
    settings: &Value,
    view: CalendarView,
) {
    let today = now.to_zoned(tz.clone()).date();
    let Some(d) = d.get_mut(Capability::Calendar.id()) else {
        return;
    };
    // At most so many events a day: what the card shows (max_items), else as many as fit a day.
    let per_day = settings
        .get("max_items")
        .and_then(Value::as_u64)
        .map_or(MAX_PER_DAY, |n| (n as usize).min(MAX_PER_DAY));
    let mut spans: Vec<(Date, Date, Value)> = d
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| !skipped(settings, e.get("calendar").and_then(Value::as_str)))
        .filter_map(|e| event_days(e, tz).map(|(a, b)| (a, b, e.clone())))
        .collect();
    // All-day ones first, then by when they start (times compared as times, whatever their offset).
    spans.sort_by_key(|(_, _, e)| {
        (
            e.get("all_day").and_then(Value::as_bool) != Some(true),
            start_key(e, tz),
        )
    });
    let tomorrow = today.tomorrow().ok();
    let day_of = |day: Date| {
        // Only what a day shows of an event, so the card's data (which every condition reads)
        // stays small.
        let events: Vec<Value> = spans
            .iter()
            .filter(|(a, b, _)| *a <= day && day <= *b)
            .take(per_day)
            .map(|(a, _, e)| {
                let mut s = serde_json::Map::new();
                for k in ["id", "title", "start", "all_day", "calendar"] {
                    if let Some(v) = e.get(k) {
                        s.insert(k.into(), v.clone());
                    }
                }
                if *a < day {
                    s.insert("continues".into(), true.into());
                } else if e.get("all_day").and_then(Value::as_bool) != Some(true)
                    && let Some(st) = e.get("start")
                {
                    // Its time, on its first day, for a template to show without a condition.
                    s.insert("start_time".into(), st.clone());
                }
                Value::Object(s)
            })
            .collect();
        let (is_today, is_tomorrow) = (day == today, Some(day) == tomorrow);
        serde_json::json!({
            "day": day.to_string(),
            "today": is_today,
            "tomorrow": is_tomorrow,
            "past": day < today,
            "events": events,
            // What a template shows of the day, each set on the days it applies to and empty on
            // the rest, so a week or a month needs no condition per day (a month is 42 days, and
            // a card's conditions share a small budget).
            "today_label": if is_today { "Today" } else { "" },
            "tomorrow_label": if is_tomorrow { "Tomorrow" } else { "" },
            "other_day": if is_today || is_tomorrow { String::new() } else { day.to_string() },
        })
    };
    // The card reads its days, not the events: they go, with the calendars' list.
    if let Some(o) = d.as_object_mut() {
        o.remove("events");
        o.remove("calendars");
    }
    if view == CalendarView::Week {
        let week: Vec<Value> = (0..7)
            .filter_map(|i| today.checked_add(jiff::Span::new().days(i)).ok())
            .map(day_of)
            .collect();
        set(d, "week", week);
        return;
    }
    let first = today.first_of_month();
    let back = i64::from(first.weekday().to_monday_zero_offset());
    let start = first
        .checked_sub(jiff::Span::new().days(back))
        .unwrap_or(first);
    let mut days = Vec::new();
    for i in 0..MONTH_WEEKS * 7 {
        let Ok(day) = start.checked_add(jiff::Span::new().days(i)) else {
            break;
        };
        // Whole weeks: stop at the first Monday after the month.
        if i % 7 == 0 && day > today.last_of_month() {
            break;
        }
        let mut v = day_of(day);
        let in_month = day.month() == today.month();
        set(&mut v, "in_month", in_month);
        let style = if day == today {
            "today"
        } else if day < today || !in_month {
            "quiet"
        } else {
            "plain"
        };
        set(&mut v, "style", style);
        let number = day.day().to_string();
        for (k, s) in [
            ("today_number", "today"),
            ("plain_number", "plain"),
            ("quiet_number", "quiet"),
        ] {
            set(
                &mut v,
                k,
                if style == s {
                    number.clone()
                } else {
                    String::new()
                },
            );
        }
        days.push(v);
    }
    set(
        d,
        "month",
        serde_json::json!({ "day": first.to_string(), "days": days }),
    );
}

/// A moment (any offset), or a plain date (YYYY-MM-DD).
enum When {
    At(Timestamp),
    On(Date),
}

impl When {
    /// Its day in the household's zone.
    fn date(&self, tz: &TimeZone) -> Date {
        match self {
            When::At(t) => t.to_zoned(tz.clone()).date(),
            When::On(d) => *d,
        }
    }
}

fn parse(v: Option<&Value>) -> Option<When> {
    let s = v?.as_str()?;
    if let Ok(t) = s.parse::<Timestamp>() {
        return Some(When::At(t));
    }
    (s.len() == 10)
        .then(|| s.parse::<Date>().ok())
        .flatten()
        .map(When::On)
}

/// A list's items grouped by who does them, as `groups`, when they are two or more people's (the
/// module says how). Nothing when the items are one person's, or nobody's.
fn group_by_person(list: &mut Value, names: &HashMap<String, String>) {
    let Some(all) = list.get("items").and_then(Value::as_array) else {
        return;
    };
    let who = |t: &Value| {
        t.get("assignee")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_string)
    };
    let mut people: Vec<String> = Vec::new();
    for t in all {
        if let Some(p) = who(t)
            && !people.contains(&p)
        {
            people.push(p);
        }
    }
    if people.len() < 2 {
        return;
    }
    let anyone = all.iter().any(|t| who(t).is_none());
    let keys = people.into_iter().map(Some).chain(anyone.then_some(None));
    let groups: Vec<Value> = keys
        .map(|key| {
            let theirs: Vec<&Value> = all.iter().filter(|t| who(t) == key).collect();
            let is_done = |t: &Value| t.get("done").and_then(Value::as_bool) == Some(true);
            let name = match &key {
                Some(p) => names.get(p).cloned().unwrap_or_else(|| p.clone()),
                None => "Anyone".to_string(),
            };
            let mut g = serde_json::json!({
                "name": name,
                "done": theirs.iter().filter(|t| is_done(t)).count(),
                "total": theirs.len(),
                "open": theirs
                    .iter()
                    .filter(|t| !is_done(t))
                    .map(|t| (*t).clone())
                    .collect::<Vec<Value>>(),
            });
            // The open ones as one line, for a card with no room for a row each: "Feed the cat
            // (late) · Make the bed".
            let line: Vec<String> = theirs
                .iter()
                .filter(|t| !is_done(t))
                .map(|t| {
                    let text = t.get("text").and_then(Value::as_str).unwrap_or_default();
                    match t.get("overdue").and_then(Value::as_bool) {
                        Some(true) => format!("{text} (late)"),
                        _ => text.to_string(),
                    }
                })
                .collect();
            g["open_text"] = line.join(" · ").into();
            if let Some(p) = key {
                g["person"] = p.into();
            }
            g
        })
        .collect();
    set(list, "groups", groups);
}

fn items<'a>(d: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    d.get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

fn set(v: &mut Value, key: &str, to: impl Into<Value>) {
    if let Some(o) = v.as_object_mut() {
        o.insert(key.into(), to.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_samples_dates_move_by_whole_days_and_keep_their_offsets() {
        let mut v = json!({
            "day": "2026-12-04",
            "start": "2026-12-04T16:00:00Z",
            "local": "2026-12-06T10:00:00+01:00",
            "fraction": "2026-12-03T18:12:00.500Z",
            "id": "e1",
            "text": "2026-12-04 is a date in a sentence",
            "n": 5,
            "list": ["2026-12-31"],
        });
        shift_dates(&mut v, 3);
        assert_eq!(v["day"], "2026-12-07");
        assert_eq!(v["start"], "2026-12-07T16:00:00Z");
        assert_eq!(v["local"], "2026-12-09T10:00:00+01:00");
        assert_eq!(v["fraction"], "2026-12-06T18:12:00.5Z");
        assert_eq!(v["id"], "e1");
        assert_eq!(v["text"], "2026-12-04 is a date in a sentence");
        assert_eq!(v["n"], 5);
        assert_eq!(v["list"][0], "2027-01-03");
        shift_dates(&mut v, -3);
        assert_eq!(v["day"], "2026-12-04");
        assert_eq!(v["local"], "2026-12-06T10:00:00+01:00");
    }

    #[test]
    fn days_since_counts_from_the_samples_day_to_today() {
        let today: Date = "2026-12-10".parse().unwrap();
        assert_eq!(days_since("2026-12-05", today), 5);
        assert_eq!(days_since("2026-12-12", today), -2);
        assert_eq!(days_since("not a date", today), 0);
    }

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn calendar(now: &str, tz: &str) -> Value {
        let mut d = json!({ "calendar": { "events": [
            { "id": "a", "start": "2026-12-04T16:00:00Z", "end": "2026-12-04T17:00:00Z" },
            { "id": "b", "start": "2026-12-05", "end": "2026-12-06", "all_day": true },
            { "id": "c", "start": "2026-12-06T10:00:00+01:00", "end": "2026-12-06T11:00:00+01:00" },
            { "id": "d", "start": "2026-12-03", "end": "2026-12-08", "all_day": true },
            { "id": "e", "start": "soon", "end": "later" },
        ] }, "source": {} });
        annotate(
            Capability::Calendar,
            &mut d,
            &crate::zone::lookup(tz).unwrap(),
            at(now),
            &HashMap::new(),
        );
        d
    }

    #[test]
    fn events_know_whether_they_are_over_today_or_tomorrow() {
        let d = calendar("2026-12-05T09:30:00Z", "Etc/UTC");
        let e = &d["calendar"]["events"];
        // Yesterday's lesson is over.
        assert_eq!(e[0]["ended"], json!(true));
        assert_eq!(e[0]["today"], json!(false));
        // An all-day event is on all of its day, and over from the next.
        assert_eq!(e[1]["ended"], json!(false));
        assert_eq!(e[1]["today"], json!(true));
        // Tomorrow, whatever the offset it was sent with.
        assert_eq!(e[2]["tomorrow"], json!(true));
        assert_eq!(e[2]["today"], json!(false));
        // A trip that started two days ago is still on today.
        assert_eq!(e[3]["today"], json!(true));
        // What doesn't parse gets nothing.
        assert!(e[4].get("ended").is_none() && e[4].get("today").is_none());
        // Whole days until what's ahead; nothing for what has started.
        assert_eq!(e[2]["days_until"], json!(1));
        assert!(e[1].get("days_until").is_none() && e[0].get("days_until").is_none());

        // The next day, the all-day event is over.
        let d = calendar("2026-12-06T00:30:00Z", "Etc/UTC");
        assert_eq!(d["calendar"]["events"][1]["ended"], json!(true));
        assert_eq!(d["calendar"]["events"][2]["today"], json!(true));
    }

    #[test]
    fn today_is_the_households_day() {
        // 23:30 UTC on the 5th is already the 6th in Tokyo: the bike repair is today there.
        let d = calendar("2026-12-05T23:30:00Z", "Asia/Tokyo");
        let e = &d["calendar"]["events"];
        assert_eq!(e[2]["today"], json!(true));
        assert_eq!(e[1]["ended"], json!(true));
    }

    #[test]
    fn forecast_days_and_tasks() {
        let mut w = json!({ "weather": { "forecast": [
            { "day": "2026-12-04" }, { "day": "2026-12-05" }, { "day": "2026-12-06" },
        ] } });
        let now = at("2026-12-05T09:30:00Z");
        annotate(
            Capability::Weather,
            &mut w,
            &TimeZone::UTC,
            now,
            &HashMap::new(),
        );
        let f = &w["weather"]["forecast"];
        assert_eq!(
            (
                &f[0]["past"],
                &f[1]["today"],
                &f[2]["tomorrow"],
                &f[1]["past"]
            ),
            (&json!(true), &json!(true), &json!(true), &json!(false))
        );

        let mut t = json!({ "tasks": { "lists": [{ "id": "chores", "items": [
            { "id": "1", "text": "Feed the cat", "assignee": "juniper", "due": "2026-12-03" },
            { "id": "2", "text": "Bins", "due": "2026-12-05" },
            { "id": "3", "text": "Call", "due": "2026-12-05T09:00:00Z", "assignee": "someone" },
            { "id": "4", "text": "Done", "due": "2026-12-01", "done": true },
        ] }] } });
        let names = HashMap::from([("juniper".to_string(), "Juniper".to_string())]);
        annotate(Capability::Tasks, &mut t, &TimeZone::UTC, now, &names);
        let i = &t["tasks"]["lists"][0]["items"];
        assert_eq!(i[0]["overdue"], json!(true));
        assert_eq!(i[0]["assignee_name"], json!("Juniper"));
        // Due today is not late yet; a due time that has passed is.
        assert_eq!(i[1]["overdue"], json!(false));
        assert_eq!(i[2]["overdue"], json!(true));
        // Someone who isn't one of the household's people keeps their label as it is.
        assert!(i[2].get("assignee_name").is_none());
        assert_eq!(i[3]["overdue"], json!(false));
    }

    #[test]
    fn two_peoples_chores_are_grouped_by_person_with_how_many_are_done() {
        let now: Timestamp = "2026-12-05T09:30:00Z".parse().unwrap();
        let names = HashMap::from([
            ("juniper".to_string(), "Juniper".to_string()),
            ("pip".to_string(), "Pip".to_string()),
        ]);
        let grouped = |items: Value| {
            let mut t = json!({ "tasks": { "lists": [{ "id": "chores", "items": items }] } });
            annotate(Capability::Tasks, &mut t, &TimeZone::UTC, now, &names);
            t["tasks"]["lists"][0].get("groups").cloned()
        };
        let g = grouped(json!([
            { "id": "1", "text": "Feed the cat", "assignee": "pip", "due": "2026-12-03" },
            { "id": "2", "text": "Make the bed", "assignee": "juniper", "done": true },
            { "id": "3", "text": "Sweep", "assignee": " " },
            { "id": "4", "text": "Brush teeth", "assignee": "juniper" },
            { "id": "5", "text": "Tidy up", "assignee": "pip", "done": true },
            { "id": "6", "text": "Read", "assignee": "pip" },
            { "id": "7", "text": "Call", "assignee": "someone" },
        ]))
        .expect("groups");
        let open = |g: &Value| -> Vec<String> {
            g["open"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["text"].as_str().unwrap().to_string())
                .collect()
        };
        // In the order the list first names each person; nobody's last, as "Anyone".
        let rows: Vec<_> = g
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                (
                    g["name"].clone(),
                    g["done"].clone(),
                    g["total"].clone(),
                    open(g),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    json!("Pip"),
                    json!(1),
                    json!(3),
                    vec!["Feed the cat".into(), "Read".into()]
                ),
                (
                    json!("Juniper"),
                    json!(1),
                    json!(2),
                    vec!["Brush teeth".to_string()]
                ),
                (
                    json!("someone"),
                    json!(0),
                    json!(1),
                    vec!["Call".to_string()]
                ),
                (
                    json!("Anyone"),
                    json!(0),
                    json!(1),
                    vec!["Sweep".to_string()]
                ),
            ]
        );
        assert_eq!(g[0]["person"], "pip");
        assert_eq!(g[0]["open_text"], "Feed the cat (late) · Read");
        assert_eq!(g[3]["open_text"], "Sweep");
        assert!(g[3].get("person").is_none());
        // An open item keeps what its Done button needs.
        assert_eq!(g[0]["open"][0]["list"], "chores");
        assert_eq!(g[0]["open"][0]["id"], "1");

        // One person's chores, with or without some for anyone, or nobody's: no groups.
        assert_eq!(
            grouped(json!([
                { "id": "1", "text": "Feed the cat", "assignee": "pip" },
                { "id": "2", "text": "Sweep" },
            ])),
            None
        );
        assert_eq!(grouped(json!([{ "id": "1", "text": "Oats" }])), None);
        assert_eq!(grouped(json!([])), None);
    }

    #[test]
    fn since_today_is_the_households_today() {
        let people = |now: &str, tz: &str| {
            let mut d = json!({ "presence": { "people": [
                { "person": "a", "since": "2026-12-05T07:40:00Z" },
                { "person": "b", "since": "2026-12-04T22:15:00Z" },
                { "person": "c" },
                { "person": "d", "since": "a while" },
            ] }, "source": {} });
            annotate(
                Capability::Presence,
                &mut d,
                &crate::zone::lookup(tz).unwrap(),
                at(now),
                &HashMap::new(),
            );
            d["presence"]["people"].clone()
        };
        let p = people("2026-12-05T09:30:00Z", "UTC");
        assert_eq!(p[0]["since_today"], json!(true));
        assert_eq!(p[1]["since_today"], json!(false));
        assert!(p[2].get("since_today").is_none() && p[3].get("since_today").is_none());
        // 22:15 UTC on the 4th is already the 5th in Tokyo: since today there.
        let p = people("2026-12-05T09:30:00Z", "Asia/Tokyo");
        assert_eq!(p[1]["since_today"], json!(true));
    }

    #[test]
    fn a_calendar_s_week_and_month_are_its_days_with_their_events() {
        // Saturday 5 December 2026, in UTC.
        use CalendarView::{Month, Week};
        let with_days = |now: &str, tz: &str, settings: Value, view: CalendarView| {
            let mut d = calendar(now, tz);
            calendar_days(
                &mut d,
                &crate::zone::lookup(tz).unwrap(),
                at(now),
                &settings,
                view,
            );
            d
        };
        let d = with_days("2026-12-05T09:30:00Z", "UTC", json!({}), Week);
        // The week card reads its days, not the events: they go, and there's no month.
        assert!(d["calendar"].get("events").is_none() && d["calendar"].get("month").is_none());
        let week = d["calendar"]["week"].as_array().unwrap();
        let days: Vec<&str> = week.iter().map(|w| w["day"].as_str().unwrap()).collect();
        assert_eq!(
            days,
            [
                "2026-12-05",
                "2026-12-06",
                "2026-12-07",
                "2026-12-08",
                "2026-12-09",
                "2026-12-10",
                "2026-12-11"
            ]
        );
        assert_eq!(week[0]["today"], json!(true));
        assert_eq!(week[1]["tomorrow"], json!(true));
        let ids = |day: &Value| -> Vec<String> {
            day["events"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["id"].as_str().unwrap().to_string())
                .collect()
        };
        // Today: the all-day ones first (b, and d, which started on the 3rd and goes on), then by time.
        assert_eq!(ids(&week[0]), ["d", "b"]);
        assert_eq!(week[0]["events"][0]["continues"], json!(true));
        assert!(week[0]["events"][1].get("continues").is_none());
        // Sunday: the bike repair, and the five-day event still (it ends before the 8th).
        assert_eq!(ids(&week[1]), ["d", "c"]);
        assert_eq!(ids(&week[2]), ["d"]);
        assert!(ids(&week[3]).is_empty());

        // December 2026 from Monday 30 November to Sunday 3 January: five whole weeks.
        let d = with_days("2026-12-05T09:30:00Z", "UTC", json!({}), Month);
        assert!(d["calendar"].get("week").is_none());
        let month = &d["calendar"]["month"];
        assert_eq!(month["day"], "2026-12-01");
        let m = month["days"].as_array().unwrap();
        assert_eq!(m.len(), 35);
        assert_eq!(m[0]["day"], "2026-11-30");
        assert_eq!(m[0]["in_month"], json!(false));
        assert_eq!(m[0]["past"], json!(true));
        assert_eq!(m[34]["day"], "2027-01-03");
        assert_eq!(m[5]["day"], "2026-12-05");
        assert_eq!(m[5]["today"], json!(true));
        assert_eq!(m[5]["in_month"], json!(true));
        assert_eq!(ids(&m[3]), ["d"]);
        assert_eq!(ids(&m[4]), ["d", "a"]);

        // A day starts and ends in the household's zone: in Tokyo it's already Sunday the 6th.
        let d = with_days("2026-12-05T23:30:00Z", "Asia/Tokyo", json!({}), Week);
        assert_eq!(d["calendar"]["week"][0]["day"], "2026-12-06");
        // A month day's style: today, quiet (before today, or outside the month) or plain.
        let d = with_days("2026-12-05T09:30:00Z", "UTC", json!({}), Month);
        let style = |i: usize| {
            d["calendar"]["month"]["days"][i]["style"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            [style(0), style(4), style(5), style(6), style(34)],
            ["quiet", "quiet", "today", "plain", "quiet"]
        );
        // A calendar the card leaves out is out of its days.
        let skip_data = || {
            json!({ "calendar": { "events": [
            { "id": "x1", "calendar": "x", "start": "2026-12-05", "end": "2026-12-06", "all_day": true },
            { "id": "y1", "calendar": "y", "start": "2026-12-05", "end": "2026-12-06", "all_day": true },
            { "id": "z1", "calendar": "z", "start": "2026-12-05", "end": "2026-12-06", "all_day": true },
        ] } })
        };
        let skip = json!({ "skip_calendar": "x", "skip_calendars": ["y"] });
        let mut s = skip_data();
        calendar_days(
            &mut s,
            &TimeZone::UTC,
            at("2026-12-05T09:30:00Z"),
            &skip,
            Week,
        );
        assert_eq!(ids(&s["calendar"]["week"][0]), ["z1"]);
        let mut s = skip_data();
        calendar_days(
            &mut s,
            &TimeZone::UTC,
            at("2026-12-05T09:30:00Z"),
            &skip,
            Month,
        );
        assert_eq!(ids(&s["calendar"]["month"]["days"][5]), ["z1"]);
        // At most max_items a day, and only what a day shows of each.
        let mut s = skip_data();
        calendar_days(
            &mut s,
            &TimeZone::UTC,
            at("2026-12-05T09:30:00Z"),
            &json!({ "max_items": 2 }),
            Week,
        );
        assert_eq!(ids(&s["calendar"]["week"][0]), ["x1", "y1"]);
        assert_eq!(
            s["calendar"]["week"][0]["events"][0],
            json!({ "id": "x1", "calendar": "x", "start": "2026-12-05", "all_day": true })
        );
        // Times are compared as times, whatever their offset: 10:00+01:00 is before 09:30Z.
        let mut m = json!({ "calendar": { "events": [
            { "id": "late", "start": "2026-12-06T09:30:00Z", "end": "2026-12-06T10:00:00Z" },
            { "id": "early", "start": "2026-12-06T10:00:00+01:00", "end": "2026-12-06T10:30:00+01:00" },
        ] } });
        calendar_days(
            &mut m,
            &TimeZone::UTC,
            at("2026-12-05T09:30:00Z"),
            &json!({}),
            Week,
        );
        assert_eq!(ids(&m["calendar"]["week"][1]), ["early", "late"]);
    }

    #[test]
    fn an_event_s_days_end_where_it_does() {
        let tz = TimeZone::UTC;
        let days = |e: Value| {
            let (a, b) = event_days(&e, &tz).unwrap();
            (a.to_string(), b.to_string())
        };
        // All day: the end date is the day after.
        assert_eq!(
            days(json!({ "start": "2026-12-05", "end": "2026-12-06" })),
            ("2026-12-05".into(), "2026-12-05".into())
        );
        // Timed: to midnight is the same day; past it, the next.
        assert_eq!(
            days(json!({ "start": "2026-12-05T20:00:00Z", "end": "2026-12-06T00:00:00Z" })),
            ("2026-12-05".into(), "2026-12-05".into())
        );
        assert_eq!(
            days(json!({ "start": "2026-12-05T20:00:00Z", "end": "2026-12-06T01:00:00Z" })),
            ("2026-12-05".into(), "2026-12-06".into())
        );
        // No end, or one before the start: the one day.
        assert_eq!(
            days(json!({ "start": "2026-12-05" })),
            ("2026-12-05".into(), "2026-12-05".into())
        );
        assert_eq!(
            days(json!({ "start": "2026-12-05", "end": "2026-12-01" })),
            ("2026-12-05".into(), "2026-12-05".into())
        );
        assert!(event_days(&json!({ "start": "soon" }), &tz).is_none());
    }
}
