//! Card templates and the view trees they produce (D13, D43).
//!
//! A card pack describes a card's face as a template: a tree of the portal's own widgets (stack,
//! text, badge, list) whose strings bind values from the card's data with `{{ path | formatter }}`.
//! Rendering a template against data gives a [`View`]: plain data the portal draws in the active
//! theme. A template never runs code: the only operations are path lookups, a fixed set of pure
//! formatters, `each` over a list (with a sort key and a limit) and `when` conditions.
//!
//! `when` conditions are CEL expressions ([`crate::expr`]), held to a cost limit: one card's
//! conditions share [`CONDITION_BUDGET`] of time, and each evaluation a bounded number of loop
//! iterations. A condition that fails, or runs out of budget, counts as false.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How deep a template may nest.
pub const MAX_DEPTH: usize = 12;
/// How many nodes one rendered card may have.
pub const MAX_NODES: usize = 1000;
/// How long one rendered string may be, in characters.
pub const MAX_TEXT: usize = 2000;
/// How many parameters a button may carry.
pub const MAX_PARAMS: usize = 8;
/// How many items `each` may repeat at most, whatever the limit says.
pub const MAX_EACH: usize = 200;
/// How long all of one card's `when` conditions may take together.
pub const CONDITION_BUDGET: std::time::Duration = std::time::Duration::from_millis(100);

/// The names a binding may start with. `item` is only valid inside a list's `item` template.
pub const ROOTS: &[&str] = &[
    "now",
    "list",
    // A card on the ledger (D16): balances and recent postings.
    "ledger",
    // A rewards card (D50, ADR 0005): the rewards, their requests, the unlocked person's coins.
    "rewards",
    "settings",
    "card",
    // Where the display stands: `display.place`, the name of its place.
    "display",
    // A floor-plan card's plan (D58, crate::floor_plan).
    "plan",
    // Notes Den Dash keeps (D53): the notes card's, and a sketch card's.
    "notes",
    "sketch",
    // The clean-up sprint (D54).
    "sprint",
    // What the person at the screen has to learn today (D55).
    "practice",
    "item",
    // A card on a capability (D14) reads its data under the capability's id, and where it came
    // from under `source`.
    "source",
    "weather",
    "lights",
    "sensors",
    "presence",
    "tasks",
    "timers",
    "calendar",
    "photos",
    "media_player",
    "status",
    "assistant",
    "voice",
];

// --- the template file, as written ------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TemplateFile {
    view: RawNode,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum RawNode {
    Stack {
        #[serde(default)]
        when: Option<String>,
        #[serde(default)]
        direction: Direction,
        /// The first child shows; a tap on it opens the others as a sheet (D64).
        #[serde(default)]
        sheet: bool,
        children: Vec<RawNode>,
    },
    Text {
        #[serde(default)]
        when: Option<String>,
        text: String,
        #[serde(default)]
        style: TextStyle,
    },
    Badge {
        #[serde(default)]
        when: Option<String>,
        text: String,
        #[serde(default)]
        tone: Tone,
    },
    /// A small drawing from Den Dash's own set, by name (the weather: clear, partly_cloudy, cloudy, fog,
    /// rain, showers, thunderstorm, snow, sleet, wind). A name it doesn't have leaves the widget out, and
    /// the words beside it still say what it means.
    Icon {
        #[serde(default)]
        when: Option<String>,
        name: String,
    },
    /// A picture the portal serves: `src` must render to a `/media/...` path on the portal, or the
    /// widget is left out. `alt` is read aloud and shown while it loads. `video` (D52), when it
    /// renders to the same picture's clip on the portal (`/media/<binding>/<id>/clip`), plays
    /// muted over it where the screen lets clips move; anything else there is dropped and the
    /// picture shows alone.
    Image {
        #[serde(default)]
        when: Option<String>,
        src: String,
        #[serde(default)]
        alt: String,
        #[serde(default)]
        fit: Fit,
        #[serde(default)]
        video: Option<String>,
    },
    /// A short tone the screen plays when `key` appears between two refreshes (a timer just
    /// became done): not on the first load, and again after the key went away and came back. It
    /// shows nothing; screens without sound ignore it.
    Chime {
        #[serde(default)]
        when: Option<String>,
        key: String,
    },
    /// How long until `until` (a moment, RFC 3339: a running timer's end), counted down on the
    /// screen second by second from its own clock, and "done" at zero. With `chime`, the screen
    /// plays that chime at zero, on time, rather than at its next refresh. A `until` that isn't a
    /// moment leaves the widget out.
    Countdown {
        #[serde(default)]
        when: Option<String>,
        until: String,
        /// The server's time now (a binding such as `{{ now }}`, the server's time at the top of a card's data): the screen counts the
        /// time left from when it got the card, not from its own clock's idea of `until`, so a
        /// screen whose clock is off still counts right.
        #[serde(default)]
        now: Option<String>,
        #[serde(default)]
        chime: Option<String>,
    },
    /// A conversation with the assistant bound as `binding` (D18): a box to type in and the
    /// reply as it streams. The screen keeps the conversation; the portal keeps none of it.
    Chat {
        #[serde(default)]
        when: Option<String>,
        /// Who the screen is talking to, for the heading and the box's hint.
        name: String,
        /// The assistant binding's id (`{{ source.binding }}`).
        binding: String,
    },
    /// A floor plan (D58): the rooms at `plan` (a path to data the server worked out: a plan's size
    /// and its rooms, each with its shape, its lights and whether there is motion in it), drawn to
    /// scale. A room with lights is a button that turns them on (all) or off (the lit ones), as the
    /// display, on `binding`; the server leaves the buttons out where a display may not use them.
    Plan {
        #[serde(default)]
        when: Option<String>,
        plan: String,
        #[serde(default)]
        binding: Option<String>,
    },
    /// A pad to draw on with a finger (D53): the sketch at `sketch` (a path to data the server
    /// worked out: the card's id and its strokes). A stroke asks for `notes.sketch_stroke`, as the
    /// display; the server says whether it may draw there.
    Sketch {
        #[serde(default)]
        when: Option<String>,
        sketch: String,
    },
    /// A slider for an intent's 0-100 parameter (a light's brightness, a speaker's volume), as the
    /// display: `param` is that parameter, `value` (a binding) where the slider stands now, and
    /// `params` the intent's other parameters. Letting go asks for the intent with the value, as a
    /// button's tap does, and the server leaves it out where a button for that intent would be.
    /// `label` says what it sets, for a screen reader. A `value` that isn't a number leaves the
    /// widget out.
    Slider {
        #[serde(default)]
        when: Option<String>,
        label: String,
        value: String,
        intent: String,
        param: String,
        #[serde(default)]
        binding: Option<String>,
        #[serde(default)]
        params: std::collections::BTreeMap<String, String>,
        /// How far one step moves it (1 to 50; 5 if unset).
        #[serde(default)]
        step: Option<u8>,
    },
    /// A text field and a button that asks for an intent with what was typed (an item for the
    /// groceries), as a button's tap does: `param` is the intent's text parameter that takes it,
    /// `params` its other parameters. A touch screen types into it with the page's own keyboard.
    /// `label` names the field for a screen reader; `button` is the button's text ("Add" if unset).
    Entry {
        #[serde(default)]
        when: Option<String>,
        label: String,
        #[serde(default)]
        placeholder: Option<String>,
        #[serde(default)]
        button: Option<String>,
        intent: String,
        param: String,
        #[serde(default)]
        binding: Option<String>,
        #[serde(default)]
        params: std::collections::BTreeMap<String, String>,
        /// Parameters taken from the card's on-screen choices, as a button's `choose`.
        #[serde(default)]
        choose: std::collections::BTreeMap<String, String>,
    },
    /// One of a card's on-screen choices (which speaker to play on): a button that makes `value`
    /// the card's choice `name` on this screen, pressed while it is. `initial` is the choice
    /// before anyone picks (a binding, the same for every option of one name). A button whose
    /// `choose` names `name` takes the choice as that parameter. Nothing is asked of the server.
    Choose {
        #[serde(default)]
        when: Option<String>,
        name: String,
        value: String,
        text: String,
        initial: String,
    },
    /// A button that asks for an intent when tapped (D13), as the display: `intent` is an intent's
    /// name, written as it is (no bindings), and only a capability's intent (a device or a list,
    /// never a setting), or a reward's (`rewards.*`, ADR 0005: the screen asks for the PIN it needs
    /// and sends it to the rewards endpoints; a tap through the plain intent path is refused). `params` are that intent's parameters, each text with bindings; `binding`
    /// names the binding it acts on (`{{ source.binding }}`). The server leaves the button out on
    /// a display that may not ask for the intent, and checks every tap as it checks any request.
    Button {
        #[serde(default)]
        when: Option<String>,
        text: String,
        intent: String,
        #[serde(default)]
        binding: Option<String>,
        #[serde(default)]
        params: std::collections::BTreeMap<String, String>,
        /// Parameters taken from the card's on-screen choices (`{ player = "speaker" }`): when the
        /// screen has made that choice, its value goes in place of the parameter's own.
        #[serde(default)]
        choose: std::collections::BTreeMap<String, String>,
    },
    List {
        #[serde(default)]
        when: Option<String>,
        each: String,
        #[serde(default)]
        sort: Option<String>,
        #[serde(default)]
        limit: Option<RawLimit>,
        item: Box<RawNode>,
        #[serde(default)]
        empty: Option<String>,
        /// Render the items as a plain column: no bullets, and no "+N more" when they don't fit.
        /// For a list that picks things out (the one shopping list, the player that's playing).
        #[serde(default)]
        plain: bool,
        /// Show the items one at a time, moving on to the next every this many seconds (a binding,
        /// such as `{{ settings.every_secs | default 30 }}`): a picture show. 0 (or anything that
        /// isn't a number) stays on the first; otherwise at least 5 and at most a day.
        #[serde(default)]
        rotate: Option<String>,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawLimit {
    Number(u32),
    Path(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Column,
    Row,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TextStyle {
    Display,
    Title,
    #[default]
    Body,
    Caption,
    /// A list's empty line: drawn as a caption, and a theme may rename it or put art beside it
    /// (ADR 0002, "words").
    Empty,
}

/// How a picture fills its space: all of it, cropping the picture (`cover`), or all of the
/// picture, leaving space around it (`contain`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    #[default]
    Cover,
    Contain,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Warning,
}

// --- what a template renders to -----------------------------------------------------------------

/// The drawings an `icon` widget may name. Keep in step with ui/src/icons.tsx.
pub const ICONS: &[&str] = &[
    "clear",
    "partly_cloudy",
    "cloudy",
    "fog",
    "rain",
    "showers",
    "thunderstorm",
    "snow",
    "sleet",
    "wind",
];

/// A rendered card face: the portal's widgets with every binding resolved.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum View {
    /// Children side by side or one above another. With `sheet`, the first child is what shows,
    /// and a tap on it opens the others as a sheet over the screen (a person's chores, D64); a
    /// page that can't open one (the server-drawn first paint) shows the first child alone.
    Stack {
        direction: Direction,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        sheet: bool,
        children: Vec<View>,
    },
    Text {
        text: String,
        style: TextStyle,
    },
    Badge {
        text: String,
        tone: Tone,
    },
    /// `name` is always one of ICONS.
    Icon {
        name: String,
    },
    /// `src` is always a `/media/...` path on the portal; `video`, when present, is always that
    /// picture's clip on the portal (D52).
    Image {
        src: String,
        alt: String,
        fit: Fit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        video: Option<String>,
    },
    /// Play a short tone once for `key`.
    Chime {
        key: String,
    },
    /// Count down to `until` (RFC 3339, UTC) on the screen; at zero, "done", and chime `chime`.
    /// `left_ms`: how long was left by the server's clock when it rendered the card; the screen
    /// counts from that rather than from `until` by its own clock.
    Countdown {
        until: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        left_ms: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        chime: Option<String>,
    },
    /// Talk with the assistant bound as `binding`.
    Chat {
        name: String,
        binding: String,
    },
    /// Ask for `intent` with `params` on `binding` when tapped; a parameter in `choose` takes
    /// the card's on-screen choice of that name, once made.
    Button {
        text: String,
        intent: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        params: serde_json::Map<String, Value>,
        #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        choose: std::collections::BTreeMap<String, String>,
    },
    /// A text field: ask for `intent` with what was typed as `param`, and `params`, on `binding`.
    Entry {
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        button: String,
        intent: String,
        param: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        params: serde_json::Map<String, Value>,
        #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        choose: std::collections::BTreeMap<String, String>,
    },
    /// Make `value` the card's choice `name` on this screen (`initial` until one is made).
    Choose {
        name: String,
        value: String,
        text: String,
        initial: String,
    },
    /// A floor plan, `width` by `height` in its own units, with its rooms (D58).
    Plan {
        width: f64,
        height: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        rooms: Vec<PlanRoom>,
    },
    /// A pad to draw on, `id` the sketch's; `draw` whether this display may.
    Sketch {
        id: String,
        draw: bool,
        strokes: Vec<crate::store::notes::Stroke>,
    },
    /// Set `param` (0 to 100, now `value`) by asking for `intent` with it and `params`, on
    /// `binding`, when let go.
    Slider {
        label: String,
        value: u8,
        step: u8,
        intent: String,
        param: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        params: serde_json::Map<String, Value>,
    },
    List {
        items: Vec<View>,
    },
    /// The items one at a time, the next every `every_secs` seconds (0: stays on the first).
    Slides {
        every_secs: u32,
        items: Vec<View>,
    },
}

// --- the compiled template ----------------------------------------------------------------------

/// A parsed and checked card template, ready to render.
#[derive(Debug, Clone)]
pub struct Template {
    root: Node,
}

#[derive(Debug, Clone)]
enum Node {
    Stack {
        when: Option<Cond>,
        direction: Direction,
        sheet: bool,
        children: Vec<Node>,
    },
    Text {
        when: Option<Cond>,
        text: Interp,
        style: TextStyle,
    },
    Badge {
        when: Option<Cond>,
        text: Interp,
        tone: Tone,
    },
    Icon {
        when: Option<Cond>,
        name: Interp,
    },
    Image {
        when: Option<Cond>,
        src: Interp,
        alt: Interp,
        fit: Fit,
        video: Option<Interp>,
    },
    Chime {
        when: Option<Cond>,
        key: Interp,
    },
    Countdown {
        when: Option<Cond>,
        until: Interp,
        now: Option<Interp>,
        chime: Option<Interp>,
    },
    Chat {
        when: Option<Cond>,
        name: Interp,
        binding: Interp,
    },
    Button {
        when: Option<Cond>,
        text: Interp,
        intent: String,
        binding: Option<Interp>,
        params: Vec<(String, Interp)>,
        choose: std::collections::BTreeMap<String, String>,
    },
    Entry {
        when: Option<Cond>,
        label: Interp,
        placeholder: Option<Interp>,
        button: Interp,
        intent: String,
        param: String,
        binding: Option<Interp>,
        params: Vec<(String, Interp)>,
        choose: std::collections::BTreeMap<String, String>,
    },
    Choose {
        when: Option<Cond>,
        name: String,
        value: Interp,
        text: Interp,
        initial: Interp,
    },
    Plan {
        when: Option<Cond>,
        plan: Path,
        binding: Option<Interp>,
    },
    Sketch {
        when: Option<Cond>,
        sketch: Path,
    },
    Slider {
        when: Option<Cond>,
        label: Interp,
        value: Interp,
        step: u8,
        intent: String,
        param: String,
        binding: Option<Interp>,
        params: Vec<(String, Interp)>,
    },
    List {
        when: Option<Cond>,
        each: Path,
        sort: Option<Path>,
        limit: Option<Limit>,
        item: Box<Node>,
        empty: Option<Interp>,
        plain: bool,
        rotate: Option<Interp>,
    },
}

#[derive(Debug, Clone)]
enum Limit {
    Number(usize),
    Path(Path),
}

#[derive(Debug, Clone, PartialEq)]
struct Path(Vec<String>);

/// Text with `{{ ... }}` bindings.
#[derive(Debug, Clone)]
struct Interp(Vec<Segment>);

#[derive(Debug, Clone)]
enum Segment {
    Literal(String),
    Binding(Binding),
}

#[derive(Debug, Clone)]
struct Binding {
    path: Path,
    formatters: Vec<Formatter>,
}

#[derive(Debug, Clone)]
struct Formatter {
    kind: FormatterKind,
    args: Vec<Arg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatterKind {
    Time,
    Date,
    Number,
    Plural,
    Truncate,
    Default,
    Count,
    Duration,
    Add,
    Clamp,
}

impl FormatterKind {
    const ALL: &[(&str, FormatterKind, usize, usize)] = &[
        // (name, kind, fewest arguments, most arguments)
        ("time", FormatterKind::Time, 0, 1),
        ("date", FormatterKind::Date, 0, 1),
        ("number", FormatterKind::Number, 0, 1),
        ("plural", FormatterKind::Plural, 2, 2),
        ("truncate", FormatterKind::Truncate, 1, 1),
        ("default", FormatterKind::Default, 1, 1),
        ("count", FormatterKind::Count, 0, 0),
        ("duration", FormatterKind::Duration, 0, 0),
        ("add", FormatterKind::Add, 1, 1),
        ("clamp", FormatterKind::Clamp, 2, 2),
    ];
}

#[derive(Debug, Clone)]
enum Arg {
    Literal(Value),
    Path(Path),
}

type Cond = crate::expr::Expr;

/// The formatter names a binding may use.
pub fn formatter_names() -> Vec<&'static str> {
    FormatterKind::ALL.iter().map(|(n, ..)| *n).collect()
}

impl Template {
    /// Parse and check a card template file (TOML with one `[view]` table).
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: TemplateFile = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let root = compile(&file.view, 1, false)?;
        Ok(Self { root })
    }

    /// Render against a card's data, with times in UTC. Missing values render as empty text,
    /// never as an error; a card that would exceed the size limits is cut short.
    pub fn render(&self, data: &Value) -> View {
        self.render_in(data, &jiff::tz::TimeZone::UTC)
    }

    /// Render with times and dates in `tz`, the household's time zone ([`crate::zone`]).
    pub fn render_in(&self, data: &Value, tz: &jiff::tz::TimeZone) -> View {
        let mut budget = MAX_NODES;
        let vars = crate::expr::Vars::from_object(data);
        let scope = Scope {
            root: data,
            item: None,
            vars: &vars,
            deadline: crate::expr::Deadline::after(CONDITION_BUDGET),
            tz,
        };
        render(&self.root, &scope, &mut budget).unwrap_or(View::Stack {
            direction: Direction::Column,
            sheet: false,
            children: vec![],
        })
    }
}

fn compile(raw: &RawNode, depth: usize, in_each: bool) -> Result<Node, String> {
    if depth > MAX_DEPTH {
        return Err(format!("the view nests deeper than {MAX_DEPTH} levels"));
    }
    let cond = |w: &Option<String>| -> Result<Option<Cond>, String> {
        w.as_deref()
            .map(|s| parse_cond(s, in_each).map_err(|e| format!("when \"{s}\": {e}")))
            .transpose()
    };
    Ok(match raw {
        RawNode::Stack {
            when,
            direction,
            sheet,
            children,
        } => Node::Stack {
            when: cond(when)?,
            direction: *direction,
            sheet: *sheet,
            children: children
                .iter()
                .map(|c| compile(c, depth + 1, in_each))
                .collect::<Result<_, _>>()?,
        },
        RawNode::Text { when, text, style } => Node::Text {
            when: cond(when)?,
            text: parse_interp(text, in_each)?,
            style: *style,
        },
        RawNode::Badge { when, text, tone } => Node::Badge {
            when: cond(when)?,
            text: parse_interp(text, in_each)?,
            tone: *tone,
        },
        RawNode::Icon { when, name } => Node::Icon {
            when: cond(when)?,
            name: parse_interp(name, in_each)?,
        },
        RawNode::Chime { when, key } => Node::Chime {
            when: cond(when)?,
            key: parse_interp(key, in_each)?,
        },
        RawNode::Countdown {
            when,
            until,
            now,
            chime,
        } => Node::Countdown {
            when: cond(when)?,
            until: parse_interp(until, in_each)?,
            now: now
                .as_deref()
                .map(|n| parse_interp(n, in_each))
                .transpose()?,
            chime: chime
                .as_deref()
                .map(|c| parse_interp(c, in_each))
                .transpose()?,
        },
        RawNode::Chat {
            when,
            name,
            binding,
        } => Node::Chat {
            when: cond(when)?,
            name: parse_interp(name, in_each)?,
            binding: parse_interp(binding, in_each)?,
        },
        RawNode::Button {
            when,
            text,
            intent,
            binding,
            params,
            choose,
        } => {
            let i = crate::intent::find(intent)
                .filter(|i| {
                    i.capability.is_some()
                        || i.name.starts_with("rewards.")
                        || crate::notes::is_intent(&i.name)
                        || crate::sprint::is_intent(&i.name)
                        || crate::practice::is_intent(&i.name)
                })
                .ok_or_else(|| {
                    format!(
                        "button intent \"{intent}\": not a capability's intent (a device or a list)"
                    )
                })?;
            if params.len() > MAX_PARAMS {
                return Err(format!("a button has at most {MAX_PARAMS} params"));
            }
            for k in params.keys().chain(choose.keys()) {
                if !i.params.iter().any(|(p, _)| p == k) {
                    return Err(format!("button intent \"{intent}\" takes no parameter {k}"));
                }
            }
            for n in choose.values() {
                choice_name(n)?;
            }
            Node::Button {
                when: cond(when)?,
                text: parse_interp(text, in_each)?,
                intent: intent.clone(),
                binding: binding
                    .as_deref()
                    .map(|b| parse_interp(b, in_each))
                    .transpose()?,
                params: params
                    .iter()
                    .map(|(k, p)| Ok((k.clone(), parse_interp(p, in_each)?)))
                    .collect::<Result<_, String>>()?,
                choose: choose.clone(),
            }
        }
        RawNode::Entry {
            when,
            label,
            placeholder,
            button,
            intent,
            param,
            binding,
            params,
            choose,
        } => {
            let i = crate::intent::find(intent)
                .filter(|i| i.capability.is_some() || i.name == crate::notes::WRITE)
                .ok_or_else(|| {
                    format!(
                        "entry intent \"{intent}\": not a capability's intent (a device or a list)"
                    )
                })?;
            match i.params.iter().find(|(p, _)| p == param) {
                Some((_, k)) if k.trim_end_matches('?') == "text" => {}
                Some(_) => {
                    return Err(format!(
                        "entry intent \"{intent}\": {param} isn't a text parameter"
                    ));
                }
                None => {
                    return Err(format!(
                        "entry intent \"{intent}\" takes no parameter {param}"
                    ));
                }
            }
            if params.len() > MAX_PARAMS {
                return Err(format!("an entry has at most {MAX_PARAMS} params"));
            }
            for k in params.keys().chain(choose.keys()) {
                if k == param || !i.params.iter().any(|(p, _)| p == k) {
                    return Err(format!(
                        "entry intent \"{intent}\" takes no other parameter {k}"
                    ));
                }
            }
            for n in choose.values() {
                choice_name(n)?;
            }
            Node::Entry {
                when: cond(when)?,
                label: parse_interp(label, in_each)?,
                placeholder: placeholder
                    .as_deref()
                    .map(|p| parse_interp(p, in_each))
                    .transpose()?,
                button: parse_interp(button.as_deref().unwrap_or("Add"), in_each)?,
                intent: intent.clone(),
                param: param.clone(),
                binding: binding
                    .as_deref()
                    .map(|b| parse_interp(b, in_each))
                    .transpose()?,
                params: params
                    .iter()
                    .map(|(k, p)| Ok((k.clone(), parse_interp(p, in_each)?)))
                    .collect::<Result<_, String>>()?,
                choose: choose.clone(),
            }
        }
        RawNode::Choose {
            when,
            name,
            value,
            text,
            initial,
        } => {
            choice_name(name)?;
            Node::Choose {
                when: cond(when)?,
                name: name.clone(),
                value: parse_interp(value, in_each)?,
                text: parse_interp(text, in_each)?,
                initial: parse_interp(initial, in_each)?,
            }
        }
        RawNode::Plan {
            when,
            plan,
            binding,
        } => Node::Plan {
            when: cond(when)?,
            plan: parse_path(plan, in_each).map_err(|e| format!("plan \"{plan}\": {e}"))?,
            binding: binding
                .as_deref()
                .map(|b| parse_interp(b, in_each))
                .transpose()?,
        },
        RawNode::Sketch { when, sketch } => Node::Sketch {
            when: cond(when)?,
            sketch: parse_path(sketch, in_each).map_err(|e| format!("sketch \"{sketch}\": {e}"))?,
        },
        RawNode::Slider {
            when,
            label,
            value,
            intent,
            param,
            binding,
            params,
            step,
        } => {
            let i = crate::intent::find(intent)
                .filter(|i| i.capability.is_some())
                .ok_or_else(|| {
                    format!(
                        "slider intent \"{intent}\": not a capability's intent (a device or a list)"
                    )
                })?;
            match i.params.iter().find(|(p, _)| p == param) {
                Some((_, k)) if k.trim_end_matches('?') == "0-100" => {}
                Some(_) => {
                    return Err(format!(
                        "slider intent \"{intent}\": {param} isn't a 0-100 parameter"
                    ));
                }
                None => {
                    return Err(format!(
                        "slider intent \"{intent}\" takes no parameter {param}"
                    ));
                }
            }
            if params.len() > MAX_PARAMS {
                return Err(format!("a slider has at most {MAX_PARAMS} params"));
            }
            for k in params.keys() {
                if k == param || !i.params.iter().any(|(p, _)| p == k) {
                    return Err(format!(
                        "slider intent \"{intent}\" takes no other parameter {k}"
                    ));
                }
            }
            let step = step.unwrap_or(5);
            if !(1..=50).contains(&step) {
                return Err("a slider's step is 1 to 50".into());
            }
            Node::Slider {
                when: cond(when)?,
                label: parse_interp(label, in_each)?,
                value: parse_interp(value, in_each)?,
                step,
                intent: intent.clone(),
                param: param.clone(),
                binding: binding
                    .as_deref()
                    .map(|b| parse_interp(b, in_each))
                    .transpose()?,
                params: params
                    .iter()
                    .map(|(k, p)| Ok((k.clone(), parse_interp(p, in_each)?)))
                    .collect::<Result<_, String>>()?,
            }
        }
        RawNode::Image {
            when,
            src,
            alt,
            fit,
            video,
        } => Node::Image {
            when: cond(when)?,
            src: parse_interp(src, in_each)?,
            alt: parse_interp(alt, in_each)?,
            fit: *fit,
            video: video
                .as_ref()
                .map(|v| parse_interp(v, in_each))
                .transpose()?,
        },
        RawNode::List {
            when,
            each,
            sort,
            limit,
            item,
            empty,
            plain,
            rotate,
        } => {
            let each = parse_path(each, in_each).map_err(|e| format!("each \"{each}\": {e}"))?;
            let sort = sort
                .as_deref()
                .map(|s| {
                    let p = parse_path(s, true).map_err(|e| format!("sort \"{s}\": {e}"))?;
                    if p.0[0] != "item" {
                        return Err(format!("sort \"{s}\": a sort key starts with item"));
                    }
                    Ok(p)
                })
                .transpose()?;
            let limit = match limit {
                None => None,
                Some(RawLimit::Number(n)) => Some(Limit::Number(*n as usize)),
                Some(RawLimit::Path(p)) => Some(Limit::Path(
                    parse_path(p, in_each).map_err(|e| format!("limit \"{p}\": {e}"))?,
                )),
            };
            Node::List {
                when: cond(when)?,
                each,
                sort,
                limit,
                item: Box::new(compile(item, depth + 1, true)?),
                empty: empty
                    .as_deref()
                    .map(|e| parse_interp(e, in_each))
                    .transpose()?,
                plain: *plain,
                rotate: rotate
                    .as_deref()
                    .map(|r| parse_interp(r, in_each))
                    .transpose()?,
            }
        }
    })
}

// --- parsing bindings and conditions ------------------------------------------------------------

fn parse_path(s: &str, in_each: bool) -> Result<Path, String> {
    let parts: Vec<String> = s.split('.').map(str::to_string).collect();
    for p in &parts {
        let index = p.chars().all(|c| c.is_ascii_digit());
        let name = p
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            && !p.starts_with(|c: char| c.is_ascii_digit());
        let ok = !p.is_empty() && p.len() <= 64 && (index || name);
        if !ok {
            return Err("a path is names (a-z, 0-9, _) or indexes joined by dots".into());
        }
    }
    if parts.len() > 8 {
        return Err("a path has at most 8 parts".into());
    }
    let root = parts[0].as_str();
    if !ROOTS.contains(&root) {
        return Err(format!("a path starts with one of {}", ROOTS.join(", ")));
    }
    if root == "item" && !in_each {
        return Err("item is only available inside a list's item".into());
    }
    Ok(Path(parts))
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Str(String),
    Num(f64),
    Pipe,
    Bang,
    EqEq,
    NotEq,
}

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            ' ' | '\t' => {
                chars.next();
            }
            '|' => {
                chars.next();
                out.push(Tok::Pipe);
            }
            '!' => {
                chars.next();
                if chars.peek() == Some(&'=') {
                    chars.next();
                    out.push(Tok::NotEq);
                } else {
                    out.push(Tok::Bang);
                }
            }
            '=' => {
                chars.next();
                if chars.next() != Some('=') {
                    return Err("use == to compare".into());
                }
                out.push(Tok::EqEq);
            }
            '"' => {
                chars.next();
                let mut lit = String::new();
                loop {
                    match chars.next() {
                        None => return Err("a string is not closed".into()),
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(e @ ('"' | '\\')) => lit.push(e),
                            _ => return Err("only \\\" and \\\\ may be escaped".into()),
                        },
                        Some(c) => lit.push(c),
                    }
                }
                out.push(Tok::Str(lit));
            }
            c if c.is_ascii_digit() || c == '-' => {
                let mut num = String::new();
                while let Some(&d) = chars.peek() {
                    if d.is_ascii_digit() || d == '.' || (d == '-' && num.is_empty()) {
                        num.push(d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                let v: f64 = num.parse().map_err(|_| format!("{num} is not a number"))?;
                out.push(Tok::Num(v));
            }
            c if c.is_ascii_alphanumeric() || c == '_' || c == '.' => {
                let mut word = String::new();
                while let Some(&d) = chars.peek() {
                    if d.is_ascii_alphanumeric() || d == '_' || d == '.' {
                        word.push(d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                out.push(Tok::Word(word));
            }
            other => return Err(format!("unexpected character {other:?}")),
        }
    }
    Ok(out)
}

fn literal(t: &Tok) -> Option<Value> {
    match t {
        Tok::Str(s) => Some(Value::String(s.clone())),
        // Whole numbers stay integers, so `truncate 4` and `limit` arguments read as counts.
        Tok::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => Some(Value::from(*n as i64)),
        Tok::Num(n) => serde_json::Number::from_f64(*n).map(Value::Number),
        Tok::Word(w) if w == "true" => Some(Value::Bool(true)),
        Tok::Word(w) if w == "false" => Some(Value::Bool(false)),
        _ => None,
    }
}

fn parse_binding(s: &str, in_each: bool) -> Result<Binding, String> {
    let toks = lex(s)?;
    let mut it = toks.into_iter().peekable();
    let path = match it.next() {
        Some(Tok::Word(w)) => parse_path(&w, in_each)?,
        _ => return Err("a binding starts with a path".into()),
    };
    let mut formatters = Vec::new();
    while let Some(t) = it.next() {
        if t != Tok::Pipe {
            return Err("formatters are separated by |".into());
        }
        let name = match it.next() {
            Some(Tok::Word(w)) => w,
            _ => return Err("a formatter name follows |".into()),
        };
        let Some(&(_, kind, min, max)) = FormatterKind::ALL.iter().find(|(n, ..)| *n == name)
        else {
            return Err(format!(
                "unknown formatter {name} (known: {})",
                formatter_names().join(", ")
            ));
        };
        let mut args = Vec::new();
        while let Some(t) = it.peek() {
            if *t == Tok::Pipe {
                break;
            }
            let t = it.next().expect("peeked");
            args.push(match (&t, literal(&t)) {
                (_, Some(v)) => Arg::Literal(v),
                (Tok::Word(w), None) => Arg::Path(parse_path(w, in_each)?),
                _ => {
                    return Err(format!(
                        "{name}: an argument is a string, a number or a path"
                    ));
                }
            });
        }
        if args.len() < min || args.len() > max {
            return Err(format!(
                "{name} takes {}",
                if min == max {
                    format!("{min} argument(s)")
                } else {
                    format!("{min} to {max} arguments")
                }
            ));
        }
        formatters.push(Formatter { kind, args });
    }
    Ok(Binding { path, formatters })
}

fn parse_interp(s: &str, in_each: bool) -> Result<Interp, String> {
    if s.len() > MAX_TEXT {
        return Err(format!("a text is longer than {MAX_TEXT} characters"));
    }
    let mut segs = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            segs.push(Segment::Literal(rest[..start].to_string()));
        }
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(format!("\"{s}\": {{{{ is not closed with }}}}"));
        };
        let inner = after[..end].trim();
        segs.push(Segment::Binding(
            parse_binding(inner, in_each).map_err(|e| format!("{{{{ {inner} }}}}: {e}"))?,
        ));
        rest = &after[end + 2..];
    }
    if !rest.is_empty() {
        segs.push(Segment::Literal(rest.to_string()));
    }
    Ok(Interp(segs))
}

fn parse_cond(s: &str, in_each: bool) -> Result<Cond, String> {
    let roots: Vec<&str> = ROOTS
        .iter()
        .copied()
        .filter(|r| in_each || *r != "item")
        .collect();
    crate::expr::Expr::parse(s, &roots)
}

// --- rendering ------------------------------------------------------------------------------------

struct Scope<'a> {
    root: &'a Value,
    item: Option<&'a Value>,
    /// The card's data as CEL variables, converted once per render.
    vars: &'a crate::expr::Vars,
    deadline: crate::expr::Deadline,
    /// The zone times and dates are shown in.
    tz: &'a jiff::tz::TimeZone,
}

impl<'a> Scope<'a> {
    fn get(&self, path: &Path) -> &'a Value {
        static NULL: Value = Value::Null;
        let (mut v, rest) = if path.0[0] == "item" {
            (self.item.unwrap_or(&NULL), &path.0[1..])
        } else {
            (self.root.get(&path.0[0]).unwrap_or(&NULL), &path.0[1..])
        };
        for part in rest {
            v = match v {
                Value::Object(m) => m.get(part).unwrap_or(&NULL),
                Value::Array(a) => part
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| a.get(i))
                    .unwrap_or(&NULL),
                _ => &NULL,
            };
        }
        v
    }
}

fn holds(c: &Option<Cond>, scope: &Scope) -> bool {
    let Some(c) = c else { return true };
    match scope.item {
        Some(item) if c.uses("item") => {
            let mut vars = scope.vars.clone();
            vars.set("item", item);
            c.holds(&vars, scope.deadline)
        }
        _ => c.holds(scope.vars, scope.deadline),
    }
}

fn render(node: &Node, scope: &Scope, budget: &mut usize) -> Option<View> {
    if *budget == 0 {
        return None;
    }
    let when = match node {
        Node::Stack { when, .. }
        | Node::Text { when, .. }
        | Node::Badge { when, .. }
        | Node::Icon { when, .. }
        | Node::Image { when, .. }
        | Node::Chime { when, .. }
        | Node::Countdown { when, .. }
        | Node::Chat { when, .. }
        | Node::Button { when, .. }
        | Node::Entry { when, .. }
        | Node::Choose { when, .. }
        | Node::Slider { when, .. }
        | Node::Plan { when, .. }
        | Node::Sketch { when, .. }
        | Node::List { when, .. } => when,
    };
    if !holds(when, scope) {
        return None;
    }
    // A picture only from the portal's own media route; anything else leaves the widget out.
    if let Node::Image { src, .. } = node
        && !crate::capability::model::is_media_path(&interp(src, scope))
    {
        return None;
    }
    // An icon only from the set.
    if let Node::Icon { name, .. } = node
        && !ICONS.contains(&interp(name, scope).as_str())
    {
        return None;
    }
    // A slider only at a number (0 to 100).
    let slider_value = match node {
        Node::Slider { value, .. } => match interp(value, scope).trim().parse::<f64>() {
            Ok(v) if v.is_finite() => Some(v.round().clamp(0.0, 100.0) as u8),
            _ => return None,
        },
        _ => None,
    };
    // A countdown only to a moment.
    let until = match node {
        Node::Countdown { until, now, .. } => {
            match interp(until, scope).trim().parse::<jiff::Timestamp>() {
                Ok(t) => {
                    let left = now
                        .as_ref()
                        .and_then(|n| interp(n, scope).trim().parse::<jiff::Timestamp>().ok())
                        .map(|n| t.as_millisecond() - n.as_millisecond());
                    Some((t.to_string(), left))
                }
                Err(_) => return None,
            }
        }
        _ => None,
    };
    *budget -= 1;
    Some(match node {
        Node::Stack {
            direction,
            sheet,
            children,
            ..
        } => View::Stack {
            direction: *direction,
            sheet: *sheet,
            children: children
                .iter()
                .filter_map(|c| render(c, scope, budget))
                .collect(),
        },
        Node::Text { text, style, .. } => View::Text {
            text: interp(text, scope),
            style: *style,
        },
        Node::Badge { text, tone, .. } => View::Badge {
            text: interp(text, scope),
            tone: *tone,
        },
        Node::Icon { name, .. } => View::Icon {
            name: interp(name, scope),
        },
        Node::Chime { key, .. } => View::Chime {
            key: interp(key, scope),
        },
        Node::Countdown { chime, .. } => {
            let (until, left_ms) = until.unwrap_or_default();
            View::Countdown {
                until,
                left_ms,
                chime: chime.as_ref().map(|c| interp(c, scope)),
            }
        }
        Node::Chat { name, binding, .. } => View::Chat {
            name: interp(name, scope),
            binding: interp(binding, scope),
        },
        Node::Entry {
            label,
            placeholder,
            button,
            intent,
            param,
            binding,
            params,
            choose,
            ..
        } => View::Entry {
            choose: choose.clone(),
            label: interp(label, scope),
            placeholder: placeholder.as_ref().map(|p| interp(p, scope)),
            button: interp(button, scope),
            intent: intent.clone(),
            param: param.clone(),
            binding: binding
                .as_ref()
                .map(|b| interp(b, scope))
                .filter(|b| !b.is_empty()),
            params: params
                .iter()
                .map(|(k, p)| (k.clone(), button_param(intent, k, interp(p, scope))))
                .collect(),
        },
        Node::Choose {
            name,
            value,
            text,
            initial,
            ..
        } => View::Choose {
            name: name.clone(),
            value: interp(value, scope),
            text: interp(text, scope),
            initial: interp(initial, scope),
        },
        Node::Button {
            text,
            intent,
            binding,
            params,
            choose,
            ..
        } => View::Button {
            choose: choose.clone(),
            text: interp(text, scope),
            intent: intent.clone(),
            binding: binding
                .as_ref()
                .map(|b| interp(b, scope))
                .filter(|b| !b.is_empty()),
            params: params
                .iter()
                .map(|(k, p)| (k.clone(), button_param(intent, k, interp(p, scope))))
                .collect(),
        },
        Node::Plan { plan, binding, .. } => {
            let binding = binding
                .as_ref()
                .map(|b| interp(b, scope))
                .filter(|b| !b.is_empty());
            plan_view(scope.get(plan), binding)?
        }
        Node::Sketch { sketch, .. } => {
            let s = scope.get(sketch);
            View::Sketch {
                id: s["id"].as_str()?.to_string(),
                draw: true,
                strokes: serde_json::from_value(s["strokes"].clone()).unwrap_or_default(),
            }
        }
        Node::Slider {
            label,
            step,
            intent,
            param,
            binding,
            params,
            ..
        } => View::Slider {
            label: interp(label, scope),
            value: slider_value.unwrap_or_default(),
            step: *step,
            intent: intent.clone(),
            param: param.clone(),
            binding: binding
                .as_ref()
                .map(|b| interp(b, scope))
                .filter(|b| !b.is_empty()),
            params: params
                .iter()
                .map(|(k, p)| (k.clone(), button_param(intent, k, interp(p, scope))))
                .collect(),
        },
        Node::Image {
            src,
            alt,
            fit,
            video,
            ..
        } => {
            let src = interp(src, scope);
            // A clip only as that picture's own, on the portal (D52).
            let video = video
                .as_ref()
                .map(|v| interp(v, scope))
                .filter(|v| crate::capability::model::is_clip_path_of(v, &src));
            View::Image {
                src,
                alt: interp(alt, scope),
                fit: *fit,
                video,
            }
        }
        Node::List {
            each,
            sort,
            limit,
            item,
            empty,
            plain,
            rotate,
            ..
        } => {
            let mut items: Vec<&Value> = match scope.get(each) {
                Value::Array(a) => a.iter().collect(),
                _ => vec![],
            };
            if let Some(key) = sort {
                let key_of = |v: &Value| {
                    let s = Scope {
                        root: scope.root,
                        item: Some(v),
                        vars: scope.vars,
                        deadline: scope.deadline,
                        tz: scope.tz,
                    };
                    s.get(key).clone()
                };
                items.sort_by(|a, b| compare(&key_of(a), &key_of(b)));
            }
            let cap = match limit {
                None => MAX_EACH,
                Some(Limit::Number(n)) => *n,
                Some(Limit::Path(p)) => scope
                    .get(p)
                    .as_u64()
                    .map(|n| n as usize)
                    .unwrap_or(MAX_EACH),
            }
            .min(MAX_EACH);
            // An item whose `when` is false is skipped before the limit is counted, so a
            // filtered list still shows up to `limit` entries.
            let rendered: Vec<View> = items
                .into_iter()
                .filter_map(|v| {
                    let s = Scope {
                        root: scope.root,
                        item: Some(v),
                        vars: scope.vars,
                        deadline: scope.deadline,
                        tz: scope.tz,
                    };
                    render(item, &s, budget)
                })
                .take(cap)
                .collect();
            match (rendered.is_empty(), empty) {
                (true, Some(e)) => View::Text {
                    text: interp(e, scope),
                    style: TextStyle::Empty,
                },
                _ if rotate.is_some() => View::Slides {
                    every_secs: rotate.as_ref().map_or(0, |r| slide_secs(&interp(r, scope))),
                    items: rendered,
                },
                _ if *plain => View::Stack {
                    direction: Direction::Column,
                    sheet: false,
                    children: rendered,
                },
                _ => View::List { items: rendered },
            }
        }
    })
}

/// A floor plan's room as a screen draws it (D58): its name and shape (`rect` [x, y, w, h] or
/// `points`), whether any of its lights is on (`lit`), whether there is motion in it (never who),
/// whether the display is in it (`here`), and what a tap asks for: `intent` on each of `lights`
/// (turn off the lit ones, or turn on all of them), as the display. No lights, no tap.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanRoom {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f64; 2]>,
    pub lit: bool,
    pub motion: bool,
    pub here: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lights: Vec<String>,
}

/// The `plan` widget's view from its data (see [`crate::floor_plan`]), or nothing when the data
/// isn't a plan.
fn plan_view(v: &Value, binding: Option<String>) -> Option<View> {
    let num = |v: &Value| v.as_f64().filter(|n| n.is_finite());
    let (width, height) = (num(&v["width"])?, num(&v["height"])?);
    let ids = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    let rooms = v["rooms"]
        .as_array()?
        .iter()
        .take(crate::pack::plan::MAX_ROOMS)
        .filter_map(|r| {
            let rect = r["rect"].as_array().and_then(|a| {
                let n: Vec<f64> = a.iter().filter_map(num).collect();
                (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
            });
            let points: Vec<[f64; 2]> = r["points"]
                .as_array()
                .into_iter()
                .flatten()
                .take(crate::pack::plan::MAX_POINTS)
                .filter_map(|p| Some([num(&p[0])?, num(&p[1])?]))
                .collect();
            if rect.is_none() && points.len() < 3 {
                return None;
            }
            let (lights, lit) = (ids(&r["lights"]), ids(&r["lit"]));
            let (intent, lights) = if !lit.is_empty() {
                (Some("lights.turn_off".to_string()), lit.clone())
            } else if !lights.is_empty() {
                (Some("lights.turn_on".to_string()), lights)
            } else {
                (None, Vec::new())
            };
            Some(PlanRoom {
                name: r["name"].as_str().unwrap_or_default().to_string(),
                rect,
                points: if rect.is_some() { Vec::new() } else { points },
                lit: !lit.is_empty(),
                motion: r["motion"].as_bool() == Some(true),
                here: r["here"].as_bool() == Some(true),
                intent,
                lights,
            })
        })
        .collect();
    Some(View::Plan {
        width,
        height,
        binding,
        rooms,
    })
}

/// How often a picture show moves on, from what its `rotate` renders to: 0 (stays on the first) for
/// 0 or anything that isn't a positive number, else between 5 seconds and a day.
fn slide_secs(s: &str) -> u32 {
    match s.trim().parse::<f64>() {
        Ok(n) if n.is_finite() && n > 0.0 => n.round().clamp(5.0, 86_400.0) as u32,
        _ => 0,
    }
}

fn compare(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => to_text(a).cmp(&to_text(b)),
    }
}

fn interp(t: &Interp, scope: &Scope) -> String {
    let mut out = String::new();
    for seg in &t.0 {
        match seg {
            Segment::Literal(s) => out.push_str(s),
            Segment::Binding(b) => {
                let mut v = scope.get(&b.path).clone();
                for f in &b.formatters {
                    v = apply(f, v, scope);
                }
                out.push_str(&to_text(&v));
            }
        }
        if out.chars().count() > MAX_TEXT {
            out = out.chars().take(MAX_TEXT).collect();
            break;
        }
    }
    out
}

fn to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(f)) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{f:.0}"),
            _ => n.to_string(),
        },
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn arg(a: &Arg, scope: &Scope) -> Value {
    match a {
        Arg::Literal(v) => v.clone(),
        Arg::Path(p) => scope.get(p).clone(),
    }
}

fn apply(f: &Formatter, v: Value, scope: &Scope) -> Value {
    let args: Vec<Value> = f.args.iter().map(|a| arg(a, scope)).collect();
    // A moment (RFC 3339), in the household's zone.
    let when = || {
        v.as_str()
            .and_then(|s| s.parse::<jiff::Timestamp>().ok())
            .map(|t| t.to_zoned(scope.tz.clone()))
    };
    match f.kind {
        FormatterKind::Time => {
            let Some(t) = when() else { return Value::Null };
            // "12h": 2:05 PM; "12h-short": 2:05 and "ampm": PM, for a clock that sets the two apart
            // (its digits large, the PM smaller beside them); anything else: 14:05.
            Value::String(match args.first().and_then(|a| a.as_str()) {
                Some("12h") => t.strftime("%-I:%M %p").to_string(),
                Some("12h-short") => t.strftime("%-I:%M").to_string(),
                Some("ampm") => t.strftime("%p").to_string(),
                _ => t.strftime("%H:%M").to_string(),
            })
        }
        FormatterKind::Date => {
            // A moment (its day in the household's zone), or a plain date (YYYY-MM-DD, as all-day
            // events and forecasts use), which is already a day and is shown as it is.
            let day = when().map(|t| t.date()).or_else(|| {
                v.as_str()
                    .filter(|s| s.len() == 10)
                    .and_then(|s| s.parse::<jiff::civil::Date>().ok())
            });
            let Some(d) = day else { return Value::Null };
            Value::String(match args.first().and_then(|a| a.as_str()) {
                Some("short") => d.strftime("%a %-d %b").to_string(),
                Some("weekday") => d.strftime("%A").to_string(),
                // For a week's and a month's days: "Sat", "5", and the month's name with its year.
                Some("weekday-short") => d.strftime("%a").to_string(),
                Some("day-number") => d.strftime("%-d").to_string(),
                Some("month") => d.strftime("%B %Y").to_string(),
                // The day itself, as an intent takes it (YYYY-MM-DD): that day, or the next.
                Some("day") => d.to_string(),
                Some("next-day") => match d.tomorrow() {
                    Ok(n) => n.to_string(),
                    Err(_) => return Value::Null,
                },
                _ => d.strftime("%A, %-d %B %Y").to_string(),
            })
        }
        FormatterKind::Duration => {
            // Seconds as M:SS, or H:MM:SS from an hour up.
            let Some(n) = v.as_f64().filter(|n| n.is_finite() && *n >= 0.0) else {
                return Value::Null;
            };
            let s = n.round() as u64;
            let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
            Value::String(if h > 0 {
                format!("{h}:{m:02}:{sec:02}")
            } else {
                format!("{m}:{sec:02}")
            })
        }
        FormatterKind::Number => {
            let Some(n) = v.as_f64() else {
                return Value::Null;
            };
            match args.first().and_then(|a| a.as_u64()) {
                Some(places) => Value::String(format!("{n:.*}", places.min(6) as usize)),
                None => v,
            }
        }
        FormatterKind::Plural => {
            let one = v.as_f64() == Some(1.0);
            args[if one { 0 } else { 1 }].clone()
        }
        FormatterKind::Truncate => {
            let max = args[0].as_u64().unwrap_or(0) as usize;
            let s = to_text(&v);
            if s.chars().count() > max {
                Value::String(s.chars().take(max).collect::<String>() + "…")
            } else {
                Value::String(s)
            }
        }
        FormatterKind::Default => {
            if to_text(&v).is_empty() {
                args[0].clone()
            } else {
                v
            }
        }
        FormatterKind::Count => match &v {
            Value::Array(a) => Value::from(a.len()),
            _ => Value::from(0),
        },
        // A number plus another (a step, such as a volume button's 10 or -10); whole numbers
        // stay whole. Missing or not a number: missing.
        FormatterKind::Add => {
            let (Some(a), Some(b)) = (v.as_f64(), args[0].as_f64()) else {
                return Value::Null;
            };
            whole_or(a + b)
        }
        // A number held between two others (a volume between 0 and 100).
        FormatterKind::Clamp => {
            let (Some(n), Some(lo), Some(hi)) = (v.as_f64(), args[0].as_f64(), args[1].as_f64())
            else {
                return Value::Null;
            };
            if lo > hi {
                return Value::Null;
            }
            whole_or(n.clamp(lo, hi))
        }
    }
}

/// A finite number as a JSON value: an integer when it is whole, else as it is.
fn whole_or(n: f64) -> Value {
    if !n.is_finite() {
        return Value::Null;
    }
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::from(n as i64)
    } else {
        Value::from(n)
    }
}

/// A button's parameter as the intent takes it: a number for a number kind ("0-100", "number",
/// "integer") when the text reads as one, so a button can set a volume; else the text. The intent
/// checks it either way.
/// A card's on-screen choice is named with a-z, 0-9 and _, at most 32 characters.
fn choice_name(n: &str) -> Result<(), String> {
    if !n.is_empty()
        && n.len() <= 32
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        Ok(())
    } else {
        Err(format!(
            "a choice's name is a-z, 0-9 and _ (at most 32): \"{n}\""
        ))
    }
}

fn button_param(intent: &str, key: &str, text: String) -> Value {
    let kind = crate::intent::find(intent)
        .and_then(|i| {
            i.params
                .iter()
                .find(|(p, _)| p == key)
                .map(|(_, k)| k.clone())
        })
        .unwrap_or_default();
    let kind = kind.strip_suffix('?').unwrap_or(&kind);
    if matches!(kind, "0-100" | "number" | "integer") {
        let t = text.trim();
        if let Ok(n) = t.parse::<i64>() {
            return Value::from(n);
        }
        if let Ok(n) = t.parse::<f64>()
            && n.is_finite()
        {
            return Value::from(n);
        }
    }
    Value::String(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn t(src: &str) -> Template {
        Template::parse(src).unwrap_or_else(|e| panic!("template: {e}"))
    }

    fn err(src: &str) -> String {
        Template::parse(src).expect_err("must be refused")
    }

    #[test]
    fn an_image_comes_only_from_the_portals_media_route() {
        let tpl = t(r#"
[view]
type = "image"
src = "{{ settings.src }}"
alt = "{{ settings.alt | default \"A photo\" }}"
fit = "contain"
"#);
        let ok = tpl.render(&json!({ "settings": { "src": "/media/photos/p1" } }));
        assert_eq!(
            ok,
            View::Image {
                src: "/media/photos/p1".into(),
                alt: "A photo".into(),
                fit: Fit::Contain,
                video: None,
            }
        );
        for bad in [
            "https://elsewhere.example/a.jpg",
            "//elsewhere.example/a.jpg",
            "/api/v0/people",
            "/media/../d/x",
            "/media/a\tb",
            "",
            // Dot segments browsers resolve, encoded or before a query or fragment.
            "/media/%2e%2e/api/v0/people",
            "/media/.%2e/settings",
            "/media/%2E./x",
            "/media/..?x=1",
            "/media/..#x",
            "/media/a/.%2E",
            // Anything but the route's own shape.
            "/media/photos",
            "/media/photos/p1/x",
            "/media/photos/p1?x=1",
            "/media/photos/p1?size=small&x=1",
            "/media/photos/p1#f",
            "/media/Photos/p1",
            "/media/photos/p1.jpg",
            "/media/photos/p1?size=",
        ] {
            let v = tpl.render(&json!({ "settings": { "src": bad } }));
            assert!(!matches!(v, View::Image { .. }), "{bad:?}");
        }
        for good in ["/media/photos/p1", "/media/immich-1/a_B-9?size=thumbnail"] {
            let v = tpl.render(&json!({ "settings": { "src": good } }));
            assert!(matches!(v, View::Image { .. }), "{good:?}");
        }
        // As JSON, for the browser renderer.
        assert_eq!(
            serde_json::to_value(ok).unwrap(),
            json!({ "type": "image", "src": "/media/photos/p1", "alt": "A photo", "fit": "contain" })
        );
    }

    #[test]
    fn times_and_dates_are_in_the_household_s_zone_across_a_daylight_saving_change() {
        let tpl = t(r#"
[view]
type = "text"
text = "{{ settings.a | time }} {{ settings.a | date \"short\" }}; {{ settings.b | time }} {{ settings.b | time \"12h\" }}; {{ settings.c | date }}; {{ settings.d | date \"short\" }}"
"#);
        let data = json!({ "settings": {
            // The night the clocks go forward in Auckland: 01:30 at UTC+12, then 03:30 at UTC+13.
            "a": "2026-09-26T13:30:00Z",
            "b": "2026-09-26T14:30:00Z",
            // Late evening in UTC is already the next day there.
            "c": "2026-12-04T23:30:00Z",
            // A plain date is a day, not a moment: shown as it is.
            "d": "2026-12-05",
        } });
        let tz = jiff::tz::TimeZone::get("Pacific/Auckland").unwrap();
        assert_eq!(
            tpl.render_in(&data, &tz),
            View::Text {
                text: "01:30 Sun 27 Sep; 03:30 3:30 AM; Saturday, 5 December 2026; Sat 5 Dec"
                    .into(),
                style: TextStyle::Body
            }
        );
        // The same moments in UTC.
        assert_eq!(
            tpl.render(&data),
            View::Text {
                text: "13:30 Sat 26 Sep; 14:30 2:30 PM; Friday, 4 December 2026; Sat 5 Dec".into(),
                style: TextStyle::Body
            }
        );
    }

    #[test]
    fn dates_and_durations() {
        let tpl = t(r#"
[view]
type = "text"
text = "{{ settings.d | date \"short\" }}; {{ settings.t | date \"weekday\" }}; {{ settings.d | date }}; {{ settings.s | duration }}; {{ settings.h | duration }}; {{ settings.x | duration }}"
"#);
        let v = tpl.render(&json!({ "settings": {
            "d": "2026-12-05", "t": "2026-12-04T23:30:00Z", "s": 75, "h": 3725, "x": "soon",
        } }));
        assert_eq!(
            v,
            View::Text {
                text: "Sat 5 Dec; Friday; Saturday, 5 December 2026; 1:15; 1:02:05; ".into(),
                style: TextStyle::Body
            }
        );
        // A week's and a month's days.
        let tpl = t(r#"
[view]
type = "text"
text = "{{ settings.d | date \"weekday-short\" }} {{ settings.d | date \"day-number\" }}; {{ settings.d | date \"month\" }}"
"#);
        let v = tpl.render(&json!({ "settings": { "d": "2026-12-05" } }));
        assert_eq!(
            v,
            View::Text {
                text: "Sat 5; December 2026".into(),
                style: TextStyle::Body
            }
        );
    }

    #[test]
    fn binds_formats_and_repeats() {
        let tpl = t(r#"
            [view]
            type = "stack"
            children = [
              { type = "text", style = "title", text = "{{ list.name }} ({{ list.items | count }} {{ list.items | count | plural \"item\" \"items\" }})" },
              { type = "list", each = "list.items", sort = "item.text", limit = "settings.max", item = { type = "text", text = "{{ item.text | truncate 4 }}" } },
            ]
        "#);
        let v = tpl.render(&json!({
            "list": { "name": "Jobs", "items": [{ "text": "zeta" }, { "text": "alphabet" }, { "text": "mid" }] },
            "settings": { "max": 2 }
        }));
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({ "type": "stack", "direction": "column", "children": [
                { "type": "text", "style": "title", "text": "Jobs (3 items)" },
                { "type": "list", "items": [
                    { "type": "text", "style": "body", "text": "alph…" },
                    { "type": "text", "style": "body", "text": "mid" },
                ]},
            ]})
        );
    }

    #[test]
    fn add_and_clamp_step_a_number_and_hold_it_in_range() {
        let tpl = t(r#"
[view]
type = "text"
text = "{{ settings.v | add -10 | clamp 0 100 }} {{ settings.v | add 10 | clamp 0 100 }} {{ settings.w | add 1.5 }} {{ settings.none | add 1 | default \"-\" }}"
"#);
        let View::Text { text, .. } = tpl.render(&json!({ "settings": { "v": 95, "w": 2 } }))
        else {
            panic!()
        };
        assert_eq!(text, "85 100 3.5 -");
        let View::Text { text, .. } = tpl.render(&json!({ "settings": { "v": 4, "w": "x" } }))
        else {
            panic!()
        };
        assert_eq!(text, "0 14  -");
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ settings.v | add }}\"\n").contains("takes")
        );
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ settings.v | clamp 1 }}\"\n")
                .contains("takes")
        );
    }

    #[test]
    fn a_button_sends_a_number_where_its_intent_takes_one() {
        let tpl = t(r#"
[view]
type = "button"
text = "+"
intent = "media_player.set_volume"
params = { player = "{{ settings.id }}", volume = "{{ settings.volume | add 10 | clamp 0 100 }}" }
"#);
        let View::Button { params, .. } =
            tpl.render(&json!({ "settings": { "id": "42", "volume": 35 } }))
        else {
            panic!()
        };
        // An id stays text, even when it looks like a number; the volume is a number.
        assert_eq!(params["player"], json!("42"));
        assert_eq!(params["volume"], json!(45));
        // Text that isn't a number stays text, and the intent refuses it.
        let View::Button { params, .. } = tpl.render(&json!({ "settings": { "id": "k" } })) else {
            panic!()
        };
        assert_eq!(params["volume"], json!(""));
    }

    #[test]
    fn formats_time_and_date_and_applies_conditions() {
        let tpl = t(r#"
            [view]
            type = "stack"
            children = [
              { type = "text", text = "{{ now | time settings.hour_cycle }}" },
              { type = "text", when = "settings.show_date", text = "{{ now | date }}" },
              { type = "badge", when = "settings.hour_cycle == \"12h\"", tone = "accent", text = "12h" },
              { type = "text", when = "!has(settings.missing)", text = "{{ settings.missing | default \"none\" }}" },
            ]
        "#);
        let data = |cycle: &str, date: bool| json!({ "now": "2026-12-03T14:05:00Z", "settings": { "hour_cycle": cycle, "show_date": date } });
        let texts = |v: View| match v {
            View::Stack { children, .. } => children
                .into_iter()
                .map(|c| match c {
                    View::Text { text, .. } | View::Badge { text, .. } => text,
                    other => panic!("unexpected {other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            texts(tpl.render(&data("24h", true))),
            ["14:05", "Thursday, 3 December 2026", "none"]
        );
        assert_eq!(
            texts(tpl.render(&data("12h", false))),
            ["2:05 PM", "12h", "none"]
        );
        // A clock can set a 12-hour time's digits and its AM/PM apart.
        let parts = t(r#"
            [view]
            type = "stack"
            children = [
              { type = "text", text = "{{ now | time \"12h-short\" }}" },
              { type = "text", text = "{{ now | time \"ampm\" }}" },
            ]
        "#);
        assert_eq!(texts(parts.render(&data("12h", false))), ["2:05", "PM"]);
    }

    #[test]
    fn a_button_names_a_capabilitys_intent_and_its_params() {
        let tpl = t(r#"
            [view]
            type = "button"
            text = "Done"
            intent = "tasks.complete_item"
            binding = "{{ source.binding }}"
            params = { list = "{{ settings.list }}", item = "{{ settings.item }}" }
        "#);
        let v = tpl.render(&json!({
            "source": { "binding": "chores" },
            "settings": { "list": "chores", "item": "c1" },
        }));
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({ "type": "button", "text": "Done", "intent": "tasks.complete_item",
                    "binding": "chores", "params": { "list": "chores", "item": "c1" } })
        );
        // No binding in the data: the button names none, and the default binding is used.
        match tpl.render(&json!({ "settings": { "list": "l", "item": "i" } })) {
            View::Button { binding, .. } => assert_eq!(binding, None),
            other => panic!("{other:?}"),
        }

        let button = |intent: &str, params: &str| {
            format!(
                "[view]\ntype = \"button\"\ntext = \"x\"\nintent = \"{intent}\"\nparams = {{ {params} }}\n"
            )
        };
        // Only a capability's intent: never a setting, a grant or an unknown name.
        for intent in [
            "settings.bind",
            "grants.change",
            "ledger.post",
            "tasks.nope",
            "{{ settings.i }}",
        ] {
            let e = err(&button(intent, ""));
            assert!(e.contains("not a capability's intent"), "{intent}: {e}");
        }
        // A reward's intents may be named (the screen sends them, with a PIN, to the rewards
        // endpoints), with their own parameters only.
        for (intent, params) in [
            ("rewards.request", "reward = \"{{ settings.id }}\""),
            ("rewards.withdraw", "request = \"{{ settings.id }}\""),
            (
                "rewards.decide",
                "request = \"{{ settings.id }}\", answer = \"yes\"",
            ),
        ] {
            Template::parse(&button(intent, params)).unwrap_or_else(|e| panic!("{intent}: {e}"));
        }
        assert!(err(&button("rewards.request", "person = \"x\"")).contains("person"));
        // Only the intent's own parameters.
        let e = err(&button(
            "tasks.complete_item",
            "list = \"a\", owner = \"b\"",
        ));
        assert!(e.contains("takes no parameter owner"), "{e}");
    }

    #[test]
    fn a_limit_counts_the_entries_shown_not_the_ones_a_when_skips() {
        let tpl = t(r#"
            [view]
            type = "list"
            each = "list.items"
            limit = 2
            empty = "None in {{ settings.group }}"
            item = { type = "text", when = "item.group == settings.group", text = "{{ item.text }}" }
        "#);
        let items: Vec<_> = (0..6)
            .map(|i| json!({ "text": format!("x{i}"), "group": if i < 4 { "a" } else { "b" } }))
            .collect();
        let shown = |group: &str| match tpl
            .render(&json!({ "list": { "items": items }, "settings": { "group": group } }))
        {
            View::List { items } => items.len(),
            View::Text { text, .. } => {
                assert_eq!(text, format!("None in {group}"));
                0
            }
            other => panic!("{other:?}"),
        };
        // Group b's two entries come after four skipped ones, and the limit still lets both show.
        assert_eq!(shown("a"), 2);
        assert_eq!(shown("b"), 2);
        assert_eq!(shown("c"), 0);
    }

    #[test]
    fn an_empty_list_shows_its_empty_text_and_missing_values_render_empty() {
        let tpl = t(r#"
            [view]
            type = "list"
            each = "list.items"
            empty = "Nothing on {{ list.name }}"
            item = { type = "text", text = "{{ item.text }}" }
        "#);
        assert_eq!(
            tpl.render(&json!({ "list": { "name": "Shopping", "items": [] } })),
            View::Text {
                text: "Nothing on Shopping".into(),
                style: TextStyle::Empty
            }
        );
        assert_eq!(
            tpl.render(&json!({})),
            View::Text {
                text: "Nothing on ".into(),
                style: TextStyle::Empty
            }
        );
    }

    #[test]
    fn refuses_what_is_not_a_view() {
        assert!(err("[view]\ntype = \"script\"\n").contains("script"));
        assert!(err("[view]\ntype = \"text\"\ntext = \"x\"\nhtml = \"<b>\"\n").contains("html"));
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ env.secret }}\"\n")
                .contains("starts with one of")
        );
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ item.text }}\"\n")
                .contains("only available inside")
        );
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ now | exec \\\"x\\\" }}\"\n")
                .contains("unknown formatter")
        );
        assert!(
            err("[view]\ntype = \"text\"\ntext = \"{{ now | truncate }}\"\n").contains("takes")
        );
        assert!(err("[view]\ntype = \"text\"\ntext = \"{{ now \"\n").contains("not closed"));
        assert!(
            err("[view]\ntype = \"text\"\nwhen = \"forecast.temp > 3\"\ntext = \"x\"\n")
                .contains("unknown name")
        );
        assert!(!err("[view]\ntype = \"text\"\nwhen = \"now >\"\ntext = \"x\"\n").is_empty());
        let mut deep = String::from("[view]\n");
        let mut node = String::from("{ type = \"text\", text = \"x\" }");
        for _ in 0..MAX_DEPTH {
            node = format!("{{ type = \"stack\", children = [{node}] }}");
        }
        deep.push_str(&format!("type = \"stack\"\nchildren = [{node}]\n"));
        assert!(err(&deep).contains("deeper"));
    }

    #[test]
    fn a_huge_list_is_cut_to_the_limits() {
        let tpl = t(r#"
            [view]
            type = "list"
            each = "list.items"
            limit = 100000
            item = { type = "stack", children = [{ type = "text", text = "{{ item }}" }, { type = "text", text = "{{ item }}" }] }
        "#);
        let items: Vec<Value> = (0..5000).map(Value::from).collect();
        let View::List { items } = tpl.render(&json!({ "list": { "items": items } })) else {
            panic!("a list");
        };
        assert!(items.len() <= MAX_EACH);
        let nodes: usize = items
            .iter()
            .map(|i| match i {
                View::Stack { children, .. } => 1 + children.len(),
                _ => 1,
            })
            .sum();
        assert!(nodes < MAX_NODES);
    }

    #[test]
    fn a_rotating_list_shows_its_items_one_at_a_time() {
        let tpl = t(r#"
            [view]
            type = "list"
            each = "list.items"
            rotate = "{{ settings.every_secs | default 30 }}"
            empty = "Nothing yet."
            item = { type = "text", when = "item != \"skip\"", text = "{{ item }}" }
        "#);
        let slides = |items: Value, settings: Value| {
            tpl.render(&json!({ "list": { "items": items }, "settings": settings }))
        };
        let words = |v: &[View]| {
            v.iter()
                .map(|i| match i {
                    View::Text { text, .. } => text.clone(),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        // Every item it may show (the ones whose `when` holds), in order, with how often it moves on.
        let View::Slides { every_secs, items } = slides(json!(["a", "skip", "b", "c"]), json!({}))
        else {
            panic!("slides");
        };
        assert_eq!(
            (every_secs, words(&items)),
            (30, vec!["a".into(), "b".into(), "c".into()])
        );
        for (setting, secs) in [
            (json!(120), 120),
            (json!(0), 0),
            (json!(1), 5),
            (json!(-3), 0),
            (json!(1_000_000), 86_400),
            (json!("often"), 0),
        ] {
            let View::Slides { every_secs, .. } =
                slides(json!(["a"]), json!({ "every_secs": setting }))
            else {
                panic!("slides");
            };
            assert_eq!(every_secs, secs, "{setting}");
        }
        // Nothing to show is still the empty text, not an empty picture show.
        assert_eq!(
            slides(json!([]), json!({})),
            View::Text {
                text: "Nothing yet.".into(),
                style: TextStyle::Empty
            }
        );
        assert_eq!(
            serde_json::to_value(slides(json!(["a"]), json!({}))).unwrap()["type"],
            json!("slides")
        );
    }

    #[test]
    fn a_slider_sets_a_0_100_parameter_with_the_others_as_a_button_would() {
        let tpl = t(r#"
            [view]
            type = "slider"
            label = "{{ settings.name }} brightness"
            value = "{{ settings.level }}"
            intent = "lights.set_brightness"
            param = "brightness"
            binding = "{{ settings.b }}"
            params = { light = "{{ settings.id }}" }
        "#);
        let v = tpl.render(
            &json!({ "settings": { "name": "Lamp", "level": 42.4, "b": "ha", "id": "lamp" } }),
        );
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({ "type": "slider", "label": "Lamp brightness", "value": 42, "step": 5,
                    "intent": "lights.set_brightness", "param": "brightness", "binding": "ha",
                    "params": { "light": "lamp" } })
        );
        // Held between 0 and 100; not a number: no slider.
        let v = tpl.render(&json!({ "settings": { "name": "L", "level": 140, "id": "l" } }));
        assert!(matches!(v, View::Slider { value: 100, .. }), "{v:?}");
        let v = tpl.render(&json!({ "settings": { "name": "L", "level": "bright", "id": "l" } }));
        assert!(!matches!(v, View::Slider { .. }), "{v:?}");
        // Only a capability's 0-100 parameter, and only that intent's other parameters.
        let bad = |extra: &str| {
            Template::parse(&format!(
                "[view]\ntype = \"slider\"\nlabel = \"x\"\nvalue = \"1\"\n{extra}\n"
            ))
            .expect_err("refused")
        };
        assert!(
            bad("intent = \"lights.set_brightness\"\nparam = \"light\"").contains("isn't a 0-100")
        );
        assert!(bad("intent = \"lights.set_brightness\"\nparam = \"brightness\"\nparams = { brightness = \"1\" }").contains("no other parameter"));
        assert!(
            bad("intent = \"lights.turn_on\"\nparam = \"level\"").contains("no parameter level")
        );
        assert!(
            bad("intent = \"lights.set_brightness\"\nparam = \"brightness\"\nstep = 0")
                .contains("step")
        );
    }

    #[test]
    fn a_countdown_is_to_a_moment_with_its_chime() {
        let tpl = t(r#"
            [view]
            type = "countdown"
            until = "{{ settings.until }}"
            now = "{{ settings.now }}"
            chime = "timer:{{ settings.id }}"
        "#);
        // How long is left by the server's clock goes along, so the screen counts from that.
        let v = tpl.render(&json!({ "settings": {
            "until": "2026-12-11T21:35:41+00:00", "now": "2026-12-11T21:35:00Z", "id": "t1"
        } }));
        assert_eq!(
            v,
            View::Countdown {
                until: "2026-12-11T21:35:41Z".into(),
                left_ms: Some(41_000),
                chime: Some("timer:t1".into())
            }
        );
        assert_eq!(
            serde_json::to_value(&v).unwrap(),
            json!({ "type": "countdown", "until": "2026-12-11T21:35:41Z", "left_ms": 41000, "chime": "timer:t1" })
        );
        // Without the server's time, the screen counts by its own clock.
        let v = tpl.render(&json!({ "settings": { "until": "2026-12-11T21:35:41Z", "id": "t1" } }));
        assert!(matches!(v, View::Countdown { left_ms: None, .. }), "{v:?}");
        // Not a moment: no countdown at all (the card's other widgets still show).
        let v = tpl.render(&json!({ "settings": { "until": "in a minute", "id": "t1" } }));
        assert!(!matches!(v, View::Countdown { .. }), "{v:?}");
    }

    #[test]
    fn an_entry_and_a_choice_are_checked_like_a_button() {
        let tpl = t(r#"
            [view]
            type = "stack"
            children = [
              { type = "entry", label = "Add to {{ settings.name }}", intent = "tasks.add_item", param = "text", params = { list = "{{ settings.id }}" } },
              { type = "choose", name = "speaker", value = "a", text = "A", initial = "{{ settings.p }}" },
              { type = "button", text = "Play", intent = "media_player.play", params = { player = "{{ settings.p }}" }, choose = { player = "speaker" } },
            ]
        "#);
        let v = serde_json::to_value(
            tpl.render(&json!({ "settings": { "name": "Groceries", "id": "g", "p": "b" } })),
        )
        .unwrap();
        assert_eq!(
            v["children"][0],
            json!({ "type": "entry", "label": "Add to Groceries", "button": "Add", "intent": "tasks.add_item", "param": "text", "params": { "list": "g" } })
        );
        assert_eq!(
            v["children"][1],
            json!({ "type": "choose", "name": "speaker", "value": "a", "text": "A", "initial": "b" })
        );
        assert_eq!(v["children"][2]["choose"], json!({ "player": "speaker" }));
        let bad = |node: &str| {
            Template::parse(&format!("[view]\ntype = \"stack\"\nchildren = [{node}]\n"))
                .expect_err("refused")
        };
        assert!(
            bad(r#"{ type = "entry", label = "x", intent = "tasks.add_item", param = "list" }"#)
                .contains("isn't a text parameter")
        );
        assert!(bad(r#"{ type = "entry", label = "x", intent = "tasks.add_item", param = "text", params = { text = "y" } }"#).contains("no other parameter"));
        assert!(
            bad(r#"{ type = "entry", label = "x", intent = "settings.bind", param = "text" }"#)
                .contains("not a capability's intent")
        );
        assert!(
            bad(
                r#"{ type = "choose", name = "Speaker!", value = "a", text = "A", initial = "a" }"#
            )
            .contains("a choice's name")
        );
        assert!(bad(r#"{ type = "button", text = "x", intent = "media_player.play", choose = { volume = "s" } }"#).contains("takes no parameter volume"));
    }

    #[test]
    fn a_day_for_an_intent_today_or_the_next() {
        let tpl = t(r#"
            [view]
            type = "stack"
            children = [
              { type = "text", text = "{{ settings.moment | date \"day\" }}" },
              { type = "text", text = "{{ settings.moment | date \"next-day\" }}" },
              { type = "text", text = "{{ settings.d | date \"next-day\" }}" },
            ]
        "#);
        let words = |v: View| match v {
            View::Stack { children, .. } => children
                .into_iter()
                .map(|c| match c {
                    View::Text { text, .. } => text,
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        // In the household's zone: 23:30 UTC is already the next day in Tokyo.
        let tz = jiff::tz::TimeZone::get("Asia/Tokyo").unwrap();
        let v = tpl.render_in(
            &json!({ "settings": { "moment": "2026-12-31T23:30:00Z", "d": "2026-02-28" } }),
            &tz,
        );
        assert_eq!(words(v), ["2027-01-01", "2027-01-02", "2026-03-01"]);
    }

    #[test]
    fn an_entry_takes_a_choice_like_a_button() {
        let tpl = t(r#"
            [view]
            type = "entry"
            label = "Add"
            intent = "calendar.add_event"
            param = "title"
            params = { start = "2026-12-05" }
            choose = { start = "day" }
        "#);
        let v = serde_json::to_value(tpl.render(&json!({}))).unwrap();
        assert_eq!(v["choose"], json!({ "start": "day" }));
        let err = Template::parse(
            "[view]\ntype = \"entry\"\nlabel = \"x\"\nintent = \"calendar.add_event\"\nparam = \"title\"\nchoose = { title = \"day\" }\n",
        )
        .expect_err("refused");
        assert!(err.contains("no other parameter title"), "{err}");
    }

    #[test]
    fn a_picture_carries_a_clip_only_as_its_own_on_the_portal() {
        let tpl = t(r#"
[view]
type = "image"
src = "{{ settings.src }}"
video = "{{ settings.video }}"
"#);
        let draw = |src: &str, video: &str| {
            tpl.render(&json!({ "settings": { "src": src, "video": video } }))
        };
        assert_eq!(
            draw("/media/photos/c1", "/media/photos/c1/clip"),
            View::Image {
                src: "/media/photos/c1".into(),
                alt: String::new(),
                fit: Fit::default(),
                video: Some("/media/photos/c1/clip".into()),
            }
        );
        // The still at a size: its clip is still its own.
        assert!(matches!(
            draw("/media/photos/c1?size=preview", "/media/photos/c1/clip"),
            View::Image { video: Some(_), .. }
        ));
        for bad in [
            "/media/photos/c2/clip",
            "/media/other/c1/clip",
            "/media/photos/c1/clip?x=1",
            "/media/photos/c1",
            "https://elsewhere.example/c1.mp4",
            "/media/photos/c1/clip/..",
            "",
        ] {
            assert!(
                matches!(
                    draw("/media/photos/c1", bad),
                    View::Image { video: None, .. }
                ),
                "{bad:?}"
            );
        }
    }
}
