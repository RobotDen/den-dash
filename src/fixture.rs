//! Fixture format v0 (`den-dash/fixture@0`): an installation described as data.
//!
//! The sample household and sample lab ship in this format (`fixtures/`), and the setup page or
//! `--fixture` loads one into a fresh database. The rules `validate` checks are the ones
//! `fixtures/README.md` documents, so a fixture the core accepts is one the fixture tests accept.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const FORMAT_V0: &str = "den-dash/fixture@0";

/// The card kinds format v0 knows: the first-party cards in `basic-cards`, the ledger pack's
/// balances (D16) and the lab pack's cards (D20). Packs bring more in a later format.
pub const CARD_KINDS: &[&str] = &[
    "clock",
    "list",
    "status",
    "date",
    "agenda",
    "weather",
    "tasks",
    "groceries",
    "dinner",
    "countdown",
    "timers",
    "now-playing",
    "photo",
    "chat",
    "notes",
    "sketch",
    "sprint",
    "practice",
    // The ledger pack's balances card (D16) and rewards card (D50).
    "ledger/balances",
    "ledger/rewards",
    // The lab pack's cards (D20).
    "lab/kubernetes",
    "lab/proxmox",
    "lab/gpus",
    "lab/jobs",
    "lab/alerts",
    "lab/sensors",
    "lab/cameras",
    "lab/runbook",
    "lab/experiment-log",
];

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    pub format: String,
    pub kind: InstallKind,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub places: Vec<Place>,
    #[serde(default)]
    pub people: Vec<Person>,
    #[serde(default)]
    pub displays: Vec<Display>,
    #[serde(default)]
    pub lists: Vec<List>,
    #[serde(default)]
    pub machines: Vec<Machine>,
    /// Chores Den Dash keeps (ADR 0001), read on a new install.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chores: Vec<Chore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallKind {
    Household,
    Lab,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub id: String,
    pub name: String,
}

/// An actor (D17): a person, or a service actor such as an agent or a robot.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub role: Role,
    /// Only for `role = "service"`: what kind of service actor it is.
    #[serde(default)]
    pub kind: Option<ServiceKind>,
    /// A person's birthday (D51), "MM-DD": a month and a day, no year. Not for a service actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birthday: Option<String>,
}

/// A birthday as Den Dash keeps it, "MM-DD", checked: a real day of some year (29 February too).
/// The same string back, or why not.
pub fn birthday_ok(b: &str) -> Result<&str, String> {
    let bad = || format!("a birthday is a month and a day, MM-DD (\"12-27\"), not {b:?}");
    let (m, d) = b.split_once('-').ok_or_else(bad)?;
    if m.len() != 2 || d.len() != 2 {
        return Err(bad());
    }
    let (m, d): (i8, i8) = (m.parse().map_err(|_| bad())?, d.parse().map_err(|_| bad())?);
    // 2000 was a leap year, so 29 February is a day of it.
    jiff::civil::Date::new(2000, m, d).map_err(|_| bad())?;
    Ok(b)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Adult,
    Child,
    Guest,
    Service,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Adult => "adult",
            Role::Child => "child",
            Role::Guest => "guest",
            Role::Service => "service",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServiceKind {
    Agent,
    Robot,
}

impl ServiceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ServiceKind::Agent => "agent",
            ServiceKind::Robot => "robot",
        }
    }
}

/// A display (D32): a named screen with a place, a profile, an audience and its scenes.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub place: String,
    pub purpose: String,
    pub home_scene: String,
    pub safe_mode: bool,
    /// What a screen in safe mode may do while it is locked (D59): everyday taps, or nothing
    /// until the PIN (the default).
    #[serde(default, skip_serializing_if = "WhileLocked::is_pin")]
    pub while_locked: WhileLocked,
    /// Whether its calendar cards show the household's birthdays (D62): `None` follows its
    /// audience (not when guests are in `see`, as who's home), `Some` is an adult's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_birthdays: Option<bool>,
    /// Whether its rewards card shows the household's rewards and requests (D50): `None` follows
    /// its audience (not when guests are in `see`), `Some` is an adult's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_rewards: Option<bool>,
    /// Whether its notes card shows typed notes (D53): `None` follows its audience (not when
    /// guests are in `see`), `Some` is an adult's choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_notes: Option<bool>,
    pub profile: Profile,
    pub audience: Audience,
    pub scenes: Vec<Scene>,
    /// When to move to another scene by itself, and how to come back (D34).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<SceneRule>,
}

/// A scene rule (D34), stored as data: while `when` holds, show the scene `show`; come back on a
/// touch (`back = "touch"`, the default) or when `when` no longer holds (`back = "clear"`).
/// `when` is a CEL expression (D43) over [`RULE_VARIABLES`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SceneRule {
    pub when: String,
    pub show: String,
    #[serde(default)]
    pub back: Back,
}

/// What a display in safe mode lets its locked screens do (D59; the ruling of 2026-12-06: asking,
/// reading and everyday intents need no PIN, safe mode or not).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WhileLocked {
    /// Everyday taps work, as the display; a sensitive one becomes a proposal the screen can
    /// confirm with the PIN.
    Everyday,
    /// Nothing until the PIN: a tap opens the PIN pad, and runs once it is unlocked.
    #[default]
    Pin,
}

impl WhileLocked {
    pub fn as_str(self) -> &'static str {
        match self {
            WhileLocked::Everyday => "everyday",
            WhileLocked::Pin => "pin",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "everyday" => Some(WhileLocked::Everyday),
            "pin" => Some(WhileLocked::Pin),
            _ => None,
        }
    }

    pub fn is_pin(&self) -> bool {
        *self == WhileLocked::Pin
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Back {
    #[default]
    Touch,
    Clear,
}

/// What a scene rule may read: seconds since the screen was last touched, the scene showing, and
/// the household's local time (hour 0 to 23, minute, weekday 0 = Sunday to 6).
/// `sprint` is true while a clean-up sprint runs and for a minute after, and `sprint_seconds_left` is
/// 0 when none runs (D54).
pub const RULE_VARIABLES: &[&str] = &[
    "idle_seconds",
    "scene",
    "hour",
    "minute",
    "weekday",
    "sprint",
    "sprint_seconds_left",
];
/// The most rules one display may have.
pub const MAX_RULES: usize = 16;

/// Check a display's scene rules: each `when` parses, reads only [`RULE_VARIABLES`], and each
/// `show` is one of the display's scenes.
pub fn check_rules(
    rules: &[SceneRule],
    scene_ids: &HashSet<&str>,
    where_: &str,
    errs: &mut Vec<String>,
) {
    if rules.len() > MAX_RULES {
        errs.push(format!("{where_}: at most {MAX_RULES} scene rules"));
    }
    for (i, r) in rules.iter().enumerate() {
        if let Err(e) = crate::expr::Expr::parse(&r.when, RULE_VARIABLES) {
            errs.push(format!("{where_} rule {}: when: {e}", i + 1));
        }
        if !scene_ids.contains(r.show.as_str()) {
            errs.push(format!("{where_} rule {}: unknown scene {}", i + 1, r.show));
        }
    }
}

/// A screen profile (D12).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
    pub input: Input,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    Landscape,
    Portrait,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Input {
    Touch,
    Remote,
    None,
    EPaper,
}

/// Which roles may see a display and act on it (D32, D37).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Audience {
    #[serde(default)]
    pub see: Vec<Role>,
    #[serde(default)]
    pub act: Vec<Role>,
}

/// A scene (D33): one full-screen layout, a grid with cards placed on it (D12).
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub grid: Grid,
    #[serde(default)]
    pub cards: Vec<Card>,
    /// Drawn dark and dim, whatever the theme: for a scene that shows at night, so a screen in a
    /// dark room doesn't light it up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dim: bool,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grid {
    pub columns: u32,
    pub rows: u32,
}

/// A card on a scene's grid. `x`/`y` is the top-left cell (0-based), `w`/`h` the size in cells.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub id: String,
    pub kind: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    #[serde(default = "empty_settings")]
    pub settings: serde_json::Value,
}

fn empty_settings() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub items: Vec<ListItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub id: String,
    pub hostname: String,
    pub address: String,
    pub role: String,
}

/// A chore Den Dash keeps (ADR 0001): `repeats` is `once`, `daily`, `weekdays`, `weekly` (with
/// `days`, such as `["tue", "fri"]`) or `monthly` (with `day_of_month`, a whole number from 1 to 31,
/// or `"last"`; a day past a month's end falls on its last day); `by` an optional time of day (`HH:MM`); `assignee` one of
/// the people, or `turns` two or more of them in order (not both); `coins` an optional whole amount
/// it earns when done, in `unit` (`pack-id/unit-id`, `ledger/coins` when not given). Its first day
/// is the day the install is set up.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Chore {
    pub id: String,
    pub name: String,
    pub repeats: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<String>,
    /// For a monthly chore: 1 to 31, or `"last"`. Read as any value, so a wrong one (0, 32, a
    /// fraction, other words) is refused by [`Fixture::validate`] in its own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day_of_month: Option<toml::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coins: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
}

impl Chore {
    /// Its day of the month, if it gives one: a whole number from 1 to 31, or `"last"` (in any case,
    /// with spaces around it, as [`MonthDay::parse`](crate::store::chores::MonthDay::parse) reads it).
    pub fn month_day(&self) -> Result<Option<crate::store::chores::MonthDay>, &'static str> {
        use crate::store::chores::{BAD_MONTH_DAY, MonthDay};
        match &self.day_of_month {
            None => Ok(None),
            Some(toml::Value::Integer(n)) => {
                MonthDay::from_number(*n).map(Some).ok_or(BAD_MONTH_DAY)
            }
            Some(toml::Value::String(t)) if t.trim().eq_ignore_ascii_case("last") => {
                Ok(Some(MonthDay::Last))
            }
            Some(_) => Err(BAD_MONTH_DAY),
        }
    }

    /// How it repeats, when the file's `repeats` and `day_of_month` check out.
    pub fn repeats(&self) -> Result<crate::store::chores::Repeats, &'static str> {
        crate::store::chores::Repeats::from_parts(&self.repeats, self.month_day()?)
    }
}

/// Parse a fixture and check it with [`Fixture::validate`].
pub fn parse(text: &str) -> Result<Fixture, String> {
    let fixture: Fixture = toml::from_str(text).map_err(|e| format!("not a valid fixture: {e}"))?;
    fixture.validate()?;
    Ok(fixture)
}

impl Fixture {
    /// Check the rules `fixtures/README.md` documents. Returns every problem found, joined.
    pub fn validate(&self) -> Result<(), String> {
        let mut errs: Vec<String> = Vec::new();
        if self.format != FORMAT_V0 {
            errs.push(format!("format must be \"{FORMAT_V0}\""));
        }

        let place_ids = unique_ids("place", self.places.iter().map(|p| &p.id), &mut errs);
        let person_ids = unique_ids("person", self.people.iter().map(|p| &p.id), &mut errs);
        let list_ids = unique_ids("list", self.lists.iter().map(|l| &l.id), &mut errs);
        let machine_ids = unique_ids("machine", self.machines.iter().map(|m| &m.id), &mut errs);
        unique_ids("display", self.displays.iter().map(|d| &d.id), &mut errs);

        for p in &self.people {
            if let Some(b) = &p.birthday {
                if let Err(e) = birthday_ok(b) {
                    errs.push(format!("person {}: {e}", p.id));
                }
                if p.role == Role::Service {
                    errs.push(format!("person {}: a service actor has no birthday", p.id));
                }
            }
            match (p.role, p.kind) {
                (Role::Service, None) => errs.push(format!(
                    "person {}: a service actor needs kind = \"agent\" or \"robot\"",
                    p.id
                )),
                (r, Some(_)) if r != Role::Service => {
                    errs.push(format!("person {}: only service actors have a kind", p.id))
                }
                _ => {}
            }
        }

        for d in &self.displays {
            check_display(
                d,
                Some(&place_ids),
                &list_ids,
                CardKinds::Fixture,
                &mut errs,
            );
        }

        for l in &self.lists {
            for item in &l.items {
                if item.text.trim().is_empty() {
                    errs.push(format!("list {}: an item has no text", l.id));
                }
                if let Some(p) = &item.person
                    && !person_ids.contains(p.as_str())
                {
                    errs.push(format!("list {}: unknown person {p}", l.id));
                }
                if let Some(m) = &item.machine
                    && !machine_ids.contains(m.as_str())
                {
                    errs.push(format!("list {}: unknown machine {m}", l.id));
                }
            }
        }

        unique_ids("chore", self.chores.iter().map(|c| &c.id), &mut errs);
        for c in &self.chores {
            use crate::store::chores::{MAX_NAME, Repeats, weekday};
            if !crate::pack::is_id(&c.id) {
                errs.push(format!(
                    "chore {}: an id is lower-case letters, digits and dashes",
                    c.id
                ));
            }
            let name = c.name.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME {
                errs.push(format!(
                    "chore {}: a name is 1 to {MAX_NAME} characters",
                    c.id
                ));
            }
            match c.repeats() {
                Err(e) => errs.push(format!("chore {}: {e}", c.id)),
                Ok(Repeats::Weekly) if c.days.is_empty() => {
                    errs.push(format!("chore {}: a weekly chore needs its days", c.id))
                }
                Ok(Repeats::Weekly) => {}
                Ok(_) if !c.days.is_empty() => {
                    errs.push(format!("chore {}: only a weekly chore has days", c.id))
                }
                Ok(_) => {}
            }
            for d in &c.days {
                if weekday(d).is_none() {
                    errs.push(format!(
                        "chore {}: {d:?} is not a day (mon, tue, wed, thu, fri, sat, sun)",
                        c.id
                    ));
                }
            }
            if let Some(p) = &c.assignee
                && !person_ids.contains(p.as_str())
            {
                errs.push(format!("chore {}: unknown person {p}", c.id));
            }
            if !c.turns.is_empty() {
                use crate::store::chores::MAX_TURNS;
                if c.assignee.is_some() {
                    errs.push(format!(
                        "chore {}: has an assignee or turns, not both",
                        c.id
                    ));
                }
                if c.turns.len() < 2 || c.turns.len() > MAX_TURNS {
                    errs.push(format!("chore {}: turns are 2 to {MAX_TURNS} people", c.id));
                }
                for (i, p) in c.turns.iter().enumerate() {
                    if !person_ids.contains(p.as_str()) {
                        errs.push(format!("chore {}: unknown person {p} in turns", c.id));
                    } else if c.turns[..i].contains(p) {
                        errs.push(format!("chore {}: {p} is in turns twice", c.id));
                    }
                }
            }
            match (c.coins, &c.unit) {
                (None, Some(_)) => errs.push(format!("chore {}: a unit needs coins", c.id)),
                (None, None) => {}
                (Some(amount), unit) => {
                    use crate::store::chores::{Coins, DEFAULT_UNIT, check_coins};
                    let unit = unit.clone().unwrap_or_else(|| DEFAULT_UNIT.to_string());
                    if let Err(e) = check_coins(&Coins { amount, unit }) {
                        errs.push(format!("chore {}: {e}", c.id));
                    }
                }
            }
        }

        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs.join("; "))
        }
    }
}

/// Which card kinds a display may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKinds {
    /// Format v0 fixtures: only [`CARD_KINDS`].
    Fixture,
    /// Display templates in packs (D36): any card a pack may provide, by `card-id` or
    /// `pack-id/card-id`. A card whose pack isn't installed shows as not available.
    AnyPackCard,
}

fn card_kind_ok(kind: &str) -> bool {
    let mut parts = kind.split('/');
    let ok = |p: Option<&str>| p.is_some_and(crate::pack::is_id);
    match (parts.next(), parts.next(), parts.next()) {
        (a, None, None) => ok(a),
        (a, b @ Some(_), None) => ok(a) && ok(b),
        _ => false,
    }
}

/// The settings a display's choices set on a card of each kind when it was started (the dinner
/// calendar, the groceries list, the album, the clock), or the Calendars form on Settings →
/// Displays (which calendars its calendar cards show): copied onto a card a template update adds.
const CHOICE_KEYS: &[(&str, &[&str])] = &[
    ("dinner", &["calendar"]),
    (
        "agenda",
        &["skip_calendar", "skip_calendars", "binding", "calendars"],
    ),
    ("week", &["binding", "calendars"]),
    ("month", &["binding", "calendars"]),
    ("groceries", &["list"]),
    ("countdown", &["calendar"]),
    ("photo", &["album"]),
    ("clock", &["hour_cycle"]),
    ("presence", &["people"]),
];

/// A display's scene brought up to its template's version, with every new card the template has:
/// [`merge_template_scene_leaving_out`] leaving nothing out.
pub fn merge_template_scene(current: &Scene, template: &Scene, others: &[Card]) -> Scene {
    merge_template_scene_leaving_out(current, template, others, &Default::default())
}

/// A display's scene brought up to its template's version: the template's name, grid and cards,
/// keeping what the display set (dark and dim is its own choice, kept). A card the display has (the
/// same id and kind) keeps its settings, with any key only the template has added. A new card takes
/// the display's choices from a card of the same kind elsewhere on it (`others`); a new card whose
/// id is in `leave_out` isn't added. A chat card that took a template card's place (the Assistant)
/// keeps it. Other cards of the display's go, as the template has them no more.
///
/// The layout stays the display's where it can ([`keep_layout`]): a card it has stays where it is,
/// and moves to the template's place only when a new card needs the room, or it no longer fits the
/// grid.
pub fn merge_template_scene_leaving_out(
    current: &Scene,
    template: &Scene,
    others: &[Card],
    leave_out: &std::collections::BTreeSet<String>,
) -> Scene {
    let replaced = |c: &Card| -> Option<String> {
        (c.kind == "chat")
            .then(|| c.settings["replaces"]["id"].as_str().map(str::to_string))
            .flatten()
    };
    let overlay = |base: &serde_json::Value, own: &serde_json::Value| {
        let mut out = match base {
            serde_json::Value::Object(m) => m.clone(),
            _ => Default::default(),
        };
        if let serde_json::Value::Object(m) = own {
            for (k, v) in m {
                out.insert(k.clone(), v.clone());
            }
        }
        serde_json::Value::Object(out)
    };
    let mut cards = Vec::with_capacity(template.cards.len());
    // Each card's place as the display has it, when it has the card: (x, y, w, h).
    let mut own: Vec<Option<(u32, u32, u32, u32)>> = Vec::with_capacity(template.cards.len());
    for t in &template.cards {
        if let Some(chat) = current
            .cards
            .iter()
            .find(|c| replaced(c).as_deref() == Some(t.id.as_str()))
        {
            // The Assistant's chat card stays in this card's place; it gives back the template's
            // card (with the settings the display had on it) if the Assistant is taken away.
            let mut c = chat.clone();
            (c.x, c.y, c.w, c.h) = (t.x, t.y, t.w, t.h);
            let mut gives_back = t.clone();
            gives_back.settings = overlay(&t.settings, &chat.settings["replaces"]["settings"]);
            if let Some(o) = c.settings.as_object_mut() {
                o.insert(
                    "replaces".into(),
                    serde_json::to_value(&gives_back).unwrap_or_default(),
                );
            }
            own.push(Some((chat.x, chat.y, chat.w, chat.h)));
            cards.push(c);
            continue;
        }
        let mut c = t.clone();
        match current
            .cards
            .iter()
            .find(|c| c.id == t.id && c.kind == t.kind)
        {
            Some(mine) => {
                c.settings = overlay(&t.settings, &mine.settings);
                own.push(Some((mine.x, mine.y, mine.w, mine.h)));
            }
            None if leave_out.contains(&t.id) => continue,
            None => {
                own.push(None);
                let keys = CHOICE_KEYS
                    .iter()
                    .find(|(k, _)| *k == t.kind)
                    .map(|(_, ks)| *ks)
                    .unwrap_or(&[]);
                if let Some(like) = others.iter().find(|o| o.kind == t.kind) {
                    let mut m = match &c.settings {
                        serde_json::Value::Object(m) => m.clone(),
                        _ => Default::default(),
                    };
                    for k in keys {
                        if let Some(v) = like.settings.get(*k) {
                            m.insert((*k).to_string(), v.clone());
                        }
                    }
                    c.settings = serde_json::Value::Object(m);
                }
            }
        }
        cards.push(c);
    }
    keep_layout(&mut cards, &own, template.grid);
    // A chat card gives the template's card back where the chat card is.
    for c in &mut cards {
        if c.kind == "chat"
            && let Some(r) = c
                .settings
                .get_mut("replaces")
                .and_then(|r| r.as_object_mut())
        {
            for (k, v) in [("x", c.x), ("y", c.y), ("w", c.w), ("h", c.h)] {
                r.insert(k.into(), v.into());
            }
        }
    }
    Scene {
        id: current.id.clone(),
        name: template.name.clone(),
        grid: template.grid,
        cards,
        // Dark and dim is the display's own choice (Draw dark and dim, on Settings): kept.
        dim: current.dim,
    }
}

/// Lay `cards` (in the template's places) out as the display had them where it can: each card with
/// a place of its own (`own`, by index) goes back there if it fits `grid`; then, while two cards
/// overlap, one that is in its own place goes to the template's instead (a new card always has the
/// template's). If two cards in the template's places still overlap, every card takes the
/// template's place: the template's layout, as before.
pub fn keep_layout(cards: &mut [Card], own: &[Option<(u32, u32, u32, u32)>], grid: Grid) {
    let template: Vec<(u32, u32, u32, u32)> = cards.iter().map(|c| (c.x, c.y, c.w, c.h)).collect();
    let fits = |(x, y, w, h): (u32, u32, u32, u32)| {
        w > 0 && h > 0 && x + w <= grid.columns && y + h <= grid.rows
    };
    let mut at_own: Vec<bool> = vec![false; cards.len()];
    for (i, c) in cards.iter_mut().enumerate() {
        if let Some(Some(p)) = own.get(i)
            && fits(*p)
        {
            (c.x, c.y, c.w, c.h) = *p;
            at_own[i] = true;
        }
    }
    let overlap = |a: &Card, b: &Card| {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    };
    // Each pass moves one card back to the template's place, so this ends.
    for _ in 0..=cards.len() {
        let mut clash = None;
        'find: for i in 0..cards.len() {
            for j in i + 1..cards.len() {
                if overlap(&cards[i], &cards[j]) {
                    clash = Some((i, j));
                    break 'find;
                }
            }
        }
        let Some((i, j)) = clash else {
            return;
        };
        // Move the card in its own place (the later one first: the template's order puts what
        // the template added after what was there).
        let mv = if at_own[j] {
            j
        } else if at_own[i] {
            i
        } else {
            break;
        };
        (cards[mv].x, cards[mv].y, cards[mv].w, cards[mv].h) = template[mv];
        at_own[mv] = false;
    }
    for (c, p) in cards.iter_mut().zip(&template) {
        (c.x, c.y, c.w, c.h) = *p;
    }
}

/// What adding a template's new scenes to a display would do ([`plan_template_scenes`]).
#[derive(Debug, Clone)]
pub struct TemplatePlan {
    /// Every scene id in its new order: the display's own, in their order, with each added one
    /// after the scene before it in the template (or before the template's next one).
    pub order: Vec<String>,
    /// The template's scenes the display lacks, as the template has them.
    pub added: Vec<Scene>,
    /// The display's scene rules, with the template's for the added scenes that it lacks, each before
    /// the rules it comes before in the template.
    pub rules: Vec<SceneRule>,
}

/// Plan adding a template's scenes to a display that has `have` (in order) and `rules`: only the
/// scenes it lacks, and the template's rules that show one of those. Nothing of the display's own
/// changes. Planning again after it has been done adds nothing.
pub fn plan_template_scenes(
    have: &[String],
    rules: &[SceneRule],
    template_scenes: &[Scene],
    template_rules: &[SceneRule],
) -> TemplatePlan {
    let mut order: Vec<String> = have.to_vec();
    let mut added = Vec::new();
    for (i, t) in template_scenes.iter().enumerate() {
        if order.contains(&t.id) {
            continue;
        }
        let after = template_scenes[..i]
            .iter()
            .rev()
            .find_map(|p| order.iter().position(|o| *o == p.id))
            .map(|at| at + 1);
        let before = || {
            template_scenes[i + 1..]
                .iter()
                .find_map(|n| order.iter().position(|o| *o == n.id))
        };
        let at = after.or_else(before).unwrap_or(order.len());
        order.insert(at, t.id.clone());
        added.push(t.clone());
    }
    let mut out = rules.to_vec();
    // The first rule that holds decides, so an added one goes before the rules it comes before in the
    // template (a sprint's before the picture show's), found by the scene they show: the household may
    // have changed when they do.
    for (i, r) in template_rules.iter().enumerate() {
        if added.iter().any(|s| s.id == r.show) && !out.contains(r) {
            let at = out
                .iter()
                .position(|o| template_rules[i + 1..].iter().any(|t| t.show == o.show))
                .unwrap_or(out.len());
            out.insert(at, r.clone());
        }
    }
    TemplatePlan {
        order,
        added,
        rules: out,
    }
}

/// Check one display: its profile, audience, scenes, cards and rules. `place_ids`, when given,
/// are the places it may be in; `list_ids` the lists its list cards may name.
pub fn check_display(
    d: &Display,
    place_ids: Option<&HashSet<&str>>,
    list_ids: &HashSet<&str>,
    kinds: CardKinds,
    errs: &mut Vec<String>,
) {
    if let Some(places) = place_ids
        && !places.contains(d.place.as_str())
    {
        errs.push(format!("display {}: unknown place {}", d.id, d.place));
    }
    if d.purpose.trim().is_empty() {
        errs.push(format!("display {}: purpose is empty", d.id));
    }
    let p = &d.profile;
    if p.width == 0 || p.height == 0 {
        errs.push(format!(
            "display {}: width and height must be above 0",
            d.id
        ));
    } else if matches!(p.orientation, Orientation::Landscape) != (p.width >= p.height) {
        errs.push(format!(
            "display {}: orientation does not match {}x{}",
            d.id, p.width, p.height
        ));
    }
    // Acting on a display implies seeing it (D37).
    if let Some(r) = d.audience.act.iter().find(|r| !d.audience.see.contains(r)) {
        errs.push(format!(
            "display {}: role {} may act but not see",
            d.id,
            r.as_str()
        ));
    }
    let scene_ids = unique_ids(
        &format!("scene in display {}", d.id),
        d.scenes.iter().map(|s| &s.id),
        errs,
    );
    check_rules(&d.rules, &scene_ids, &format!("display {}", d.id), errs);
    if !scene_ids.contains(d.home_scene.as_str()) {
        errs.push(format!(
            "display {}: unknown home scene {}",
            d.id, d.home_scene
        ));
    }
    for s in &d.scenes {
        let where_ = format!("display {} scene {}", d.id, s.id);
        if s.grid.columns == 0 || s.grid.rows == 0 {
            errs.push(format!(
                "{where_}: the grid needs at least one column and one row"
            ));
        }
        if s.cards.is_empty() {
            errs.push(format!("{where_}: no cards"));
        }
        unique_ids(
            &format!("card in {where_}"),
            s.cards.iter().map(|c| &c.id),
            errs,
        );
        for (i, c) in s.cards.iter().enumerate() {
            match kinds {
                CardKinds::Fixture if !CARD_KINDS.contains(&c.kind.as_str()) => errs.push(format!(
                    "{where_} card {}: kind must be one of {}",
                    c.id,
                    CARD_KINDS.join(", ")
                )),
                CardKinds::AnyPackCard if !card_kind_ok(&c.kind) => errs.push(format!(
                    "{where_} card {}: kind is a card id, or pack-id/card-id",
                    c.id
                )),
                _ => {}
            }
            if c.w == 0 || c.h == 0 {
                errs.push(format!("{where_} card {}: size must be at least 1x1", c.id));
            }
            // u64 so an absurd x + w can't overflow.
            if u64::from(c.x) + u64::from(c.w) > u64::from(s.grid.columns)
                || u64::from(c.y) + u64::from(c.h) > u64::from(s.grid.rows)
            {
                errs.push(format!("{where_} card {}: outside the grid", c.id));
            }
            for other in &s.cards[..i] {
                if overlaps(c, other) {
                    errs.push(format!("{where_}: cards {} and {} overlap", other.id, c.id));
                }
            }
            // A list card must name an existing list.
            if c.kind == "list" {
                match c.settings.get("list").and_then(|v| v.as_str()) {
                    None => errs.push(format!(
                        "{where_} card {}: a list card needs settings.list",
                        c.id
                    )),
                    Some(list) if !list_ids.contains(list) => {
                        errs.push(format!("{where_} card {}: unknown list {list}", c.id))
                    }
                    Some(_) => {}
                }
            }
        }
    }
}

/// Check a scene's cards on their grid, as a display's are checked: unique ids, a card id or
/// pack-id/card-id for a kind, at least 1x1, inside the grid, no overlap. For cards written to a
/// stored display after it was made.
pub fn check_cards(grid: &Grid, cards: &[Card]) -> Result<(), String> {
    let mut errs = Vec::new();
    unique_ids("card", cards.iter().map(|c| &c.id), &mut errs);
    for (i, c) in cards.iter().enumerate() {
        if !card_kind_ok(&c.kind) {
            errs.push(format!(
                "card {}: kind is a card id, or pack-id/card-id",
                c.id
            ));
        }
        if c.w == 0 || c.h == 0 {
            errs.push(format!("card {}: size must be at least 1x1", c.id));
        }
        if u64::from(c.x) + u64::from(c.w) > u64::from(grid.columns)
            || u64::from(c.y) + u64::from(c.h) > u64::from(grid.rows)
        {
            errs.push(format!("card {}: outside the grid", c.id));
        }
        for other in &cards[..i] {
            if overlaps(c, other) {
                errs.push(format!("cards {} and {} overlap", other.id, c.id));
            }
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

fn unique_ids<'a>(
    what: &str,
    ids: impl Iterator<Item = &'a String>,
    errs: &mut Vec<String>,
) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() {
            errs.push(format!("{what}: empty id"));
        } else if !seen.insert(id.as_str()) {
            errs.push(format!("{what}: duplicate id {id}"));
        }
    }
    seen
}

fn overlaps(a: &Card, b: &Card) -> bool {
    let (ax2, ay2) = (
        u64::from(a.x) + u64::from(a.w),
        u64::from(a.y) + u64::from(a.h),
    );
    let (bx2, by2) = (
        u64::from(b.x) + u64::from(b.w),
        u64::from(b.y) + u64::from(b.h),
    );
    u64::from(a.x) < bx2 && u64::from(b.x) < ax2 && u64::from(a.y) < by2 && u64::from(b.y) < ay2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub() -> Fixture {
        parse(crate::samples::SAMPLE_HOUSEHOLD).expect("the sample household is valid")
    }

    fn scene(id: &str) -> Scene {
        Scene {
            id: id.into(),
            name: id.into(),
            grid: Grid {
                columns: 1,
                rows: 1,
            },
            cards: vec![],
            dim: false,
        }
    }

    fn rule(when: &str, show: &str) -> SceneRule {
        SceneRule {
            when: when.into(),
            show: show.into(),
            back: Back::Touch,
        }
    }

    fn card(id: &str, kind: &str, x: u32, settings: serde_json::Value) -> Card {
        Card {
            id: id.into(),
            kind: kind.into(),
            x,
            y: 0,
            w: 1,
            h: 1,
            settings,
        }
    }

    #[test]
    fn a_new_who_s_home_card_takes_the_people_the_display_picked() {
        use serde_json::json;
        let old = Scene {
            id: "home".into(),
            name: "Home".into(),
            grid: Grid {
                columns: 1,
                rows: 1,
            },
            cards: vec![],
            dim: false,
        };
        let tpl = Scene {
            cards: vec![card("home-people", "presence", 0, json!({}))],
            ..old.clone()
        };
        let others = [card(
            "people",
            "presence",
            0,
            json!({ "people": ["ada", "pip"], "title": "Ours" }),
        )];
        let m = merge_template_scene(&old, &tpl, &others);
        assert_eq!(m.cards[0].settings, json!({ "people": ["ada", "pip"] }));
    }

    #[test]
    fn a_scene_takes_its_template_s_version_and_keeps_what_the_display_set() {
        use serde_json::json;
        // A night scene from before the template made it dark and added what's next.
        let old = Scene {
            id: "night".into(),
            name: "Night".into(),
            grid: Grid {
                columns: 2,
                rows: 1,
            },
            cards: vec![
                card("night-clock", "clock", 0, json!({ "hour_cycle": "12h" })),
                card("old-note", "text", 1, json!({})),
            ],
            dim: false,
        };
        let tpl = Scene {
            id: "night".into(),
            name: "Night".into(),
            grid: Grid {
                columns: 3,
                rows: 1,
            },
            cards: vec![
                card(
                    "night-clock",
                    "clock",
                    0,
                    json!({ "hour_cycle": "24h", "show_date": true }),
                ),
                card("night-next", "agenda", 1, json!({ "max_items": 2 })),
                card("night-timers", "timers", 2, json!({})),
            ],
            dim: true,
        };
        // The display's board skips the dinner calendar in its agenda (a New display choice).
        let others = [card(
            "agenda",
            "agenda",
            0,
            json!({ "max_items": 4, "skip_calendar": "dinners" }),
        )];
        let m = merge_template_scene(&old, &tpl, &others);
        // Dark and dim stays the display's own choice.
        assert!(!m.dim);
        assert_eq!(m.grid.columns, 3);
        let ids: Vec<&str> = m.cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["night-clock", "night-next", "night-timers"]);
        // The display's own clock setting stays; the template's new key comes in.
        assert_eq!(
            m.cards[0].settings,
            json!({ "hour_cycle": "12h", "show_date": true })
        );
        // A new agenda takes the display's choice, not its other settings.
        assert_eq!(
            m.cards[1].settings,
            json!({ "max_items": 2, "skip_calendar": "dinners" })
        );

        // Already the template's version: merging changes nothing.
        let again = merge_template_scene(&m, &tpl, &others);
        assert_eq!(
            serde_json::to_value(&again).unwrap(),
            serde_json::to_value(&m).unwrap()
        );

        // The Assistant's chat card keeps its own place while nothing needs the room.
        let board = Scene {
            id: "board".into(),
            name: "Board".into(),
            grid: Grid {
                columns: 3,
                rows: 1,
            },
            cards: vec![card(
                "assistant",
                "chat",
                2,
                json!({ "binding": "hermes", "replaces": card("photo", "photo", 2, json!({ "album": "garden" })) }),
            )],
            dim: false,
        };
        let tpl_board = Scene {
            cards: vec![card("photo", "photo", 1, json!({ "show": "slideshow" }))],
            ..board.clone()
        };
        let m = merge_template_scene(&board, &tpl_board, &[]);
        assert_eq!(m.cards.len(), 1);
        assert_eq!(m.cards[0].kind, "chat");
        assert_eq!(m.cards[0].x, 2);
        assert_eq!(m.cards[0].settings["binding"], "hermes");
        assert_eq!(m.cards[0].settings["replaces"]["x"], 2);
        assert_eq!(
            m.cards[0].settings["replaces"]["settings"],
            json!({ "show": "slideshow", "album": "garden" })
        );
        // A new card that needs its room: then it takes the photo's place in the template.
        let tpl_board = Scene {
            cards: vec![
                card("photo", "photo", 1, json!({ "show": "slideshow" })),
                card("clock", "clock", 2, json!({})),
            ],
            ..board.clone()
        };
        let m = merge_template_scene(&board, &tpl_board, &[]);
        assert_eq!((m.cards[0].kind.as_str(), m.cards[0].x), ("chat", 1));
        assert_eq!(m.cards[0].settings["replaces"]["x"], 1);
        assert_eq!((m.cards[1].id.as_str(), m.cards[1].x), ("clock", 2));
    }

    fn at(id: &str, x: u32, y: u32, w: u32, h: u32) -> Card {
        Card {
            id: id.into(),
            kind: id.into(),
            x,
            y,
            w,
            h,
            settings: serde_json::json!({}),
        }
    }

    #[test]
    fn an_update_keeps_the_display_s_layout_unless_a_new_card_needs_the_room() {
        // A board whose agenda has the whole column (3 wide, 6 high); the template now has the
        // agenda 3x3 with a countdown and a dinner card under it, and a clock moved elsewhere.
        let grid = Grid {
            columns: 6,
            rows: 6,
        };
        let now = Scene {
            id: "board".into(),
            name: "Board".into(),
            grid,
            cards: vec![at("clock", 0, 0, 3, 2), at("agenda", 3, 0, 3, 6)],
            dim: false,
        };
        let tpl = Scene {
            cards: vec![
                at("clock", 0, 4, 3, 2),
                at("agenda", 3, 0, 3, 3),
                at("countdown", 3, 3, 3, 1),
                at("dinner", 3, 4, 3, 2),
            ],
            ..now.clone()
        };
        let place = |s: &Scene, id: &str| {
            let c = s.cards.iter().find(|c| c.id == id).unwrap();
            (c.x, c.y, c.w, c.h)
        };
        // Both new cards: the agenda gives up the room they need; the clock stays put.
        let m = merge_template_scene(&now, &tpl, &[]);
        assert_eq!(place(&m, "agenda"), (3, 0, 3, 3));
        assert_eq!(place(&m, "countdown"), (3, 3, 3, 1));
        assert_eq!(place(&m, "clock"), (0, 0, 3, 2));
        // Without them, the display's layout stays as it is.
        let none: std::collections::BTreeSet<String> =
            ["countdown", "dinner"].map(String::from).into();
        let m = merge_template_scene_leaving_out(&now, &tpl, &[], &none);
        assert_eq!(m.cards.len(), 2);
        assert_eq!(place(&m, "agenda"), (3, 0, 3, 6));
        assert_eq!(place(&m, "clock"), (0, 0, 3, 2));
        // Only the dinner card: the agenda still makes room.
        let some: std::collections::BTreeSet<String> = ["countdown"].map(String::from).into();
        let m = merge_template_scene_leaving_out(&now, &tpl, &[], &some);
        assert_eq!(place(&m, "agenda"), (3, 0, 3, 3));
        assert_eq!(place(&m, "dinner"), (3, 4, 3, 2));

        // A card that no longer fits a smaller grid takes the template's place.
        let small = Scene {
            grid: Grid {
                columns: 6,
                rows: 4,
            },
            cards: vec![at("clock", 0, 0, 3, 2), at("agenda", 3, 0, 3, 3)],
            ..now.clone()
        };
        let m = merge_template_scene(&now, &small, &[]);
        assert_eq!(place(&m, "agenda"), (3, 0, 3, 3));

        // Template places that clash with each other can't happen in a valid template, but if two
        // cards still overlap, the template's layout is used throughout.
        let mut cards = vec![at("a", 0, 0, 2, 2), at("b", 0, 0, 2, 2)];
        keep_layout(&mut cards, &[None, None], grid);
        assert_eq!((cards[0].x, cards[1].x), (0, 0));
    }

    #[test]
    fn a_template_s_new_scenes_go_where_it_has_them_with_their_rules_once() {
        let have: Vec<String> = ["board", "pictures", "night", "mine"]
            .map(String::from)
            .into();
        let own = vec![
            rule("hour >= 21", "night"),
            rule("idle_seconds >= 300", "pictures"),
        ];
        let t = ["board", "music", "pictures", "night", "late"].map(scene);
        let t_rules = [
            rule("hour >= 21", "night"),
            rule("idle_seconds >= 600", "music"),
            rule("hour < 5", "late"),
        ];
        let p = plan_template_scenes(&have, &own, &t, &t_rules);
        // Music after the board, as the template has it; late after night; the display's own last.
        assert_eq!(
            p.order,
            ["board", "music", "pictures", "night", "late", "mine"]
        );
        assert_eq!(
            p.added.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["music", "late"]
        );
        // The display's rules unchanged; then the template's for the scenes added.
        assert_eq!(p.rules[..2], own[..]);
        assert_eq!(p.rules[2..], [t_rules[1].clone(), t_rules[2].clone()]);
        // One the template has before a rule of the display's goes before it, whenever that holds.
        let first = [
            rule("scene == 'x'", "late"),
            rule("idle_seconds >= 9", "pictures"),
        ];
        let q = plan_template_scenes(&have, &own, &t, &first);
        assert_eq!(q.rules, [own[0].clone(), first[0].clone(), own[1].clone()]);

        // Done once, there is nothing more to add.
        let again = plan_template_scenes(&p.order, &p.rules, &t, &t_rules);
        assert!(again.added.is_empty());
        assert_eq!(again.order, p.order);
        assert_eq!(again.rules, p.rules);

        // A scene first in the template goes before the next one the display has.
        let p = plan_template_scenes(&["b".into()], &[], &[scene("a"), scene("b")], &[]);
        assert_eq!(p.order, ["a", "b"]);
    }

    #[test]
    fn both_samples_are_valid_with_two_displays_of_two_scenes() {
        for (id, _, text) in crate::samples::SAMPLES {
            let f = parse(text).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert_eq!(&f.id, id);
            assert!(f.displays.len() >= 2, "{id}");
            assert!(f.displays.iter().all(|d| d.scenes.len() >= 2), "{id}");
        }
    }

    #[test]
    fn rejects_overlapping_cards_and_cards_outside_the_grid() {
        let mut f = stub();
        let scene = &mut f.displays[0].scenes[0];
        let mut copy = scene.cards[0].clone();
        copy.id = "copy".into();
        scene.cards.push(copy);
        let err = f.validate().unwrap_err();
        assert!(err.contains("overlap"), "{err}");

        let mut f = stub();
        let scene = &mut f.displays[0].scenes[0];
        scene.cards[0].x = scene.grid.columns;
        assert!(f.validate().unwrap_err().contains("outside the grid"));
    }

    #[test]
    fn rejects_dangling_references() {
        let mut f = stub();
        f.displays[0].home_scene = "nowhere".into();
        f.displays[1].place = "nowhere".into();
        let err = f.validate().unwrap_err();
        assert!(err.contains("unknown home scene"), "{err}");
        assert!(err.contains("unknown place"), "{err}");
    }

    #[test]
    fn rejects_unknown_fields_and_wrong_format() {
        let text = crate::samples::SAMPLE_HOUSEHOLD
            .replace("locale = \"en\"", "locale = \"en\"\ncolour = \"red\"");
        assert!(parse(&text).unwrap_err().contains("not a valid fixture"));
        let text = crate::samples::SAMPLE_HOUSEHOLD.replace(FORMAT_V0, "den-dash/fixture@9");
        assert!(parse(&text).unwrap_err().contains("format must be"));
    }

    #[test]
    fn service_actors_need_a_kind_and_only_they_have_one() {
        let mut f = stub();
        let p = f
            .people
            .iter_mut()
            .find(|p| p.role == Role::Service)
            .unwrap();
        p.kind = None;
        assert!(
            f.validate()
                .unwrap_err()
                .contains("service actor needs kind")
        );
    }

    fn lab() -> Fixture {
        parse(crate::samples::SAMPLE_LAB).expect("the sample lab is valid")
    }

    fn rejects(f: &Fixture, needle: &str) {
        let err = f.validate().expect_err("the change must be rejected");
        assert!(err.contains(needle), "expected {needle:?} in: {err}");
    }

    // The functional rules the fixture tests (.github/scripts/test_fixtures.py) enforce; each
    // mutation here is one they reject too.

    #[test]
    fn rejects_a_role_that_may_act_but_not_see() {
        let mut f = lab();
        f.displays[0].audience.act = vec![Role::Guest];
        f.displays[0].audience.see = vec![Role::Adult, Role::Service];
        rejects(&f, "may act but not see");
    }

    #[test]
    fn a_list_card_must_name_a_list() {
        let mut f = lab();
        // The bench tablet's experiment list.
        let card = f.displays[1].scenes[0]
            .cards
            .iter_mut()
            .find(|c| c.kind == "list")
            .unwrap();
        card.settings = serde_json::json!({});
        rejects(&f, "a list card needs settings.list");
    }

    #[test]
    fn rejects_zero_sizes_and_a_wrong_orientation() {
        let mut f = lab();
        f.displays[0].profile.width = 0;
        rejects(&f, "width and height must be above 0");

        let mut f = lab();
        let p = &mut f.displays[0].profile;
        std::mem::swap(&mut p.width, &mut p.height);
        if p.width == p.height {
            p.width -= 1;
        }
        rejects(&f, "orientation does not match");
    }

    #[test]
    fn rejects_empty_scenes_unknown_card_kinds_empty_items_and_purpose() {
        let mut f = stub();
        f.displays[0].scenes[1].cards.clear();
        rejects(&f, "no cards");

        let mut f = stub();
        f.displays[0].scenes[0].cards[0].kind = "radar".into();
        rejects(&f, "kind must be one of");

        let mut f = stub();
        f.lists[0].items[0].text = " ".into();
        rejects(&f, "has no text");

        let mut f = stub();
        f.displays[0].purpose = String::new();
        rejects(&f, "purpose is empty");
    }

    #[test]
    fn a_chores_last_day_reads_in_any_case() {
        use crate::store::chores::MonthDay;
        let chore = |day: &str| -> Chore {
            toml::from_str(&format!(
                "id = \"rent\"\nname = \"Rent\"\nrepeats = \"monthly\"\nday_of_month = {day}"
            ))
            .unwrap()
        };
        for day in ["\"last\"", "\"Last\"", "\"LAST\"", "\" last \""] {
            assert_eq!(chore(day).month_day(), Ok(Some(MonthDay::Last)), "{day}");
        }
        assert_eq!(chore("15").month_day(), Ok(Some(MonthDay::Day(15))));
        for day in ["\"first\"", "\"15\"", "\"\"", "0", "32", "1.5"] {
            assert!(chore(day).month_day().is_err(), "{day}");
        }
    }

    #[test]
    fn safe_mode_must_be_given() {
        let text = crate::samples::SAMPLE_HOUSEHOLD.replacen("safe_mode = true", "", 1);
        assert!(parse(&text).unwrap_err().contains("safe_mode"));
    }
}
