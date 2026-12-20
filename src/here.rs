//! What a display's own place means for its cards. A wall panel in the kitchen should play on the
//! kitchen's speaker and show the kitchen's lights first, without the admin naming them, and the
//! admin can narrow what a display offers with card settings. Before a card on the media player,
//! lights, calendar or presence capability is rendered, its data is arranged here:
//!
//! - **media_player:** `settings.players` (a list of player ids or names, names in any case) keeps
//!   only those players; empty or missing keeps every one. The player named by `settings.player`
//!   always stays. `default_player` is added: the id of the player the card starts on, which is
//!   `settings.player` when that player is listed, else the first player whose name has the
//!   place's name in it as a word ("Kitchen speaker" for the Kitchen), else the first whose `area`
//!   is the place (by its name or id, in any case), else the first player.
//! - **lights:** `settings.lights` (a list of light ids) keeps only those lights, in that order.
//!   Empty or missing: every light, the place's own first (a light whose `area` is the place, by its
//!   name or id, in any case), then the rest by area, lights without an area last. Scenes of the
//!   place come first too.
//! - **presence:** `settings.people` (a list of person ids) keeps only those people, in the
//!   provider's order. Empty or missing: everyone the provider lists (on Home Assistant, that can
//!   include a login that isn't a person, such as an assistant's, always "not known").
//! - **calendar:** `settings.calendars` (a list of calendar ids, set on Settings → Displays for the
//!   agenda, week and month cards) keeps only those calendars and their events; empty or missing
//!   keeps every one. `skip_calendar` / `skip_calendars` still leave theirs out afterwards (the
//!   agenda's template, and crate::today for the week and month). The household's birthdays are
//!   added after this, so they always show where they would.
//!
//! Only the order and the set of entries change, and only the one field above is added: a template
//! that doesn't know about it still renders.

use crate::capability::Capability;
use serde_json::Value;

/// A display's place: its id and the name the household gave it.
#[derive(Debug, Clone)]
pub struct Place {
    pub id: String,
    pub name: String,
}

impl Place {
    /// Whether an area (a provider's area name, or an id like the sample's) is this place.
    pub fn is_area(&self, area: &str) -> bool {
        let a = area.trim().to_lowercase();
        !a.is_empty() && (a == self.name.trim().to_lowercase() || a == self.id.to_lowercase())
    }
}

/// Whether `name` has `place` in it as a whole word or words, in any case: "Kitchen speaker" and
/// "The kitchen" name the Kitchen, "Kitchenette" doesn't. A word is a run of letters and digits.
pub fn names_place(name: &str, place: &str) -> bool {
    let hay = name.to_lowercase();
    let needle = place.trim().to_lowercase();
    if needle.is_empty() {
        return false;
    }
    hay.match_indices(&needle).any(|(i, m)| {
        let before = hay[..i].chars().next_back();
        let after = hay[i + m.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Arrange a capability card's data (`{ "<capability id>": ..., "source": ... }`) for the display's
/// place and the card's settings, as the module says. Other capabilities are left as they are.
pub fn arrange(cap: Capability, data: &mut Value, settings: &Value, place: Option<&Place>) {
    let Some(d) = data.get_mut(cap.id()) else {
        return;
    };
    match cap {
        Capability::MediaPlayer => players(d, settings, place),
        Capability::Lights => lights(d, settings, place),
        Capability::Calendar => calendars(d, settings),
        Capability::Presence => people(d, settings),
        _ => {}
    }
}

/// A setting that is a list of text: its non-empty entries. Anything else: none.
fn list_setting(settings: &Value, key: &str) -> Vec<String> {
    settings
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn players(d: &mut Value, settings: &Value, place: Option<&Place>) {
    let chosen = settings
        .get("player")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let Some(list) = d.get_mut("players").and_then(Value::as_array_mut) else {
        return;
    };
    let offered = list_setting(settings, "players");
    if !offered.is_empty() {
        let lower: Vec<String> = offered.iter().map(|s| s.to_lowercase()).collect();
        list.retain(|p| {
            let (id, name) = (text(p, "id"), text(p, "name"));
            Some(id) == chosen
                || offered.iter().any(|o| o == id)
                || lower.contains(&name.to_lowercase())
        });
    }
    let by_setting = chosen.and_then(|c| list.iter().find(|p| text(p, "id") == c));
    let by_name =
        || place.and_then(|pl| list.iter().find(|p| names_place(text(p, "name"), &pl.name)));
    let by_area = || place.and_then(|pl| list.iter().find(|p| pl.is_area(text(p, "area"))));
    let pick = by_setting
        .or_else(by_name)
        .or_else(by_area)
        .or(list.first())
        .map(|p| text(p, "id").to_string())
        .filter(|id| !id.is_empty());
    if let (Some(id), Some(o)) = (pick, d.as_object_mut()) {
        o.insert("default_player".into(), id.into());
    }
}

fn lights(d: &mut Value, settings: &Value, place: Option<&Place>) {
    let picked = list_setting(settings, "lights");
    if let Some(list) = d.get_mut("lights").and_then(Value::as_array_mut) {
        if picked.is_empty() {
            // The place's own, then by area (in any case), then those without one; as the provider
            // listed them within each.
            list.sort_by_cached_key(|l| {
                let area = text(l, "area");
                let rank = match place {
                    Some(p) if p.is_area(area) => 0,
                    _ if !area.trim().is_empty() => 1,
                    _ => 2,
                };
                (rank, area.to_lowercase())
            });
        } else {
            let mut kept = Vec::new();
            for id in &picked {
                if let Some(i) = list.iter().position(|l| text(l, "id") == id) {
                    kept.push(list.remove(i));
                }
            }
            *list = kept;
        }
    }
    if let (Some(p), Some(scenes)) = (place, d.get_mut("scenes").and_then(Value::as_array_mut)) {
        scenes.sort_by_key(|s| !p.is_area(text(s, "area")));
    }
}

/// Only the calendars `settings.calendars` names, and their events; none named: every one.
fn calendars(d: &mut Value, settings: &Value) {
    let shown = list_setting(settings, "calendars");
    if shown.is_empty() {
        return;
    }
    let keep = |v: &Value, key: &str| shown.iter().any(|c| c == text(v, key));
    if let Some(list) = d.get_mut("calendars").and_then(Value::as_array_mut) {
        list.retain(|c| keep(c, "id"));
    }
    if let Some(list) = d.get_mut("events").and_then(Value::as_array_mut) {
        list.retain(|e| keep(e, "calendar"));
    }
}

/// Only the people `settings.people` names (by person id); none named: everyone.
fn people(d: &mut Value, settings: &Value) {
    let shown = list_setting(settings, "people");
    if shown.is_empty() {
        return;
    }
    if let Some(list) = d.get_mut("people").and_then(Value::as_array_mut) {
        list.retain(|p| shown.iter().any(|s| s == text(p, "person")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kitchen() -> Place {
        Place {
            id: "kitchen".into(),
            name: "Kitchen".into(),
        }
    }

    fn speakers() -> Value {
        json!({ "media_player": { "players": [
            { "id": "laptop", "name": "Study laptop", "state": "idle" },
            { "id": "tv", "name": "Living room TV", "state": "off", "area": "living-room" },
            { "id": "group", "name": "Downstairs", "state": "idle" },
            { "id": "ks", "name": "Kitchen Speaker", "state": "idle" },
        ] } })
    }

    fn default_player(settings: Value, place: Option<&Place>) -> Value {
        let mut d = speakers();
        arrange(Capability::MediaPlayer, &mut d, &settings, place);
        d["media_player"]["default_player"].clone()
    }

    fn ids(d: &Value, cap: &str, key: &str) -> Vec<String> {
        d[cap][key]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_place_is_named_as_a_word_in_any_case() {
        assert!(names_place("Kitchen speaker", "Kitchen"));
        assert!(names_place("kitchen", "Kitchen"));
        assert!(names_place("The KITCHEN panel", "kitchen"));
        assert!(names_place("Speaker (kitchen)", "Kitchen"));
        assert!(names_place("Living room TV", "Living room"));
        assert!(!names_place("Kitchenette", "Kitchen"));
        assert!(!names_place("Backkitchen", "Kitchen"));
        assert!(!names_place("Kitchen", ""));
        assert!(!names_place("Living TV", "Living room"));
        // Not ASCII: never a panic, and matched the same way.
        assert!(names_place("Küche Lautsprecher", "küche"));
        assert!(!names_place("Küchenradio", "Küche"));
        assert!(names_place("İ Kitchen", "kitchen"));
        assert!(!names_place("ß", "ss"));
    }

    #[test]
    fn the_card_s_player_setting_comes_first() {
        assert_eq!(
            default_player(json!({ "player": "tv" }), Some(&kitchen())),
            "tv"
        );
        // A player the setting names that isn't there: the rule goes on to the place.
        assert_eq!(
            default_player(json!({ "player": "garage" }), Some(&kitchen())),
            "ks"
        );
    }

    #[test]
    fn then_the_player_named_for_the_place() {
        assert_eq!(default_player(json!({}), Some(&kitchen())), "ks");
    }

    #[test]
    fn then_the_player_in_the_place_s_area() {
        let living = Place {
            id: "living-room".into(),
            name: "Lounge".into(),
        };
        assert_eq!(default_player(json!({}), Some(&living)), "tv");
        let by_name = Place {
            id: "lr".into(),
            name: "LIVING-ROOM".into(),
        };
        assert_eq!(default_player(json!({}), Some(&by_name)), "tv");
    }

    #[test]
    fn else_the_first_player() {
        let garage = Place {
            id: "garage".into(),
            name: "Garage".into(),
        };
        assert_eq!(default_player(json!({}), Some(&garage)), "laptop");
        assert_eq!(default_player(json!({}), None), "laptop");
        let mut none = json!({ "media_player": { "players": [] } });
        arrange(Capability::MediaPlayer, &mut none, &json!({}), None);
        assert!(none["media_player"].get("default_player").is_none());
    }

    #[test]
    fn the_players_setting_limits_what_is_offered() {
        let mut d = speakers();
        arrange(
            Capability::MediaPlayer,
            &mut d,
            &json!({ "players": ["ks", "living room tv", 7, ""] }),
            Some(&kitchen()),
        );
        assert_eq!(ids(&d, "media_player", "players"), ["tv", "ks"]);
        assert_eq!(d["media_player"]["default_player"], "ks");
        // The card's own player always stays; empty means every player.
        let mut d = speakers();
        arrange(
            Capability::MediaPlayer,
            &mut d,
            &json!({ "players": ["ks"], "player": "laptop" }),
            None,
        );
        assert_eq!(ids(&d, "media_player", "players"), ["laptop", "ks"]);
        assert_eq!(d["media_player"]["default_player"], "laptop");
        let mut d = speakers();
        arrange(
            Capability::MediaPlayer,
            &mut d,
            &json!({ "players": [] }),
            None,
        );
        assert_eq!(ids(&d, "media_player", "players").len(), 4);
        // Not a list: ignored.
        let mut d = speakers();
        arrange(
            Capability::MediaPlayer,
            &mut d,
            &json!({ "players": "ks" }),
            None,
        );
        assert_eq!(ids(&d, "media_player", "players").len(), 4);
    }

    fn house_lights() -> Value {
        json!({ "lights": {
            "lights": [
                { "id": "light.flood", "name": "Driveway floodlight", "on": true },
                { "id": "light.sofa", "name": "Sofa lamp", "on": false, "area": "Living room" },
                { "id": "light.hall", "name": "Hall", "on": false, "area": "Hallway" },
                { "id": "light.ceiling", "name": "Ceiling", "on": true, "brightness": 80, "area": "Kitchen" },
                { "id": "light.counter", "name": "Counter", "on": false, "area": "kitchen" },
            ],
            "scenes": [
                { "id": "scene.movie", "name": "Movie", "area": "Living room" },
                { "id": "scene.off", "name": "All off" },
                { "id": "scene.dinner", "name": "Dinner", "area": "Kitchen" },
            ],
        } })
    }

    #[test]
    fn the_place_s_lights_come_first_then_by_area() {
        let mut d = house_lights();
        arrange(Capability::Lights, &mut d, &json!({}), Some(&kitchen()));
        assert_eq!(
            ids(&d, "lights", "lights"),
            [
                "light.ceiling",
                "light.counter",
                "light.hall",
                "light.sofa",
                "light.flood"
            ]
        );
        assert_eq!(
            ids(&d, "lights", "scenes"),
            ["scene.dinner", "scene.movie", "scene.off"]
        );
        // No place: by area, those without one last.
        let mut d = house_lights();
        arrange(Capability::Lights, &mut d, &json!({}), None);
        assert_eq!(
            ids(&d, "lights", "lights"),
            [
                "light.hall",
                "light.ceiling",
                "light.counter",
                "light.sofa",
                "light.flood"
            ]
        );
    }

    #[test]
    fn the_lights_setting_picks_the_lights_in_its_order() {
        let mut d = house_lights();
        arrange(
            Capability::Lights,
            &mut d,
            &json!({ "lights": ["light.sofa", "light.gone", "light.ceiling", "light.sofa"] }),
            Some(&kitchen()),
        );
        assert_eq!(ids(&d, "lights", "lights"), ["light.sofa", "light.ceiling"]);
    }

    fn family_calendar() -> Value {
        json!({ "calendar": {
            "calendars": [
                { "id": "family", "name": "Family" },
                { "id": "school", "name": "School" },
                { "id": "dinners", "name": "Dinners" },
            ],
            "events": [
                { "id": "e1", "calendar": "school", "title": "Swim" },
                { "id": "e2", "calendar": "family", "title": "Visit" },
                { "id": "e3", "calendar": "dinners", "title": "Soup" },
                { "id": "e4", "calendar": "family", "title": "Bikes" },
            ],
        } })
    }

    #[test]
    fn the_calendars_setting_keeps_only_those_calendars_and_their_events() {
        let mut d = family_calendar();
        arrange(
            Capability::Calendar,
            &mut d,
            &json!({ "calendars": ["family", "dinners", "gone", 3, ""] }),
            Some(&kitchen()),
        );
        assert_eq!(ids(&d, "calendar", "calendars"), ["family", "dinners"]);
        assert_eq!(ids(&d, "calendar", "events"), ["e2", "e3", "e4"]);
        // Empty, missing or not a list: every calendar.
        for settings in [
            json!({ "calendars": [] }),
            json!({}),
            json!({ "calendars": "school" }),
        ] {
            let mut d = family_calendar();
            arrange(Capability::Calendar, &mut d, &settings, None);
            assert_eq!(d, family_calendar(), "{settings}");
        }
        // Not ASCII: compared as it is, never a panic.
        let mut d = family_calendar();
        arrange(
            Capability::Calendar,
            &mut d,
            &json!({ "calendars": ["küche-★"] }),
            None,
        );
        assert!(ids(&d, "calendar", "events").is_empty());
    }

    #[test]
    fn the_people_setting_keeps_only_those_people_in_the_provider_s_order() {
        let house = || {
            json!({ "presence": { "people": [
                { "person": "ada", "name": "Ada", "state": "home" },
                { "person": "assistant", "name": "Assistant", "state": "unknown" },
                { "person": "rowan", "name": "Rowan", "state": "away" },
            ] }, "source": {} })
        };
        let people = |d: &Value| -> Vec<String> {
            d["presence"]["people"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["person"].as_str().unwrap().to_string())
                .collect()
        };
        let mut d = house();
        arrange(
            Capability::Presence,
            &mut d,
            &json!({ "people": ["rowan", "gone", "ada", " "] }),
            Some(&kitchen()),
        );
        assert_eq!(people(&d), ["ada", "rowan"]);
        // None named, or not a list: everyone.
        for settings in [
            json!({}),
            json!({ "people": [] }),
            json!({ "people": "ada" }),
        ] {
            let mut d = house();
            arrange(Capability::Presence, &mut d, &settings, None);
            assert_eq!(people(&d), ["ada", "assistant", "rowan"]);
        }
        let mut d = json!({ "presence": { "people": null } });
        arrange(
            Capability::Presence,
            &mut d,
            &json!({ "people": ["ada"] }),
            None,
        );
        assert_eq!(d, json!({ "presence": { "people": null } }));
    }

    #[test]
    fn other_capabilities_and_odd_data_are_left_alone() {
        let mut d = json!({ "weather": { "x": 1 } });
        arrange(Capability::Weather, &mut d, &json!({}), Some(&kitchen()));
        assert_eq!(d, json!({ "weather": { "x": 1 } }));
        let mut d = json!({ "lights": null, "source": {} });
        arrange(
            Capability::Lights,
            &mut d,
            &json!({ "lights": ["a"] }),
            None,
        );
        let mut d = json!({ "media_player": { "players": "no" } });
        arrange(Capability::MediaPlayer, &mut d, &json!({}), None);
        assert_eq!(d, json!({ "media_player": { "players": "no" } }));
    }
}
