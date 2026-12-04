//! Feeds in, calendar data out, through the component's own entry point. Every feed here is
//! invented.

use serde_json::{Value, json};

fn run(now: &str, tz: &str, days: u32, feeds: &[&str]) -> Value {
    let responses: Vec<Value> = feeds
        .iter()
        .enumerate()
        .map(|(i, f)| json!({ "setting": "feeds", "index": i, "status": 200, "body": f }))
        .collect();
    let input = json!({ "op": "fetched", "now": now, "settings": { "time_zone": tz, "days": days }, "responses": responses });
    serde_json::from_str(&den_ical::handle(&input.to_string())).unwrap()
}

fn cal(body: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//Sample//EN\r\nX-WR-CALNAME:Sample family\r\n{body}END:VCALENDAR\r\n"
    )
}

fn events(v: &Value) -> Vec<(String, String, String)> {
    v["data"]["calendar"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("no events: {v}"))
        .iter()
        .map(|e| {
            (
                e["title"].as_str().unwrap().to_string(),
                e["start"].as_str().unwrap().to_string(),
                e["end"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

const BERLIN_VTZ: &str = "BEGIN:VTIMEZONE\r\nTZID:Sample Central\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nDTSTART:19700329T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\r\nEND:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nDTSTART:19701025T030000\r\nRRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n";

#[test]
fn a_weekly_event_keeps_its_wall_time_across_daylight_saving() {
    // Clocks in Berlin go forward on 2026-03-29: a 09:00 weekly event stays at 09:00, and its
    // offset moves from +01:00 to +02:00.
    for tzid in [
        "Europe/Berlin",
        "Sample Central",
        "W. Europe Standard Time",
        "/example.org/20260101_1/Europe/Berlin",
    ] {
        let feed = cal(&format!(
            "{BERLIN_VTZ}BEGIN:VEVENT\r\nUID:swim@example.com\r\nSUMMARY:Swimming lesson\r\nDTSTART;TZID={tzid}:20260316T090000\r\nDTEND;TZID={tzid}:20260316T100000\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\nEND:VEVENT\r\n"
        ));
        let v = run("2026-03-15T12:00:00Z", "Europe/Berlin", 30, &[&feed]);
        assert_eq!(
            events(&v),
            vec![
                (
                    "Swimming lesson".into(),
                    "2026-03-16T09:00:00+01:00".into(),
                    "2026-03-16T10:00:00+01:00".into()
                ),
                (
                    "Swimming lesson".into(),
                    "2026-03-23T09:00:00+01:00".into(),
                    "2026-03-23T10:00:00+01:00".into()
                ),
                (
                    "Swimming lesson".into(),
                    "2026-03-30T09:00:00+02:00".into(),
                    "2026-03-30T10:00:00+02:00".into()
                ),
                (
                    "Swimming lesson".into(),
                    "2026-04-06T09:00:00+02:00".into(),
                    "2026-04-06T10:00:00+02:00".into()
                ),
            ],
            "{tzid}"
        );
    }
}

#[test]
fn times_are_shown_in_the_households_zone_and_dst_edges_hold() {
    // A New York event seen from Berlin, in the weeks when only the US has changed its clocks.
    let feed = cal(
        "BEGIN:VEVENT\r\nUID:call@example.com\r\nSUMMARY:Call with cousins\r\nDTSTART;TZID=America/New_York:20260309T120000\r\nDURATION:PT30M\r\nRRULE:FREQ=WEEKLY;UNTIL=20260331T000000Z\r\nEND:VEVENT\r\n",
    );
    let v = run("2026-03-08T00:00:00Z", "Europe/Berlin", 30, &[&feed]);
    let starts: Vec<String> = events(&v).into_iter().map(|e| e.1).collect();
    assert_eq!(
        starts,
        [
            "2026-03-09T17:00:00+01:00",
            "2026-03-16T17:00:00+01:00",
            "2026-03-23T17:00:00+01:00",
            "2026-03-30T18:00:00+02:00"
        ]
    );
    // A time that doesn't exist (02:30 on the spring-forward night) is read with the offset
    // before the gap, so it becomes 03:30.
    let gap = cal(
        "BEGIN:VEVENT\r\nUID:gap@example.com\r\nSUMMARY:Night feed\r\nDTSTART;TZID=Europe/Berlin:20260329T023000\r\nEND:VEVENT\r\n",
    );
    assert_eq!(
        events(&run("2026-03-28T00:00:00Z", "Europe/Berlin", 3, &[&gap]))[0].1,
        "2026-03-29T03:30:00+02:00"
    );
}

#[test]
fn all_day_floating_utc_exdate_overrides_and_cancellations() {
    let feed = cal(concat!(
        "BEGIN:VEVENT\r\nUID:visit@example.com\r\nSUMMARY:Grandpa visits\r\nDTSTART;VALUE=DATE:20261205\r\nDTEND;VALUE=DATE:20261207\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:bins@example.com\r\nSUMMARY:Bins out\r\nDTSTART:20261201T190000\r\nRRULE:FREQ=DAILY\r\nEXDATE:20261203T190000\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:bins@example.com\r\nRECURRENCE-ID:20261204T190000\r\nSUMMARY:Bins out (late)\r\nDTSTART:20261204T210000\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:bins@example.com\r\nRECURRENCE-ID:20261205T190000\r\nSTATUS:CANCELLED\r\nDTSTART:20261205T190000\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:dentist@example.com\r\nSUMMARY:Dentist\r\nLOCATION:Sample Street 1\\, Sample Town\r\nDTSTART:20261204T080000Z\r\nDTEND:20261204T083000Z\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\r\nUID:gone@example.com\r\nSUMMARY:Cancelled party\r\nSTATUS:CANCELLED\r\nDTSTART:20261204T150000Z\r\nEND:VEVENT\r\n",
    ));
    let v = run("2026-12-03T10:00:00Z", "Europe/Berlin", 3, &[&feed]);
    assert_eq!(
        events(&v),
        vec![
            (
                "Dentist".into(),
                "2026-12-04T09:00:00+01:00".into(),
                "2026-12-04T09:30:00+01:00".into()
            ),
            (
                "Bins out (late)".into(),
                "2026-12-04T21:00:00+01:00".into(),
                "2026-12-04T21:00:00+01:00".into()
            ),
            (
                "Grandpa visits".into(),
                "2026-12-05".into(),
                "2026-12-07".into()
            ),
        ],
        "the 3rd is excluded, the 4th moved, the 5th cancelled; window is the 3rd to the 5th"
    );
    let ev = &v["data"]["calendar"]["events"][0];
    assert_eq!(ev["location"], "Sample Street 1, Sample Town");
    assert_eq!(
        v["data"]["calendar"]["calendars"],
        json!([{ "id": "feed-1", "name": "Sample family" }])
    );
    // Ids are stable from one poll to the next and unique.
    let again = run("2026-12-03T10:05:00Z", "Europe/Berlin", 3, &[&feed]);
    assert_eq!(
        v["data"]["calendar"]["events"],
        again["data"]["calendar"]["events"]
    );
}

#[test]
fn several_feeds_and_failures() {
    let a = cal(
        "BEGIN:VEVENT\r\nUID:a@example.com\r\nSUMMARY:A\r\nDTSTART:20261204T080000Z\r\nEND:VEVENT\r\n",
    );
    let b = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:b@example.com\r\nSUMMARY:B\r\nDTSTART:20261204T070000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let v = run("2026-12-04T00:00:00Z", "UTC", 2, &[&a, b]);
    assert_eq!(
        v["data"]["calendar"]["calendars"],
        json!([{ "id": "feed-1", "name": "Sample family" }, { "id": "feed-2", "name": "Calendar 2" }])
    );
    assert_eq!(
        events(&v).iter().map(|e| e.0.as_str()).collect::<Vec<_>>(),
        ["B", "A"]
    );
    // One feed failing fails the answer (the host keeps the last good data), and the message
    // names the feed by number, never by address.
    let input = json!({ "op": "fetched", "now": "2026-12-04T00:00:00Z", "settings": {}, "responses": [
        { "setting": "feeds", "index": 0, "status": 200, "body": a },
        { "setting": "feeds", "index": 1, "status": 404, "body": "" } ] });
    let out: Value = serde_json::from_str(&den_ical::handle(&input.to_string())).unwrap();
    assert_eq!(out["error"], "feed 2: HTTP 404");
    let bad_tz = json!({ "op": "fetched", "now": "2026-12-04T00:00:00Z", "settings": { "time_zone": "Mars/Base" }, "responses": [] });
    assert!(den_ical::handle(&bad_tz.to_string()).contains("not a time zone"));
    assert_eq!(den_ical::handle(r#"{"op":"read"}"#), "{}");
}

#[test]
fn hostile_feeds_are_bounded() {
    let started = std::time::Instant::now();
    // Many recurring events whose rules start in the year 1: the shared budget stops them.
    let mut body = String::new();
    for i in 0..500 {
        body.push_str(&format!("BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Old\r\nDTSTART:00010101T090000Z\r\nRRULE:FREQ=DAILY\r\nEND:VEVENT\r\n"));
    }
    let v = run("2026-12-04T00:00:00Z", "UTC", 30, &[&cal(&body)]);
    assert!(v.get("data").is_some(), "{v}");
    // A huge COUNT, sub-daily rules and an enormous number of instances stay capped.
    let mut body = String::new();
    for i in 0..3000 {
        body.push_str(&format!("BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Daily {i}\r\nDTSTART:20261201T090000Z\r\nRRULE:FREQ=DAILY;COUNT=1000000\r\nEND:VEVENT\r\n"));
    }
    body.push_str("BEGIN:VEVENT\r\nUID:s@example.com\r\nSUMMARY:Every second\r\nDTSTART:20261204T090000Z\r\nRRULE:FREQ=SECONDLY\r\nEND:VEVENT\r\n");
    let v = run("2026-12-04T00:00:00Z", "UTC", 30, &[&cal(&body)]);
    let n = v["data"]["calendar"]["events"].as_array().unwrap().len();
    assert_eq!(n, den_ical::calendar::MAX_EVENTS);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    // Garbage is an error, not a panic.
    for junk in [
        "",
        "hello",
        "BEGIN:VCALENDAR\r\n",
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART:nonsense\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    ] {
        let _ = run("2026-12-04T00:00:00Z", "UTC", 30, &[junk]);
    }
    assert!(den_ical::handle("not json").contains("error"));
}

fn many(n: usize, body: impl Fn(usize) -> String) -> String {
    cal(&(0..n).map(body).collect::<String>())
}

#[test]
fn rules_that_match_rarely_or_never_are_bounded_by_the_work_they_do() {
    // A yearly rule that never matches (30 February), from the year 0, with a huge COUNT, about
    // 40 000 times over: every day scanned is charged, so this stops at the budget.
    let feed = many(40_000, |i| {
        format!(
            "BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Never\r\nDTSTART:00000101T000000Z\r\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30;COUNT=999999999\r\nEND:VEVENT\r\n"
        )
    });
    assert!(feed.len() < den_ical::ics::MAX_BYTES);
    let started = std::time::Instant::now();
    let v = run("2026-12-04T00:00:00Z", "UTC", 30, &[&feed]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    assert!(
        v["data"]["calendar"]["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(v["error"].as_str().unwrap().contains("too complex"), "{v}");
}

#[test]
fn a_huge_number_of_instances_keeps_only_the_soonest() {
    // About 40 000 daily rules from the year 0, in a 366-day window: millions of instances if
    // nothing stopped them. Only the soonest 1000 are kept, and the cut is reported.
    let feed = many(40_000, |i| {
        format!(
            "BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Daily {i}\r\nDTSTART:00000101T000000Z\r\nRRULE:FREQ=DAILY\r\nEND:VEVENT\r\n"
        )
    });
    let started = std::time::Instant::now();
    let v = run("2026-12-04T00:00:00Z", "UTC", 366, &[&feed]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    let events = v["data"]["calendar"]["events"].as_array().unwrap();
    assert_eq!(events.len(), den_ical::calendar::MAX_EVENTS);
    assert!(
        events
            .iter()
            .all(|e| e["start"].as_str().unwrap().starts_with("2026-12-04"))
    );
    assert!(v["error"].as_str().unwrap().contains("too complex"));
}

#[test]
fn costly_rules_early_in_a_feed_do_not_starve_the_ones_after_them() {
    let mut body: String = (0..45)
        .map(|i| format!("BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Old\r\nDTSTART:00000101T000000Z\r\nRRULE:FREQ=DAILY;COUNT=999999999\r\nEND:VEVENT\r\n"))
        .collect();
    body.push_str("BEGIN:VEVENT\r\nUID:swim@example.com\r\nSUMMARY:Swimming\r\nDTSTART:20261201T160000Z\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n");
    let v = run("2026-12-04T00:00:00Z", "UTC", 366, &[&cal(&body)]);
    let swims = events(&v).into_iter().filter(|e| e.0 == "Swimming").count();
    assert_eq!(swims, 52, "{v}");
    assert!(v["error"].as_str().unwrap().contains("too complex"));
}

#[test]
fn a_hostile_feed_does_not_starve_the_others() {
    let hostile = many(45, |i| {
        format!(
            "BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:Old\r\nDTSTART:00000101T000000Z\r\nRRULE:FREQ=DAILY;COUNT=999999999\r\nEND:VEVENT\r\n"
        )
    });
    let real = cal(
        "BEGIN:VEVENT\r\nUID:swim@example.com\r\nSUMMARY:Swimming\r\nDTSTART:20261201T160000Z\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n",
    );
    let v = run("2026-12-04T00:00:00Z", "UTC", 30, &[&hostile, &real]);
    let swims = events(&v).into_iter().filter(|e| e.0 == "Swimming").count();
    assert_eq!(swims, 4, "{v}");
    assert_eq!(
        v["error"],
        "feed 1: some repeating events were too complex to show in full"
    );
}

#[test]
fn too_many_properties_or_dates_are_refused() {
    let props = cal(&"X-PAD:x\r\n".repeat(den_ical::ics::MAX_TOTAL_PROPS + 1));
    assert!(
        run("2026-12-04T00:00:00Z", "UTC", 30, &[&props])["error"]
            .as_str()
            .unwrap()
            .contains("properties")
    );
    let exdates = (0..1000)
        .map(|d| format!("2026{:02}{:02}T090000Z", d % 12 + 1, d % 28 + 1))
        .collect::<Vec<_>>()
        .join(",");
    let dates = many(den_ical::calendar::MAX_FEED_DATES / 1000 + 1, |i| {
        format!(
            "BEGIN:VEVENT\r\nUID:{i}@example.com\r\nSUMMARY:X\r\nDTSTART:20261201T090000Z\r\nEXDATE:{exdates}\r\nEND:VEVENT\r\n"
        )
    });
    assert!(
        run("2026-12-04T00:00:00Z", "UTC", 30, &[&dates])["error"]
            .as_str()
            .unwrap()
            .contains("EXDATE")
    );
}
