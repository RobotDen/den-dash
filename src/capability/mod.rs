//! Typed capabilities (D14): what a card asks for, and what an integration provides.
//!
//! A card asks for "a calendar", not for one vendor's calendar. An integration says which
//! capabilities it provides. An admin binds the two with a binding ([`Binding`], stored as data),
//! naming the provider and its settings. The data a provider returns is checked against the
//! capability's typed shape before any card sees it, so every calendar card works with every
//! calendar provider.
//!
//! This is also the seam for what comes later: a robot's sensors, or a fleet, become one more
//! provider of the same typed capabilities, bound the same way, with no change to the core or the
//! cards.
//!
//! Each capability also lists its **actions** (turn a light on, tick off a task). Milestone 1
//! step 2 turns each into a named intent; the sensitivity defaults here follow D44.

pub mod model;
pub mod provider;

use serde::Serialize;

pub use model::Data;
pub use provider::{Binding, Provider, Providers};

/// The capabilities milestone 1 defines. Cameras, notifications, jobs and the assistant come
/// later.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Weather,
    Lights,
    Sensors,
    Presence,
    Tasks,
    Timers,
    Calendar,
    Photos,
    MediaPlayer,
    /// Read-only status lists: machines, services, agents and running jobs, each with a state.
    Status,
    /// A conversational assistant (D18): message in, reply streamed out, actions proposed through
    /// the agent surface.
    Assistant,
    /// Voice satellites (D46): what each is doing (idle, listening, processing, responding). A
    /// display's ear is one of them.
    Voice,
}

/// The version of the capability interfaces, bumped when a shape changes incompatibly.
pub const INTERFACE_VERSION: u32 = 0;

impl Capability {
    pub const ALL: [Capability; 12] = [
        Capability::Weather,
        Capability::Lights,
        Capability::Sensors,
        Capability::Presence,
        Capability::Tasks,
        Capability::Timers,
        Capability::Calendar,
        Capability::Photos,
        Capability::MediaPlayer,
        Capability::Status,
        Capability::Assistant,
        Capability::Voice,
    ];

    /// The id used in manifests, bindings and templates (a card's template reads it as a root).
    pub fn id(self) -> &'static str {
        match self {
            Capability::Weather => "weather",
            Capability::Lights => "lights",
            Capability::Sensors => "sensors",
            Capability::Presence => "presence",
            Capability::Tasks => "tasks",
            Capability::Timers => "timers",
            Capability::Calendar => "calendar",
            Capability::Photos => "photos",
            Capability::MediaPlayer => "media_player",
            Capability::Status => "status",
            Capability::Assistant => "assistant",
            Capability::Voice => "voice",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }

    /// A short name for people.
    pub fn label(self) -> &'static str {
        match self {
            Capability::Weather => "Weather",
            Capability::Lights => "Lights and scenes",
            Capability::Sensors => "Sensors",
            Capability::Presence => "Presence",
            Capability::Tasks => "Tasks and lists",
            Capability::Timers => "Timers",
            Capability::Calendar => "Calendar",
            Capability::Photos => "Photos",
            Capability::MediaPlayer => "Media player",
            Capability::Status => "Status lists",
            Capability::Assistant => "Assistant",
            Capability::Voice => "Voice satellites",
        }
    }

    /// The actions a card may ask a provider of this capability to take.
    pub fn actions(self) -> &'static [Action] {
        match self {
            Capability::Lights => LIGHT_ACTIONS,
            Capability::Tasks => TASK_ACTIONS,
            Capability::Timers => TIMER_ACTIONS,
            Capability::MediaPlayer => MEDIA_ACTIONS,
            Capability::Assistant => ASSISTANT_ACTIONS,
            Capability::Photos => PHOTO_ACTIONS,
            Capability::Calendar => CALENDAR_ACTIONS,
            Capability::Voice => VOICE_ACTIONS,
            // Read-only in this milestone. Locks, doors and alarms are not sensors: they come as
            // their own capability, sensitive by default (D44).
            Capability::Weather
            | Capability::Sensors
            | Capability::Presence
            | Capability::Status => &[],
        }
    }
}

// Say something on a satellite. Only a clean-up sprint does, with its fixed phrases (D54): nobody
// can ask for it (it isn't among `intent::all`).
const VOICE_ACTIONS: &[Action] = &[Action::new(
    "announce",
    &[("satellite", "id"), ("message", "text")],
    false,
)];

const LIGHT_ACTIONS: &[Action] = &[
    Action::new("turn_on", &[("light", "id")], false),
    Action::new("turn_off", &[("light", "id")], false),
    Action::new(
        "set_brightness",
        &[("light", "id"), ("brightness", "0-100")],
        false,
    ),
    Action::new("activate_scene", &[("scene", "id")], false),
];

const TASK_ACTIONS: &[Action] = &[
    // An optional due: a day, or a time (in the household's zone when it carries no offset).
    Action::new(
        "add_item",
        &[("list", "id"), ("text", "text"), ("due", "when?")],
        false,
    ),
    Action::new("complete_item", &[("list", "id"), ("item", "id")], false),
    // Undo a completion: the item is open again.
    Action::new("reopen_item", &[("list", "id"), ("item", "id")], false),
    // Deletions are sensitive by default (D44).
    Action::new("remove_item", &[("list", "id"), ("item", "id")], true),
];

const TIMER_ACTIONS: &[Action] = &[
    Action::new("start", &[("name", "text"), ("seconds", "number")], false),
    Action::new("pause", &[("timer", "id")], false),
    // A paused timer runs on with what it had left.
    Action::new("resume", &[("timer", "id")], false),
    Action::new("cancel", &[("timer", "id")], false),
];

// Asking the assistant is everyday; what the assistant then does goes through its own grants, and
// sensitive actions wait for an adult (D18, D44).
const ASSISTANT_ACTIONS: &[Action] = &[Action::new("ask", &[("message", "text")], false)];

// "Never show this picture again": Den Dash keeps the list (nothing changes in the photo
// service), so a card leaves it out. Without `photo`, the picture the asking display shows now.
// Add an event to the calendar the household picked for new events (Settings): a day (all day) or
// a time, in the household's zone unless it carries an offset. Den Dash fills `calendar` (that
// calendar; an agent can't aim elsewhere) and `end` when it's left out (the next day, or an hour on).
const CALENDAR_ACTIONS: &[Action] = &[
    Action::new(
        "add_event",
        &[
            ("title", "text"),
            ("start", "when"),
            ("end", "when?"),
            ("calendar", "id?"),
        ],
        false,
    ),
    // Remove an event from that same calendar, by its id as read shows it (Home Assistant 2026.5
    // and later name events by uid). Sensitive: an adult confirms it. Den Dash fills `calendar`
    // and `uid` from the event's id.
    Action::new(
        "remove_event",
        &[("event", "id"), ("calendar", "id?"), ("uid", "id?")],
        true,
    ),
];

const PHOTO_ACTIONS: &[Action] = &[Action::new("hide", &[("photo", "id?")], false)];

const MEDIA_ACTIONS: &[Action] = &[
    Action::new("play", &[("player", "id")], false),
    Action::new("pause", &[("player", "id")], false),
    Action::new("next", &[("player", "id")], false),
    Action::new("previous", &[("player", "id")], false),
    Action::new(
        "set_volume",
        &[("player", "id"), ("volume", "0-100")],
        false,
    ),
    // What to play: up to ten items, each an id `play_item` plays (D47). It changes nothing.
    Action::new("search", &[("query", "text"), ("kind", "text?")], false),
    // D47: play an item from the provider's library (or a search) on a player, in place of what
    // it was playing.
    // The item is an item id (`<catalog>://<kind>/<id>`), never a URL: see model::is_item_id.
    Action::new("play_item", &[("player", "id"), ("item", "item")], false),
    // D57: a player plays along with another (`leader`), and stops. Everyday, as playing is.
    Action::new("join", &[("player", "id"), ("leader", "id")], false),
    Action::new("leave", &[("player", "id")], false),
];

impl std::fmt::Display for Capability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

/// An action a capability offers. Step 2 makes each a named intent `<capability>.<name>`.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Action {
    pub name: &'static str,
    /// (parameter, what it takes)
    pub params: &'static [(&'static str, &'static str)],
    /// Whether the intent is sensitive by default (D44): proposed until an adult confirms.
    pub sensitive: bool,
}

impl Action {
    const fn new(
        name: &'static str,
        params: &'static [(&'static str, &'static str)],
        sensitive: bool,
    ) -> Self {
        Self {
            name,
            params,
            sensitive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_are_template_roots() {
        for c in Capability::ALL {
            assert_eq!(Capability::from_id(c.id()), Some(c));
            assert!(
                crate::pack::view::ROOTS.contains(&c.id()),
                "{c} must be readable from a template"
            );
            let json = serde_json::to_string(&c).unwrap();
            assert_eq!(json, format!("\"{}\"", c.id()));
        }
        assert_eq!(Capability::from_id("camera"), None);
    }

    #[test]
    fn deletions_are_sensitive_and_the_rest_follow_d44() {
        for c in Capability::ALL {
            for a in c.actions() {
                assert_eq!(a.sensitive, a.name.starts_with("remove"), "{c}.{}", a.name);
            }
        }
    }
}
