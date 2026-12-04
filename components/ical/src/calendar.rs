//! A feed's events, expanded into the instances inside a window, in the calendar capability's shape.

use crate::expand;
use crate::ics::{self, Comp, Prop};
use crate::zone::{self, Custom, Zone};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Instances one recurring event may contribute to a window.
pub const MAX_INSTANCES: u16 = 500;
/// Events (instances) in one answer, all feeds together, earliest first.
pub const MAX_EVENTS: usize = 1000;
/// The most RDATE and EXDATE values one event may list.
const MAX_DATES: usize = 1000;
/// Titles and places are cut to this many characters.
const MAX_TEXT: usize = 200;

/// The window: from the start of 'today' in the household's zone, for 'days' days.
pub struct Window {
    pub zone: Zone,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
}

impl Window {
    pub fn new(zone: Zone, now: DateTime<Utc>, days: u32) -> Window {
        let first_day = zone.local(now).date();
        let last_day = first_day + Duration::days(days as i64);
        Window {
            start: zone.to_utc(first_day.and_hms_opt(0, 0, 0).expect("midnight")),
            end: zone.to_utc(last_day.and_hms_opt(0, 0, 0).expect("midnight")),
            zone,
            first_day,
            last_day,
        }
    }
}

#[derive(Debug, Clone)]
enum When {
    Date(NaiveDate),
    Time(NaiveDateTime, Zone),
}

impl When {
    fn read(p: &Prop, customs: &HashMap<String, Arc<Custom>>, floating: &Zone) -> Vec<When> {
        let date_only = p
            .param("VALUE")
            .is_some_and(|v| v.eq_ignore_ascii_case("DATE"));
        let zone = match p.param("TZID") {
            Some(id) => zone::resolve(id, customs, floating),
            None => floating.clone(),
        };
        p.value
            .split(',')
            .take(MAX_DATES)
            .filter_map(|v| {
                let v = v.trim();
                if date_only || v.len() == 8 {
                    return NaiveDate::parse_from_str(v, "%Y%m%d").ok().map(When::Date);
                }
                let t = zone::parse_local(v)?;
                Some(if v.ends_with('Z') {
                    When::Time(t, Zone::Utc)
                } else {
                    When::Time(t, zone.clone())
                })
            })
            .collect()
    }

    /// An instant (start of day in the household's zone for a date), for matching and sorting.
    fn instant(&self, w: &Window) -> DateTime<Utc> {
        match self {
            When::Date(d) => w.zone.to_utc(d.and_hms_opt(0, 0, 0).expect("midnight")),
            When::Time(t, z) => z.to_utc(*t),
        }
    }
}

struct Ev {
    uid: String,
    title: String,
    location: Option<String>,
    cancelled: bool,
    start: When,
    end: Option<When>,
    duration: Option<Duration>,
    rule: Option<String>,
    rdates: Vec<When>,
    exdates: Vec<When>,
    recurrence_id: Option<When>,
}

fn one_line(s: &str) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cut: String = flat.chars().take(MAX_TEXT).collect();
    if flat.chars().count() > MAX_TEXT {
        cut.push('…');
    }
    cut
}

fn read_event(c: &Comp, customs: &HashMap<String, Arc<Custom>>, floating: &Zone) -> Option<Ev> {
    let start = c
        .prop("DTSTART")
        .map(|p| When::read(p, customs, floating))?
        .into_iter()
        .next()?;
    let many = |name: &str| -> Vec<When> {
        c.all(name)
            .flat_map(|p| When::read(p, customs, floating))
            .take(MAX_DATES)
            .collect()
    };
    let title = c
        .prop("SUMMARY")
        .map(|p| one_line(&ics::text(&p.value)))
        .filter(|t| !t.is_empty());
    Some(Ev {
        uid: c
            .prop("UID")
            .map(|p| p.value.trim().to_string())
            .unwrap_or_default(),
        title: title.unwrap_or_else(|| "(no title)".into()),
        location: c
            .prop("LOCATION")
            .map(|p| one_line(&ics::text(&p.value)))
            .filter(|t| !t.is_empty()),
        cancelled: c
            .prop("STATUS")
            .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED")),
        end: c
            .prop("DTEND")
            .and_then(|p| When::read(p, customs, floating).into_iter().next()),
        duration: c.prop("DURATION").and_then(|p| duration(&p.value)),
        rule: c.prop("RRULE").map(|p| p.value.clone()),
        rdates: many("RDATE"),
        exdates: many("EXDATE"),
        recurrence_id: c
            .prop("RECURRENCE-ID")
            .and_then(|p| When::read(p, customs, floating).into_iter().next()),
        start,
    })
}

/// A DURATION value: [+-]P[nW] or [+-]P[nD][T[nH][nM][nS]].
fn duration(v: &str) -> Option<Duration> {
    let v = v.trim();
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let v = v.strip_prefix('P')?;
    let mut secs: i64 = 0;
    let mut num = String::new();
    let mut in_time = false;
    for c in v.chars() {
        match c {
            '0'..='9' if num.len() < 6 => num.push(c),
            'T' => in_time = true,
            'W' | 'D' | 'H' | 'M' | 'S' => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                secs += n * match (c, in_time) {
                    ('W', false) => 7 * 86_400,
                    ('D', false) => 86_400,
                    ('H', true) => 3600,
                    ('M', true) => 60,
                    ('S', true) => 1,
                    _ => return None,
                };
            }
            _ => return None,
        }
    }
    if !num.is_empty() {
        return None;
    }
    Some(Duration::seconds(if neg { -secs } else { secs }))
}

/// Read one feed into its calendar's name and its events' instances inside the window.
pub fn feed(
    text: &str,
    cal_id: &str,
    fallback_name: &str,
    w: &Window,
    out: &mut Vec<(DateTime<Utc>, Value)>,
) -> Result<String, String> {
    expand::reset_budget();
    let top = ics::parse(text)?;
    let cal = top
        .iter()
        .find(|c| c.name == "VCALENDAR")
        .ok_or("not an iCalendar feed (no VCALENDAR)")?;
    let name = cal
        .prop("X-WR-CALNAME")
        .map(|p| one_line(&ics::text(&p.value)))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    // Floating times are the calendar's own zone if it names one, else the household's.
    let floating = cal
        .prop("X-WR-TIMEZONE")
        .and_then(|p| Zone::named(&p.value))
        .unwrap_or_else(|| w.zone.clone());
    let horizon = (w.last_day + Duration::days(400))
        .and_hms_opt(0, 0, 0)
        .expect("midnight");
    let mut customs = HashMap::new();
    for vtz in cal.children.iter().filter(|c| c.name == "VTIMEZONE") {
        if let (Some(id), Some(custom)) = (vtz.prop("TZID"), Custom::from_vtimezone(vtz, horizon)) {
            customs.insert(id.value.trim().to_string(), Arc::new(custom));
        }
    }
    let events: Vec<Ev> = cal
        .children
        .iter()
        .filter(|c| c.name == "VEVENT")
        .filter_map(|c| read_event(c, &customs, &floating))
        .collect();

    // Instances replaced by an override (RECURRENCE-ID), by UID and original start.
    let mut overridden: HashSet<(String, i64)> = HashSet::new();
    for e in &events {
        if let Some(r) = &e.recurrence_id {
            overridden.insert((e.uid.clone(), r.instant(w).timestamp()));
        }
    }
    for e in &events {
        if e.cancelled {
            continue;
        }
        let id_of = |start: &When| -> String {
            let at = match start {
                When::Date(d) => d.format("%Y%m%d").to_string(),
                When::Time(..) => start.instant(w).format("%Y%m%dT%H%M%SZ").to_string(),
            };
            format!("{cal_id}-{:016x}-{at}", fnv(&e.uid))
        };
        if let Some(r) = &e.recurrence_id {
            // An override is its own single instance, named after the one it replaces.
            push(e, &e.start, id_of(r), cal_id, w, out);
            continue;
        }
        for start in instances(e, w) {
            if !e.uid.is_empty()
                && overridden.contains(&(e.uid.clone(), start.instant(w).timestamp()))
            {
                continue;
            }
            let id = id_of(&start);
            push(e, &start, id, cal_id, w, out);
        }
    }
    Ok(name)
}

/// The starts of an event's instances near the window (the window is applied again in push).
fn instances(e: &Ev, w: &Window) -> Vec<When> {
    let zone = match &e.start {
        When::Date(_) => w.zone.clone(),
        When::Time(_, z) => z.clone(),
    };
    let wall = |x: &When| -> NaiveDateTime {
        match x {
            When::Date(d) => d.and_hms_opt(0, 0, 0).expect("midnight"),
            When::Time(t, z) => zone.local(z.to_utc(*t)),
        }
    };
    let start_wall = wall(&e.start);
    // A generous margin on both sides: long events that started before the window, and zones.
    let span = span(e, w).max(Duration::zero());
    let after = zone.local(w.start) - span - Duration::days(2);
    let before = zone.local(w.end) + Duration::days(2);
    let mut walls: Vec<NaiveDateTime> = match &e.rule {
        Some(rule) => {
            let is_date = matches!(e.start, When::Date(_));
            let to_wall = |v: &str| -> Option<NaiveDateTime> {
                if is_date || v.len() == 8 {
                    return expand::default_until(v);
                }
                let t = zone::parse_local(v)?;
                Some(if v.ends_with('Z') {
                    zone.local(Utc.from_utc_datetime(&t))
                } else {
                    t
                })
            };
            expand::wall_instances(
                start_wall,
                rule,
                Some(&to_wall),
                after,
                before,
                MAX_INSTANCES,
            )
            .unwrap_or_else(|| vec![start_wall])
        }
        None => vec![start_wall],
    };
    walls.extend(e.rdates.iter().map(wall));
    let excluded: HashSet<NaiveDateTime> = e.exdates.iter().map(wall).collect();
    walls.sort();
    walls.dedup();
    walls
        .into_iter()
        .filter(|t| !excluded.contains(t))
        .map(|t| match e.start {
            When::Date(_) => When::Date(t.date()),
            When::Time(..) => When::Time(t, zone.clone()),
        })
        .collect()
}

/// How long an event lasts: from DTEND, else DURATION, else a day (all-day) or nothing.
fn span(e: &Ev, w: &Window) -> Duration {
    match (&e.start, &e.end, e.duration) {
        (When::Date(s), Some(When::Date(t)), _) => (*t - *s).max(Duration::days(1)),
        (When::Date(_), _, Some(d)) => d.max(Duration::days(1)),
        (When::Date(_), _, _) => Duration::days(1),
        (start, Some(end), _) => (end.instant(w) - start.instant(w)).max(Duration::zero()),
        (_, None, Some(d)) => d.max(Duration::zero()),
        (_, None, None) => Duration::zero(),
    }
}

fn push(
    e: &Ev,
    start: &When,
    id: String,
    cal_id: &str,
    w: &Window,
    out: &mut Vec<(DateTime<Utc>, Value)>,
) {
    let span = span(e, w);
    let mut v = match start {
        When::Date(d) => {
            let end = *d + Duration::days(span.num_days().max(1));
            if end <= w.first_day || *d >= w.last_day {
                return;
            }
            json!({ "id": id, "calendar": cal_id, "title": e.title, "start": d.format("%Y-%m-%d").to_string(),
                    "end": end.format("%Y-%m-%d").to_string(), "all_day": true })
        }
        When::Time(..) => {
            let s = start.instant(w);
            let t = s + span;
            let touches = if span.is_zero() {
                s >= w.start && s < w.end
            } else {
                t > w.start && s < w.end
            };
            if !touches {
                return;
            }
            json!({ "id": id, "calendar": cal_id, "title": e.title, "start": rfc3339(&w.zone, s), "end": rfc3339(&w.zone, t) })
        }
    };
    if let Some(l) = &e.location {
        v["location"] = json!(l);
    }
    out.push((start.instant(w), v));
}

/// A time in the household's zone, with its offset: the card shows it as the household's clock.
fn rfc3339(z: &Zone, t: DateTime<Utc>) -> String {
    let off = chrono::FixedOffset::east_opt(z.offset_at(t)).expect("an offset under a day");
    off.from_utc_datetime(&t.naive_utc())
        .to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// FNV-1a: a short, stable id for a UID of any length or content.
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
