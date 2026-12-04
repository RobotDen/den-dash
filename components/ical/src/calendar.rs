//! A feed's events, expanded into the instances inside a window, in the calendar capability's shape.

use crate::expand;
use crate::ics::{self, Comp, Prop};
use crate::zone::{self, Custom, Wall, Zone, add_days, date_days, wall_from_secs, wall_secs};
use jiff::Timestamp;
use jiff::civil::{Date, Time};
use jiff::tz::Offset;
use serde_json::{Value, json};
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

/// Instances one recurring event may contribute to a window.
pub const MAX_INSTANCES: u16 = 500;
/// Events (instances) in one answer, all feeds together, earliest first.
pub const MAX_EVENTS: usize = 1000;
/// The most RDATE and EXDATE values one event may list.
const MAX_DATES: usize = 1000;
/// The most RDATE and EXDATE values one feed may list, all events together.
pub const MAX_FEED_DATES: usize = 100_000;
/// Titles and places are cut to this many characters.
const MAX_TEXT: usize = 200;
const DAY: i64 = 86_400;

/// The soonest [`MAX_EVENTS`] instances of every feed in one call, held in a bounded heap: an
/// instance that can't make the cut is dropped before its JSON is built, so memory stays bounded
/// however many instances the feeds expand to.
#[derive(Default)]
pub struct Collector {
    heap: BinaryHeap<Kept>,
    seq: u64,
}

struct Kept {
    when: Timestamp,
    seq: u64,
    value: Value,
}

impl PartialEq for Kept {
    fn eq(&self, o: &Self) -> bool {
        (self.when, self.seq) == (o.when, o.seq)
    }
}
impl Eq for Kept {}
impl PartialOrd for Kept {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Kept {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.when, self.seq).cmp(&(o.when, o.seq))
    }
}

impl Collector {
    /// Whether an instance starting at 'at' would be kept.
    fn wants(&self, at: Timestamp) -> bool {
        self.heap.len() < MAX_EVENTS || self.heap.peek().is_some_and(|k| at < k.when)
    }

    fn add(&mut self, at: Timestamp, value: Value) {
        self.seq += 1;
        self.heap.push(Kept {
            when: at,
            seq: self.seq,
            value,
        });
        if self.heap.len() > MAX_EVENTS {
            self.heap.pop();
        }
    }

    /// The kept instances, earliest first.
    pub fn into_sorted(self) -> Vec<Value> {
        self.heap
            .into_sorted_vec()
            .into_iter()
            .map(|k| k.value)
            .collect()
    }
}

/// The window: from the start of 'today' in the household's zone, for 'days' days.
pub struct Window {
    pub zone: Zone,
    pub start: Timestamp,
    pub end: Timestamp,
    pub first_day: Date,
    pub last_day: Date,
}

impl Window {
    pub fn new(zone: Zone, now: Timestamp, days: u32) -> Window {
        let first_day = zone.local(now).date();
        let last_day = add_days(first_day, days as i64).unwrap_or(first_day);
        Window {
            start: zone.to_utc(first_day.to_datetime(Time::midnight())),
            end: zone.to_utc(last_day.to_datetime(Time::midnight())),
            zone,
            first_day,
            last_day,
        }
    }
}

#[derive(Debug, Clone)]
enum When {
    Date(Date),
    Time(Wall, Zone),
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
                    return zone::parse_date(v).map(When::Date);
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
    fn instant(&self, w: &Window) -> Timestamp {
        match self {
            When::Date(d) => w.zone.to_utc(d.to_datetime(Time::midnight())),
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
    /// DURATION, in seconds.
    duration: Option<i64>,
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
    let first = |name: &str| {
        c.prop(name)
            .and_then(|p| When::read(p, customs, floating).into_iter().next())
    };
    let many = |name: &str| -> Vec<When> {
        c.all(name)
            .flat_map(|p| When::read(p, customs, floating))
            .take(MAX_DATES)
            .collect()
    };
    let text = |name: &str| {
        c.prop(name)
            .map(|p| one_line(&ics::text(&p.value)))
            .filter(|t| !t.is_empty())
    };
    Some(Ev {
        uid: c
            .prop("UID")
            .map(|p| p.value.trim().to_string())
            .unwrap_or_default(),
        title: text("SUMMARY").unwrap_or_else(|| "(no title)".into()),
        location: text("LOCATION"),
        cancelled: c
            .prop("STATUS")
            .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED")),
        start: first("DTSTART")?,
        end: first("DTEND"),
        duration: c.prop("DURATION").and_then(|p| duration(&p.value)),
        rule: c.prop("RRULE").map(|p| p.value.clone()),
        rdates: many("RDATE"),
        exdates: many("EXDATE"),
        recurrence_id: first("RECURRENCE-ID"),
    })
}

/// A DURATION value, in seconds: [+-]P[nW] or [+-]P[nD][T[nH][nM][nS]].
fn duration(v: &str) -> Option<i64> {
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
                    ('W', false) => 7 * DAY,
                    ('D', false) => DAY,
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
    Some(if neg { -secs } else { secs })
}

/// Read one feed into its calendar's name and its events' instances inside the window.
pub fn feed(
    text: &str,
    cal_id: &str,
    fallback_name: &str,
    w: &Window,
    out: &mut Collector,
) -> Result<String, String> {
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
    let horizon = add_days(w.last_day, 400)
        .unwrap_or(w.last_day)
        .to_datetime(Time::midnight());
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
    let dates: usize = events
        .iter()
        .map(|e| e.rdates.len() + e.exdates.len())
        .sum();
    if dates > MAX_FEED_DATES {
        return Err(format!(
            "more than {MAX_FEED_DATES} RDATE and EXDATE values"
        ));
    }

    // Instances replaced by an override (RECURRENCE-ID), by UID and original start.
    let mut overridden: HashSet<(String, i64)> = HashSet::new();
    for e in &events {
        if let Some(r) = &e.recurrence_id {
            overridden.insert((e.uid.clone(), r.instant(w).as_second()));
        }
    }
    // Rules still to expand, for a fair share of the budget each.
    let mut rules_left = events
        .iter()
        .filter(|e| !e.cancelled && e.recurrence_id.is_none() && e.rule.is_some())
        .count();
    for e in &events {
        if e.cancelled {
            continue;
        }
        if e.recurrence_id.is_none() && e.rule.is_some() {
            expand::share_for(rules_left);
            rules_left -= 1;
        }
        let id_of = |start: &When| -> String {
            let at = match start {
                When::Date(d) => d.strftime("%Y%m%d").to_string(),
                When::Time(..) => Offset::UTC
                    .to_datetime(start.instant(w))
                    .strftime("%Y%m%dT%H%M%SZ")
                    .to_string(),
            };
            format!("{cal_id}-{:016x}-{at}", fnv(&e.uid))
        };
        if let Some(r) = &e.recurrence_id {
            // An override is its own single instance, named after the one it replaces.
            if out.wants(e.start.instant(w)) {
                push(e, &e.start, id_of(r), cal_id, w, out);
            }
            continue;
        }
        for start in instances(e, w) {
            if !e.uid.is_empty()
                && overridden.contains(&(e.uid.clone(), start.instant(w).as_second()))
            {
                continue;
            }
            if !out.wants(start.instant(w)) {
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
    let wall = |x: &When| -> Wall {
        match x {
            When::Date(d) => d.to_datetime(Time::midnight()),
            When::Time(t, z) => zone.local(z.to_utc(*t)),
        }
    };
    let start_wall = wall(&e.start);
    // A generous margin on both sides: long events that started before the window, and zones.
    let span = span(e, w).max(0);
    let after =
        wall_from_secs(wall_secs(zone.local(w.start)) - span - 2 * DAY).unwrap_or(start_wall);
    let before = wall_from_secs(wall_secs(zone.local(w.end)) + 2 * DAY).unwrap_or(start_wall);
    let mut walls: Vec<Wall> = match &e.rule {
        Some(rule) => {
            let is_date = matches!(e.start, When::Date(_));
            let to_wall = |v: &str| -> Option<Wall> {
                if is_date || v.len() == 8 {
                    return expand::default_until(v);
                }
                let t = zone::parse_local(v)?;
                Some(if v.ends_with('Z') {
                    zone.local(Zone::Utc.to_utc(t))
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
    let excluded: HashSet<Wall> = e.exdates.iter().map(wall).collect();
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

/// How long an event lasts, in seconds (whole days for an all-day event): from DTEND, else
/// DURATION, else a day (all-day) or nothing.
fn span(e: &Ev, w: &Window) -> i64 {
    match (&e.start, &e.end, e.duration) {
        (When::Date(s), Some(When::Date(t)), _) => ((date_days(*t) - date_days(*s)) * DAY).max(DAY),
        (When::Date(_), _, Some(d)) => d.max(DAY),
        (When::Date(_), _, _) => DAY,
        (start, Some(end), _) => (end.instant(w).as_second() - start.instant(w).as_second()).max(0),
        (_, None, Some(d)) => d.max(0),
        (_, None, None) => 0,
    }
}

fn push(e: &Ev, start: &When, id: String, cal_id: &str, w: &Window, out: &mut Collector) {
    // Dropped before any JSON is made if it can't be among the soonest kept.
    if !out.wants(start.instant(w)) {
        return;
    }
    let span = span(e, w);
    let mut v = match start {
        When::Date(d) => {
            let Some(end) = add_days(*d, (span / DAY).max(1)) else {
                return;
            };
            if end <= w.first_day || *d >= w.last_day {
                return;
            }
            json!({ "id": id, "calendar": cal_id, "title": e.title, "start": d.to_string(),
                    "end": end.to_string(), "all_day": true })
        }
        When::Time(..) => {
            let s = start.instant(w);
            let Ok(t) = Timestamp::from_second(s.as_second() + span) else {
                return;
            };
            let touches = if span == 0 {
                s >= w.start && s < w.end
            } else {
                t > w.start && s < w.end
            };
            if !touches {
                return;
            }
            json!({ "id": id, "calendar": cal_id, "title": e.title,
                    "start": rfc3339(&w.zone, s), "end": rfc3339(&w.zone, t) })
        }
    };
    if let Some(l) = &e.location {
        v["location"] = json!(l);
    }
    out.add(start.instant(w), v);
}

/// A time in the household's zone, with its offset: the card shows it as the household's clock.
fn rfc3339(z: &Zone, t: Timestamp) -> String {
    let off = z.offset_at(t);
    let w = z.local(t);
    let zone = if off == 0 {
        "Z".to_string()
    } else {
        let a = off.unsigned_abs();
        format!(
            "{}{:02}:{:02}",
            if off < 0 { '-' } else { '+' },
            a / 3600,
            a % 3600 / 60
        )
    };
    format!("{}{zone}", w.strftime("%Y-%m-%dT%H:%M:%S"))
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
