//! Display templates (D36): a pack can ship a whole display, ready to start from: a "day board",
//! a "picture frame". A template is a display without the parts only an install knows (its id,
//! name and place). An admin starts a new display from one on the displays settings page.
//!
//! ```toml
//! # den-pack.toml
//! [[displays]]
//! id = "day-board"
//! name = "Day board"
//! description = "The family's day, sliding into a picture show when nobody is looking."
//! template = "displays/day-board.toml"
//! ```
//!
//! The template file has a display's other fields: `purpose`, `home_scene`, `safe_mode` (and
//! `while_locked`, D59),
//! `profile`, `audience`, `scenes` and, optionally, scene `rules` (D34). Its cards may be any
//! pack's: a card whose pack isn't installed shows as not available.

use crate::fixture::{self, Audience, CardKinds, Profile, Scene, SceneRule};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// A manifest's `[[displays]]` entry.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    /// The template file, relative to the pack's root.
    pub template: String,
}

/// A display template's file.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayTemplate {
    pub purpose: String,
    pub home_scene: String,
    pub safe_mode: bool,
    /// What its locked screens may do (D59); a template sets the default for displays started
    /// from it: nothing until the PIN unless it says so.
    #[serde(default)]
    pub while_locked: fixture::WhileLocked,
    pub profile: Profile,
    pub audience: Audience,
    pub scenes: Vec<Scene>,
    #[serde(default)]
    pub rules: Vec<SceneRule>,
    /// Where a chat card goes when **New display** (or a display's row) asks for the assistant: in
    /// place of this card of this scene. A template without one gets no chat card that way.
    #[serde(default)]
    pub assistant: Option<AssistantSlot>,
}

/// A template's place for a chat card: the card it takes the place of (D18, D36).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantSlot {
    pub scene: String,
    pub card: String,
}

impl DisplayTemplate {
    /// Parse and check a template: everything a display needs except where it is. List cards
    /// can't be in a template, since the lists are the install's.
    pub fn parse(text: &str) -> Result<Self, String> {
        let t: DisplayTemplate = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let mut errs = Vec::new();
        fixture::check_display(
            &t.display("template", "Template", ""),
            None,
            &HashSet::new(),
            CardKinds::AnyPackCard,
            &mut errs,
        );
        if let Some(slot) = &t.assistant
            && !t
                .scenes
                .iter()
                .any(|s| s.id == slot.scene && s.cards.iter().any(|c| c.id == slot.card))
        {
            errs.push(format!(
                "assistant: no card {} in a scene {}",
                slot.card, slot.scene
            ));
        }
        if errs.is_empty() {
            Ok(t)
        } else {
            Err(errs.join("; "))
        }
    }

    /// The display this template makes, with an install's id, name and place.
    pub fn display(&self, id: &str, name: &str, place: &str) -> fixture::Display {
        fixture::Display {
            id: id.into(),
            name: name.into(),
            place: place.into(),
            purpose: self.purpose.clone(),
            home_scene: self.home_scene.clone(),
            safe_mode: self.safe_mode,
            while_locked: self.while_locked,
            show_birthdays: None,
            show_rewards: None,
            show_notes: None,
            profile: self.profile.clone(),
            audience: self.audience.clone(),
            scenes: self.scenes.clone(),
            rules: self.rules.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
purpose = "A test board."
home_scene = "board"
safe_mode = true
profile = { width = 1920, height = 860, orientation = "landscape", input = "touch" }
audience = { see = ["adult", "child", "guest"], act = ["adult", "child"] }

[[scenes]]
id = "board"
name = "Board"
grid = { columns = 12, rows = 6 }
cards = [{ id = "clock", kind = "clock", x = 0, y = 0, w = 4, h = 3 }]

[[scenes]]
id = "pictures"
name = "Pictures"
grid = { columns = 1, rows = 1 }
cards = [{ id = "photo", kind = "first-party/photo", x = 0, y = 0, w = 1, h = 1 }]

[[rules]]
when = "idle_seconds >= 300"
show = "pictures"
"#;

    #[test]
    fn a_template_is_a_display_without_its_place() {
        let t = DisplayTemplate::parse(GOOD).unwrap();
        let d = t.display("hall", "Hall", "hallway");
        assert_eq!((d.id.as_str(), d.place.as_str()), ("hall", "hallway"));
        assert_eq!(d.rules[0].back, fixture::Back::Touch);
    }

    #[test]
    fn a_bad_template_is_refused() {
        for (from, to, needle) in [
            ("show = \"pictures\"", "show = \"nowhere\"", "unknown scene"),
            ("home_scene = \"board\"", "home_scene = \"x\"", "home scene"),
            (
                "kind = \"first-party/photo\"",
                "kind = \"../photo\"",
                "card id",
            ),
            (
                "idle_seconds >= 300",
                "secrets.token != 'x'",
                "unknown name",
            ),
            ("w = 4, h = 3", "w = 40, h = 3", "outside the grid"),
            (
                "{ id = \"clock\", kind = \"clock\", x = 0, y = 0, w = 4, h = 3 }",
                "{ id = \"l\", kind = \"list\", x = 0, y = 0, w = 4, h = 3, settings = { list = \"chores\" } }",
                "unknown list",
            ),
        ] {
            let err = DisplayTemplate::parse(&GOOD.replacen(from, to, 1)).unwrap_err();
            assert!(err.contains(needle), "{to}: {err}");
        }
    }
}
