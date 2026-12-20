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
//!   `list` (the id of the list it is on, for a button that ticks it off);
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
            calendar_days(d, tz, today);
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

/// How many weeks a month grid has at most (a month across six weeks).
const MONTH_WEEKS: i64 = 6;

/// A calendar's days, for the week and month cards: `week`, the seven days from today, and
/// `month`, this month as whole weeks from Monday. Each day has its `day` (YYYY-MM-DD), `today`,
/// `tomorrow` and `past`, and the `events` on it (an event over several days is on each, with
/// `continues` on the days after its first); a month's days say whether they are `in_month`.
fn calendar_days(d: &mut Value, tz: &TimeZone, today: Date) {
    let spans: Vec<(Date, Date, Value)> = d
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| event_days(e, tz).map(|(a, b)| (a, b, e.clone())))
        .collect();
    let tomorrow = today.tomorrow().ok();
    let day_of = |day: Date| {
        let mut events: Vec<Value> = spans
            .iter()
            .filter(|(a, b, _)| *a <= day && day <= *b)
            .map(|(a, _, e)| {
                let mut e = e.clone();
                if *a < day {
                    set(&mut e, "continues", true);
                }
                e
            })
            .collect();
        // All-day ones first, then by start.
        events.sort_by_key(|e| {
            (
                e.get("all_day").and_then(Value::as_bool) != Some(true),
                e.get("start")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )
        });
        serde_json::json!({
            "day": day.to_string(),
            "today": day == today,
            "tomorrow": Some(day) == tomorrow,
            "past": day < today,
            "events": events,
        })
    };
    let week: Vec<Value> = (0..7)
        .filter_map(|i| today.checked_add(jiff::Span::new().days(i)).ok())
        .map(day_of)
        .collect();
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
        set(&mut v, "in_month", day.month() == today.month());
        days.push(v);
    }
    set(d, "week", week);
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
        let d = calendar("2026-12-05T09:30:00Z", "UTC");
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
        let d = calendar("2026-12-05T23:30:00Z", "Asia/Tokyo");
        assert_eq!(d["calendar"]["week"][0]["day"], "2026-12-06");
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
