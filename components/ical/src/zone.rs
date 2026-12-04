//! Time zones: a TZID from a feed becomes an IANA zone where one can be found (by name, by the
//! tail of a vendor-prefixed name, or by a Windows zone name), else the feed's own VTIMEZONE
//! definition, else the household's zone.

use crate::ics::Comp;
use chrono::{DateTime, Duration, LocalResult, NaiveDateTime, Offset, TimeZone, Utc};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Zone {
    Utc,
    Iana(chrono_tz::Tz),
    Custom(Arc<Custom>),
}

impl Zone {
    /// A zone named by an IANA name, or UTC.
    pub fn named(name: &str) -> Option<Zone> {
        let n = name.trim();
        if ["UTC", "GMT", "Z", "Etc/UTC", "Etc/GMT"].contains(&n) {
            return Some(Zone::Utc);
        }
        n.parse::<chrono_tz::Tz>().ok().map(Zone::Iana)
    }

    /// The instant a local wall time names. In a gap (clocks going forward) the offset before the
    /// gap applies, so 02:30 on a spring-forward night is 03:30 (RFC 5545 3.3.5); in an overlap
    /// (clocks going back) the first of the two instants.
    pub fn to_utc(&self, local: NaiveDateTime) -> DateTime<Utc> {
        match self {
            Zone::Utc => Utc.from_utc_datetime(&local),
            Zone::Iana(tz) => match tz.from_local_datetime(&local) {
                LocalResult::Single(d) => d.with_timezone(&Utc),
                LocalResult::Ambiguous(a, b) => a.with_timezone(&Utc).min(b.with_timezone(&Utc)),
                LocalResult::None => {
                    let before = tz
                        .offset_from_utc_datetime(&(local - Duration::days(1)))
                        .fix()
                        .local_minus_utc();
                    Utc.from_utc_datetime(&(local - Duration::seconds(before as i64)))
                }
            },
            Zone::Custom(c) => c.to_utc(local),
        }
    }

    /// The UTC offset, in seconds, at an instant.
    pub fn offset_at(&self, utc: DateTime<Utc>) -> i32 {
        match self {
            Zone::Utc => 0,
            Zone::Iana(tz) => tz
                .offset_from_utc_datetime(&utc.naive_utc())
                .fix()
                .local_minus_utc(),
            Zone::Custom(c) => c.offset_at(utc.timestamp()),
        }
    }

    /// The wall time at an instant.
    pub fn local(&self, utc: DateTime<Utc>) -> NaiveDateTime {
        utc.naive_utc() + Duration::seconds(self.offset_at(utc) as i64)
    }
}

/// A zone defined by a feed's VTIMEZONE: its transitions, worked out once for the years around the
/// window.
#[derive(Debug)]
pub struct Custom {
    /// (instant, UTC offset from then on), sorted.
    transitions: Vec<(i64, i32)>,
    initial: i32,
}

/// The most transitions one observance may contribute.
const MAX_TRANSITIONS: u16 = 400;

impl Custom {
    /// Build from a VTIMEZONE, with transitions up to the year 'until'.
    pub fn from_vtimezone(vtz: &Comp, until: NaiveDateTime) -> Option<Custom> {
        let mut transitions = Vec::new();
        let mut first: Option<(NaiveDateTime, i32)> = None;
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
            transitions.extend(onsets.into_iter().map(|t| {
                (
                    (t - Duration::seconds(from as i64)).and_utc().timestamp(),
                    to,
                )
            }));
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

    fn to_utc(&self, local: NaiveDateTime) -> DateTime<Utc> {
        let as_utc = local.and_utc().timestamp();
        // Try the offsets in force around that wall time; prefer one that round-trips (the first
        // instant in an overlap), else the offset before a gap.
        let before = self.offset_at(as_utc - 2 * 86_400);
        let mut candidates = vec![
            self.offset_at(as_utc - 86_400),
            self.offset_at(as_utc),
            self.offset_at(as_utc + 86_400),
        ];
        candidates.dedup();
        let mut best: Option<i64> = None;
        for off in candidates {
            let ts = as_utc - off as i64;
            if self.offset_at(ts) == off {
                best = Some(best.map_or(ts, |b| b.min(ts)));
            }
        }
        let ts = best.unwrap_or(as_utc - before as i64);
        Utc.timestamp_opt(ts, 0)
            .single()
            .unwrap_or_else(|| Utc.from_utc_datetime(&local))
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

/// A local DATE-TIME without a zone: YYYYMMDDTHHMMSS (a trailing Z is ignored here).
pub fn parse_local(v: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(v.trim().trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()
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

    fn at(s: &str) -> NaiveDateTime {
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
                matches!(z, Zone::Iana(chrono_tz::Tz::Europe__Berlin)),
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
            berlin.to_utc(at("20260329T023000")).to_rfc3339(),
            "2026-03-29T01:30:00+00:00"
        );
        // Fall back 2026-10-25 03:00 -> 02:00: 02:30 happens twice; the first is 00:30Z.
        assert_eq!(
            berlin.to_utc(at("20261025T023000")).to_rfc3339(),
            "2026-10-25T00:30:00+00:00"
        );
        assert_eq!(parse_offset("+0530"), Some(19_800));
        assert_eq!(parse_offset("-0800"), Some(-28_800));
        assert_eq!(parse_offset("+2500"), None);
    }
}
