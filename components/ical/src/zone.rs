//! Time zones: a TZID from a feed becomes an IANA zone where one can be found (by name, by the
//! tail of a vendor-prefixed name, or by a Windows zone name), else the feed's own VTIMEZONE
//! definition, else the household's zone. IANA zones come from the time zone database bundled
//! into the component (jiff's), so the rules are the ones it was built with.

use crate::ics::Comp;
use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::{Offset, TimeZone};
use std::collections::HashMap;
use std::sync::Arc;

/// A wall-clock time with no zone.
pub type Wall = DateTime;

#[derive(Debug, Clone)]
pub enum Zone {
    Utc,
    Iana(TimeZone),
    Custom(Arc<Custom>),
}

impl Zone {
    /// A zone named by an IANA name, or UTC.
    pub fn named(name: &str) -> Option<Zone> {
        let n = name.trim();
        if ["UTC", "GMT", "Z", "Etc/UTC", "Etc/GMT"].contains(&n) {
            return Some(Zone::Utc);
        }
        if n.is_empty() || n.len() > 64 {
            return None;
        }
        TimeZone::get(n).ok().map(Zone::Iana)
    }

    /// The instant a wall time names. In a gap (clocks going forward) the offset before the gap
    /// applies, so 02:30 on a spring-forward night is 03:30 (RFC 5545 3.3.5); in an overlap (clocks
    /// going back) the first of the two instants.
    pub fn to_utc(&self, local: Wall) -> Timestamp {
        let utc = || {
            Offset::UTC
                .to_timestamp(local)
                .unwrap_or(Timestamp::UNIX_EPOCH)
        };
        match self {
            Zone::Utc => utc(),
            Zone::Iana(tz) => tz.to_timestamp(local).unwrap_or_else(|_| utc()),
            Zone::Custom(c) => c.to_utc(local),
        }
    }

    /// The UTC offset, in seconds, at an instant.
    pub fn offset_at(&self, t: Timestamp) -> i32 {
        match self {
            Zone::Utc => 0,
            Zone::Iana(tz) => tz.to_offset(t).seconds(),
            Zone::Custom(c) => c.offset_at(t.as_second()),
        }
    }

    /// The wall time at an instant.
    pub fn local(&self, t: Timestamp) -> Wall {
        Offset::from_seconds(self.offset_at(t))
            .unwrap_or(Offset::UTC)
            .to_datetime(t)
    }
}

/// A wall time as seconds, as if it were UTC: for arithmetic on wall times.
pub fn wall_secs(w: Wall) -> i64 {
    Offset::UTC
        .to_timestamp(w)
        .map(|t| t.as_second())
        .unwrap_or(0)
}

/// The wall time 'secs' seconds after the epoch, as if in UTC.
pub fn wall_from_secs(secs: i64) -> Option<Wall> {
    Timestamp::from_second(secs)
        .ok()
        .map(|t| Offset::UTC.to_datetime(t))
}

/// Days since the epoch.
pub fn date_days(d: Date) -> i64 {
    wall_secs(d.to_datetime(Time::midnight())).div_euclid(86_400)
}

/// The date 'n' days after 'd'.
pub fn add_days(d: Date, n: i64) -> Option<Date> {
    let secs = wall_secs(d.to_datetime(Time::midnight())).checked_add(n.checked_mul(86_400)?)?;
    wall_from_secs(secs).map(|w| w.date())
}

/// A zone defined by a feed's VTIMEZONE: its transitions, worked out once for the years around the
/// window.
#[derive(Debug)]
pub struct Custom {
    /// (instant in seconds, UTC offset from then on), sorted.
    transitions: Vec<(i64, i32)>,
    initial: i32,
}

/// The most transitions one observance may contribute.
const MAX_TRANSITIONS: u16 = 400;

impl Custom {
    /// Build from a VTIMEZONE, with transitions up to 'until'.
    pub fn from_vtimezone(vtz: &Comp, until: Wall) -> Option<Custom> {
        let mut transitions = Vec::new();
        let mut first: Option<(Wall, i32)> = None;
        for obs in vtz
            .children
            .iter()
            .filter(|c| c.name == "STANDARD" || c.name == "DAYLIGHT")
        {
            let start = obs.prop("DTSTART").and_then(|p| parse_local(&p.value))?;
            let from = obs
                .prop("TZOFFSETFROM")
                .and_then(|p| parse_offset(&p.value))?;
            let to = obs
                .prop("TZOFFSETTO")
                .and_then(|p| parse_offset(&p.value))?;
            if first.is_none_or(|(s, _)| start < s) {
                first = Some((start, from));
            }
            let mut onsets = vec![start];
            if let Some(rule) = obs.prop("RRULE") {
                // Expanded in wall time; the rule's UNTIL, if any, is close enough at this scale.
                onsets = crate::expand::wall_instances(
                    start,
                    &rule.value,
                    None,
                    start,
                    until,
                    MAX_TRANSITIONS,
                )
                .unwrap_or(onsets);
            }
            for rd in obs.all("RDATE") {
                onsets.extend(
                    rd.value
                        .split(',')
                        .filter_map(parse_local)
                        .take(MAX_TRANSITIONS as usize),
                );
            }
            transitions.extend(onsets.into_iter().map(|t| (wall_secs(t) - from as i64, to)));
        }
        transitions.sort();
        let initial = first.map(|(_, f)| f)?;
        Some(Custom {
            transitions,
            initial,
        })
    }

    fn offset_at(&self, ts: i64) -> i32 {
        match self.transitions.partition_point(|(t, _)| *t <= ts) {
            0 => self.initial,
            i => self.transitions[i - 1].1,
        }
    }

    fn to_utc(&self, local: Wall) -> Timestamp {
        let as_utc = wall_secs(local);
        // Try the offsets in force around that wall time; prefer one that round-trips (the first
        // instant in an overlap), else the offset before a gap.
        let before = self.offset_at(as_utc - 2 * 86_400);
        let mut best: Option<i64> = None;
        for off in [
            self.offset_at(as_utc - 86_400),
            self.offset_at(as_utc),
            self.offset_at(as_utc + 86_400),
        ] {
            let ts = as_utc - off as i64;
            if self.offset_at(ts) == off {
                best = Some(best.map_or(ts, |b| b.min(ts)));
            }
        }
        Timestamp::from_second(best.unwrap_or(as_utc - before as i64))
            .unwrap_or(Timestamp::UNIX_EPOCH)
    }
}

/// Resolve a TZID.
pub fn resolve(tzid: &str, customs: &HashMap<String, Arc<Custom>>, fallback: &Zone) -> Zone {
    let id = tzid.trim().trim_matches('"');
    if let Some(z) = Zone::named(id) {
        return z;
    }
    // Vendor prefixes, as in "/vendor.example/20070129_1/Europe/Berlin": try the trailing parts.
    let parts: Vec<&str> = id.split('/').filter(|p| !p.is_empty()).collect();
    for k in 1..parts.len() {
        if let Some(z) = Zone::named(&parts[k..].join("/")) {
            return z;
        }
    }
    if let Some(iana) = windows(id).and_then(Zone::named) {
        return iana;
    }
    if let Some(c) = customs.get(id) {
        return Zone::Custom(c.clone());
    }
    fallback.clone()
}

/// Common Windows zone names (Outlook and Exchange feeds use them) and their IANA zones.
fn windows(name: &str) -> Option<&'static str> {
    const MAP: &[(&str, &str)] = &[
        ("Dateline Standard Time", "Etc/GMT+12"),
        ("Hawaiian Standard Time", "Pacific/Honolulu"),
        ("Alaskan Standard Time", "America/Anchorage"),
        ("Pacific Standard Time", "America/Los_Angeles"),
        ("US Mountain Standard Time", "America/Phoenix"),
        ("Mountain Standard Time", "America/Denver"),
        ("Central Standard Time", "America/Chicago"),
        ("Central Standard Time (Mexico)", "America/Mexico_City"),
        ("Canada Central Standard Time", "America/Regina"),
        ("Eastern Standard Time", "America/New_York"),
        ("Atlantic Standard Time", "America/Halifax"),
        ("Newfoundland Standard Time", "America/St_Johns"),
        ("E. South America Standard Time", "America/Sao_Paulo"),
        ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
        ("UTC", "UTC"),
        ("GMT Standard Time", "Europe/London"),
        ("Greenwich Standard Time", "Atlantic/Reykjavik"),
        ("W. Europe Standard Time", "Europe/Berlin"),
        ("Central Europe Standard Time", "Europe/Budapest"),
        ("Romance Standard Time", "Europe/Paris"),
        ("Central European Standard Time", "Europe/Warsaw"),
        ("W. Central Africa Standard Time", "Africa/Lagos"),
        ("GTB Standard Time", "Europe/Bucharest"),
        ("E. Europe Standard Time", "Europe/Chisinau"),
        ("FLE Standard Time", "Europe/Kyiv"),
        ("Israel Standard Time", "Asia/Jerusalem"),
        ("Egypt Standard Time", "Africa/Cairo"),
        ("South Africa Standard Time", "Africa/Johannesburg"),
        ("Turkey Standard Time", "Europe/Istanbul"),
        ("Russian Standard Time", "Europe/Moscow"),
        ("Arabian Standard Time", "Asia/Dubai"),
        ("India Standard Time", "Asia/Kolkata"),
        ("SE Asia Standard Time", "Asia/Bangkok"),
        ("China Standard Time", "Asia/Shanghai"),
        ("Singapore Standard Time", "Asia/Singapore"),
        ("Taipei Standard Time", "Asia/Taipei"),
        ("W. Australia Standard Time", "Australia/Perth"),
        ("Tokyo Standard Time", "Asia/Tokyo"),
        ("Korea Standard Time", "Asia/Seoul"),
        ("Cen. Australia Standard Time", "Australia/Adelaide"),
        ("E. Australia Standard Time", "Australia/Brisbane"),
        ("AUS Eastern Standard Time", "Australia/Sydney"),
        ("New Zealand Standard Time", "Pacific/Auckland"),
    ];
    MAP.iter().find(|(w, _)| *w == name).map(|(_, i)| *i)
}

fn digits(v: &str, r: std::ops::Range<usize>) -> Option<i16> {
    let s = v.get(r)?;
    s.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| s.parse().ok())?
}

/// A DATE: YYYYMMDD.
pub fn parse_date(v: &str) -> Option<Date> {
    let v = v.trim();
    if v.len() != 8 {
        return None;
    }
    Date::new(
        digits(v, 0..4)?,
        digits(v, 4..6)? as i8,
        digits(v, 6..8)? as i8,
    )
    .ok()
}

/// A local DATE-TIME without a zone: YYYYMMDDTHHMMSS (a trailing Z is ignored here).
pub fn parse_local(v: &str) -> Option<Wall> {
    let v = v.trim().trim_end_matches('Z');
    if v.len() != 15 || v.as_bytes()[8] != b'T' {
        return None;
    }
    let d = parse_date(&v[..8])?;
    // A leap second (60) is read as 59.
    let t = Time::new(
        digits(v, 9..11)? as i8,
        digits(v, 11..13)? as i8,
        (digits(v, 13..15)?.min(59)) as i8,
        0,
    )
    .ok()?;
    Some(d.to_datetime(t))
}

/// A UTC offset: +HHMM or +HHMMSS.
pub fn parse_offset(v: &str) -> Option<i32> {
    let v = v.trim();
    let (sign, digits) = match v.as_bytes().first()? {
        b'+' => (1, &v[1..]),
        b'-' => (-1, &v[1..]),
        _ => return None,
    };
    if !(digits.len() == 4 || digits.len() == 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |r: std::ops::Range<usize>| digits.get(r).and_then(|s| s.parse::<i32>().ok());
    let secs = n(0..2)? * 3600 + n(2..4)? * 60 + if digits.len() == 6 { n(4..6)? } else { 0 };
    (secs < 24 * 3600).then_some(sign * secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Wall {
        parse_local(s).unwrap()
    }

    #[test]
    fn names_resolve_to_iana_zones() {
        let none = HashMap::new();
        let fb = Zone::Utc;
        for id in [
            "Europe/Berlin",
            "/vendor.example/20070129_1/Europe/Berlin",
            "W. Europe Standard Time",
        ] {
            let z = resolve(id, &none, &fb);
            assert!(
                matches!(&z, Zone::Iana(tz) if tz.iana_name() == Some("Europe/Berlin")),
                "{id}: {z:?}"
            );
        }
        assert!(matches!(resolve("Nowhere/Special", &none, &fb), Zone::Utc));
        assert!(matches!(
            resolve("America/Argentina/Buenos_Aires", &none, &fb),
            Zone::Iana(_)
        ));
    }

    #[test]
    fn gaps_and_overlaps_follow_rfc_5545() {
        let berlin = Zone::named("Europe/Berlin").unwrap();
        // Spring forward 2026-03-29 02:00 -> 03:00: 02:30 doesn't exist and means 03:30 CEST (01:30Z).
        assert_eq!(
            berlin.to_utc(at("20260329T023000")).to_string(),
            "2026-03-29T01:30:00Z"
        );
        // Fall back 2026-10-25 03:00 -> 02:00: 02:30 happens twice; the first is 00:30Z.
        assert_eq!(
            berlin.to_utc(at("20261025T023000")).to_string(),
            "2026-10-25T00:30:00Z"
        );
        assert_eq!(parse_offset("+0530"), Some(19_800));
        assert_eq!(parse_offset("-0800"), Some(-28_800));
        assert_eq!(parse_offset("+2500"), None);
        assert_eq!(parse_local("20261204T090000Z"), Some(at("20261204T090000")));
        assert!(
            parse_local("2026120xT090000").is_none() && parse_local("20261304T090000").is_none()
        );
        assert_eq!(
            add_days(parse_date("20261231").unwrap(), 1),
            parse_date("20270101")
        );
    }
}
