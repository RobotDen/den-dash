//! A this-day picture show (D52): a photo card with `show = "this-day"` shows the photos taken on
//! today's date in earlier years, large, each with how many years ago and its caption, and the
//! day's first calendar event as one line. With no such photos it is the plain picture show.
//!
//! Before the card is rendered, its photos data (`{ "photos": ..., "source": ... }`) gets:
//!
//! - `photos.this_day`: the photos of the album "on-this-day" that the portal can serve (`url`),
//!   each with `years_ago` (1 or more, from `taken_at` in the household's time zone). Left out
//!   when there are none, so `has(photos.this_day)` says whether to show them. Fewer than
//!   [`ENOUGH`] are followed by other photos the portal can serve, without `years_ago`, up to that
//!   many, so one memory isn't the only picture all day; which others changes every hour.
//! - `photos.first_event`: the day's first calendar event that hasn't ended, from the default
//!   calendar binding, as `{ title, start, all_day }`; left out when there is none, or when the
//!   display's audience may not see that calendar (D37): nothing of it is read then.

use serde_json::{Value, json};

/// The album the photo providers put on-this-day photos in (the Immich component's
/// `ON_THIS_DAY`).
pub const ALBUM: &str = "on-this-day";

/// The fewest pictures a this-day show goes round, while the source has that many.
pub const ENOUGH: usize = 12;

/// Whether a photo card lets clips play (D52): a picture show or a this-day show whose display
/// shows clips (`clips = true`, set by "Show clips here" on Settings → Displays).
pub fn clips_wanted(settings: &Value) -> bool {
    matches!(
        settings.get("show").and_then(Value::as_str),
        Some("slideshow" | "this-day")
    ) && settings.get("clips").and_then(Value::as_bool) == Some(true)
}

/// Whether a display has a photo card that plays clips (see [`clips_wanted`]) from `binding`: the
/// binding its settings name, or the default photos binding where they name none. The clip stream
/// (`crate::media::clip`) serves a paired screen only then, so a display with Show clips here off
/// never streams one, even given a clip's id.
pub fn display_plays_clips_of(
    store: &crate::store::Store,
    reg: &crate::pack::Registry,
    display: &crate::store::DisplayView,
    binding: &crate::capability::Binding,
) -> Result<bool, crate::store::StoreError> {
    use crate::capability::Capability;
    let mut default: Option<Option<String>> = None;
    for card in display.scenes.iter().flat_map(|s| &s.layout.cards) {
        let photos = reg.card(&card.kind).is_some_and(|c| {
            matches!(
                c.entry.data,
                crate::pack::DataSource::Capability(Capability::Photos)
            )
        });
        if !photos || !clips_wanted(&card.settings) {
            continue;
        }
        let reads = match card.settings.get("binding").and_then(Value::as_str) {
            Some(id) => Some(id.to_string()),
            None => {
                if default.is_none() {
                    default = Some(store.default_binding(Capability::Photos)?.map(|b| b.id));
                }
                default.clone().flatten()
            }
        };
        if reads.as_deref() == Some(binding.id.as_str()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A photo card's data with its clips (D52) left out where they don't play: a clip's still isn't a
/// photo to show. Where they play, they stay, still and clip.
pub fn keep_clips(data: &mut Value, settings: &Value) {
    if clips_wanted(settings) {
        return;
    }
    if let Some(list) = data
        .get_mut("photos")
        .and_then(|p| p.get_mut("photos"))
        .and_then(Value::as_array_mut)
    {
        list.retain(|p| p.get("clip").is_none_or(Value::is_null));
    }
}

/// Whether a card's settings ask for the this-day show. A card narrowed to one album (`album`)
/// shows that album, as the admin chose: no this-day photos are picked out for it.
pub fn wanted(settings: &Value) -> bool {
    settings.get("show").and_then(Value::as_str) == Some("this-day")
        && settings
            .get("album")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
}

/// Add `this_day` to a photos card's data, as the module says.
pub fn add_photos(data: &mut Value, tz: &jiff::tz::TimeZone, now: jiff::Timestamp) {
    let local = now.to_zoned(tz.clone());
    let today = local.date();
    let Some(p) = data.get_mut("photos").filter(|p| p.is_object()) else {
        return;
    };
    let mut list: Vec<Value> = p
        .get("photos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|ph| ph.get("album").and_then(Value::as_str) == Some(ALBUM))
        .filter(|ph| ph.get("url").and_then(Value::as_str).is_some())
        .filter_map(|ph| {
            let years = years_ago(ph.get("taken_at")?.as_str()?, tz, today)?;
            let mut ph = ph.clone();
            ph["years_ago"] = years.into();
            Some(ph)
        })
        .collect();
    if !list.is_empty() {
        let missing = ENOUGH.saturating_sub(list.len());
        let others: Vec<Value> = p
            .get("photos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|ph| ph.get("album").and_then(Value::as_str) != Some(ALBUM))
            .filter(|ph| ph.get("url").and_then(Value::as_str).is_some())
            // The same photo may be in an album too.
            .filter(|ph| !list.iter().any(|l| l.get("id") == ph.get("id")))
            .cloned()
            .collect();
        if !others.is_empty() {
            let hour = today.day_of_year() as usize * 24 + local.hour() as usize;
            let start = hour * ENOUGH % others.len();
            let take = missing.min(others.len());
            list.extend(others.iter().cycle().skip(start).take(take).cloned());
        }
        p["this_day"] = Value::Array(list);
    }
}

/// The calendar choice a display made for its calendar cards (Settings → Displays → Calendars,
/// D60): the `binding` and `calendars` settings of its first agenda, week or month card, so the
/// day's first event comes from what the display shows. None made: `{}` (the default calendar,
/// every calendar).
pub fn calendar_choice(d: &crate::store::DisplayView) -> Value {
    let card = d
        .scenes
        .iter()
        .flat_map(|s| s.layout.cards.iter())
        .find(|c| {
            matches!(
                c.kind.strip_prefix("basic-cards/").unwrap_or(&c.kind),
                "agenda" | "week" | "month"
            )
        });
    let mut out = serde_json::Map::new();
    if let Some(c) = card {
        for key in ["binding", "calendars"] {
            if let Some(v) = c.settings.get(key) {
                out.insert(key.into(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// How many whole years before `today` a photo taken at `taken` (RFC 3339, or a date) was taken:
/// `None` when it doesn't parse or is this year or later.
pub fn years_ago(taken: &str, tz: &jiff::tz::TimeZone, today: jiff::civil::Date) -> Option<i64> {
    let date = match taken.parse::<jiff::Timestamp>() {
        Ok(t) => t.to_zoned(tz.clone()).date(),
        Err(_) => taken.get(..10)?.parse::<jiff::civil::Date>().ok()?,
    };
    let years = i64::from(today.year()) - i64::from(date.year());
    (years >= 1).then_some(years)
}

/// The day's first event that hasn't ended, from annotated calendar data (`crate::today`): the
/// earliest start among events marked `today` and not `ended`. All-day events (a date for a
/// start) come first, as a calendar lists them.
pub fn first_event(calendar: &Value) -> Option<Value> {
    let events = calendar.get("events")?.as_array()?;
    events
        .iter()
        .filter(|e| e.get("today").and_then(Value::as_bool) == Some(true))
        .filter(|e| e.get("ended").and_then(Value::as_bool) != Some(true))
        .filter_map(|e| {
            let start = e.get("start")?.as_str()?;
            let title = e.get("title").and_then(Value::as_str).unwrap_or("").trim();
            (!title.is_empty()).then_some((start, title))
        })
        .min_by_key(|(start, _)| {
            let all_day = start.len() == 10;
            // A date sorts before any time that day; times by their instant.
            (
                !all_day,
                start
                    .parse::<jiff::Timestamp>()
                    .map(|t| t.as_second())
                    // A start that doesn't parse sorts last, never ahead of a real one.
                    .unwrap_or(i64::MAX),
            )
        })
        .map(|(start, title)| json!({ "title": title, "start": start, "all_day": start.len() == 10 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc() -> jiff::tz::TimeZone {
        jiff::tz::TimeZone::UTC
    }

    #[test]
    fn years_ago_counts_whole_years_in_the_household_zone() {
        let today: jiff::civil::Date = "2026-12-20".parse().unwrap();
        assert_eq!(years_ago("2019-12-20T10:00:00Z", &utc(), today), Some(7));
        assert_eq!(years_ago("2025-12-20", &utc(), today), Some(1));
        assert_eq!(years_ago("2026-12-20T08:00:00Z", &utc(), today), None);
        assert_eq!(years_ago("not a time", &utc(), today), None);
        // Late on the 19th in UTC is the 20th in Tokyo.
        let tokyo = jiff::tz::TimeZone::get("Asia/Tokyo").unwrap();
        assert_eq!(years_ago("2020-12-19T20:00:00Z", &tokyo, today), Some(6));
    }

    #[test]
    fn only_served_on_this_day_photos_are_kept() {
        let now: jiff::Timestamp = "2026-12-20T12:00:00Z".parse().unwrap();
        let mut d = json!({ "photos": { "photos": [
            { "id": "a", "album": "on-this-day", "url": "/media/x/a", "taken_at": "2021-12-20T09:00:00Z" },
            { "id": "b", "album": "on-this-day", "taken_at": "2021-12-20T09:00:00Z" },
            { "id": "c", "album": "garden", "url": "/media/x/c", "taken_at": "2021-12-20T09:00:00Z" },
        ] } });
        add_photos(&mut d, &utc(), now);
        let kept = d["photos"]["this_day"].as_array().unwrap();
        // The memory first, then another photo, which doesn't say how long ago it was.
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0]["id"], "a");
        assert_eq!(kept[0]["years_ago"], 5);
        assert_eq!(kept[1]["id"], "c");
        assert!(kept[1].get("years_ago").is_none());

        let mut none = json!({ "photos": { "photos": [
            { "id": "c", "album": "garden", "url": "/media/x/c", "taken_at": "2021-12-20T09:00:00Z" },
        ] } });
        add_photos(&mut none, &utc(), now);
        assert!(none["photos"].get("this_day").is_none());
        // No photo source: nothing to add to, and no panic.
        let mut null = json!({ "photos": null });
        add_photos(&mut null, &utc(), now);
        assert!(null["photos"].is_null());
    }

    #[test]
    fn a_few_memories_are_followed_by_other_photos_up_to_enough() {
        let now: jiff::Timestamp = "2026-12-20T12:00:00Z".parse().unwrap();
        let with = |memories: usize, others: usize| {
            let mut all: Vec<Value> = (0..memories)
                .map(|i| json!({ "id": format!("m{i}"), "album": ALBUM, "url": format!("/media/x/m{i}"), "taken_at": "2021-12-20T09:00:00Z" }))
                .collect();
            all.extend((0..others).map(
                |i| json!({ "id": format!("o{i}"), "album": "garden", "url": format!("/media/x/o{i}") }),
            ));
            let mut d = json!({ "photos": { "photos": all } });
            add_photos(&mut d, &utc(), now);
            d["photos"]["this_day"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        let ids = with(2, 50);
        assert_eq!(ids.len(), ENOUGH);
        assert_eq!(&ids[..2], ["m0", "m1"]);
        let distinct: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(distinct.len(), ENOUGH);
        // Fewer others than asked for: each once. Enough memories: only those.
        assert_eq!(with(1, 3).len(), 4);
        assert_eq!(with(ENOUGH + 3, 50).len(), ENOUGH + 3);
    }

    #[test]
    fn the_first_event_is_the_earliest_not_ended_today() {
        let cal = json!({ "events": [
            { "title": "Dentist", "start": "2026-12-20T15:00:00Z", "today": true },
            { "title": "Breakfast", "start": "2026-12-20T07:00:00Z", "today": true, "ended": true },
            { "title": "Market", "start": "2026-12-20T10:00:00+01:00", "today": true },
            { "title": "Tomorrow's", "start": "2026-12-21T08:00:00Z", "tomorrow": true },
        ] });
        let e = first_event(&cal).unwrap();
        assert_eq!(e["title"], "Market");
        assert_eq!(e["all_day"], false);
        let all_day = json!({ "events": [
            { "title": "Dentist", "start": "2026-12-20T15:00:00Z", "today": true },
            { "title": "Holiday", "start": "2026-12-20", "today": true },
        ] });
        assert_eq!(first_event(&all_day).unwrap()["title"], "Holiday");
        let odd = json!({ "events": [
            { "title": "Odd", "start": "2026-12-20T25:99", "today": true },
            { "title": "Dentist", "start": "2026-12-20T15:00:00Z", "today": true },
        ] });
        assert_eq!(first_event(&odd).unwrap()["title"], "Dentist");
        assert!(first_event(&json!({ "events": [] })).is_none());
        assert!(first_event(&Value::Null).is_none());
    }

    #[test]
    fn clips_stay_only_on_a_show_that_lets_them_play() {
        let data = || {
            json!({ "photos": { "photos": [
                { "id": "p1", "url": "/media/x/p1" },
                { "id": "c1", "url": "/media/x/c1", "clip": { "seconds": 9, "url": "/media/x/c1/clip" } },
            ] } })
        };
        let ids = |d: &Value| -> Vec<String> {
            d["photos"]["photos"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_string())
                .collect()
        };
        for (settings, both) in [
            (json!({ "show": "slideshow", "clips": true }), true),
            (json!({ "show": "this-day", "clips": true }), true),
            (json!({ "show": "slideshow" }), false),
            (json!({ "show": "slideshow", "clips": "yes" }), false),
            (json!({ "clips": true }), false),
            (json!({}), false),
        ] {
            let mut d = data();
            keep_clips(&mut d, &settings);
            let want: Vec<&str> = if both { vec!["p1", "c1"] } else { vec!["p1"] };
            assert_eq!(ids(&d), want, "{settings}");
        }
        // No photo source: nothing to do, and no panic.
        let mut none = json!({ "photos": null });
        keep_clips(&mut none, &json!({}));
    }
}
