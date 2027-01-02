//! The typed shape of each capability's data. A provider's data is parsed into these types
//! (unknown fields refused) and checked before a card sees it; cards bind to the same shapes
//! whoever provides them.
//!
//! Times are RFC 3339 strings with an offset (`2026-12-03T18:30:00Z`), dates are `YYYY-MM-DD`.
//! Image addresses are paths on the portal (starting with `/`), never addresses elsewhere: the
//! page loads nothing from the network (D11, D42).

use super::Capability;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// One capability's data, checked.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Data {
    Weather(Weather),
    Lights(Lights),
    Sensors(Sensors),
    Presence(Presence),
    Tasks(Tasks),
    Timers(Timers),
    Calendar(Calendar),
    Photos(Photos),
    MediaPlayer(MediaPlayer),
    Status(Status),
    Assistant(Assistant),
    Voice(Voice),
}

impl Data {
    /// Parse and check data for `cap`.
    pub fn parse(cap: Capability, value: serde_json::Value) -> Result<Data, String> {
        fn typed<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Result<T, String> {
            serde_json::from_value(v).map_err(|e| e.to_string())
        }
        let data = match cap {
            Capability::Weather => Data::Weather(typed(value)?),
            Capability::Lights => Data::Lights(typed(value)?),
            Capability::Sensors => Data::Sensors(typed(value)?),
            Capability::Presence => Data::Presence(typed(value)?),
            Capability::Tasks => Data::Tasks(typed(value)?),
            Capability::Timers => Data::Timers(typed(value)?),
            Capability::Calendar => Data::Calendar(typed(value)?),
            Capability::Photos => Data::Photos(typed(value)?),
            Capability::MediaPlayer => Data::MediaPlayer(typed(value)?),
            Capability::Status => Data::Status(typed(value)?),
            Capability::Assistant => Data::Assistant(typed(value)?),
            Capability::Voice => Data::Voice(typed(value)?),
        };
        data.check().map_err(|e| format!("{cap}: {e}"))?;
        Ok(data)
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Data::Assistant(a) => text("assistant name", &a.name),
            Data::Voice(v) => {
                if v.satellites.len() > 50 {
                    return Err("at most 50 satellites".into());
                }
                unique("satellite", v.satellites.iter().map(|x| &x.id))?;
                for x in &v.satellites {
                    text("satellite name", &x.name)?;
                }
                Ok(())
            }
            Data::Weather(w) => {
                text("location", &w.location)?;
                for d in &w.forecast {
                    date("forecast day", &d.day)?;
                    if d.low > d.high {
                        return Err(format!("forecast {}: low above high", d.day));
                    }
                    if d.precipitation_chance.is_some_and(|p| p > 100) {
                        return Err(format!("forecast {}: chance above 100", d.day));
                    }
                }
                if w.current.humidity.is_some_and(|h| h > 100) {
                    return Err("humidity above 100".into());
                }
                Ok(())
            }
            Data::Lights(l) => {
                unique("light", l.lights.iter().map(|x| &x.id))?;
                unique("scene", l.scenes.iter().map(|x| &x.id))?;
                for x in &l.lights {
                    text("light name", &x.name)?;
                    if x.brightness.is_some_and(|b| b > 100) {
                        return Err(format!("light {}: brightness above 100", x.id));
                    }
                }
                for s in &l.scenes {
                    text("scene name", &s.name)?;
                }
                Ok(())
            }
            Data::Sensors(s) => {
                unique("sensor", s.sensors.iter().map(|x| &x.id))?;
                for x in &s.sensors {
                    text("sensor name", &x.name)?;
                    if !(x.value.is_number() || x.value.is_boolean() || x.value.is_string()) {
                        return Err(format!(
                            "sensor {}: a value is a number, true/false or text",
                            x.id
                        ));
                    }
                    if let Some(t) = &x.updated {
                        instant("sensor updated", t)?;
                    }
                }
                Ok(())
            }
            Data::Presence(p) => {
                unique("person", p.people.iter().map(|x| &x.person))?;
                for x in &p.people {
                    text("person name", &x.name)?;
                    if let Some(t) = &x.since {
                        instant("since", t)?;
                    }
                }
                Ok(())
            }
            Data::Tasks(t) => {
                unique("list", t.lists.iter().map(|x| &x.id))?;
                for l in &t.lists {
                    text("list name", &l.name)?;
                    unique(
                        &format!("item in list {}", l.id),
                        l.items.iter().map(|x| &x.id),
                    )?;
                    for i in &l.items {
                        text("item text", &i.text)?;
                        // A day, or a time (an item due at a time: a reminder).
                        if let Some(d) = &i.due
                            && date("due", d).is_err()
                        {
                            instant("due", d)?;
                        }
                        if let Some(r) = &i.repeats {
                            text("item repeats", r)?;
                        }
                        if let Some(b) = &i.by
                            && !is_hh_mm(b)
                        {
                            return Err("an item's by is a time of day, HH:MM".into());
                        }
                        if let Some(t) = &i.turns {
                            if t.order.len() > 50 || t.next.len() > 31 {
                                return Err(
                                    "an item's turns are at most 50 people and 31 days".into()
                                );
                            }
                            for p in &t.order {
                                text("turns person", p)?;
                            }
                            for x in &t.next {
                                date("turns day", &x.day)?;
                                text("turns person", &x.person)?;
                            }
                        }
                        if let Some(c) = &i.coins
                            && (!(1..=crate::pack::ledger::MAX_AMOUNT).contains(&c.amount)
                                || !crate::pack::ledger::unit_shape_ok(&c.unit))
                        {
                            return Err(format!(
                                "an item's coins are 1 to {} of a unit, pack-id/unit-id",
                                crate::pack::ledger::MAX_AMOUNT
                            ));
                        }
                    }
                }
                Ok(())
            }
            Data::Timers(t) => {
                unique("timer", t.timers.iter().map(|x| &x.id))?;
                for x in &t.timers {
                    text("timer name", &x.name)?;
                    if let Some(e) = &x.ends_at {
                        instant("ends_at", e)?;
                    }
                    if x.state == TimerState::Running && x.ends_at.is_none() {
                        return Err(format!("timer {}: a running timer has ends_at", x.id));
                    }
                }
                Ok(())
            }
            Data::Calendar(c) => {
                unique("calendar", c.calendars.iter().map(|x| &x.id))?;
                let ids: HashSet<&str> = c.calendars.iter().map(|x| x.id.as_str()).collect();
                unique("event", c.events.iter().map(|x| &x.id))?;
                for e in &c.events {
                    text("event title", &e.title)?;
                    if !ids.contains(e.calendar.as_str()) {
                        return Err(format!("event {}: unknown calendar {}", e.id, e.calendar));
                    }
                    if e.all_day {
                        date("start", &e.start)?;
                        date("end", &e.end)?;
                    } else {
                        instant("start", &e.start)?;
                        instant("end", &e.end)?;
                    }
                }
                Ok(())
            }
            Data::Photos(p) => {
                unique("album", p.albums.iter().map(|x| &x.id))?;
                let albums: HashSet<&str> = p.albums.iter().map(|x| x.id.as_str()).collect();
                unique("photo", p.photos.iter().map(|x| &x.id))?;
                for x in &p.photos {
                    if let Some(a) = &x.album
                        && !albums.contains(a.as_str())
                    {
                        return Err(format!("photo {}: unknown album {a}", x.id));
                    }
                    if let Some(t) = &x.taken_at {
                        instant("taken_at", t)?;
                    }
                    if let Some(u) = &x.url {
                        portal_path("url", u)?;
                    }
                }
                Ok(())
            }
            Data::MediaPlayer(m) => {
                if m.library.len() > MAX_LIBRARY {
                    return Err(format!("at most {MAX_LIBRARY} library items"));
                }
                unique_up_to("library item", m.library.iter().map(|x| &x.id), MAX_ITEM_ID)?;
                for x in &m.library {
                    text("library item id", &x.id)?;
                    text("library item name", &x.name)?;
                    if let Some(b) = &x.by {
                        text("library item by", b)?;
                    }
                    if let Some(u) = &x.art_url {
                        portal_path("art_url", u)?;
                    }
                }
                unique("player", m.players.iter().map(|x| &x.id))?;
                for x in &m.players {
                    text("player name", &x.name)?;
                    if x.volume.is_some_and(|v| v > 100) {
                        return Err(format!("player {}: volume above 100", x.id));
                    }
                    if let Some(u) = &x.art_url {
                        portal_path("art_url", u)?;
                    }
                    // It plays along with another player of this list, never itself.
                    if let Some(j) = &x.joined_to
                        && (j == &x.id || !m.players.iter().any(|p| &p.id == j))
                    {
                        return Err(format!("player {}: joined to no other player", x.id));
                    }
                    if let Some(n) = &x.joined_to_name {
                        text("joined player name", n)?;
                    }
                }
                Ok(())
            }
            Data::Status(st) => {
                if st.groups.len() > 50 || st.items.len() > 500 {
                    return Err("at most 50 groups and 500 items".into());
                }
                unique("group", st.groups.iter().map(|g| &g.id))?;
                unique("item", st.items.iter().map(|i| &i.id))?;
                for g in &st.groups {
                    text("group name", &g.name)?;
                }
                for i in &st.items {
                    text("item name", &i.name)?;
                    if !st.groups.iter().any(|g| g.id == i.group) {
                        return Err(format!("item {}: unknown group {}", i.id, i.group));
                    }
                    if let Some(d) = &i.detail {
                        text("item detail", d)?;
                    }
                    if let Some(t) = &i.since {
                        instant("item since", t)?;
                    }
                    if i.progress.is_some_and(|p| p > 100) {
                        return Err(format!("item {}: progress above 100", i.id));
                    }
                }
                Ok(())
            }
        }
    }
}

/// What `media_player.search` found (D47): up to ten items, each one `media_player.play_item`
/// plays by its id (the provider's item URI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    pub items: Vec<FoundItem>,
}

impl Found {
    /// What a search found, from `media_player.search`'s result as the executor gives it. The host
    /// answers a waiting action with `{"sent": n, "result": <the reply>}`, so the items are one level
    /// down, in `result`: `{"sent": 1, "result": {"items": [...]}}`. None when it isn't that shape.
    pub fn from_search(result: serde_json::Value) -> Option<Found> {
        match result {
            serde_json::Value::Object(mut m) => serde_json::from_value(m.remove("result")?).ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FoundItem {
    pub id: String,
    pub name: String,
    pub kind: FoundKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FoundKind {
    Artist,
    Album,
    Track,
    Playlist,
    Radio,
}

/// The result an action that waits for the service's reply returns, checked like data: only an
/// action with a known result shape may return one, and only in that shape. A component can't
/// hand an agent anything else through it.
pub fn checked_result(intent: &str, v: serde_json::Value) -> Result<serde_json::Value, String> {
    match intent {
        "media_player.search" => {
            let f: Found = serde_json::from_value(v).map_err(|e| {
                format!(
                    "the search's answer is not valid: {}",
                    e.to_string().chars().take(200).collect::<String>()
                )
            })?;
            if f.items.len() > 10 {
                return Err("the search's answer has more than ten items".into());
            }
            unique_up_to("item", f.items.iter().map(|i| &i.id), MAX_ITEM_ID)?;
            for i in &f.items {
                text("item name", &i.name)?;
                if let Some(b) = &i.by {
                    text("item by", b)?;
                }
                // The same ids play_item takes: a catalog item, never an address (up to 500).
                if !is_item_id(&i.id) {
                    return Err("an item's id is not a catalog item's id".into());
                }
            }
            Ok(serde_json::to_value(f).unwrap_or_default())
        }
        _ => Err(format!("{intent} returns no answer")),
    }
}

/// A time of day, `HH:MM` in 24 hours (any text: never a panic).
fn is_hh_mm(s: &str) -> bool {
    s.len() == 5
        && s.as_bytes().get(2) == Some(&b':')
        && s.get(..2)
            .and_then(|h| h.parse::<u8>().ok())
            .is_some_and(|h| h < 24)
        && s.get(3..)
            .and_then(|m| m.parse::<u8>().ok())
            .is_some_and(|m| m < 60)
        && s.chars().filter(char::is_ascii_digit).count() == 4
}

fn text(what: &str, s: &str) -> Result<(), String> {
    if s.trim().is_empty() || s.chars().count() > 500 {
        return Err(format!("{what} must be 1 to 500 characters"));
    }
    Ok(())
}

fn unique<'a>(what: &str, ids: impl Iterator<Item = &'a String>) -> Result<(), String> {
    unique_up_to(what, ids, 200)
}

/// The longest catalog item id (a media provider's item URI): the same as `is_item_id`'s limit,
/// so whatever play_item takes, the library and a search may show. A local file's path can be
/// long.
pub const MAX_ITEM_ID: usize = 500;

/// Like [`unique`], with ids of up to `max` characters.
fn unique_up_to<'a>(
    what: &str,
    ids: impl Iterator<Item = &'a String>,
    max: usize,
) -> Result<(), String> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() || id.len() > max {
            return Err(format!("{what} id must be 1 to {max} characters"));
        }
        if !seen.insert(id) {
            return Err(format!("{what} {id} appears twice"));
        }
    }
    Ok(())
}

fn instant(what: &str, s: &str) -> Result<(), String> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .map(|_| ())
        .map_err(|_| format!("{what} {s:?} is not an RFC 3339 time"))
}

fn date(what: &str, s: &str) -> Result<(), String> {
    time::Date::parse(s, time::macros::format_description!("[year]-[month]-[day]"))
        .map(|_| ())
        .map_err(|_| format!("{what} {s:?} is not a date (YYYY-MM-DD)"))
}

/// Whether `s` is a picture on the portal's own media route: the only source a card's image may
/// have. It must have the route's exact shape, `/media/<binding>/<id>` with at most `?size=<size>`,
/// so nothing encoded, no dot segment (`..`, `%2e`) and no other query or fragment can steer a
/// display's request anywhere else on the portal. `ui/src/view.tsx` `mediaPath` is the same rule.
pub fn is_media_path(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("/media/") else {
        return false;
    };
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (rest, None),
    };
    let size_ok = |v: &str| {
        !v.is_empty()
            && v.len() <= 32
            && v.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    };
    path.split_once('/').is_some_and(|(binding, id)| {
        crate::capability::provider::is_binding_id(binding)
            && crate::pack::integration::media_id_ok(id)
    }) && query.is_none_or(|q| q.strip_prefix("size=").is_some_and(size_ok))
}

/// Whether `s` is the clip of the picture at `picture` on the portal (D52):
/// `/media/<binding>/<id>/clip` for the same binding and id, with nothing after.
pub fn is_clip_path_of(s: &str, picture: &str) -> bool {
    let bare = picture.split('?').next().unwrap_or(picture);
    is_media_path(bare) && s.strip_suffix("/clip").is_some_and(|base| base == bare)
}

fn portal_path(what: &str, s: &str) -> Result<(), String> {
    // Browsers drop tabs and line breaks from addresses, so "/<tab>/elsewhere.example" would turn
    // into "//elsewhere.example": control characters and whitespace are refused, as are encoded
    // slashes and backslashes.
    let lower = s.to_ascii_lowercase();
    if s.starts_with('/')
        && !s.starts_with("//")
        && !s.contains(['\\', ':'])
        && !s.contains(|c: char| c.is_control() || c.is_whitespace())
        && !lower.contains("%2f")
        && !lower.contains("%5c")
        // Browsers resolve "..", "%2e%2e", ".%2e" and the like as dot segments, also just before
        // a query or fragment: none of them, so a path can't climb out of where it points.
        && !lower.contains("%2e")
        && !s
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .split('/')
            .any(|seg| seg == "." || seg == "..")
        && s.len() <= 500
    {
        Ok(())
    } else {
        Err(format!(
            "{what} must be a path on the portal (starting with /), not {s:?}"
        ))
    }
}

// --- the shapes ---------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Weather {
    pub location: String,
    pub unit: TemperatureUnit,
    pub current: CurrentWeather,
    #[serde(default)]
    pub forecast: Vec<ForecastDay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TemperatureUnit {
    C,
    F,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    Clear,
    PartlyCloudy,
    Cloudy,
    Fog,
    Rain,
    Showers,
    Thunderstorm,
    Snow,
    Sleet,
    Wind,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentWeather {
    pub condition: Condition,
    pub temperature: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feels_like: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub humidity: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastDay {
    pub day: String,
    pub condition: Condition,
    pub high: f64,
    pub low: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precipitation_chance: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lights {
    #[serde(default)]
    pub lights: Vec<Light>,
    #[serde(default)]
    pub scenes: Vec<Scene>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Light {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    pub on: bool,
    /// 0 to 100, for dimmable lights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brightness: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensors {
    #[serde(default)]
    pub sensors: Vec<Sensor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorKind {
    Temperature,
    Humidity,
    Power,
    Energy,
    Battery,
    Co2,
    Illuminance,
    Motion,
    Occupancy,
    Contact,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sensor {
    pub id: String,
    pub name: String,
    pub kind: SensorKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    /// A number, true/false or text.
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presence {
    #[serde(default)]
    pub people: Vec<PersonPresence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresenceState {
    Home,
    Away,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersonPresence {
    /// The person's id on this install, when the provider's person is mapped to one.
    pub person: String,
    pub name: String,
    pub state: PresenceState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tasks {
    #[serde(default)]
    pub lists: Vec<TaskList>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskList {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<Task>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// How it repeats (`once`, `daily`, `weekdays`, `weekly: tue, fri`). Den Dash's own chores
    /// only ([`crate::chores`]), as are `by`, `turns`, `streak` and `coins`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeats: Option<String>,
    /// The time of day it is due by (`HH:MM`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// For a chore with turns: the order, and whose the next few due days are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<TaskTurns>,
    /// The assignee's streak: their days of it done in a row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streak: Option<u32>,
    /// What it earns its assignee when done, for an adult to approve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coins: Option<TaskCoins>,
}

/// What a chore earns when done: a whole amount of a ledger unit (`pack-id/unit-id`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCoins {
    pub amount: i64,
    pub unit: String,
}

/// A chore's turns: the people in order, and the next due days with whose turn each is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskTurns {
    pub order: Vec<String>,
    #[serde(default)]
    pub next: Vec<TaskTurn>,
}

/// One due day of a chore with turns, and whose turn it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskTurn {
    /// `YYYY-MM-DD`.
    pub day: String,
    pub person: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timers {
    #[serde(default)]
    pub timers: Vec<Timer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimerState {
    Running,
    Paused,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    pub id: String,
    pub name: String,
    pub state: TimerState,
    pub duration_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_seconds: Option<u64>,
}

/// Voice satellites (D46): each one's state, as its provider reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Voice {
    #[serde(default)]
    pub satellites: Vec<Satellite>,
    /// The notify services its provider can send a line to (D66: Home Assistant's `notify.<name>`,
    /// by name), for Settings -> Updates' notify target. Read only through
    /// `Integrations::notify_services`, and never serialized: these are usually people's phones, and
    /// no agent, card or export gets them.
    #[serde(default, skip_serializing)]
    pub notify: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Satellite {
    pub id: String,
    pub name: String,
    pub state: SatelliteState,
}

/// What a satellite is doing. `Unavailable`: its provider can't say (the device is off, or
/// gone).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SatelliteState {
    Idle,
    Listening,
    Processing,
    Responding,
    Unavailable,
}

impl SatelliteState {
    pub fn id(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Listening => "listening",
            Self::Processing => "processing",
            Self::Responding => "responding",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calendar {
    #[serde(default)]
    pub calendars: Vec<CalendarInfo>,
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub calendar: String,
    pub title: String,
    /// A time, or a date for an all-day event.
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Photos {
    #[serde(default)]
    pub albums: Vec<Album>,
    #[serde(default)]
    pub photos: Vec<Photo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Album {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Photo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_at: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Where the portal serves the image; `None` until a photo integration serves images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A moving clip (D52): the photo is its still (the service's thumbnail), and the clip itself
    /// plays from the portal ([`Clip::url`]) on a show that lets clips play.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<Clip>,
}

/// A photo that is a short moving clip (D52).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    /// How long it runs, in whole seconds (at most [`MAX_CLIP_SECONDS`]).
    pub seconds: u32,
    /// Where the portal streams it; `None` until the host gives it one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// The longest clip shown: longer ones are left out (D52).
pub const MAX_CLIP_SECONDS: u32 = 180;
/// The largest clip shown, its long side and short side in pixels (1080p): larger ones are left
/// out (D52).
pub const MAX_CLIP_LONG_SIDE: u32 = 1920;
/// See [`MAX_CLIP_LONG_SIDE`].
pub const MAX_CLIP_SHORT_SIDE: u32 = 1080;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaPlayer {
    #[serde(default)]
    pub players: Vec<Player>,
    /// What can be played (D47): the provider's library of playlists, albums, artists and
    /// stations, favourites first. Empty when the provider has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub library: Vec<LibraryItem>,
}

/// The most library items a provider may give.
pub const MAX_LIBRARY: usize = 200;

/// One thing in a media provider's library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryItem {
    /// The provider's own id for it (Music Assistant's URI), which playing it names.
    pub id: String,
    pub name: String,
    pub kind: LibraryKind,
    /// The artist (an album) or owner (a playlist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// A picture on the portal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art_url: Option<String>,
}

/// Schemes that name a location rather than a media catalog: an item id with one of these is an
/// address something would fetch, so it is never an item to play.
const LOCATION_SCHEMES: [&str; 12] = [
    "http", "https", "file", "ftp", "ftps", "rtsp", "rtmp", "ws", "wss", "smb", "nfs", "data",
];

/// Whether `s` is an item id a media provider plays from its own catalog, never an address to
/// fetch: `<catalog>://<kind>/<id>`. The catalog is lowercase letters, digits and `_`, optionally
/// with `--` and an instance of letters in either case, digits and `_` (`library`, `spotify`,
/// `spotify--a1b2`, `spotify--ZPx9Qk2A`, `radiobrowser`), and not a
/// location scheme (`http`, `file`, ...); the kind is track, album, artist, playlist or radio; the
/// id is not empty and has no `@`, whitespace or control character. Music Assistant's item URIs
/// have this shape; a URL never does.
pub fn is_item_id(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let part = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    // A provider's instance is its own id, which Music Assistant may write in either case
    // (`spotify--ZPx9Qk2A`); the provider's name stays lowercase, so no location scheme, in any
    // case, gets through as a name.
    let instance =
        |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    // The provider's name, before any `--`, is never a location scheme: `http--x://` names no
    // catalog, and a fetcher that stopped at the `--` would read it as a web address.
    let (name, inst) = match scheme.split_once("--") {
        Some((name, inst)) => (name, Some(inst)),
        None => (scheme, None),
    };
    let scheme_ok = part(name) && inst.is_none_or(instance) && !LOCATION_SCHEMES.contains(&name);
    let Some((kind, id)) = rest.split_once('/') else {
        return false;
    };
    scheme_ok
        && s.len() <= MAX_ITEM_ID
        && matches!(kind, "track" | "album" | "artist" | "playlist" | "radio")
        && !id.is_empty()
        && !id.contains(|c: char| c == '@' || c.is_whitespace() || c.is_control())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    Playlist,
    Album,
    Artist,
    Radio,
    Track,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerState {
    Playing,
    Paused,
    Idle,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub state: PlayerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<u8>,
    /// The player it plays along with (D57: a group led by that player), and that player's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_to_name: Option<String>,
}

/// Status lists: what machines, services, agents and jobs are doing. Read-only. Items belong to a
/// group (a cluster, the hardware, the agents, the running jobs), and a card shows one group or
/// all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    #[serde(default)]
    pub groups: Vec<StatusGroup>,
    #[serde(default)]
    pub items: Vec<StatusItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusGroup {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusState {
    Ok,
    Warning,
    Failing,
    Running,
    Idle,
    /// Not reachable: a machine that is down, an agent that stopped reporting.
    Offline,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusItem {
    pub id: String,
    pub name: String,
    /// The id of the group it belongs to.
    pub group: String,
    pub state: StatusState,
    /// One line on what it is doing or what is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When it entered this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// For a running job, how far along it is, 0 to 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
}

/// An assistant (D18): who it is. The conversation itself is not capability data: it streams on its
/// own route, and nothing of it is kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assistant {
    /// What people call it (a setting: the name and persona are not core).
    pub name: String,
    /// One line on what it can help with, for the card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greeting: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_search_s_items_are_read_from_the_host_s_answer_one_level_down() {
        let item = json!({ "id": "spotify://album/1", "name": "Sample", "kind": "album" });
        // As the host answers a waiting action.
        let f = Found::from_search(json!({ "sent": 1, "result": { "items": [item.clone()] } }))
            .unwrap();
        assert_eq!(f.items.len(), 1);
        assert_eq!(f.items[0].id, "spotify://album/1");
        // The reply alone, with no envelope, isn't the executor's shape; nor is anything else.
        for bad in [
            json!({ "items": [item] }),
            json!({ "sent": 1 }),
            json!({ "sent": 1, "result": { "items": "none" } }),
            json!([]),
            json!(null),
        ] {
            assert!(Found::from_search(bad.clone()).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_search_s_answer_is_checked_like_data() {
        let ok = json!({ "items": [{ "id": "spotify://album/1", "name": "Sample", "kind": "album", "by": "Band" }] });
        assert_eq!(
            checked_result("media_player.search", ok.clone()).unwrap(),
            ok
        );
        for bad in [
            json!({ "items": [{ "id": "spotify://track/1", "name": "x", "kind": "podcast" }] }),
            json!({ "items": [{ "id": "no-scheme", "name": "x", "kind": "track" }] }),
            json!({ "items": [{ "id": "a://track/1", "name": "x", "kind": "track", "extra": 1 }] }),
            json!({ "items": [{ "id": "a://track/1", "name": "", "kind": "track" }] }),
            json!({ "items": [{ "id": "a://track/1", "name": "x", "kind": "track" }, { "id": "a://track/1", "name": "y", "kind": "track" }] }),
            json!({ "anything": "else" }),
        ] {
            assert!(
                checked_result("media_player.search", bad.clone()).is_err(),
                "{bad}"
            );
        }
        // Ids are catalog items, as play_item takes them: up to 500 long, never an address.
        let long = format!("filesystem_local--ab12://track/{}", "a".repeat(450));
        let r = checked_result(
            "media_player.search",
            json!({ "items": [{ "id": long, "name": "x", "kind": "track" }] }),
        );
        assert!(r.is_ok(), "{r:?}");
        // The library takes the same long ids: one can't make the whole media data invalid.
        let lib = json!({ "library": [{ "id": long, "name": "Deep file", "kind": "track" }] });
        assert!(Data::parse(Capability::MediaPlayer, lib).is_ok());
        let too_long = format!("library://track/{}", "a".repeat(MAX_ITEM_ID));
        let lib = json!({ "library": [{ "id": too_long, "name": "x", "kind": "track" }] });
        assert!(Data::parse(Capability::MediaPlayer, lib).is_err());
        for addr in [
            "http://192.0.2.1/x.mp3",
            "file:///etc/passwd",
            "spotify://podcast/1",
        ] {
            let v = json!({ "items": [{ "id": addr, "name": "x", "kind": "track" }] });
            assert!(checked_result("media_player.search", v).is_err(), "{addr}");
        }
        let eleven: Vec<_> = (0..11)
            .map(|n| json!({ "id": format!("a://track/{n}"), "name": "x", "kind": "track" }))
            .collect();
        assert!(checked_result("media_player.search", json!({ "items": eleven })).is_err());
        // An action with no result shape can't return one.
        assert!(checked_result("media_player.play", json!({})).is_err());
        // D57: a player plays along with another player of the list, never itself or one not there.
        let two = |joined: &str| {
            json!({ "players": [
                { "id": "a", "name": "A", "state": "playing" },
                { "id": "b", "name": "B", "state": "playing", "joined_to": joined, "joined_to_name": "A" },
            ] })
        };
        assert!(Data::parse(Capability::MediaPlayer, two("a")).is_ok());
        for bad in ["b", "c"] {
            let e = Data::parse(Capability::MediaPlayer, two(bad)).unwrap_err();
            assert!(e.contains("joined to no other player"), "{bad}: {e}");
        }
    }

    fn bad(cap: Capability, v: serde_json::Value, needle: &str) {
        let e = Data::parse(cap, v).expect_err("must be refused");
        assert!(e.contains(needle), "{e}");
    }

    #[test]
    fn an_item_id_names_a_catalog_item_never_an_address() {
        for ok in [
            "library://playlist/2",
            "spotify://track/abc",
            "spotify--a1b2://album/x",
            // A provider instance in mixed case, as Music Assistant writes Spotify's.
            "spotify--ZPx9Qk2A://playlist/4kQeXq7Rb2Tn8Vw1Ly3Pzd",
            "filesystem_local--ab12://track/Music/A/b.flac",
            "radiobrowser://radio/123",
        ] {
            assert!(is_item_id(ok), "{ok}");
        }
        for no in [
            "http://192.0.2.1/x.mp3",
            "https://media.example/a.mp3",
            "file:///etc/passwd",
            "ftp://media.example/track/a",
            "rtsp://192.0.2.1/track/a",
            "spotify://track/x@host",
            "library://podcast/1",
            "library://playlist/",
            "Library://playlist/1",
            "spotify://track/a b",
            "spotify--://track/a",
            // The provider's name stays lowercase, so a location scheme can't pass in any case.
            "FILE://track/a",
            "Http--x://track/a",
            // Nor a location scheme as the provider's name, with an instance after it.
            "http--x://track/a",
            "file--abc://track/a",
            "data--a1://track/a",
            "spotify--ZP-x9://track/a",
            "spotify--ZP.x9://track/a",
            "data://track/a",
            "playlist/2",
        ] {
            assert!(!is_item_id(no), "{no}");
        }
    }

    #[test]
    fn a_provider_must_match_the_shape() {
        bad(
            Capability::Weather,
            json!({ "location": "Home", "unit": "c", "current": { "condition": "sunny", "temperature": 3 } }),
            "unknown variant",
        );
        bad(
            Capability::Lights,
            json!({ "lights": [{ "id": "a", "name": "A", "on": true, "colour": "red" }] }),
            "unknown field",
        );
        bad(
            Capability::Lights,
            json!({ "lights": [{ "id": "a", "name": "A", "on": true, "brightness": 140 }] }),
            "above 100",
        );
        bad(
            Capability::Tasks,
            json!({ "lists": [{ "id": "l", "name": "L", "items": [{ "id": "1", "text": "x" }, { "id": "1", "text": "y" }] }] }),
            "appears twice",
        );
        bad(
            Capability::Calendar,
            json!({ "calendars": [{ "id": "c", "name": "C" }], "events": [{ "id": "e", "calendar": "c", "title": "T", "start": "tomorrow", "end": "later" }] }),
            "RFC 3339",
        );
        bad(
            Capability::Calendar,
            json!({ "calendars": [], "events": [{ "id": "e", "calendar": "x", "title": "T", "start": "2026-12-04", "end": "2026-12-05", "all_day": true }] }),
            "unknown calendar",
        );
        bad(
            Capability::Photos,
            json!({ "photos": [{ "id": "p", "width": 1, "height": 1, "url": "https://example.com/p.jpg" }] }),
            "path on the portal",
        );
        bad(
            Capability::MediaPlayer,
            json!({ "players": [{ "id": "p", "name": "P", "state": "idle", "art_url": "//example.com/a.png" }] }),
            "path on the portal",
        );
        // Browsers drop tabs and line breaks, which would turn these into another host's address.
        for sneaky in [
            "/\t/x.example/a.png",
            "/\n/x.example/a.png",
            "/\r/x.example/a.png",
            "/ /x.example/a.png",
            "/%2F/x.example/a.png",
            "/%5cx.example/a.png",
            // Dot segments, as browsers resolve them: they would climb out to any portal path.
            "/media/%2e%2e/api/v0/people",
            "/media/.%2e/settings",
            "/media/%2E./x",
            "/media/..?x=1",
            "/media/..#x",
            "/media/a/.%2E",
            "/media/a/..",
            "/media/./a",
            "/media/%2e/a",
        ] {
            bad(
                Capability::Photos,
                json!({ "photos": [{ "id": "p", "width": 1, "height": 1, "url": sneaky }] }),
                "path on the portal",
            );
        }
        assert!(
            Data::parse(
                Capability::Photos,
                json!({ "photos": [{ "id": "p", "width": 1, "height": 1, "url": "/media/photos/p1.jpg" }] })
            )
            .is_ok()
        );
        bad(
            Capability::MediaPlayer,
            json!({ "library": [{ "id": "a://1", "name": "A", "kind": "playlist" }, { "id": "a://1", "name": "B", "kind": "album" }] }),
            "appears twice",
        );
        bad(
            Capability::MediaPlayer,
            json!({ "library": [{ "id": "a://1", "name": "A", "kind": "podcast" }] }),
            "unknown variant",
        );
        assert!(
            Data::parse(
                Capability::MediaPlayer,
                json!({ "library": [{ "id": "library://playlist/1", "name": "Sunday morning", "kind": "playlist", "by": "Someone" }] })
            )
            .is_ok()
        );
        bad(
            Capability::Timers,
            json!({ "timers": [{ "id": "t", "name": "Pasta", "state": "running", "duration_seconds": 600 }] }),
            "ends_at",
        );
        bad(
            Capability::Voice,
            json!({ "satellites": [{ "id": "s", "name": "A", "state": "idle" }, { "id": "s", "name": "B", "state": "idle" }] }),
            "appears twice",
        );
        bad(
            Capability::Voice,
            json!({ "satellites": [{ "id": "s", "name": "A", "state": "shouting" }] }),
            "unknown variant",
        );
        assert!(
            Data::parse(
                Capability::Voice,
                json!({ "satellites": [{ "id": "assist_satellite.kitchen", "name": "Kitchen", "state": "listening" }] })
            )
            .is_ok()
        );
        bad(
            Capability::Sensors,
            json!({ "sensors": [{ "id": "s", "name": "S", "kind": "power", "value": [1] }] }),
            "a value is",
        );
        let group = json!([{ "id": "machines", "name": "Machines" }]);
        bad(
            Capability::Status,
            json!({ "groups": group, "items": [{ "id": "a", "name": "A", "group": "jobs", "state": "ok" }] }),
            "unknown group",
        );
        bad(
            Capability::Status,
            json!({ "groups": group, "items": [{ "id": "a", "name": "A", "group": "machines", "state": "on fire" }] }),
            "unknown variant",
        );
        bad(
            Capability::Status,
            json!({ "groups": group, "items": [{ "id": "a", "name": "A", "group": "machines", "state": "running", "progress": 140 }] }),
            "progress above 100",
        );
        bad(
            Capability::Status,
            json!({ "groups": group, "items": [{ "id": "a", "name": "A", "group": "machines", "state": "ok", "since": "lately" }] }),
            "RFC 3339",
        );
        assert!(
            Data::parse(
                Capability::Status,
                json!({ "groups": group, "items": [{ "id": "a", "name": "A", "group": "machines", "state": "running",
                        "detail": "training run 3 of 5", "since": "2026-12-04T03:00:00Z", "progress": 60 },
                      { "id": "b", "name": "B", "group": "machines", "state": "offline" }] })
            )
            .is_ok()
        );
    }

    #[test]
    fn checked_data_keeps_its_shape_for_templates() {
        let v = json!({ "calendars": [{ "id": "family", "name": "Family" }],
                        "events": [{ "id": "e1", "calendar": "family", "title": "Swimming", "start": "2026-12-04T16:00:00Z", "end": "2026-12-04T17:00:00Z" }] });
        let d = Data::parse(Capability::Calendar, v).unwrap();
        let out = serde_json::to_value(&d).unwrap();
        assert_eq!(out["events"][0]["title"], "Swimming");
        assert_eq!(out["events"][0]["all_day"], false);
    }
}
