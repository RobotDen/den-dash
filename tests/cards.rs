//! The first-party cards (milestone 1 step 9), rendered from their templates against the invented
//! sample household's data: what they show, their empty state, their stale-data state, and that a
//! picture only ever comes from the portal's /media route.

use den_dash::pack::{self, Registry, View};
use serde_json::{Value, json};

const HOUSEHOLD: &str = include_str!("../packs/sample-data/data/household.toml");

/// The sample household's data for one capability, as a card bound to it sees it. For tasks, a
/// chores list as a bound to-do list (Home Assistant's, say) has it follows the sample's groceries:
/// the sample's own chores are Den Dash's (tests/chores.rs), and the cards draw both alike.
fn sample(cap: &str) -> Value {
    let all: toml::Value = toml::from_str(HOUSEHOLD).unwrap();
    let mut v = serde_json::to_value(&all[cap]).unwrap();
    if cap == "tasks" {
        v["lists"].as_array_mut().unwrap().push(json!({
            "id": "chores", "name": "Chores", "items": [
                { "id": "c1", "text": "Feed the cat", "assignee": "juniper", "due": "2026-12-03" },
                { "id": "c2", "text": "Water the plants", "assignee": "pip" },
            ]
        }));
    }
    v
}

fn connected() -> Value {
    json!({ "connected": true, "binding": "sample", "label": "Sample", "provider": "sample-data/household" })
}

fn render(kind: &str, settings: Value, extra: Value) -> View {
    let reg = Registry::builtin_only();
    let card = reg
        .card(kind)
        .unwrap_or_else(|| panic!("basic-cards has {kind}"));
    card.template
        .render(&pack::card_data(kind, &settings, extra))
}

/// The card as the server draws it on the sample household's Saturday morning: with what day it
/// is worked out (den_dash::today), and the household's names for its people.
fn on_saturday(kind: &str, cap: &str, settings: Value) -> String {
    let mut data = json!({ cap: sample(cap), "source": connected() });
    let names = [("juniper", "Juniper"), ("pip", "Pip")]
        .map(|(i, n)| (i.to_string(), n.to_string()))
        .into();
    let capability = den_dash::capability::Capability::ALL
        .iter()
        .copied()
        .find(|c| c.id() == cap)
        .unwrap();
    den_dash::today::annotate(
        capability,
        &mut data,
        &jiff::tz::TimeZone::UTC,
        "2026-12-05T09:30:00Z".parse().unwrap(),
        &names,
    );
    let view = match kind {
        "week" => Some(den_dash::today::CalendarView::Week),
        "month" => Some(den_dash::today::CalendarView::Month),
        _ => None,
    };
    if let Some(view) = view {
        den_dash::today::calendar_days(
            &mut data,
            &jiff::tz::TimeZone::UTC,
            "2026-12-05T09:30:00Z".parse().unwrap(),
            &settings,
            view,
        );
    }
    texts(&render(kind, settings, data))
}

fn on(kind: &str, cap: &str, settings: Value) -> View {
    render(
        kind,
        settings,
        json!({ cap: sample(cap), "source": connected() }),
    )
}

/// Every text and badge in a view, in order, with images as [img src].
fn texts(v: &View) -> String {
    let mut out = Vec::new();
    fn walk(v: &View, out: &mut Vec<String>) {
        match v {
            View::Stack { children, .. } => children.iter().for_each(|c| walk(c, out)),
            View::Text { text, .. } | View::Badge { text, .. } => out.push(text.clone()),
            View::Icon { name } => out.push(format!("[icon {name}]")),
            View::Image { src, .. } => out.push(format!("[img {src}]")),
            View::Chime { key } => out.push(format!("[chime {key}]")),
            View::Countdown { until, chime, .. } => out.push(match chime {
                Some(c) => format!("[countdown {until} chime {c}]"),
                None => format!("[countdown {until}]"),
            }),
            View::Chat { name, binding } => out.push(format!("[chat {name} via {binding}]")),
            View::Button { text, .. } => out.push(format!("[{text}]")),
            View::Slider { label, value, .. } => out.push(format!("[{label}: {value}]")),
            View::Entry { label, button, .. } => out.push(format!("[{label}: {button}]")),
            View::Sketch { strokes, .. } => out.push(format!("[sketch {}]", strokes.len())),
            View::Plan { rooms, .. } => out.push(format!(
                "[plan {}]",
                rooms
                    .iter()
                    .map(|r| {
                        let mut s = r.name.clone();
                        for (on, word) in [(r.lit, "lit"), (r.motion, "motion"), (r.here, "here")] {
                            if on {
                                s.push_str(&format!(" {word}"));
                            }
                        }
                        if let Some(i) = &r.intent {
                            s.push_str(&format!(" -> {i} {}", r.lights.join(",")));
                        }
                        s
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            )),
            View::Choose {
                text,
                value,
                initial,
                ..
            } => out.push(if value == initial {
                format!("({text})")
            } else {
                format!("[{text}]")
            }),
            View::List { items } | View::Slides { items, .. } => {
                items.iter().for_each(|c| walk(c, out))
            }
        }
    }
    walk(v, &mut out);
    out.join(" | ")
}

/// The card when nothing is bound: data null, source not connected.
fn unbound(kind: &str, cap: &str, settings: Value) -> String {
    texts(&render(
        kind,
        settings,
        json!({ cap: null, "source": { "connected": false } }),
    ))
}

/// The card with its last data, marked stale (a component binding whose last poll failed).
fn stale(kind: &str, cap: &str, settings: Value) -> String {
    let mut source = connected();
    source["stale"] = json!(true);
    source["updated"] = json!("2026-12-03T17:30:00Z");
    texts(&render(
        kind,
        settings,
        json!({ cap: sample(cap), "source": source }),
    ))
}

#[test]
fn date() {
    let t = texts(&render(
        "date",
        json!({}),
        json!({ "now": "2026-12-04T08:00:00Z" }),
    ));
    assert_eq!(t, "Friday | Fri 4 Dec");
}

#[test]
fn weather() {
    let t = texts(&on("weather", "weather", json!({ "days": 2 })));
    assert!(
        t.starts_with(
            "Sample Town | [icon partly_cloudy] | 8° | Partly cloudy | feels like 5° | 72% humidity"
        ),
        "{t}"
    );
    assert!(t.contains("Fri 4 Dec | 9° / 3° | 60% rain"), "{t}");
    assert!(t.contains("Sat 5 Dec | 8° / 2°"), "{t}");
    assert!(!t.contains("Sun 6 Dec"), "days = 2: {t}");
    assert!(!t.contains("20% rain"), "only a real chance of rain: {t}");
    assert_eq!(
        unbound("weather", "weather", json!({})),
        "Weather | No weather is connected."
    );
    assert!(stale("weather", "weather", json!({})).contains("not updated since 17:30"));
}

#[test]
fn tasks_and_groceries_bind_to_a_list() {
    let t = texts(&on(
        "tasks",
        "tasks",
        json!({ "list": "chores", "title": "Chores" }),
    ));
    // Each chore says who does it.
    assert_eq!(
        t,
        "Chores | Feed the cat | juniper | Thu 3 Dec | Water the plants | pip"
    );
    // One person's chores only: a card per person.
    let mine = texts(&on(
        "tasks",
        "tasks",
        json!({ "list": "chores", "title": "Pip", "assignee": "pip" }),
    ));
    assert_eq!(mine, "Pip | Water the plants");
    // Every list, with its name, and done items left out.
    let all = texts(&on("tasks", "tasks", json!({})));
    assert!(all.contains("Groceries | Oats | Lemons | Chores"), "{all}");
    assert!(!all.contains("Bread"), "{all}");

    // An Add field above the list adds to it (tasks.add_item on that list).
    let gv = on("groceries", "tasks", json!({ "list": "groceries" }));
    assert_eq!(
        texts(&gv),
        "Groceries | [Add to Groceries: Add] | Oats | Lemons"
    );
    let gj = serde_json::to_value(&gv).unwrap();
    let entry = &gj["children"][1]["children"][0]["children"][0];
    assert_eq!(entry["type"], "entry", "{gj}");
    assert_eq!(entry["intent"], "tasks.add_item");
    assert_eq!(entry["param"], "text");
    assert_eq!(entry["params"], json!({ "list": "groceries" }));
    assert_eq!(entry["binding"], "sample");
    assert_eq!(
        texts(&on(
            "groceries",
            "tasks",
            json!({ "list": "groceries", "add": false })
        )),
        "Groceries | Oats | Lemons"
    );
    assert_eq!(
        texts(&on("groceries", "tasks", json!({}))),
        "Groceries | Choose a list for this card."
    );
    assert_eq!(
        unbound("groceries", "tasks", json!({ "list": "groceries" })),
        "Groceries | No shopping list is connected."
    );
    assert!(
        stale("groceries", "tasks", json!({ "list": "groceries" })).contains("not updated since")
    );
    // An empty list says so.
    let empty = render(
        "groceries",
        json!({ "list": "groceries" }),
        json!({ "tasks": { "lists": [{ "id": "groceries", "name": "Groceries", "items": [] }] }, "source": connected() }),
    );
    assert_eq!(
        texts(&empty),
        "Groceries | [Add to Groceries: Add] | Nothing to buy."
    );
}

#[test]
fn dinner_binds_to_a_calendar() {
    let t = texts(&on("dinner", "calendar", json!({ "calendar": "family" })));
    assert_eq!(
        t,
        "Dinner | Sat 5 Dec | Grandpa Teo visits | Sun 6 Dec | Bike repair"
    );
    assert_eq!(
        texts(&on("dinner", "calendar", json!({}))),
        "Dinner | Choose a calendar for this card."
    );
    assert_eq!(
        texts(&on("dinner", "calendar", json!({ "calendar": "nowhere" }))),
        "Dinner | No dinners planned."
    );
    assert_eq!(
        unbound("dinner", "calendar", json!({ "calendar": "family" })),
        "Dinner | No dinner calendar is connected."
    );
}

#[test]
fn the_cards_know_what_day_it_is() {
    // Friday's lesson is over and left out; today's and tomorrow's events say so.
    let a = on_saturday(
        "agenda",
        "calendar",
        json!({ "skip_calendar": "dinners", "skip_calendars": ["countdowns"] }),
    );
    // The countdowns are the countdown card's: "N days until …", today's and tomorrow's by name.
    assert_eq!(
        on_saturday(
            "countdown",
            "calendar",
            json!({ "calendar": "countdowns", "max_items": 2 })
        ),
        "14 | days until the winter holidays | 35 | days until Pip's birthday"
    );
    // A skip_calendars that isn't a list is ignored, never a reason to hide every event.
    let odd = on_saturday(
        "agenda",
        "calendar",
        json!({ "skip_calendar": "dinners", "skip_calendars": "countdowns" }),
    );
    assert!(odd.contains("Grandpa Teo visits"), "{odd}");
    assert_eq!(
        a,
        "Calendar | Today | Grandpa Teo visits | Tomorrow | 10:00 | Bike repair"
    );
    // Without skip_calendar the calendar card shows the dinners too; the day board leaves them to
    // the dinner card, which says tonight's and tomorrow's.
    assert!(on_saturday("agenda", "calendar", json!({})).contains("Today | Lasagne"));
    assert_eq!(
        on_saturday("dinner", "calendar", json!({ "calendar": "dinners" })),
        "Dinner | Tonight | Lasagne | Tomorrow | Fish pie"
    );
    // Friday's forecast is gone; two days are today and tomorrow.
    let w = on_saturday("weather", "weather", json!({ "days": 2 }));
    assert!(w.contains("Today | 8° / 2° | Tomorrow | 6° / -1°"), "{w}");
    assert!(!w.contains("Fri 4 Dec"), "{w}");
    // Two people's chores: a row each, by name, and the one due on Thursday is late.
    let c = on_saturday(
        "tasks",
        "tasks",
        json!({ "list": "chores", "title": "Chores" }),
    );
    assert_eq!(
        c,
        "Chores | Juniper | 0 of 1 done | Feed the cat | late | [✓] | Pip | 0 of 1 done | Water the plants | [✓]"
    );
    // One person's card says when, as a list.
    let c = on_saturday(
        "tasks",
        "tasks",
        json!({ "list": "chores", "assignee": "juniper" }),
    );
    assert_eq!(c, "To do | Feed the cat | late: Thu 3 Dec | [Done]");
    // Each grocery has its tick: tasks.complete_item on that list and item (the screen then offers
    // Undo for a few seconds, as for a chore's Done).
    let g = on_saturday("groceries", "tasks", json!({ "list": "groceries" }));
    assert_eq!(
        g,
        "Groceries | [Add to Groceries: Add] | Oats | [Got it] | Lemons | [Got it]"
    );
}

#[test]
fn agenda() {
    let t = texts(&on("agenda", "calendar", json!({})));
    assert!(
        t.contains("Fri 4 Dec | 16:00 | Swimming lesson | Sat 5 Dec | Grandpa Teo visits"),
        "an all-day event has no time: {t}"
    );
    assert_eq!(
        unbound("agenda", "calendar", json!({})),
        "Calendar | No calendar is connected."
    );
    assert!(stale("agenda", "calendar", json!({})).contains("not updated since 17:30"));
}

#[test]
fn the_calendar_card_is_titled_calendar_or_its_title_setting() {
    // Not the binding's name ("Sample" here, "iCal feeds" for a feed binding).
    let t = texts(&on("agenda", "calendar", json!({})));
    assert!(t.starts_with("Calendar | "), "{t}");
    assert!(!t.contains("Sample"), "{t}");
    let t = texts(&on("agenda", "calendar", json!({ "title": "Family" })));
    assert!(t.starts_with("Family | "), "{t}");
    assert_eq!(
        unbound("agenda", "calendar", json!({ "title": "Family" })),
        "Family | No calendar is connected."
    );
}

#[test]
fn status_marks_stale_data() {
    let mut source = connected();
    source["stale"] = json!(true);
    source["updated"] = json!("2026-12-03T17:30:00Z");
    let v = render(
        "status",
        json!({}),
        json!({ "status": { "groups": [], "items": [] }, "source": source }),
    );
    assert!(
        texts(&v).contains("not updated since 17:30"),
        "{}",
        texts(&v)
    );
}

#[test]
fn timers() {
    // A running timer counts down on the screen to its end, and chimes there at zero.
    let ends = sample("timers")["timers"][0]["ends_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    let rows = format!(
        "Pasta | [countdown {ends} chime timer:pasta] | ends 09:38 | 10:00 | Bread proving | paused, 20:00 left | 1:00:00"
    );
    // With actions, each timer can be paused or resumed, and cancelled, on the screen (not by
    // default: a one-row strip has no room for them).
    let rows_acting = format!(
        "Pasta | [countdown {ends} chime timer:pasta] | ends 09:38 | 10:00 | [Pause] | [Cancel] | Bread proving | paused, 20:00 left | 1:00:00 | [Resume] | [Cancel]"
    );
    assert_eq!(
        texts(&on("timers", "timers", json!({}))),
        format!("Timers | {rows}")
    );
    assert_eq!(
        texts(&on("timers", "timers", json!({ "actions": true }))),
        format!("Timers | {rows_acting}")
    );
    let s = serde_json::to_value(on("timers", "timers", json!({ "actions": true })))
        .unwrap()
        .to_string();
    for (intent, timer) in [
        ("timers.pause", "pasta"),
        ("timers.resume", "bread"),
        ("timers.cancel", "pasta"),
        ("timers.cancel", "bread"),
    ] {
        assert!(
            s.contains(&format!(
                "\"binding\":\"sample\",\"intent\":\"{intent}\",\"params\":{{\"timer\":\"{timer}\"}}"
            )),
            "{intent} {timer}: {s}"
        );
    }
    // The server's time comes at the top of the card's data (now), as web.rs puts it: the
    // countdown then carries how long was left by it, whatever the screen's clock says.
    let at = ends - jiff::SignedDuration::from_secs(41);
    let v = render(
        "timers",
        json!({}),
        json!({ "timers": sample("timers"), "source": connected(), "now": at.to_string() }),
    );
    let j = serde_json::to_value(&v).unwrap();
    let s = j.to_string();
    assert_eq!(s.matches("\"left_ms\":41000").count(), 1, "{s}");
    // With presets, buttons start a timer of 5, 10, 15 or 30 minutes (seconds sent as a number).
    let v = on("timers", "timers", json!({ "presets": true }));
    assert_eq!(
        texts(&v),
        format!("Timers | [5 min] | [10 min] | [15 min] | [30 min] | {rows}")
    );
    let first = &serde_json::to_value(&v).unwrap()["children"][1]["children"][0];
    assert_eq!(first["intent"], "timers.start");
    assert_eq!(
        first["params"],
        json!({ "name": "5 minutes", "seconds": 300 })
    );
    // A strip that hides when empty: nothing at all with no timers (never presets), the same card
    // with some.
    let none = json!({ "timers": { "timers": [] }, "source": connected() });
    assert_eq!(
        texts(&render("timers", json!({}), none.clone())),
        "Timers | No timers."
    );
    let hidden = render(
        "timers",
        json!({ "hide_empty": true, "presets": true }),
        none,
    );
    assert_eq!(
        serde_json::to_value(&hidden).unwrap(),
        json!({ "type": "stack", "direction": "column", "children": [] })
    );
    assert_eq!(
        texts(&on(
            "timers",
            "timers",
            json!({ "hide_empty": true, "presets": true })
        )),
        format!("Timers | {rows}")
    );
    assert_eq!(
        unbound("timers", "timers", json!({})),
        "Timers | No timers are connected."
    );
    assert!(stale("timers", "timers", json!({})).contains("not updated since 17:30"));
    // A timer that is done says so, with a chime keyed by the timer: the screen plays it when the key
    // appears between two refreshes.
    let mut done = sample("timers");
    done["timers"][0]["state"] = json!("done");
    let v = render(
        "timers",
        json!({}),
        json!({ "timers": done, "source": connected() }),
    );
    assert!(
        texts(&v).contains("Pasta | done | [chime timer:pasta]"),
        "{}",
        texts(&v)
    );
}

/// The card as the server draws it on a display in `place` (den_dash::here): the speaker and the
/// lights of the display's place first, as the card's settings allow.
fn in_place(kind: &str, cap: &str, settings: Value, place: Option<(&str, &str)>) -> View {
    let mut data = json!({ cap: sample(cap), "source": connected() });
    let capability = den_dash::capability::Capability::ALL
        .iter()
        .copied()
        .find(|c| c.id() == cap)
        .unwrap();
    let place = place.map(|(id, name)| den_dash::here::Place {
        id: id.into(),
        name: name.into(),
    });
    den_dash::here::arrange(capability, &mut data, &settings, place.as_ref());
    render(kind, settings, data)
}

#[test]
fn lights() {
    // By area; each light a button that turns it the other way, with a slider for one that dims,
    // then the scenes.
    let v = in_place("lights", "lights", json!({}), None);
    assert_eq!(
        texts(&v),
        "Lights | [Hallway lamp] | off | [Kitchen ceiling] | on | [Kitchen ceiling brightness: 80] | [Sofa lamp] | on | [Sofa lamp brightness: 35] | [Dinner] | [Movie night] | [All off]"
    );
    let json = serde_json::to_value(&v).unwrap();
    let mut asks = Vec::new();
    fn walk(v: &Value, out: &mut Vec<Value>) {
        if v["type"] == "button" || v["type"] == "slider" {
            out.push(json!({ "type": v["type"], "intent": v["intent"], "params": v["params"], "param": v["param"] }));
        }
        for k in ["children", "items"] {
            if let Some(a) = v[k].as_array() {
                a.iter().for_each(|c| walk(c, out));
            }
        }
    }
    walk(&json, &mut asks);
    assert_eq!(
        asks[0],
        json!({ "type": "button", "intent": "lights.turn_on", "params": { "light": "hallway-lamp" }, "param": null })
    );
    assert_eq!(
        asks[1],
        json!({ "type": "button", "intent": "lights.turn_off", "params": { "light": "kitchen-ceiling" }, "param": null })
    );
    assert_eq!(
        asks[2],
        json!({ "type": "slider", "intent": "lights.set_brightness", "params": { "light": "kitchen-ceiling" }, "param": "brightness" })
    );
    assert_eq!(asks[5]["intent"], "lights.activate_scene");
    assert!(json.to_string().contains("\"binding\":\"sample\""));
    // On a display in the Kitchen, the kitchen's light and scene first.
    assert_eq!(
        texts(&in_place(
            "lights",
            "lights",
            json!({}),
            Some(("kitchen", "Kitchen"))
        )),
        "Lights | [Kitchen ceiling] | on | [Kitchen ceiling brightness: 80] | [Hallway lamp] | off | [Sofa lamp] | on | [Sofa lamp brightness: 35] | [Dinner] | [Movie night] | [All off]"
    );
    // The lights the admin picked, in that order.
    assert_eq!(
        texts(&in_place(
            "lights",
            "lights",
            json!({ "lights": ["sofa-lamp", "kitchen-ceiling"] }),
            Some(("kitchen", "Kitchen"))
        )),
        "Lights | [Sofa lamp] | on | [Sofa lamp brightness: 35] | [Kitchen ceiling] | on | [Kitchen ceiling brightness: 80] | [Dinner] | [Movie night] | [All off]"
    );
    // One area.
    assert_eq!(
        texts(&on(
            "lights",
            "lights",
            json!({ "area": "kitchen", "title": "Kitchen" })
        )),
        "Kitchen | [Kitchen ceiling] | on | [Kitchen ceiling brightness: 80] | [Dinner] | [All off]"
    );
    assert_eq!(
        unbound("lights", "lights", json!({})),
        "Lights | No lights are connected."
    );
}

#[test]
fn presence() {
    // Home or away and since when; never where.
    let t = texts(&on("presence", "presence", json!({})));
    assert!(t.starts_with("Who's home | Ada | home | since "), "{t}");
    assert!(t.contains("| Rowan | away |"), "{t}");
    assert!(!t.contains("Work"), "a place is never shown: {t}");
    assert!(t.ends_with("Juniper | home | Pip | home"), "{t}");
    // As the server draws it: since today, the time alone; since an earlier day, the date too.
    let t = on_saturday("presence", "presence", json!({}));
    assert!(
        t.starts_with(
            "Who's home | Ada | home | since 07:40 | Rowan | away | since Fri 4 Dec, 22:15 |"
        ),
        "{t}"
    );
    assert_eq!(
        unbound("presence", "presence", json!({})),
        "Who's home | No presence is connected."
    );
}

#[test]
fn agenda_adds_an_event_today_or_tomorrow() {
    // With add = true: a field for the title, and today or tomorrow (today to start with), all day,
    // in the household's zone. The server's own time comes at the top of the card's data (now),
    // beside the calendar and its source, as web.rs puts it.
    let data = json!({ "calendar": sample("calendar"), "source": connected(), "now": "2026-12-05T23:30:00Z" });
    let v = render("agenda", json!({ "add": true }), data.clone());
    let t = texts(&v);
    assert!(
        t.contains("[Add to the calendar: Add] | (Today) | [Tomorrow] |"),
        "{t}"
    );
    let j = serde_json::to_value(&v).unwrap();
    let add = &j["children"][1];
    let entry = &add["children"][0];
    assert_eq!(entry["intent"], "calendar.add_event");
    assert_eq!(entry["param"], "title");
    assert_eq!(entry["choose"], json!({ "start": "day" }));
    let days = &add["children"][1]["children"];
    // The household's zone (the sample's, Asia/Tokyo-like offsets aside) decides the day: whatever it
    // is, today's option is the entry's start, and tomorrow's is the next day.
    let today = entry["params"]["start"].as_str().unwrap().to_string();
    assert!(!today.is_empty(), "the start is a day: {entry}");
    assert_ne!(days[0]["value"], days[1]["value"]);
    assert_eq!(days[0]["value"], today);
    assert_eq!(days[0]["initial"], today);
    let next = today
        .parse::<jiff::civil::Date>()
        .unwrap()
        .tomorrow()
        .unwrap()
        .to_string();
    assert_eq!(days[1]["value"], next);
    // Off by default.
    assert!(!texts(&render("agenda", json!({}), data)).contains("Add to the calendar"));
}

#[test]
fn a_busy_month_draws_every_day() {
    // As many events as a list takes (200), five a day for 40 days, all in this month's grid: every
    // day still shows its number, within the conditions' time budget (on a debug build too).
    let mut events = Vec::new();
    for i in 0..200 {
        let day = jiff::civil::date(2026, 11, 30)
            .checked_add(jiff::Span::new().days(i / 5))
            .unwrap();
        events.push(json!({
            "id": format!("e{i}"), "calendar": "family", "title": format!("Event {i}"),
            "start": format!("{day}T{:02}:00:00Z", 8 + i % 5), "end": format!("{day}T{:02}:30:00Z", 8 + i % 5),
        }));
    }
    let now: jiff::Timestamp = "2026-12-05T09:30:00Z".parse().unwrap();
    let mut data =
        json!({ "calendar": { "calendars": [], "events": events }, "source": connected() });
    den_dash::today::annotate(
        den_dash::capability::Capability::Calendar,
        &mut data,
        &jiff::tz::TimeZone::UTC,
        now,
        &Default::default(),
    );
    den_dash::today::calendar_days(
        &mut data,
        &jiff::tz::TimeZone::UTC,
        now,
        &json!({ "max_items": 2 }),
        den_dash::today::CalendarView::Month,
    );
    let t = texts(&render("month", json!({ "max_items": 2 }), data));
    let numbers: Vec<&str> = t.split(" | ").filter(|s| s.parse::<u8>().is_ok()).collect();
    assert_eq!(numbers.len(), 35, "{t}");
    assert_eq!(numbers.last(), Some(&"3"), "{t}");
}

#[test]
fn week_and_month() {
    // A day's labels the screen doesn't draw (the empty ones) left out.
    let drawn = |t: String| {
        t.split(" | ")
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" | ")
    };
    // The week from today, as the server draws it on the sample's Saturday: each day's events,
    // all-day ones first, then by time; days with none are empty.
    let week = drawn(on_saturday("week", "calendar", json!({})));
    assert!(
        week.starts_with(
            "This week | Today | Grandpa Teo visits | Lasagne | Tomorrow | Fish pie | 10:00 | Bike repair | Mon 7 Dec | Tue 8 Dec"
        ),
        "{week}"
    );
    assert!(week.ends_with("Thu 10 Dec | Fri 11 Dec"), "{week}");
    // A calendar left out, as on the agenda card.
    let no_dinners = drawn(on_saturday(
        "week",
        "calendar",
        json!({ "skip_calendar": "dinners" }),
    ));
    assert!(!no_dinners.contains("Lasagne") && no_dinners.contains("Grandpa Teo"));
    // At most so many a day.
    let one = drawn(on_saturday("week", "calendar", json!({ "max_items": 1 })));
    assert!(
        one.contains("Today | Grandpa Teo visits | Tomorrow |"),
        "{one}"
    );

    // The month: its name, the weekdays from Monday, then whole weeks (30 November to 3 January),
    // each day with the first of its events.
    let month = drawn(on_saturday("month", "calendar", json!({ "max_items": 2 })));
    assert!(
        month.starts_with("December 2026 | Mon | Tue | Wed | Thu | Fri | Sat | Sun | 30 | 1 | 2 | 3 | 4 | Swimming lesson | 5 |"),
        "{month}"
    );
    assert!(
        month.contains("| 5 | Grandpa Teo visits | Lasagne | 6 | Fish pie | Bike repair | 7 |"),
        "{month}"
    );
    assert!(month.contains("| 19 | the winter holidays |"), "{month}");
    assert!(month.ends_with("| 31 | 1 | 2 | 3"), "{month}");
    assert_eq!(
        unbound("month", "calendar", json!({})),
        "Month | No calendar is connected."
    );
    assert_eq!(
        unbound("week", "calendar", json!({})),
        "This week | No calendar is connected."
    );
}

#[test]
fn floor_plan() {
    let reg = Registry::builtin_only();
    let lights = sample("lights");
    let sensors = sample("sensors");
    let plan = |sensors: Option<&serde_json::Value>, place: Option<&str>| {
        den_dash::floor_plan::data(&reg, &json!({}), &lights, sensors, place).unwrap()
    };
    let t = texts(&render(
        "floor-plan",
        json!({}),
        json!({ "lights": lights, "source": connected(), "plan": plan(Some(&sensors), Some("living-room")) }),
    ));
    assert_eq!(
        t,
        "The house | [plan Kitchen lit -> lights.turn_off kitchen-ceiling; Hallway -> lights.turn_on hallway-lamp; Living room lit motion here -> lights.turn_off sofa-lamp; Bathroom; Study] | [All off]"
    );
    // Motion is only where it is, never who: nothing from presence reaches the plan.
    let p = plan(Some(&sensors), Some("living-room"));
    let s = serde_json::to_string(&p).unwrap();
    for name in ["Ada", "Rowan", "Juniper", "Pip", "person"] {
        assert!(!s.contains(name), "{s}");
    }
    // A display that may not see the sensors: no motion. One with no place: no room is "here".
    let t = texts(&render(
        "floor-plan",
        json!({}),
        json!({ "lights": lights, "source": connected(), "plan": plan(None, None) }),
    ));
    assert!(
        t.contains("Living room lit -> lights.turn_off sofa-lamp;"),
        "{t}"
    );
    assert!(!t.contains("motion") && !t.contains("here"), "{t}");
    // No plan from any pack: the card says so, and still offers the scenes.
    let t = texts(&render(
        "floor-plan",
        json!({}),
        json!({ "lights": lights, "source": connected(), "plan": {} }),
    ));
    assert_eq!(
        t,
        "Floor plan | No floor plan: a pack provides one. | [All off]"
    );
}

#[test]
fn now_playing() {
    let t = texts(&on("now-playing", "media_player", json!({})));
    assert_eq!(
        t,
        "Now playing | Rainy Day Waltz | The Sample Quartet | playing | Kitchen speaker | [◀◀] | [❚❚] | [▶▶] | [−] | 30% | [+]"
    );
    // Paused: play instead of pause. No volume known: no volume buttons.
    let mut paused = sample("media_player");
    paused["players"][0]["state"] = json!("paused");
    paused["players"][0]
        .as_object_mut()
        .unwrap()
        .remove("volume");
    let t = texts(&render(
        "now-playing",
        json!({}),
        json!({ "media_player": paused, "source": connected() }),
    ));
    assert!(
        t.ends_with("paused | Kitchen speaker | [◀◀] | [▶] | [▶▶]"),
        "{t}"
    );
    // Album art, when the provider serves it through the portal.
    let mut players = sample("media_player");
    players["players"][0]["art_url"] = json!("/media/music/kitchen-speaker");
    let v = render(
        "now-playing",
        json!({}),
        json!({ "media_player": players, "source": connected() }),
    );
    assert!(texts(&v).contains("[img /media/music/kitchen-speaker]"));
    // Nothing playing.
    let quiet = render(
        "now-playing",
        json!({}),
        json!({ "media_player": { "players": [{ "id": "tv", "name": "TV", "state": "off" }] }, "source": connected() }),
    );
    assert_eq!(texts(&quiet), "Now playing | Nothing is playing.");
    assert_eq!(
        unbound("now-playing", "media_player", json!({})),
        "Now playing | No music is connected."
    );
}

#[test]
fn music() {
    // The sample library as tiles. With two speakers, "Play on" picks one on the screen: the first
    // listed to start with (shown in brackets as the one chosen).
    assert_eq!(
        texts(&on("music", "media_player", json!({}))),
        "Music | Play on | (Kitchen speaker) | [Living room] | [Sunday morning] | [Harbour FM] | [Indoor Weather]"
    );
    // The speaker the card names (the panel's own, usually) is the one chosen to start with.
    let v = on(
        "music",
        "media_player",
        json!({ "player": "living-room-tv" }),
    );
    assert_eq!(
        texts(&v),
        "Music | Play on | [Kitchen speaker] | (Living room) | [Sunday morning] | [Harbour FM] | [Indoor Weather]"
    );
    let json = serde_json::to_value(&v).unwrap();
    let tile = &json["children"][3]["items"][1]["children"][0];
    assert_eq!(tile["intent"], "media_player.play_item");
    assert_eq!(tile["binding"], "sample");
    assert_eq!(
        tile["params"],
        json!({ "player": "living-room-tv", "item": "library://radio/1" })
    );
    // The tile takes the screen's choice of speaker, once one is made.
    assert_eq!(tile["choose"], json!({ "player": "speaker" }));
    let options = &json["children"][2]["children"];
    assert_eq!(
        options[0]["children"][0],
        json!({ "type": "choose", "name": "speaker", "value": "kitchen-speaker", "text": "Kitchen speaker", "initial": "living-room-tv" })
    );
    // One speaker: no choice to make; the card says which.
    let mut one = sample("media_player");
    one["players"].as_array_mut().unwrap().truncate(1);
    assert_eq!(
        texts(&render(
            "music",
            json!({}),
            json!({ "media_player": one, "source": connected() })
        )),
        "Music | On Kitchen speaker | [Sunday morning] | [Harbour FM] | [Indoor Weather]"
    );
    // A speaker that isn't there: no tiles that would fail.
    assert_eq!(
        texts(&on("music", "media_player", json!({ "player": "garage" }))),
        "Music | The speaker this card plays on isn't there now."
    );
    // Nothing in the library, or no speakers.
    let empty = |players: Value| {
        texts(&render(
            "music",
            json!({}),
            json!({ "media_player": { "players": players }, "source": connected() }),
        ))
    };
    assert_eq!(
        empty(json!([{ "id": "tv", "name": "TV", "state": "off" }])),
        "Music | On TV | Nothing to play yet: add playlists or stations to the music library."
    );
    assert_eq!(empty(json!([])), "Music | No speakers yet.");
    assert_eq!(
        unbound("music", "media_player", json!({})),
        "Music | No music is connected."
    );
}

/// The sample's speakers and a few more a Music Assistant lists: a laptop, a group, a TV.
fn many_speakers() -> Value {
    let mut m = sample("media_player");
    let players = m["players"].as_array_mut().unwrap();
    players.insert(
        0,
        json!({ "id": "laptop", "name": "Study laptop", "state": "idle" }),
    );
    players.insert(
        1,
        json!({ "id": "downstairs", "name": "Downstairs group", "state": "idle" }),
    );
    m
}

/// D57: with group = true, "Speakers together" lists the speakers: Join plays one along with the
/// card's speaker, and one playing along says with which and has Leave.
#[test]
fn music_groups_speakers_when_asked() {
    const TILES: &str = "[Sunday morning] | [Harbour FM] | [Indoor Weather]";
    // Not asked: nothing new.
    assert!(!texts(&on("music", "media_player", json!({}))).contains("Speakers together"));
    let v = on("music", "media_player", json!({ "group": true }));
    assert_eq!(
        texts(&v),
        format!(
            "Music | Play on | (Kitchen speaker) | [Living room] | {TILES} | Speakers together | Kitchen speaker | Living room | [Join]"
        )
    );
    let s = serde_json::to_value(&v).unwrap().to_string();
    assert!(
        s.contains(r#""binding":"sample","choose":{"leader":"speaker"},"intent":"media_player.join","params":{"leader":"kitchen-speaker","player":"living-room-tv"}"#),
        "{s}"
    );
    // Playing along: with which, and Leave.
    let mut joined = sample("media_player");
    joined["players"][1]["joined_to"] = json!("kitchen-speaker");
    joined["players"][1]["joined_to_name"] = json!("Kitchen speaker");
    let v = render(
        "music",
        json!({ "group": true }),
        json!({ "media_player": joined, "source": connected() }),
    );
    assert!(
        texts(&v).ends_with(
            "Speakers together | Kitchen speaker | Living room | with Kitchen speaker | [Leave]"
        ),
        "{}",
        texts(&v)
    );
    let s = serde_json::to_value(&v).unwrap().to_string();
    assert!(
        s.contains(r#""binding":"sample","intent":"media_player.leave","params":{"player":"living-room-tv"}"#),
        "{s}"
    );
    // The card's own speaker has no Join: it is the one the others join.
    let v = on(
        "music",
        "media_player",
        json!({ "group": true, "player": "living-room-tv" }),
    );
    assert!(
        texts(&v).ends_with("Speakers together | Kitchen speaker | [Join] | Living room"),
        "{}",
        texts(&v)
    );
}

fn music_in(settings: Value, place: Option<(&str, &str)>) -> String {
    let mut data = json!({ "media_player": many_speakers(), "source": connected() });
    let place = place.map(|(id, name)| den_dash::here::Place {
        id: id.into(),
        name: name.into(),
    });
    den_dash::here::arrange(
        den_dash::capability::Capability::MediaPlayer,
        &mut data,
        &settings,
        place.as_ref(),
    );
    texts(&render("music", settings, data))
}

#[test]
fn music_plays_on_the_display_s_own_speaker() {
    const TILES: &str = "[Sunday morning] | [Harbour FM] | [Indoor Weather]";
    // In the Kitchen: "Kitchen speaker" has the place's name in it, so it is chosen to start with.
    assert_eq!(
        music_in(json!({}), Some(("kitchen", "Kitchen"))),
        format!(
            "Music | Play on | [Study laptop] | [Downstairs group] | (Kitchen speaker) | [Living room] | {TILES}"
        )
    );
    // The card's player setting comes first.
    assert_eq!(
        music_in(
            json!({ "player": "living-room-tv" }),
            Some(("kitchen", "Kitchen"))
        ),
        format!(
            "Music | Play on | [Study laptop] | [Downstairs group] | [Kitchen speaker] | (Living room) | {TILES}"
        )
    );
    // No speaker named for the place: the one in the place's area (the sample's TV is in the
    // living room, by its area's id).
    assert_eq!(
        music_in(json!({}), Some(("living-room", "Lounge"))),
        format!(
            "Music | Play on | [Study laptop] | [Downstairs group] | [Kitchen speaker] | (Living room) | {TILES}"
        )
    );
    // Neither: the first listed.
    assert_eq!(
        music_in(json!({}), Some(("garage", "Garage"))),
        format!(
            "Music | Play on | (Study laptop) | [Downstairs group] | [Kitchen speaker] | [Living room] | {TILES}"
        )
    );
    // The tiles play on the one chosen, until someone picks another.
    let mut data = json!({ "media_player": many_speakers(), "source": connected() });
    let kitchen = den_dash::here::Place {
        id: "kitchen".into(),
        name: "Kitchen".into(),
    };
    den_dash::here::arrange(
        den_dash::capability::Capability::MediaPlayer,
        &mut data,
        &json!({}),
        Some(&kitchen),
    );
    let v = serde_json::to_value(render("music", json!({}), data)).unwrap();
    let tile = &v["children"][3]["items"][0]["children"][0];
    assert_eq!(tile["params"]["player"], "kitchen-speaker", "{v}");
}

#[test]
fn music_offers_only_the_speakers_the_admin_picked() {
    // By id or by name, in any case; the place's own still chosen to start with.
    assert_eq!(
        music_in(
            json!({ "players": ["kitchen-speaker", "living room"] }),
            Some(("kitchen", "Kitchen"))
        ),
        "Music | Play on | (Kitchen speaker) | [Living room] | [Sunday morning] | [Harbour FM] | [Indoor Weather]"
    );
    // One left: no choice to make.
    assert_eq!(
        music_in(
            json!({ "players": ["laptop"] }),
            Some(("kitchen", "Kitchen"))
        ),
        "Music | On Study laptop | [Sunday morning] | [Harbour FM] | [Indoor Weather]"
    );
    // Empty: every speaker.
    assert!(
        music_in(json!({ "players": [] }), None).contains("(Study laptop) | [Downstairs group]")
    );
}

#[test]
fn photo() {
    // The sample's photos have no picture the portal serves: the empty state.
    assert_eq!(texts(&on("photo", "photos", json!({}))), "No pictures yet.");
    let mut photos = sample("photos");
    photos["photos"][1]["url"] = json!("/media/photos/p2");
    let v = render(
        "photo",
        json!({}),
        json!({ "photos": photos.clone(), "source": connected() }),
    );
    assert_eq!(
        texts(&v),
        "[img /media/photos/p2] | First tomatoes | [Hide photo]"
    );
    // "Hide photo" asks for photos.hide of that photo, on the card's binding. A picture show
    // has it too: the screen shows it on the enlarged picture.
    let mut hide = None;
    fn find(v: &Value, out: &mut Option<Value>) {
        if v["type"] == "button" {
            *out = Some(v.clone());
        }
        for k in ["children", "items"] {
            if let Some(a) = v[k].as_array() {
                a.iter().for_each(|c| find(c, out));
            }
        }
    }
    find(&serde_json::to_value(&v).unwrap(), &mut hide);
    let hide = hide.expect("a Hide photo button");
    assert_eq!(hide["intent"], "photos.hide");
    assert_eq!(hide["binding"], "sample");
    assert_eq!(
        hide["params"],
        json!({ "photo": photos["photos"][1]["id"] })
    );
    let show = render(
        "photo",
        json!({ "show": "slideshow" }),
        json!({ "photos": photos.clone(), "source": connected() }),
    );
    assert_eq!(
        texts(&show),
        "[img /media/photos/p2] | First tomatoes | [Hide photo]"
    );
    let v = render(
        "photo",
        json!({ "album": "summer" }),
        json!({ "photos": photos, "source": connected() }),
    );
    assert_eq!(texts(&v), "No pictures yet.", "p2 is in another album");
    assert_eq!(
        unbound("photo", "photos", json!({})),
        "No photos are connected."
    );
    // A working source with nothing to show says what to do, calmly, in the card and in a
    // picture show, until there is a picture.
    let mut hinted = connected();
    hinted["hint"] = json!("Pick an album or mark favourites in Immich");
    let none = json!({ "photos": { "albums": [], "photos": [] }, "source": hinted.clone() });
    let t = texts(&render("photo", json!({}), none.clone()));
    assert!(
        t.contains("Pick an album or mark favourites in Immich"),
        "{t}"
    );
    let show = texts(&render("photo", json!({ "show": "slideshow" }), none));
    assert!(
        show.ends_with("Pick an album or mark favourites in Immich"),
        "{show}"
    );
    let mut some = sample("photos");
    some["photos"][1]["url"] = json!("/media/photos/p2");
    let t = texts(&render(
        "photo",
        json!({}),
        json!({ "photos": some, "source": hinted }),
    ));
    assert!(!t.contains("Pick an album"), "a picture shows: {t}");
}

#[test]
fn a_picture_never_comes_from_anywhere_but_the_portals_media_route() {
    for url in [
        "https://elsewhere.example/p.jpg",
        "//elsewhere.example/p.jpg",
        "/d/kitchen-panel",
        "/media/../api/v0/people",
        "/media/x\\y",
        "/media/%2f%2felsewhere.example",
        "/media/a b",
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "/media/%2e%2e/api/v0/people",
        "/media/.%2e/settings",
        "/media/%2E./x",
        "/media/..?x=1",
        "/media/..#x",
        "/media/a/.%2E",
        "/media/photos",
        "/media/photos/p1/x",
        "/media/photos/p1?x=1",
        "/media/photos/p1?size=small&x=1",
        "/media/photos/p1#f",
        "/media/Photos/p1",
        "/media/photos/p1.jpg",
        "/media/photos/p1?size=",
    ] {
        let photos =
            json!({ "albums": [], "photos": [{ "id": "p", "width": 1, "height": 1, "url": url }] });
        let v = render(
            "photo",
            json!({}),
            json!({ "photos": photos, "source": connected() }),
        );
        assert!(!texts(&v).contains("[img"), "{url}: {}", texts(&v));
    }
}

#[test]
fn a_list_card_says_when_its_list_was_removed() {
    let shown = texts(&render(
        "list",
        json!({ "list": "chores" }),
        json!({ "list": { "id": "chores", "name": "Chores", "items": [{ "text": "Water the plants" }] } }),
    ));
    assert_eq!(shown, "Chores | Water the plants");
    let removed = texts(&render(
        "list",
        json!({ "list": "chores" }),
        json!({ "list": { "id": "chores", "removed": true, "items": [] } }),
    ));
    assert_eq!(removed, "This list was removed.");
}

#[test]
fn chat_names_the_assistant_and_its_binding() {
    let v = render(
        "chat",
        json!({}),
        json!({ "assistant": { "name": "House helper", "greeting": "Ask me." }, "source": connected() }),
    );
    let t = texts(&v);
    assert!(
        t.starts_with("House helper | Ask me. | [chat House helper via "),
        "{t}"
    );
    assert_eq!(
        unbound("chat", "assistant", json!({})),
        "Assistant | No assistant is connected."
    );
}

/// Every card on a capability, from every built-in pack: (kind, capability id).
fn capability_cards() -> Vec<(String, String)> {
    let reg = Registry::builtin_only();
    let mut out = Vec::new();
    for p in reg.packs() {
        for (id, c) in &p.cards {
            if let pack::DataSource::Capability(cap) = c.entry.data {
                out.push((format!("{}/{id}", p.manifest.id), cap.id().to_string()));
            }
        }
    }
    assert!(out.len() >= 19, "{out:?}");
    out
}

#[test]
fn a_bound_card_that_cant_get_its_data_says_why_and_never_that_nothing_is_connected() {
    for (kind, cap) in capability_cards() {
        // What the server hands a card whose binding can't start, or fails, with nothing to show.
        let problem =
            "Could not start this integration: this machine refused to run its code. See Settings.";
        let source = json!({ "connected": false, "binding": "b", "label": "Bound", "provider": "x/y",
                             "error": "unavailable", "problem": problem });
        let t = texts(&render(
            &kind,
            json!({}),
            json!({ cap.as_str(): null, "source": source }),
        ));
        assert!(t.contains(problem), "{kind}: {t}");
        assert!(
            !t.contains("connected."),
            "{kind} says nothing is connected: {t}"
        );

        // Nothing bound: still "not connected", and no problem.
        let t = texts(&render(
            &kind,
            json!({}),
            json!({ cap.as_str(): null, "source": { "connected": false } }),
        ));
        assert!(
            t.contains(" connected."),
            "{kind}: an unbound card no longer says it isn't connected: {t}"
        );
        assert!(!t.contains("See Settings"), "{kind}: {t}");
    }
}

#[test]
fn a_picture_show_with_nothing_to_show_shows_the_time() {
    // The sample's photos have no pictures the portal serves.
    let data = |photos: Value| json!({ "photos": photos, "source": connected(), "now": "2026-12-05T09:30:00Z" });
    let show = json!({ "show": "slideshow", "hour_cycle": "24h" });
    let t = texts(&render("photo", show.clone(), data(sample("photos"))));
    assert!(
        t.contains("09:30") && t.contains("Saturday, 5 December 2026"),
        "{t}"
    );
    assert!(!t.contains("No pictures yet"), "{t}");
    // Nothing bound: the same calm clock, not "No photos are connected".
    let t = texts(&render(
        "photo",
        show.clone(),
        json!({ "photos": null, "source": { "connected": false }, "now": "2026-12-05T09:30:00Z" }),
    ));
    assert!(
        t.contains("09:30") && !t.contains("No photos are connected"),
        "{t}"
    );
    // With a picture, the picture.
    let one = json!({ "albums": [], "photos": [{ "id": "p", "width": 1, "height": 1, "url": "/media/sample-photos/p" }] });
    let t = texts(&render("photo", show, data(one)));
    assert!(
        t.contains("[img /media/sample-photos/p]") && !t.contains("09:30"),
        "{t}"
    );
    // The board's photo card (no slideshow) keeps its empty state.
    assert_eq!(
        texts(&render("photo", json!({}), data(sample("photos")))),
        "No pictures yet."
    );
}

/// Every picture in a view, as (src, fit).
fn pictures(v: &View) -> Vec<(String, String)> {
    fn walk(v: &Value, out: &mut Vec<(String, String)>) {
        match v {
            Value::Object(m) => {
                if m.get("type").and_then(Value::as_str) == Some("image") {
                    out.push((
                        m["src"].as_str().unwrap_or_default().to_string(),
                        m["fit"].as_str().unwrap_or_default().to_string(),
                    ));
                }
                m.values().for_each(|x| walk(x, out));
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    walk(&serde_json::to_value(v).unwrap(), &mut out);
    out
}

#[test]
fn a_photo_shows_whole_unless_the_card_asks_for_cover() {
    // A portrait (p2) and a panorama (p3), each alone in its album: the card shows the whole picture
    // (contain), in a card and in a picture show, unless its settings ask for cover.
    let mut photos = sample("photos");
    for p in photos["photos"].as_array_mut().unwrap() {
        let id = p["id"].as_str().unwrap().to_string();
        p["url"] = json!(format!("/media/photos/{id}"));
    }
    let data = json!({ "photos": photos, "source": connected() });
    for (album, id) in [("garden", "p2"), ("coast", "p3")] {
        let src = format!("/media/photos/{id}");
        for show in [
            json!({ "album": album }),
            json!({ "album": album, "show": "slideshow" }),
        ] {
            let v = render("photo", show.clone(), data.clone());
            assert_eq!(
                pictures(&v),
                [(src.clone(), "contain".to_string())],
                "{show}"
            );
        }
        let v = render(
            "photo",
            json!({ "album": album, "fit": "cover" }),
            data.clone(),
        );
        assert_eq!(pictures(&v), [(src.clone(), "cover".to_string())]);
    }
}

#[test]
fn a_task_due_at_a_time_shows_the_time() {
    let tasks = json!({ "lists": [{ "id": "reminders", "name": "Reminders", "items": [
        { "id": "r1", "text": "Call the plumber", "due": "2026-12-07T21:30:00+00:00" },
        { "id": "r2", "text": "Bins", "due": "2026-12-08" },
    ]}]});
    let t = texts(&render(
        "tasks",
        json!({}),
        json!({ "tasks": tasks, "source": connected() }),
    ));
    assert!(t.contains("Mon 7 Dec, 21:30"), "{t}");
    assert!(t.contains("Tue 8 Dec") && !t.contains("Tue 8 Dec,"), "{t}");
    let t = texts(&render(
        "tasks",
        json!({ "hour_cycle": "12h" }),
        json!({ "tasks": tasks, "source": connected() }),
    ));
    assert!(t.contains("Mon 7 Dec, 9:30 PM"), "{t}");
}

#[test]
fn a_den_dash_chore_shows_its_streak_from_two_days_in_a_row() {
    // As Den Dash's own chores come (den_dash::chores): the day's person and their streak.
    let tasks = json!({ "lists": [{ "id": "chores", "name": "Chores", "items": [
        { "id": "chore-dishes-2026-12-05", "text": "Dishes", "assignee": "kit", "streak": 6,
          "repeats": "daily", "turns": { "order": ["kit", "sam"], "next": [
            { "day": "2026-12-05", "person": "kit" }, { "day": "2026-12-06", "person": "sam" }] } },
        { "id": "chore-bins-2026-12-05", "text": "Bins out", "assignee": "sam", "streak": 1 },
        { "id": "chore-sweep-2026-12-05", "text": "Sweep", "assignee": "sam", "streak": 2 },
        { "id": "chore-fish-2026-12-05", "text": "Feed the fish", "assignee": "kit",
          "coins": { "amount": 5, "unit": "ledger/coins" } },
        { "id": "chore-plants-2026-12-05", "text": "Water plants", "assignee": "kit", "done": true,
          "coins": { "amount": 3, "unit": "ledger/coins" } },
    ]}]});
    let t = texts(&render(
        "tasks",
        json!({ "list": "chores" }),
        json!({ "tasks": tasks.clone(), "source": connected() }),
    ));
    assert_eq!(
        t,
        "To do | Dishes | kit | 6 in a row | Bins out | sam | Sweep | sam | 2 in a row | Feed the fish | kit | +5"
    );
    // One person's card: their chores, with their streak.
    let t = texts(&render(
        "tasks",
        json!({ "list": "chores", "assignee": "kit" }),
        json!({ "tasks": tasks, "source": connected() }),
    ));
    // A chore that earns coins says how many while it's open (a done one isn't listed).
    assert_eq!(t, "To do | Dishes | 6 in a row | Feed the fish | +5");
}

/// Two people's chores on one card (D64): a row per person with how many of theirs are done and
/// their open chores as buttons, so two children's seven each fit a small card; one person's, or a
/// card with an assignee, stays the list it was.
#[test]
fn two_peoples_chores_show_a_row_per_person() {
    let now: jiff::Timestamp = "2026-12-05T09:30:00Z".parse().unwrap();
    let names = std::collections::HashMap::from([
        ("juniper".to_string(), "Juniper".to_string()),
        ("pip".to_string(), "Pip".to_string()),
    ]);
    let chore = |id: &str, text: &str, who: Option<&str>, done: bool| {
        let mut c = json!({ "id": id, "text": text, "done": done });
        if let Some(w) = who {
            c["assignee"] = json!(w);
        }
        c
    };
    let drawn = |items: Vec<Value>, settings: Value| {
        let mut data = json!({ "tasks": { "lists": [{ "id": "chores", "name": "Chores", "items": items }] },
                               "source": connected() });
        den_dash::today::annotate(
            den_dash::capability::Capability::Tasks,
            &mut data,
            &jiff::tz::TimeZone::UTC,
            now,
            &names,
        );
        texts(&render("tasks", settings, data))
    };
    let items = vec![
        chore("1", "Make the bed", Some("juniper"), true),
        chore("2", "Brush teeth", Some("juniper"), false),
        chore("3", "Feed the cat", Some("pip"), false),
        chore("4", "Tidy up", Some("pip"), false),
        chore("5", "Sweep", None, false),
    ];
    assert_eq!(
        drawn(
            items.clone(),
            json!({ "list": "chores", "title": "Chores" })
        ),
        "Chores | Juniper | 1 of 2 done | Brush teeth | [✓] | Pip | 0 of 2 done | Feed the cat | [✓] \
         | Tidy up | [✓] | Anyone | 0 of 1 done | Sweep | [✓]"
    );
    // A small card: a line each, the open ones as text, and the same rows in a sheet a tap opens.
    let mut data = json!({ "tasks": { "lists": [{ "id": "chores", "name": "Chores", "items": items.clone() }] },
                           "source": connected() });
    den_dash::today::annotate(
        den_dash::capability::Capability::Tasks,
        &mut data,
        &jiff::tz::TimeZone::UTC,
        now,
        &names,
    );
    let view = render("tasks", json!({ "list": "chores", "compact": true }), data);
    let mut sheets = vec![];
    fn find_sheets(v: &View, out: &mut Vec<(String, String)>) {
        if let View::Stack {
            sheet, children, ..
        } = v
        {
            if *sheet {
                out.push((
                    texts(&children[0]),
                    children[1..]
                        .iter()
                        .map(texts)
                        .collect::<Vec<_>>()
                        .join(" | "),
                ));
            }
            children.iter().for_each(|c| find_sheets(c, out));
        }
    }
    find_sheets(&view, &mut sheets);
    assert_eq!(
        sheets,
        [
            (
                "Juniper | 1 of 2 done | Brush teeth".to_string(),
                "Juniper | Brush teeth | [✓]".to_string()
            ),
            (
                "Pip | 0 of 2 done | Feed the cat · Tidy up".to_string(),
                "Pip | Feed the cat | [✓] | Tidy up | [✓]".to_string()
            ),
            (
                "Anyone | 0 of 1 done | Sweep".to_string(),
                "Anyone | Sweep | [✓]".to_string()
            ),
        ]
    );
    // Everyone's done: the row says so.
    let all_done: Vec<Value> = items
        .iter()
        .cloned()
        .map(|mut c| {
            c["done"] = json!(true);
            c
        })
        .collect();
    let t = drawn(all_done.clone(), json!({ "list": "chores" }));
    assert!(t.contains("Juniper | 2 of 2 done | All done."), "{t}");
    let t = drawn(all_done, json!({ "list": "chores", "compact": true }));
    assert!(
        t.starts_with("To do | Juniper | 2 of 2 done | All done. | Juniper | All done."),
        "{t}"
    );
    // A card for one person: their chores as a list, as before.
    assert_eq!(
        drawn(
            items.clone(),
            json!({ "list": "chores", "assignee": "pip" })
        ),
        "To do | Feed the cat | [Done] | Tidy up | [Done]"
    );
    // One person's chores (and some for anyone): the list, as before.
    let t = drawn(
        vec![items[2].clone(), items[3].clone(), items[4].clone()],
        json!({ "list": "chores" }),
    );
    assert_eq!(
        t,
        "To do | Feed the cat | Pip | [Done] | Tidy up | Pip | [Done] | Sweep | [Done]"
    );
}

/// A this-day picture show (D52): the photos taken on today's date in earlier years, each with how
/// long ago and its caption, and the day's first event as one line; the plain show otherwise.
#[test]
fn a_this_day_show_shows_the_years_and_the_days_first_event() {
    let now: jiff::Timestamp = "2026-12-05T09:30:00Z".parse().unwrap();
    let utc = jiff::tz::TimeZone::UTC;
    let mut photos = sample("photos");
    for p in photos["photos"].as_array_mut().unwrap() {
        let id = p["id"].as_str().unwrap().to_string();
        p["url"] = json!(format!("/media/photos/{id}"));
    }
    let mut data = json!({ "photos": photos.clone(), "source": connected() });
    // As the server does: the sample's clip (D52) only where the show lets clips play.
    den_dash::this_day::keep_clips(&mut data, &json!({ "show": "this-day" }));
    den_dash::this_day::add_photos(&mut data, &utc, now);
    // Other photos follow the memory (this_day.rs tests them); here, the memory alone.
    let all = data["photos"]["this_day"].as_array_mut().unwrap();
    assert_eq!(all.len(), 4, "the memory, then the sample's other three");
    let t = texts(&render(
        "photo",
        json!({ "show": "this-day" }),
        json!({ "photos": { "photos": [], "this_day": [all[1].clone()] }, "source": connected() }),
    ));
    assert!(!t.contains("ago"), "another photo says no years: {t}");
    all.truncate(1);
    data["photos"]["first_event"] =
        json!({ "title": "Market", "start": "2026-12-05T10:00:00Z", "all_day": false });
    let t = texts(&render(
        "photo",
        json!({ "show": "this-day" }),
        data.clone(),
    ));
    assert_eq!(
        t, "[img /media/photos/p4] | 3 years ago | The first snowman | [Hide photo] | 10:00 Market",
        "only the on-this-day photo, then the event"
    );
    // One year ago, and an all-day event.
    data["photos"]["this_day"][0]["years_ago"] = json!(1);
    data["photos"]["first_event"] =
        json!({ "title": "Holiday", "start": "2026-12-05", "all_day": true });
    let t = texts(&render(
        "photo",
        json!({ "show": "this-day" }),
        data.clone(),
    ));
    assert!(
        t.contains("1 year ago") && t.ends_with("Today: Holiday"),
        "{t}"
    );
    // No event today: no line.
    data["photos"]
        .as_object_mut()
        .unwrap()
        .remove("first_event");
    let t = texts(&render("photo", json!({ "show": "this-day" }), data));
    assert!(t.ends_with("The first snowman | [Hide photo]"), "{t}");

    // No on-this-day photos: the plain picture show, as "slideshow" draws it.
    photos["photos"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["album"] != "on-this-day");
    let mut none = json!({ "photos": photos, "source": connected() });
    den_dash::this_day::add_photos(&mut none, &utc, now);
    assert!(none["photos"].get("this_day").is_none());
    assert_eq!(
        texts(&render(
            "photo",
            json!({ "show": "this-day" }),
            none.clone()
        )),
        texts(&render("photo", json!({ "show": "slideshow" }), none)),
    );
    // Nothing connected: the calm clock of a picture show, not "No photos are connected".
    let t = texts(&render(
        "photo",
        json!({ "show": "this-day" }),
        json!({ "photos": null, "source": { "connected": false } }),
    ));
    assert!(!t.contains("No photos are connected"), "{t}");
    // A card narrowed to an album shows that album.
    assert!(!den_dash::this_day::wanted(
        &json!({ "show": "this-day", "album": "garden" })
    ));
    assert!(den_dash::this_day::wanted(&json!({ "show": "this-day" })));
}
