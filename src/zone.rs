//! The household's time zone: what clocks, dates and scene time rules use.
//!
//! An IANA name (`Europe/Lisbon`), chosen in Settings and kept in the database (`meta.time_zone`),
//! so an export carries it. Until one is chosen, the machine's own zone: the `TZ` environment
//! variable, else `/etc/localtime` (a link into the zone database; under systemd's
//! `DynamicUser` it is still readable), else `/etc/timezone`. When none of those names a zone Den
//! Dash knows, UTC, and Settings says so.

use crate::store::{Store, StoreError};
use jiff::tz::TimeZone;
use std::path::Path;
use std::sync::OnceLock;

/// Where the household's zone came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The admin chose it in Settings.
    Setting,
    /// The machine's own zone.
    System,
    /// Neither: UTC.
    Fallback,
}

/// The household's time zone, by name.
#[derive(Debug, Clone)]
pub struct Zone {
    pub name: String,
    pub tz: TimeZone,
    pub source: Source,
}

impl Zone {
    pub fn utc() -> Self {
        Self {
            name: "UTC".into(),
            tz: TimeZone::UTC,
            source: Source::Fallback,
        }
    }
}

/// Whether `name` looks like an IANA zone name: plain segments of letters, digits, `_`, `-` and
/// `+`, joined by `/`. Anything else (a path, `..`, a POSIX rule) is refused before the zone
/// database is asked.
fn plausible(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+'))
        })
}

/// The zone called `name` in the zone database, or why not.
pub fn lookup(name: &str) -> Result<TimeZone, String> {
    let name = name.trim();
    if !plausible(name) {
        return Err(format!(
            "{name:?} is not a time zone name (like Europe/Lisbon)"
        ));
    }
    jiff::tz::db()
        .get(name)
        .map_err(|_| format!("{name:?} is not a time zone Den Dash knows"))
}

/// The machine's zone, found as described in the module's notes: from `TZ` (`tz_env`), the
/// `localtime` link and the `timezone` file under `etc`. `None` when none names a known zone.
pub fn system_from(tz_env: Option<&str>, etc: &Path) -> Option<(String, TimeZone)> {
    let known = |n: &str| {
        let n = n.trim().trim_start_matches(':');
        lookup(n).ok().map(|tz| (n.to_string(), tz))
    };
    if let Some(found) = tz_env.and_then(known) {
        return Some(found);
    }
    if let Ok(target) = std::fs::read_link(etc.join("localtime")) {
        let t = target.to_string_lossy();
        if let Some((_, name)) = t.split_once("zoneinfo/")
            && let Some(found) = known(name)
        {
            return Some(found);
        }
    }
    std::fs::read_to_string(etc.join("timezone"))
        .ok()
        .and_then(|s| known(s.lines().next().unwrap_or("")))
}

/// The machine's zone, looked up once (a change takes a restart, as for any service).
pub fn system() -> Option<&'static (String, TimeZone)> {
    static SYSTEM: OnceLock<Option<(String, TimeZone)>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| system_from(std::env::var("TZ").ok().as_deref(), Path::new("/etc")))
        .as_ref()
}

/// The household's zone: the one chosen in Settings, else the machine's, else UTC.
pub fn household(store: &Store) -> Result<Zone, StoreError> {
    if let Some(name) = store.time_zone()?
        && let Ok(tz) = lookup(&name)
    {
        return Ok(Zone {
            name,
            tz,
            source: Source::Setting,
        });
    }
    Ok(match system() {
        Some((name, tz)) => Zone {
            name: name.clone(),
            tz: tz.clone(),
            source: Source::System,
        },
        None => Zone::utc(),
    })
}

/// What an agent is told about the time (docs/mcp.md, "Dates and times"): the household's zone,
/// and the local date and time in it. A calendar's times carry their own offset, often UTC, so an
/// agent that took "today" from them, or from its own clock, could be a day out in the evening.
pub fn agent_time(zone: &Zone, now: jiff::Timestamp) -> serde_json::Value {
    let z = now.to_zoned(zone.tz.clone());
    serde_json::json!({
        "zone": zone.name,
        "now": z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
        "date": z.date().to_string(),
        "weekday": z.strftime("%A").to_string(),
        "utc_offset": z.strftime("%:z").to_string(),
    })
}

/// The same for an assistant's first message, in a sentence.
pub fn agent_time_sentence(zone: &Zone, now: jiff::Timestamp) -> String {
    let z = now.to_zoned(zone.tz.clone());
    format!(
        "It is now {}, {} in the household's time zone ({}, UTC{}); use this date for \"today\", \
         not one worked out from a time in UTC. Times from Den Dash carry their own offset; an all-day \
         event is a date, and its end date is the day after its last day.",
        z.strftime("%A %-d %B %Y"),
        z.strftime("%H:%M"),
        zone.name,
        z.strftime("%:z"),
    )
}

/// Every zone name the database knows, sorted: for the settings form's suggestions.
pub fn names() -> Vec<String> {
    let mut v: Vec<String> = jiff::tz::db()
        .available()
        .map(|n| n.to_string())
        .filter(|n| plausible(n))
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_told_the_household_s_date_not_utc_s() {
        let zone = Zone {
            name: "America/Denver".into(),
            tz: lookup("America/Denver").unwrap(),
            source: Source::Setting,
        };
        // 19:30 on the 5th in Denver is already the 6th in UTC.
        let now: jiff::Timestamp = "2026-12-06T02:30:00Z".parse().unwrap();
        let t = agent_time(&zone, now);
        assert_eq!(t["zone"], "America/Denver");
        assert_eq!(t["date"], "2026-12-05");
        assert_eq!(t["weekday"], "Saturday");
        assert_eq!(t["now"], "2026-12-05T19:30:00-07:00");
        assert_eq!(t["utc_offset"], "-07:00");
        let s = agent_time_sentence(&zone, now);
        assert!(
            s.starts_with("It is now Saturday 5 December 2026, 19:30 in the household's time zone (America/Denver, UTC-07:00)"),
            "{s}"
        );
        let utc = agent_time(&Zone::utc(), now);
        assert_eq!(utc["date"], "2026-12-06");
        assert_eq!(utc["now"], "2026-12-06T02:30:00+00:00");
    }

    #[test]
    fn only_real_zone_names_are_taken() {
        assert!(lookup("Europe/Lisbon").is_ok());
        assert!(lookup(" Pacific/Auckland ").is_ok());
        assert!(lookup("UTC").is_ok());
        for bad in [
            "",
            "Mars/Olympus_Mons",
            "../../etc/passwd",
            "/etc/localtime",
            "Europe/../Asia/Tokyo",
            "EST5EDT,M3.2.0,M11.1.0",
            "Europe Lisbon",
        ] {
            assert!(lookup(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_system_zone_comes_from_tz_then_localtime_then_timezone() {
        let etc = tempfile::tempdir().unwrap();
        // Nothing to go on: none (the household then uses UTC).
        assert!(system_from(None, etc.path()).is_none());
        // /etc/timezone, as Debian keeps it.
        std::fs::write(etc.path().join("timezone"), "Asia/Kolkata\n").unwrap();
        assert_eq!(system_from(None, etc.path()).unwrap().0, "Asia/Kolkata");
        // /etc/localtime, a link into the zone database, wins over it.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "/usr/share/zoneinfo/Pacific/Auckland",
                etc.path().join("localtime"),
            )
            .unwrap();
            assert_eq!(system_from(None, etc.path()).unwrap().0, "Pacific/Auckland");
        }
        // TZ wins over both, with or without its leading colon; one it doesn't know is skipped.
        assert_eq!(
            system_from(Some(":Europe/Lisbon"), etc.path()).unwrap().0,
            "Europe/Lisbon"
        );
        assert_ne!(
            system_from(Some("Nowhere/Special"), etc.path()).unwrap().0,
            "Nowhere/Special"
        );
    }
}
