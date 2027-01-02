//! Intents (D44): every action anyone takes through Den Dash is a named intent with a sensitivity
//! flag, checked against the actor's grants and written to the event log.
//!
//! - **Named.** A capability's actions become `<capability>.<action>` (`lights.turn_on`,
//!   `tasks.remove_item`), and the core's own changes are intents too (`settings.bind`, ...).
//!   Milestone 2's MCP server exposes this same list unchanged.
//! - **Granted, failing closed.** An actor may request an intent only if a grant allows it. With no
//!   grant, or an actor Den Dash doesn't know, the answer is no.
//! - **Sensitive intents wait for an adult.** A sensitive intent is never executed on request: it
//!   becomes a *proposal*, and runs only when an adult confirms it in a separate request, before it
//!   expires. The defaults follow D44 (deletions; people, roles, grants, plugins and settings;
//!   later locks, doors, alarms, cameras, money and messages outside the house), and an admin can
//!   move any intent either way.
//! - **Logged.** Every request, denial, proposal, confirmation, refusal and outcome goes to the
//!   event log with the actor, so an agent or a robot acts through the same door as a finger.

use crate::capability::{Action, Binding, Capability};
use crate::pack::Registry;
use crate::store::rewards::{Refusal, Refused};
use crate::store::{Store, StoreError};
use serde::Serialize;

/// How long a proposal waits for an adult.
pub const PROPOSAL_TTL_SECS: i64 = 15 * 60;

/// What a requester can make Den Dash write in the log is bounded: names longer than this are cut.
const MAX_LOGGED: usize = 100;

/// A requester-supplied string, cut to [`MAX_LOGGED`] characters for the log.
fn bounded(s: &str) -> String {
    if s.chars().count() <= MAX_LOGGED {
        s.to_string()
    } else {
        s.chars().take(MAX_LOGGED).collect::<String>() + "…"
    }
}

/// An intent Den Dash knows.
#[derive(Debug, Clone, Serialize)]
pub struct Intent {
    pub name: String,
    /// The capability whose provider carries it out, for capability intents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability: Option<Capability>,
    pub params: Vec<(String, String)>,
    /// Sensitive by default (D44).
    pub default_sensitive: bool,
}

/// The core's own changes: all sensitive by default (D44: people, roles, grants, plugins and
/// settings). The settings pages are an adult's own device, so an admin doing these there counts
/// as the adult's confirmation; any other actor would have to propose them.
const CORE: &[(&str, &[(&str, &str)])] = &[
    ("settings.bind", &[("binding", "id")]),
    ("settings.unbind", &[("binding", "id")]),
    ("grants.change", &[("subject", "text"), ("intent", "text")]),
    ("intents.set_sensitivity", &[("intent", "text")]),
    ("plugins.install", &[("url", "text"), ("commit", "text")]),
    ("people.change", &[("person", "id")]),
    ("tokens.issue", &[("person", "id")]),
    ("tokens.revoke", &[("token", "id")]),
];

/// Intents the core carries out itself (no provider, no binding): the ledger's (D16). Sensitive
/// by default (D44: ledger postings and approvals), so a posting is proposed and lands when an
/// adult confirms it. A negative amount takes away.
const CORE_RUN: &[(&str, &[(&str, &str)])] = &[(
    crate::ledger::POST,
    &[
        ("person", "id"),
        ("unit", "id"),
        ("amount", "integer"),
        ("memo", "text"),
    ],
)];

/// Ask for a reward (D50, ADR 0005): a person's own ask, at the wall, behind their PIN.
pub const REWARDS_REQUEST: &str = "rewards.request";
/// Withdraw one's own waiting request for a reward.
pub const REWARDS_WITHDRAW: &str = "rewards.withdraw";
/// An adult's yes or no to a request: on Settings, or at the panel with the display's PIN.
pub const REWARDS_DECIDE: &str = "rewards.decide";

/// An intent's parameters: each name, and its kind.
type Params = &'static [(&'static str, &'static str)];

/// The rewards' intents, with whether each is sensitive. An ask or a withdrawal only holds or
/// releases coins, so they are everyday; a decision spends them, so it is sensitive (D44, as
/// ledger postings are). None is ever a proposal: see [`at_the_wall`] and [`agent_callable`].
const REWARDS: &[(&str, Params, bool)] = &[
    (REWARDS_REQUEST, &[("reward", "id")], false),
    (REWARDS_WITHDRAW, &[("request", "id")], false),
    (REWARDS_DECIDE, &[("request", "id"), ("answer", "id")], true),
];

/// Say a fixed phrase on a satellite (D54). Not among [`all`], so nobody can ask for it, be granted
/// it or see it: only a clean-up sprint sends it ([`announce`]).
const ANNOUNCE: &str = "voice.announce";

/// Say `phrase`, one of Den Dash's own, on satellite `satellite` of `binding`, for a sprint.
pub(crate) fn announce(
    reg: &Registry,
    exec: &dyn Executor,
    binding: &Binding,
    satellite: &str,
    phrase: &str,
) -> Result<(), String> {
    let i = carried_out(ANNOUNCE).ok_or("nothing announces")?;
    let params = serde_json::json!({ "satellite": satellite, "message": phrase });
    let params = params.as_object().cloned().unwrap_or_default();
    exec.execute(reg, Some(binding), &i, &params).map(|_| ())
}

/// One line to the operator after an update (D66, ADR 0009), on the notify target picked on
/// Settings -> Updates. Den Dash's own, like [`ANNOUNCE`]: not among [`all`], so no agent, display
/// or grant can name it, and only [`update_notify`] sends it.
pub const UPDATE_NOTIFY: &str = "update.notify";

/// The provider `update.notify` goes through: Home Assistant's, whose notify services it lists.
pub const NOTIFY_PROVIDER: &str = "home-assistant/hub";

/// Send `line` to the notify target picked on Settings -> Updates (D66). Refused unless all of these
/// hold, whatever the caller passes:
/// - a target is stored, on a binding that is still Home Assistant's Voice satellites binding;
/// - the target is a plain notify service name (`notify.<name>`; `send_message`, which needs an
///   entity, excepted);
/// - Home Assistant lists that service now (the binding's current data, kept live by Home
///   Assistant's service events);
/// - the line is one line of up to 300 characters.
///
/// The manifest's `on_act` then pins the call to the notify domain and Den Dash's title, and the
/// component checks its own list again. Every send, refused or not, is logged.
pub fn update_notify(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    ints: &crate::integration_host::Integrations,
    line: &str,
) -> Result<Result<(), String>, StoreError> {
    let Some(t) = store.update_notify_target()? else {
        return Ok(Err("no notify target is picked".into()));
    };
    let sent = (|| -> Result<Result<(), String>, StoreError> {
        let b = store
            .binding(&t.binding)?
            .filter(|b| b.capability == Capability::Voice && b.provider == NOTIFY_PROVIDER);
        let Some(b) = b else {
            return Ok(Err(
                "the notify target's Home Assistant binding isn't there any more".to_string(),
            ));
        };
        let Some(name) = notify_service(&t.service) else {
            return Ok(Err(format!("{} isn't a notify service", t.service)));
        };
        let listed = match ints.read(&b).and_then(|r| r.data) {
            Some(crate::capability::Data::Voice(v)) => v.notify.iter().any(|n| n == name),
            _ => false,
        };
        if !listed {
            return Ok(Err(format!(
                "Home Assistant doesn't list {} now",
                t.service
            )));
        }
        if line.is_empty() || line.chars().count() > 300 || line.chars().any(char::is_control) {
            return Ok(Err(
                "a line to the operator is one line of up to 300 characters".into(),
            ));
        }
        let Some(i) = carried_out(UPDATE_NOTIFY) else {
            return Ok(Err("nothing sends update lines".into()));
        };
        let params = serde_json::json!({ "service": name, "message": line });
        let params = params.as_object().cloned().unwrap_or_default();
        Ok(exec.execute(reg, Some(&b), &i, &params).map(|_| ()))
    })()?;
    store.log(
        "den-dash",
        UPDATE_NOTIFY,
        &t.binding,
        &serde_json::json!({ "service": t.service, "sent": sent.is_ok(), "error": sent.as_ref().err() }),
    )?;
    Ok(sent)
}

/// The service name of notify target `target` (`notify.<name>`), if it is one a line may go to:
/// the notify domain only, and a plain name (1 to 64 of a-z, 0-9 and `_`), `send_message` excepted.
pub fn notify_service(target: &str) -> Option<&str> {
    let name = target.strip_prefix("notify.")?;
    let plain = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    (plain && name != "send_message").then_some(name)
}

/// The intent `name` as a provider carries it out: any capability's action, [`ANNOUNCE`] and
/// [`UPDATE_NOTIFY`] included, which [`find`] doesn't know. What a manifest's `on_act` may name.
pub(crate) fn carried_out(name: &str) -> Option<Intent> {
    if name == UPDATE_NOTIFY {
        return Some(Intent {
            name: UPDATE_NOTIFY.into(),
            capability: Some(Capability::Voice),
            params: vec![
                ("service".into(), "id".into()),
                ("message".into(), "text".into()),
            ],
            default_sensitive: true,
        });
    }
    if name != ANNOUNCE {
        return find(name);
    }
    let a = Capability::Voice.actions().iter();
    a.map(|a| from_action(Capability::Voice, a))
        .find(|i| i.name == name)
}

/// Every intent anyone may ask for: the capabilities' actions, then the core's.
pub fn all() -> Vec<Intent> {
    let mut out: Vec<Intent> = Capability::ALL
        .iter()
        .flat_map(|c| c.actions().iter().map(move |a| from_action(*c, a)))
        .filter(|i| i.name != ANNOUNCE)
        .collect();
    out.extend(
        CORE.iter()
            .chain(CORE_RUN)
            .chain(crate::chores::INTENTS)
            .map(|(name, params)| Intent {
                name: name.to_string(),
                capability: None,
                params: params
                    .iter()
                    .map(|(p, k)| (p.to_string(), k.to_string()))
                    .collect(),
                default_sensitive: true,
            }),
    );
    out.extend(REWARDS.iter().map(|(name, params, sensitive)| {
        Intent {
            name: name.to_string(),
            capability: None,
            params: params
                .iter()
                .map(|(p, k)| (p.to_string(), k.to_string()))
                .collect(),
            default_sensitive: *sensitive,
        }
    }));
    let everyday = crate::notes::INTENTS
        .iter()
        .chain(crate::sprint::INTENTS)
        .chain(crate::practice::INTENTS);
    out.extend(everyday.map(|(name, params)| {
        Intent {
            name: name.to_string(),
            capability: None,
            params: params
                .iter()
                .map(|(p, k)| (p.to_string(), k.to_string()))
                .collect(),
            default_sensitive: false,
        }
    }));
    out
}

fn from_action(c: Capability, a: &Action) -> Intent {
    Intent {
        name: format!("{}.{}", c.id(), a.name),
        capability: Some(c),
        params: a
            .params
            .iter()
            .map(|(p, k)| (p.to_string(), k.to_string()))
            .collect(),
        default_sensitive: a.sensitive,
    }
}

/// Whether the core carries out this intent itself (the ledger's, the chores' it keeps, and a
/// person's ask for a reward or its withdrawal).
fn core_runs(name: &str) -> bool {
    CORE_RUN.iter().any(|(n, _)| *n == name)
        || crate::chores::is_intent(name)
        || crate::sprint::is_intent(name)
        || at_the_wall(name)
}

/// Whether anyone but an admin on the settings pages may request this intent: a capability's
/// action, or one the core carries out itself (the ledger's, `chores.*`, a reward's ask). The
/// settings-page core changes are not, and nor is `rewards.decide`: an adult decides on Settings
/// or with the display's PIN, so an agent can't even propose it. The agent surface lists these,
/// less those only a person at the wall may make. Of the notes', only writing one (as a proposal).
pub fn agent_callable(i: &Intent) -> bool {
    i.capability.is_some() || core_runs(&i.name) || i.name == crate::notes::WRITE
}

/// Whether only a person at a paired screen, with their PIN typed for it, may make this intent
/// (ADR 0005): `rewards.request` and `rewards.withdraw`. Refused by the kind of actor, before
/// grants, for anyone else: no grant opens it, an agent's `*` included.
pub fn at_the_wall(name: &str) -> bool {
    name == REWARDS_REQUEST || name == REWARDS_WITHDRAW
}

pub fn find(name: &str) -> Option<Intent> {
    all().into_iter().find(|i| i.name == name)
}

/// Whether an intent is sensitive now: the admin's setting, else the D44 default. The rewards'
/// keep their default: an ask is never a proposal (an adult confirming it would ask in someone
/// else's name), and a decision is always an adult's.
pub fn is_sensitive(store: &Store, i: &Intent) -> Result<bool, StoreError> {
    if i.name.starts_with("rewards.") {
        return Ok(i.default_sensitive);
    }
    Ok(store
        .intent_sensitivity(&i.name)?
        .unwrap_or(i.default_sensitive))
}

/// [`is_sensitive`] for this actor: a note an agent or a robot writes waits for an adult unless an
/// admin set it otherwise (D53), where a person's at the wall is written at once.
pub fn is_sensitive_for(store: &Store, i: &Intent, actor: &Actor) -> Result<bool, StoreError> {
    if i.name == crate::notes::WRITE && matches!(actor, Actor::Service { .. }) {
        return Ok(store.intent_sensitivity(&i.name)?.unwrap_or(true));
    }
    is_sensitive(store, i)
}

/// Who is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// A person (or a service actor: an agent or a robot) on this install, by id.
    Person(String),
    /// The admin, signed in on the settings pages: an adult on their own device.
    Admin,
    /// A paired display, by id (D32). It acts with the grants of the roles its audience lets act
    /// there, never confirms a sensitive intent, and acts at all only when not locked (D37).
    Display(String),
    /// A service actor (an agent or a robot, D17) holding token `token`, through the MCP server
    /// (D18). With `for_person`, it acts for that person and may do only what both may do. It never
    /// confirms a sensitive intent.
    Service {
        person: String,
        token: String,
        for_person: Option<String>,
    },
    /// A person at a paired display, unlocked as them with their own PIN (D49, ADR 0004). The
    /// display first: every check that holds for [`Actor::Display`] holds for it unchanged (safe
    /// mode, what the display may see, never confirming). The person only narrows what may be done
    /// (both must allow it) and names who did it.
    AtDisplay { display: String, person: String },
}

impl Actor {
    /// The name the event log records.
    pub fn log_name(&self) -> String {
        match self {
            Actor::Person(id) => format!("person:{id}"),
            Actor::Admin => "admin".into(),
            Actor::Display(id) => format!("display:{id}"),
            Actor::Service {
                person,
                token,
                for_person: None,
            } => format!("person:{person} (token {token})"),
            Actor::Service {
                person,
                token,
                for_person: Some(f),
            } => format!("person:{person} (token {token}, for person:{f})"),
            Actor::AtDisplay { display, person } => {
                format!("person:{person} (at display:{display})")
            }
        }
    }

    /// For a person at a display (D49): the display and the person, as the event log keeps them
    /// beside the log name (never parsed from it).
    pub fn at_display(&self) -> Option<(&str, &str)> {
        match self {
            Actor::AtDisplay { display, person } => Some((display, person)),
            Actor::Person(_) | Actor::Admin | Actor::Display(_) | Actor::Service { .. } => None,
        }
    }

    /// The structured `{display, person}` a person at a display adds to the events they cause.
    pub fn at_display_detail(&self) -> Option<serde_json::Value> {
        self.at_display()
            .map(|(d, p)| serde_json::json!({ "display": d, "person": p }))
    }
}

/// The intents a role may request when an admin hasn't set that role's grants. Adults may do
/// anything (sensitive intents still wait for confirmation); children and guests the everyday
/// controls; service actors (agents, robots) nothing until granted.
pub fn default_grants(role: &str) -> &'static [&'static str] {
    match role {
        "adult" => &["*"],
        "child" => &[
            "lights.*",
            "media_player.*",
            "timers.*",
            "tasks.add_item",
            "tasks.complete_item",
            "tasks.reopen_item",
            REWARDS_REQUEST,
            REWARDS_WITHDRAW,
            "notes.*",
            crate::sprint::START,
            crate::sprint::STOP,
            "practice.*",
        ],
        "guest" => &["lights.*", "media_player.*", "timers.*"],
        _ => &[],
    }
}

/// Whether a grant pattern covers an intent: `*`, `<prefix>.*`, or the exact name.
pub fn pattern_matches(pattern: &str, intent: &str) -> bool {
    match pattern {
        "*" => true,
        p => match p.strip_suffix(".*") {
            Some(prefix) => intent
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.')),
            None => p == intent,
        },
    }
}

/// A grant pattern an admin may store: `*`, `<capability or core prefix>.*`, or an intent name.
pub fn valid_pattern(p: &str) -> bool {
    p == "*"
        || find(p).is_some()
        || p.strip_suffix(".*").is_some_and(|prefix| {
            all()
                .iter()
                .any(|i| i.name.starts_with(&format!("{prefix}.")))
        })
}

/// The role of an actor, or `None` when Den Dash doesn't know them (which denies everything). A
/// display has no role of its own.
fn role(store: &Store, actor: &Actor) -> Result<Option<String>, StoreError> {
    Ok(match actor {
        Actor::Admin => Some("adult".into()),
        Actor::Person(id) => store.person(id)?.map(|p| p.role),
        Actor::Display(_) => None,
        // A person at a display has no role of their own here: never an adult who confirms
        // (D49). What they may do is worked out in `allowed`, from both.
        Actor::AtDisplay { .. } => None,
        // Only while it is still a service actor on this install: a token outlives nothing.
        Actor::Service { person, .. } => store
            .person(person)?
            .map(|p| p.role)
            .filter(|r| r == "service"),
    })
}

/// The patterns a role may request: its stored grants, or its defaults if an admin never set them.
fn role_patterns(store: &Store, role: &str) -> Result<Vec<String>, StoreError> {
    let stored = store.grants(&format!("role:{role}"))?;
    Ok(if stored.is_empty() && !store.role_grants_set(role)? {
        default_grants(role).iter().map(|s| s.to_string()).collect()
    } else {
        stored
    })
}

/// Whether `actor` may request `intent`. A role's stored grants replace its defaults; a person's
/// own grants add to their role's. Unknown actors and unknown intents are never allowed.
pub fn allowed(store: &Store, actor: &Actor, intent: &str) -> Result<bool, StoreError> {
    if find(intent).is_none() {
        return Ok(false);
    }
    // A person at a display (D49): what the display may do there, and what the person may do,
    // both.
    if let Actor::AtDisplay { display, person } = actor {
        return Ok(allowed(store, &Actor::Display(display.clone()), intent)?
            && allowed(store, &Actor::Person(person.clone()), intent)?);
    }
    if let Actor::Display(id) = actor {
        // What the roles that may act there may do (D32, D37).
        let Some(d) = store.display(id)? else {
            return Ok(false);
        };
        let mut patterns = Vec::new();
        for r in &d.audience.act {
            patterns.extend(role_patterns(store, r.as_str())?);
        }
        return Ok(patterns.iter().any(|p| pattern_matches(p, intent)));
    }
    if let Actor::Service {
        person, for_person, ..
    } = actor
    {
        // The service actor's own grants, and when it acts for someone, theirs as well.
        if role(store, actor)?.is_none() || !allowed(store, &Actor::Person(person.clone()), intent)?
        {
            return Ok(false);
        }
        return match for_person {
            None => Ok(true),
            Some(f) => allowed(store, &Actor::Person(f.clone()), intent),
        };
    }
    let Some(role) = role(store, actor)? else {
        return Ok(false);
    };
    let mut patterns = role_patterns(store, &role)?;
    if let Actor::Person(id) = actor {
        patterns.extend(store.grants(&format!("person:{id}"))?);
    }
    Ok(patterns.iter().any(|p| pattern_matches(p, intent)))
}

/// The proposals waiting for an adult that a display with audience `see` may show: all of them
/// when only adults stand in front of it, else none (a proposal can name anyone's intent). Only a
/// notice: confirming stays on the settings pages.
pub fn waiting_for_audience(
    store: &Store,
    see: &[crate::fixture::Role],
) -> Result<Vec<crate::store::Proposal>, StoreError> {
    if see.is_empty() || see.iter().any(|r| *r != crate::fixture::Role::Adult) {
        return Ok(Vec::new());
    }
    store.waiting_proposals()
}

/// What an adults-only display shows of the agents' proposals waiting for an adult (step 1b): the
/// intent, the agent and the person it acts for, by name; never the parameters. Only proposals an
/// agent or robot (a service actor's token) made, on a binding the display's audience may see.
/// Read-only: confirming stays on the settings pages.
pub fn waiting_notice(
    store: &Store,
    d: &crate::store::DisplayView,
) -> Result<Vec<serde_json::Value>, StoreError> {
    let name = |id: &str| -> Result<Option<(String, String)>, StoreError> {
        Ok(store.person(id)?.map(|p| (p.name, p.role)))
    };
    let mut out = Vec::new();
    for p in waiting_for_audience(store, &d.audience.see)? {
        // `person:<id> (token <t>)` or `person:<id> (token <t>, for person:<f>)`: an agent's.
        let Some(rest) = p.proposed_by.strip_prefix("person:") else {
            continue;
        };
        let Some((agent, tail)) = rest.split_once(" (token ") else {
            continue;
        };
        let Some((agent_name, role)) = name(agent)? else {
            continue;
        };
        if role != "service" {
            continue;
        }
        let for_name = match tail.split_once(", for person:") {
            Some((_, f)) => name(f.trim_end_matches(')'))?.map(|(n, _)| n),
            None => None,
        };
        if let Some(b) = &p.binding {
            match store.binding(b)? {
                Some(b) if crate::web::audience_may_see(store, d, &b)? => {}
                _ => continue,
            }
        }
        out.push(serde_json::json!({
            "intent": p.intent,
            "from": agent_name,
            "for": for_name,
            "expires_at": p.expires_at,
        }));
    }
    Ok(out)
}

/// Only an adult can confirm a sensitive intent: an adult person, or the admin.
pub fn may_confirm(store: &Store, actor: &Actor) -> Result<bool, StoreError> {
    Ok(role(store, actor)?.as_deref() == Some("adult"))
}

/// Carries out an intent once it may run. Capability intents go to the provider of a binding.
pub trait Executor: Send + Sync {
    fn execute(
        &self,
        reg: &Registry,
        binding: Option<&Binding>,
        intent: &Intent,
        params: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String>;

    /// Whether the bound provider has a timer called `name` (or with that id), in any case:
    /// `timers.start` then starts it there, as it did before Den Dash kept timers itself
    /// (crate::timers). None by default.
    fn has_timer(&self, _reg: &Registry, _binding: &Binding, _name: &str) -> bool {
        false
    }

    /// The bound provider's calendar events, as its data shows them now: how a removal is shown
    /// (an event's title and start), and how a display finds the event it just added. None by
    /// default.
    fn calendar_events(
        &self,
        _reg: &Registry,
        _binding: &Binding,
    ) -> Vec<crate::capability::model::Event> {
        Vec::new()
    }
}

/// The executor the server uses: capability intents go to the binding's provider. Component
/// integrations that hold a connection carry them out through the integrations host; static
/// integrations serve data only, so they decline.
pub struct Providers {
    integrations: std::sync::Arc<crate::integration_host::Integrations>,
}

impl Providers {
    pub fn new(integrations: std::sync::Arc<crate::integration_host::Integrations>) -> Self {
        Self { integrations }
    }
}

impl Default for Providers {
    /// Providers with no running integrations: every intent is declined.
    fn default() -> Self {
        Self::new(std::sync::Arc::new(
            crate::integration_host::Integrations::inert(),
        ))
    }
}

impl Executor for Providers {
    fn execute(
        &self,
        reg: &Registry,
        binding: Option<&Binding>,
        intent: &Intent,
        params: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let Some(b) = binding else {
            return Err(format!("{} needs a binding", intent.name));
        };
        match reg.integration(&b.provider) {
            None => Err(format!("provider {} is not installed", b.provider)),
            Some(i) if i.entry.source == crate::pack::IntegrationSource::Component => {
                self.integrations.act(b, &intent.name, params)
            }
            // A sample list's items (its groceries) tick off (and back on) in memory, so "Done"
            // and its undo work on a sample install. The sample's chores are Den Dash's own.
            Some(i)
                if i.entry.source == crate::pack::IntegrationSource::Static
                    && crate::integration_host::Integrations::is_sample(b)
                    && (intent.name == "tasks.complete_item"
                        || intent.name == "tasks.reopen_item") =>
            {
                let text = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or_default();
                if intent.name == "tasks.reopen_item" {
                    return self
                        .integrations
                        .untick_sample(b, text("list"), text("item"));
                }
                let data = crate::capability::provider::read(reg, b)?;
                self.integrations
                    .tick_sample(b, &data, text("list"), text("item"))
            }
            Some(_) => Err(format!("{} takes no actions", b.provider)),
        }
    }

    /// Only a provider that acts (a component's) can start its own timer, so only its timers
    /// count; a static sample's never do.
    fn has_timer(&self, reg: &Registry, b: &Binding, name: &str) -> bool {
        let acts = reg
            .integration(&b.provider)
            .is_some_and(|i| i.entry.source == crate::pack::IntegrationSource::Component);
        if !acts {
            return false;
        }
        let name = name.trim();
        matches!(
            self.integrations.read(b).and_then(|r| r.data),
            Some(crate::capability::Data::Timers(t))
                if t.timers.iter().any(|x| x.id == name || x.name.trim().eq_ignore_ascii_case(name))
        )
    }

    fn calendar_events(
        &self,
        _reg: &Registry,
        b: &Binding,
    ) -> Vec<crate::capability::model::Event> {
        match self.integrations.read(b).and_then(|r| r.data) {
            Some(crate::capability::Data::Calendar(c)) => c.events,
            _ => Vec::new(),
        }
    }
}

/// What a request came to.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Outcome {
    /// Carried out.
    Executed { result: serde_json::Value },
    /// Carried out, but the provider failed.
    Failed { error: String },
    /// Sensitive: waiting for an adult to confirm proposal `id`; `already` when that same
    /// proposal was waiting already (nothing new was made).
    Proposed {
        id: String,
        expires_at: i64,
        already: bool,
    },
    /// Not allowed, or not valid.
    Denied { reason: String },
}

/// A request for an intent.
pub struct Request<'a> {
    pub actor: &'a Actor,
    pub intent: &'a str,
    /// For a capability intent, the binding whose provider carries it out; else the capability's
    /// default binding.
    pub binding: Option<&'a str>,
    pub params: serde_json::Map<String, serde_json::Value>,
}

/// Check the parameters against the intent's: exactly those keys, each of its kind.
fn check_params(
    i: &Intent,
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    for k in params.keys() {
        if !i.params.iter().any(|(p, _)| p == k) {
            return Err(format!("{} takes no parameter {}", i.name, bounded(k)));
        }
    }
    for (p, kind) in &i.params {
        // A kind ending in "?" may be left out.
        let (kind, optional) = match kind.strip_suffix('?') {
            Some(k) => (k, true),
            None => (kind.as_str(), false),
        };
        let v = match params.get(p) {
            Some(v) => v,
            None if optional => continue,
            None => return Err(format!("{} needs {p}", i.name)),
        };
        let ok = match kind {
            "id" => v
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 200 && !s.contains(char::is_control)),
            "text" => v.as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.chars().count() <= 500 && !s.contains(char::is_control)
            }),
            "number" => v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0),
            "0-100" => v.as_u64().is_some_and(|n| n <= 100),
            "integer" => v.as_i64().is_some_and(crate::pack::ledger::amount_ok),
            "when" => v.as_str().is_some_and(|s| when(s).is_some()),
            // An item a media provider plays from its catalog, never an address (D47).
            "item" => v.as_str().is_some_and(crate::capability::model::is_item_id),
            // A monthly chore's day: 1 to 31, or "last".
            "monthday" => crate::chores::month_day_param(v).is_some(),
            "yes or no" => v.as_str().is_some_and(|s| s == "yes" || s == "no"),
            "stroke" => v.is_object(),
            _ => false,
        };
        if !ok && kind == "monthday" {
            return Err(format!("{}: {p} must be 1 to 31, or last", i.name));
        }
        if !ok {
            return Err(format!("{}: {p} must be {kind}", i.name));
        }
    }
    Ok(())
}

/// A `when` parameter, read: a day (`2026-12-07`), a moment with its offset (RFC 3339), or a
/// time of day with no offset (`2026-12-07T21:30`, seconds optional), which is the household's.
#[derive(Debug, PartialEq)]
enum When {
    Day(jiff::civil::Date),
    Moment(jiff::Timestamp),
    Local(jiff::civil::DateTime),
}

fn when(s: &str) -> Option<When> {
    let s = s.trim();
    if s.len() == 10 {
        return s.parse::<jiff::civil::Date>().ok().map(When::Day);
    }
    // A time is written with a T (2026-12-07T21:30), as discover's time and RFC 3339 write it.
    if s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    if let Ok(t) = s.parse::<jiff::Timestamp>() {
        return Some(When::Moment(t));
    }
    // A civil time only: no offset and no zone name in brackets.
    if s.contains('[') || s.ends_with('Z') || s.get(10..).is_none_or(|t| t.contains(['+', '-'])) {
        return None;
    }
    s.parse::<jiff::civil::DateTime>().ok().map(When::Local)
}

/// `when` parameters as providers get them: a day as `YYYY-MM-DD`, anything with a time as an
/// RFC 3339 moment with the household's offset (a time given without one is the household's).
fn normalize_params(
    store: &Store,
    i: &Intent,
    params: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<Result<(), String>, StoreError> {
    for (p, kind) in &i.params {
        if kind.trim_end_matches('?') != "when" {
            continue;
        }
        let Some(w) = params.get(p).and_then(|v| v.as_str()).and_then(when) else {
            continue;
        };
        let tz = crate::zone::household(store)?.tz;
        let out = match w {
            When::Day(d) => d.to_string(),
            When::Moment(t) => t.to_zoned(tz).strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
            // A time in a daylight-saving gap moves forward, as clocks do; one jiff can't place at
            // all (out of range) is refused rather than passed on without an offset.
            When::Local(dt) => match dt.to_zoned(tz) {
                Ok(z) => z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
                Err(_) => {
                    return Ok(Err(format!(
                        "{}: {p} can't be placed in the household's time zone",
                        i.name
                    )));
                }
            },
        };
        params.insert(p.clone(), out.into());
    }
    Ok(Ok(()))
}

/// Request an intent. Never executes a sensitive one: that becomes a proposal.
pub fn request(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    r: Request<'_>,
) -> Result<Outcome, StoreError> {
    request_on(store, reg, exec, r, None)
}

/// As `request`, for an assistant answering `display`'s question: a proposal it makes is that
/// display's (it may be confirmed there with the display's PIN).
pub fn request_on(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    r: Request<'_>,
    display: Option<&str>,
) -> Result<Outcome, StoreError> {
    request_as(store, reg, exec, r, display, false)
}

/// A person's ask for a reward, or its withdrawal, at `display` (ADR 0005), once the screen has
/// checked the PIN they typed for it: the one way [`at_the_wall`] intents run. As
/// [`Actor::AtDisplay`], through the same path as any intent (grants, logging, `intent.executed`).
pub fn request_at_wall(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    display: &str,
    person: &str,
    intent: &str,
    params: serde_json::Map<String, serde_json::Value>,
) -> Result<Outcome, StoreError> {
    let actor = Actor::AtDisplay {
        display: display.to_string(),
        person: person.to_string(),
    };
    let r = Request {
        actor: &actor,
        intent,
        binding: None,
        params,
    };
    request_as(store, reg, exec, r, Some(display), true)
}

/// A refusal with a fixed code (ADR 0005): `intent.denied` of `intent` with only the code, the
/// ids in `extra` and, for a person at a display, theirs. The words go back to whoever asked and
/// never to the log, since they may name a person and their coins.
pub fn log_refusal(
    store: &Store,
    who: &str,
    intent: &str,
    at: Option<(&str, &str)>,
    x: &Refused,
    extra: serde_json::Value,
) -> Result<(), StoreError> {
    let mut detail = serde_json::json!({ "reason": x.reason.code() });
    if let Some((d, p)) = at {
        detail["display"] = d.into();
        detail["person"] = p.into();
    }
    if let (Some(o), serde_json::Value::Object(e)) = (detail.as_object_mut(), extra) {
        o.extend(e);
    }
    store.log(who, "intent.denied", intent, &detail)
}

/// [`log_refusal`], and the words back to whoever asked.
fn refusal(
    store: &Store,
    who: &str,
    intent: &str,
    at: Option<(&str, &str)>,
    x: &Refused,
) -> Result<Outcome, StoreError> {
    log_refusal(store, who, intent, at, x, serde_json::json!({}))?;
    Ok(Outcome::Denied {
        reason: x.message.clone(),
    })
}

/// Why a `rewards.*` intent can't be made by this actor, before grants (ADR 0005): an ask or a
/// withdrawal is only a person's at the wall with their PIN typed for it (`pin_typed`), and their
/// role must act on that display; a decision never comes this way at all.
fn wall_refusal(
    store: &Store,
    actor: &Actor,
    intent: &str,
    pin_typed: bool,
) -> Result<Option<Refused>, StoreError> {
    let kind = |m: &str| {
        Ok(Some(Refused {
            reason: Refusal::ActorKind,
            message: m.into(),
        }))
    };
    if intent == REWARDS_DECIDE {
        return kind("An adult decides on Settings, or at the panel with the display's PIN.");
    }
    if !at_the_wall(intent) {
        return Ok(None);
    }
    let (Actor::AtDisplay { display, person }, true) = (actor, pin_typed) else {
        return kind("Only a person at the wall asks, with their own PIN typed for it.");
    };
    let role = store.person(person)?.map(|p| p.role);
    let acts = match (store.display(display)?, role) {
        (Some(d), Some(role)) => d.audience.act.iter().any(|r| r.as_str() == role),
        _ => false,
    };
    Ok((!acts).then(|| Refused {
        reason: Refusal::Role,
        message: "You can't ask for rewards at this display.".into(),
    }))
}

fn request_as(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    r: Request<'_>,
    display: Option<&str>,
    pin_typed: bool,
) -> Result<Outcome, StoreError> {
    let who = r.actor.log_name();
    let at = r.actor.at_display();
    let deny = |reason: String| -> Result<Outcome, StoreError> {
        let mut detail = serde_json::json!({ "reason": bounded(&reason) });
        if let Some((d, p)) = at {
            detail["display"] = d.into();
            detail["person"] = p.into();
        }
        store.log(&who, "intent.denied", &bounded(r.intent), &detail)?;
        Ok(Outcome::Denied { reason })
    };
    let Some(i) = find(r.intent) else {
        return deny("no such intent".into());
    };
    // The rewards' are refused by the kind of actor first, whatever the grants.
    if let Some(x) = wall_refusal(store, r.actor, &i.name, pin_typed)? {
        return refusal(store, &who, &i.name, at, &x);
    }
    // The core's own changes are made on the settings pages, by an adult on their own device;
    // nothing carries them out through this path yet, so they are refused here rather than
    // proposed and then failing. The ledger's intents are carried out by the core itself.
    let from_screen = matches!(r.actor, Actor::Display(_) | Actor::AtDisplay { .. });
    if crate::notes::screen_only(&i.name) || crate::practice::is_intent(&i.name) {
        if !from_screen {
            return deny("only a paired screen does that".into());
        }
    } else if !agent_callable(&i) {
        return deny(format!("{} is made on the settings pages", i.name));
    }
    if !allowed(store, r.actor, &i.name)? {
        return deny("not granted".into());
    }
    if let Err(e) = check_params(&i, &r.params) {
        return deny(e);
    }
    let mut params = r.params.clone();
    if let Err(e) = normalize_params(store, &i, &mut params)? {
        return deny(e);
    }
    // The display asking, if one is: a screen acting itself, or the one an assistant is answering
    // on. A new event may go to a calendar its dinner card shows (D51), as well as to the one
    // picked on Settings.
    let asking = match r.actor {
        // A screen acting itself, or unlocked as a person there (D49): that display asks.
        Actor::Display(id) | Actor::AtDisplay { display: id, .. } => Some(id.as_str()),
        // Anyone else: the display an assistant is answering on, if any.
        Actor::Person(_) | Actor::Admin | Actor::Service { .. } => display,
    };
    let dinner = if i.name == ADD_EVENT {
        match dinner_target(store, &params, r.binding, asking)? {
            Ok(t) => t,
            Err(e) => return deny(e),
        }
    } else {
        None
    };
    if i.name == ADD_EVENT
        && let Err(e) = complete_event(store, &mut params, dinner.as_ref())?
    {
        return deny(e);
    }
    // A chore's change is checked before it is proposed, so the asker hears at once what is wrong
    // (in fixed words: a denial is logged). It is checked again when it is carried out.
    if crate::chores::is_intent(&i.name)
        && let Err(e) = crate::chores::check(store, reg, &i.name, &params)?
    {
        return deny(e);
    }
    if let Err(e) = crate::notes::check(store, &i.name, &params)? {
        return deny(e);
    }
    if i.name == REMOVE_EVENT
        && let Err(e) = complete_removal(store, &mut params)?
    {
        return deny(e);
    }
    let binding = match &dinner {
        // A display's dinner calendar: through the binding its dinner card reads.
        Some((b, _)) => match store
            .binding(b)?
            .filter(|b| b.capability == Capability::Calendar)
        {
            Some(b) => Some(b),
            None => return deny("that display's dinner calendar is no longer bound".into()),
        },
        None => match binding_for(store, &i, r.binding, &params)? {
            Ok(b) => b,
            Err(e) => return deny(e),
        },
    };
    // An event to remove must be on the calendar now; its title and start, read by Den Dash, go
    // with it, so the adult confirming it sees which event it is (never words the asker gave).
    if i.name == REMOVE_EVENT
        && let Err(e) = describe_event(reg, exec, binding.as_ref(), &mut params)
    {
        return deny(e);
    }
    if is_sensitive_for(store, &i, r.actor)? {
        // The same one already waiting (an assistant retrying): that one, not a copy.
        let (id, expires_at, already) = store.add_proposal_once(
            &crate::settings::new_token()[..32],
            &i.name,
            binding.as_ref().map(|b| b.id.as_str()),
            &params,
            &who,
            PROPOSAL_TTL_SECS,
            display,
            at,
        )?;
        return Ok(Outcome::Proposed {
            id,
            expires_at,
            already,
        });
    }
    run(
        store,
        reg,
        exec,
        &who,
        &i,
        binding.as_ref(),
        &params,
        None,
        at,
        Some(r.actor),
    )
}

fn binding_for(
    store: &Store,
    i: &Intent,
    named: Option<&str>,
    params: &serde_json::Map<String, serde_json::Value>,
) -> Result<Result<Option<Binding>, String>, StoreError> {
    let Some(cap) = i.capability else {
        return Ok(Ok(None));
    };
    // Den Dash keeps its chores itself (crate::chores): Done and Undo on one need no binding, and
    // never go to a bound provider, whichever binding a card named.
    if crate::chores::runs_here(&i.name, params) {
        return Ok(Ok(None));
    }
    // A new event goes to the calendar the household picked, through its binding, and only there;
    // an event is removed only from there too.
    if i.name == ADD_EVENT || i.name == REMOVE_EVENT {
        let Some((chosen, _)) = store.event_calendar()? else {
            return Ok(Err(NO_EVENT_CALENDAR.into()));
        };
        if named.is_some_and(|n| n != chosen) {
            return Ok(Err(
                "new events go only to the calendar picked on Settings".into()
            ));
        }
        return Ok(
            match store.binding(&chosen)?.filter(|b| b.capability == cap) {
                Some(b) => Ok(Some(b)),
                None => Err(NO_EVENT_CALENDAR.into()),
            },
        );
    }
    let b = match named {
        Some(id) => store.binding(id)?.filter(|b| b.capability == cap),
        None => store.default_binding(cap)?,
    };
    Ok(match b {
        Some(b) => Ok(Some(b)),
        // Den Dash keeps timers itself (crate::timers): one starts, pauses and cancels with no
        // provider bound. A provider's timer still needs its binding.
        None if named.is_none() && crate::timers::runs_here(&i.name, params) => Ok(None),
        None => Err(format!("no {cap} binding to carry out {}", i.name)),
    })
}

/// Add an event to the calendar the household picked for new events (Settings).
pub const ADD_EVENT: &str = "calendar.add_event";

/// The answer when no calendar is picked for new events: plain words a screen can show.
pub const NO_EVENT_CALENDAR: &str =
    "No calendar is chosen for new events: an adult picks one on Settings.";

/// What an agent is told with an added event: Den Dash doesn't take it back by itself.
pub const EVENT_NO_UNDO: &str = "Added. Den Dash doesn't undo this by itself: to take it back, \
     propose calendar.remove_event for it (an adult confirms that), or remove it in the calendar.";

/// Remove an event from the calendar the household picked for new events (sensitive).
pub const REMOVE_EVENT: &str = "calendar.remove_event";

/// Why an event can't be removed through Den Dash: it has no uid to name it by.
pub const EVENT_NOT_REMOVABLE: &str = "That event can't be removed from Den Dash: it repeats, or \
     its calendar needs Home Assistant 2026.5 or later. Remove it in the calendar itself.";

/// An event to remove, as its provider gets it: `event` is `<calendar>/<uid>` (as read shows
/// it), on the calendar picked on Settings; `calendar` and `uid` are filled from it, and one
/// named otherwise is refused.
fn complete_removal(
    store: &Store,
    params: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<Result<(), String>, StoreError> {
    let Some((_, picked)) = store.event_calendar()? else {
        return Ok(Err(NO_EVENT_CALENDAR.into()));
    };
    let event = params
        .get("event")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let Some((calendar, uid)) = event
        .split_once('/')
        .filter(|(c, u)| c.starts_with("calendar.") && !c.contains('#') && !u.is_empty())
    else {
        return Ok(Err(EVENT_NOT_REMOVABLE.into()));
    };
    if calendar != picked {
        return Ok(Err(
            "events are removed only from the calendar picked on Settings".into(),
        ));
    }
    for (k, v) in [("calendar", calendar), ("uid", uid)] {
        if params
            .get(k)
            .and_then(|g| g.as_str())
            .is_some_and(|g| g != v)
        {
            return Ok(Err(format!("{k} comes from the event: leave it out")));
        }
        params.insert(k.into(), v.into());
    }
    Ok(Ok(()))
}

/// Add the title and start of the event `params` names, as the binding's data shows it now; the
/// event must be there.
fn describe_event(
    reg: &Registry,
    exec: &dyn Executor,
    binding: Option<&Binding>,
    params: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    let id = params
        .get("event")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let Some(e) = binding.and_then(|b| {
        exec.calendar_events(reg, b)
            .into_iter()
            .find(|e| e.id == id)
    }) else {
        return Err("that event isn't on the calendar now".into());
    };
    params.insert("title".into(), e.title.into());
    params.insert("start".into(), e.start.into());
    Ok(())
}

/// A display takes back an event it added itself a moment ago (the screen's Undo, within
/// crate::display_web::UNDO_SECS, checked by the caller): removed at once, with no adult's
/// confirmation, like a chore it just ticked off. Only on the calendar still picked for new
/// events, and only by a display whose audience may add events.
pub fn undo_added_event(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    display: &str,
    event: &str,
) -> Result<Outcome, StoreError> {
    let actor = Actor::Display(display.to_string());
    let who = actor.log_name();
    let deny = |reason: String| -> Result<Outcome, StoreError> {
        store.log(
            &who,
            "intent.denied",
            REMOVE_EVENT,
            &serde_json::json!({ "reason": bounded(&reason) }),
        )?;
        Ok(Outcome::Denied { reason })
    };
    let Some(i) = find(REMOVE_EVENT) else {
        return deny("no such intent".into());
    };
    if !allowed(store, &actor, ADD_EVENT)? {
        return deny("not granted".into());
    }
    let mut params = serde_json::Map::new();
    params.insert("event".into(), event.into());
    if let Err(e) = complete_removal(store, &mut params)? {
        return deny(e);
    }
    let binding = match binding_for(store, &i, None, &params)? {
        Ok(b) => b,
        Err(e) => return deny(e),
    };
    if let Err(e) = describe_event(reg, exec, binding.as_ref(), &mut params) {
        return deny(e);
    }
    run(
        store,
        reg,
        exec,
        &who,
        &i,
        binding.as_ref(),
        &params,
        None,
        None,
        None,
    )
}

/// For a calendar intent's proposal: whether its binding and calendar are still the ones picked
/// for new events on Settings (an adult may have picked another since it was proposed), or, for a
/// new event asked on a display (`display`), still a calendar that display's dinner card shows
/// (D51).
fn calendar_still_picked(
    store: &Store,
    i: &Intent,
    binding: Option<&str>,
    params: &serde_json::Map<String, serde_json::Value>,
    display: Option<&str>,
) -> Result<bool, StoreError> {
    if i.name != ADD_EVENT && i.name != REMOVE_EVENT {
        return Ok(true);
    }
    let calendar = params.get("calendar").and_then(|v| v.as_str());
    let picked = match (store.event_calendar()?, binding, calendar) {
        (Some((b, c)), Some(pb), Some(pc)) => b == pb && c == pc,
        _ => false,
    };
    if picked || i.name != ADD_EVENT {
        return Ok(picked);
    }
    Ok(match (display, binding, calendar) {
        (Some(d), Some(pb), Some(pc)) => dinner_calendars(store, d)?
            .iter()
            .any(|(b, c)| b == pb && c == pc),
        _ => false,
    })
}

/// The calendars a display's dinner cards show, each with the binding the card reads (its own
/// `binding` setting, else the default calendar binding), as (binding, calendar).
pub fn dinner_calendars(store: &Store, display: &str) -> Result<Vec<(String, String)>, StoreError> {
    let Some(d) = store.display(display)? else {
        return Ok(Vec::new());
    };
    let default = store.default_binding(Capability::Calendar)?.map(|b| b.id);
    let mut out = Vec::new();
    for s in &d.scenes {
        for c in &s.layout.cards {
            if c.kind.strip_prefix("basic-cards/").unwrap_or(&c.kind) != "dinner" {
                continue;
            }
            let Some(cal) = c.settings.get("calendar").and_then(|v| v.as_str()) else {
                continue;
            };
            let b = c
                .settings
                .get("binding")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .or_else(|| default.clone());
            if let Some(b) = b {
                out.push((b, cal.to_string()));
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Where a new event that names a calendar goes when that calendar isn't the one picked on
/// Settings (D51): the asking display's dinner calendar, through its dinner card's binding, if it
/// is one; any other is refused. `None` when the event goes to the picked calendar as usual (no
/// calendar named, or that one). A call with no display (an agent on its own) may name only the
/// picked calendar.
fn dinner_target(
    store: &Store,
    params: &serde_json::Map<String, serde_json::Value>,
    named_binding: Option<&str>,
    asking: Option<&str>,
) -> Result<Result<Option<(String, String)>, String>, StoreError> {
    let Some(named) = params.get("calendar").and_then(|v| v.as_str()) else {
        return Ok(Ok(None));
    };
    let picked = store.event_calendar()?;
    if picked.as_ref().is_some_and(|(_, c)| c == named) {
        return Ok(Ok(None));
    }
    let refused = || {
        Ok(Err(
            "a new event goes to the calendar picked on Settings, or, asked on a display, to the \
             calendar its dinner card shows"
                .into(),
        ))
    };
    let Some(display) = asking else {
        return refused();
    };
    let Some((b, c)) = dinner_calendars(store, display)?
        .into_iter()
        .find(|(b, c)| c == named && named_binding.is_none_or(|n| n == b))
    else {
        return refused();
    };
    // What the display may not see, it may not add to (D37).
    let Some(d) = store.display(display)? else {
        return refused();
    };
    match store.binding(&b)? {
        Some(binding) if crate::web::audience_may_see(store, &d, &binding)? => Ok(Ok(Some((b, c)))),
        _ => refused(),
    }
}

/// A new event's parameters as its provider gets them: the calendar picked on Settings, or
/// `dinner`'s (see [`dinner_target`]; one named otherwise is refused), and an end when none is
/// given (the next day for an all-day event, an hour on for a timed one). The end comes after the
/// start, and both are days or both times.
fn complete_event(
    store: &Store,
    params: &mut serde_json::Map<String, serde_json::Value>,
    dinner: Option<&(String, String)>,
) -> Result<Result<(), String>, StoreError> {
    let calendar = match dinner {
        Some((_, c)) => c.clone(),
        None => {
            let Some((_, calendar)) = store.event_calendar()? else {
                return Ok(Err(NO_EVENT_CALENDAR.into()));
            };
            if params
                .get("calendar")
                .and_then(|v| v.as_str())
                .is_some_and(|c| c != calendar)
            {
                return Ok(Err(
                    "new events go only to the calendar picked on Settings".into()
                ));
            }
            calendar
        }
    };
    params.insert("calendar".into(), calendar.into());
    let text = |k: &str| params.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let Some(start) = text("start") else {
        return Ok(Err("calendar.add_event needs start".into()));
    };
    let end = match (when(&start), text("end").as_deref().map(when)) {
        (Some(When::Day(s)), None) => match s.tomorrow() {
            Ok(e) => e.to_string(),
            Err(_) => return Ok(Err("that day can't be placed".into())),
        },
        (Some(When::Day(s)), Some(Some(When::Day(e)))) if e > s => text("end").unwrap_or_default(),
        (Some(When::Moment(s)), None) => {
            let tz = crate::zone::household(store)?.tz;
            match s.checked_add(jiff::SignedDuration::from_hours(1)) {
                Ok(e) => e.to_zoned(tz).strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
                Err(_) => return Ok(Err("that time can't be placed".into())),
            }
        }
        (Some(When::Moment(s)), Some(Some(When::Moment(e)))) if e > s => {
            text("end").unwrap_or_default()
        }
        (Some(When::Day(_)), Some(Some(When::Day(_))))
        | (Some(When::Moment(_)), Some(Some(When::Moment(_)))) => {
            return Ok(Err("an event ends after it starts".into()));
        }
        _ => {
            return Ok(Err(
                "start and end are both days (all day) or both times".into()
            ));
        }
    };
    params.insert("end".into(), end.into());
    Ok(Ok(()))
}

/// "Never show this picture again": kept by Den Dash, not the photo service.
pub const HIDE_PHOTO: &str = "photos.hide";

/// Hide a photo of the binding: every card leaves it out from now on (web::capability_data).
fn hide_photo(
    store: &Store,
    binding: Option<&Binding>,
    params: &serde_json::Map<String, serde_json::Value>,
    who: &str,
) -> Result<serde_json::Value, String> {
    let Some(b) = binding else {
        return Err("no photos are bound".into());
    };
    let Some(photo) = params.get("photo").and_then(|v| v.as_str()) else {
        return Err("say which photo: its id, as read shows it".into());
    };
    let newly = store
        .hide_photo(&b.id, photo, who)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "hidden": photo, "binding": b.id, "already": !newly }))
}

/// A person's ask for a reward, or their withdrawal of one (ADR 0005), as `who`, the person at
/// display `at`. A reward or request that isn't there (or isn't theirs) is refused as one removed
/// or no longer waiting, in the same fixed codes.
fn reward_intent(
    store: &Store,
    reg: &Registry,
    intent: &str,
    params: &serde_json::Map<String, serde_json::Value>,
    who: &str,
    at: Option<(&str, &str)>,
) -> Result<serde_json::Value, StoreError> {
    let Some((display, person)) = at else {
        return Err(StoreError::Refused(Refused {
            reason: Refusal::ActorKind,
            message: "Only a person at the wall asks.".into(),
        }));
    };
    let id = |k: &str| {
        params
            .get(k)
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<i64>().ok())
    };
    let r = if intent == REWARDS_REQUEST {
        let reward = match id("reward") {
            Some(r) if store.reward(r)?.is_some() => Some(r),
            _ => None,
        };
        let Some(reward) = reward else {
            return Err(StoreError::Refused(Refused {
                reason: Refusal::RewardRemoved,
                message: "That reward isn't offered.".into(),
            }));
        };
        let units: Vec<String> = reg.ledger_units().into_iter().map(|(u, _)| u).collect();
        store.ask_reward(
            &crate::store::rewards::Ask {
                reward,
                person,
                display: Some(display),
                units: &units,
            },
            who,
        )?
    } else {
        let theirs = match id("request") {
            Some(q) => store.reward_request(q)?.filter(|q| q.person == person),
            None => None,
        };
        let Some(q) = theirs else {
            return Err(StoreError::Refused(Refused {
                reason: Refusal::NotWaiting,
                message: "That isn't a request of yours that is waiting.".into(),
            }));
        };
        store.withdraw_request(q.id, person, who)?
    };
    Ok(serde_json::json!({ "request": r.id, "state": r.state }))
}

#[allow(clippy::too_many_arguments)]
fn run(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    who: &str,
    i: &Intent,
    binding: Option<&Binding>,
    params: &serde_json::Map<String, serde_json::Value>,
    proposal: Option<&str>,
    at: Option<(&str, &str)>,
    actor: Option<&Actor>,
) -> Result<Outcome, StoreError> {
    // A Den Dash timer is started, paused and cancelled here, not by the bound provider; but a
    // start naming a timer the provider already has goes there, as before.
    let provider_has = |b: &Binding| {
        let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
        exec.has_timer(reg, b, name)
    };
    let timer_here = crate::timers::runs_here(&i.name, params)
        && !(i.name == crate::timers::START && binding.is_some_and(provider_has));
    let chore_here = crate::chores::runs_here(&i.name, params);
    let binding = if timer_here || chore_here {
        None
    } else {
        binding
    };
    let result = if crate::notes::is_intent(&i.name) {
        match crate::notes::run(store, &i.name, params, who, at, proposal)? {
            // A stroke isn't logged: a drawing would fill the log and say nothing (ADR 0006).
            Ok(v) if i.name == crate::notes::STROKE => return Ok(Outcome::Executed { result: v }),
            Ok(v) => Ok(v),
            Err(reason) => {
                if i.name != crate::notes::STROKE {
                    store.log(
                        who,
                        "intent.denied",
                        &i.name,
                        &serde_json::json!({ "reason": reason }),
                    )?;
                }
                return Ok(Outcome::Denied { reason });
            }
        }
    } else if crate::practice::is_intent(&i.name) {
        match crate::practice::run(store, &i.name, params, at)? {
            Ok(v) => Ok(v),
            Err(reason) => {
                store.log(
                    who,
                    "intent.denied",
                    &i.name,
                    &serde_json::json!({ "reason": reason }),
                )?;
                return Ok(Outcome::Denied { reason });
            }
        }
    } else if at_the_wall(&i.name) {
        // A store refusal is logged by its code only, and its words go back (ADR 0005).
        match reward_intent(store, reg, &i.name, params, who, at) {
            Ok(v) => Ok(v),
            Err(StoreError::Refused(x)) => {
                return refusal(store, who, &i.name, at, &x);
            }
            Err(StoreError::Invalid(e)) => Err(e),
            Err(e) => return Err(e),
        }
    } else if crate::sprint::is_intent(&i.name) {
        crate::sprint::run(store, &i.name, params, who, actor)
    } else if crate::chores::is_intent(&i.name) {
        crate::chores::run_intent(store, reg, &i.name, params, who)
    } else if core_runs(&i.name) {
        crate::ledger::execute(store, reg, &i.name, params, proposal, who)
    } else if i.name == HIDE_PHOTO {
        hide_photo(store, binding, params, who)
    } else if timer_here {
        crate::timers::execute(store, &i.name, params, who)
    } else if chore_here {
        crate::chores::execute(store, &i.name, params, who)
    } else {
        exec.execute(reg, binding, i, params)
    };
    // An added event can't be taken back from Den Dash yet: the answer says so, so an assistant
    // doesn't promise it.
    let result = result.map(|mut v| {
        if i.name == ADD_EVENT {
            if !v.is_object() {
                v = serde_json::json!({});
            }
            v["note"] = EVENT_NO_UNDO.into();
        }
        v
    });
    // The ids and numbers among the parameters go in the log too, so ledger rules (D16) can tell
    // which chore was done. Free text (an item's text, a timer's name, a memo) does not: the log is
    // append-only and travels in exports.
    let logged: serde_json::Map<String, serde_json::Value> = i
        .params
        .iter()
        .filter(|(_, kind)| matches!(kind.as_str(), "id" | "number" | "integer" | "0-100"))
        .filter_map(|(k, _)| {
            let v = match params.get(k)? {
                serde_json::Value::String(s) => serde_json::Value::String(bounded(s)),
                n @ serde_json::Value::Number(_) => n.clone(),
                _ => return None,
            };
            Some((k.clone(), v))
        })
        .collect();
    let sprint = if chore_here && i.name == "tasks.complete_item" {
        store.running_sprint()?.map(|s| s.id)
    } else {
        None
    };
    let detail = |outcome: &str, extra: serde_json::Value| {
        let mut d = serde_json::json!({
            "outcome": outcome,
            "binding": binding.map(|b| b.id.as_str()),
            "proposal": proposal,
            "params": logged,
            "detail": extra,
        });
        // A person at a display (D49): who, and where, as fields (the coins rule reads them).
        if let Some((display, person)) = at {
            d["display"] = display.into();
            d["person"] = person.into();
        }
        // A chore ticked while a sprint runs counts for it (D54): the bonus rule reads this.
        if let Some(s) = sprint {
            d["sprint"] = s.into();
        }
        d
    };
    Ok(match result {
        Ok(v) => {
            store.log(
                who,
                "intent.executed",
                &i.name,
                &detail("executed", serde_json::Value::Null),
            )?;
            Outcome::Executed { result: v }
        }
        Err(e) => {
            store.log(
                who,
                "intent.failed",
                &i.name,
                &detail("failed", serde_json::json!(e)),
            )?;
            Outcome::Failed { error: e }
        }
    })
}

/// What a proposal would do, in plain words made by Den Dash from the intent's name, its
/// parameters as stored and its binding's label: never from anything the proposer said about it
/// (ruling 2026-12-07, B). An assistant can be talked into proposing one thing and describing
/// another; the words a person confirms with a PIN are these.
pub fn proposal_words(store: &Store, p: &crate::store::Proposal) -> Result<String, StoreError> {
    let (group, action) = p.intent.split_once('.').unwrap_or(("", p.intent.as_str()));
    let mut action = action.replace('_', " ");
    if let Some(first) = action.get(..1) {
        action = first.to_uppercase() + &action[1..];
    }
    let mut out = if group.is_empty() {
        action
    } else {
        format!("{action} ({})", group.replace('_', " "))
    };
    let mut keys: Vec<&String> = p.params.keys().collect();
    keys.sort();
    let shown: Vec<String> = keys
        .into_iter()
        .map(|k| {
            let v = match &p.params[k] {
                serde_json::Value::String(s) => format!("\u{201c}{}\u{201d}", visible(&bounded(s))),
                other => visible(&bounded(&other.to_string())),
            };
            format!("{} {v}", k.replace('_', " "))
        })
        .collect();
    if !shown.is_empty() {
        out.push_str(": ");
        out.push_str(&shown.join(", "));
    }
    if let Some(b) = p.binding.as_deref() {
        let label = store
            .binding(b)?
            .map(|b| b.label)
            .unwrap_or_else(|| b.to_string());
        out.push_str(&format!(", on {}", bounded(&label)));
    }
    Ok(out)
}

/// `s` with every character that could make it read as something else shown as an escape
/// (`\u{202e}`): control characters, and the format characters that reorder or hide text (bidi
/// overrides and isolates, zero-width and invisible characters, the soft hyphen, the BOM). The
/// words a person confirms with a PIN must read as what runs.
fn visible(s: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c,
                '\u{00ad}' | '\u{061c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e007f}')
    };
    s.chars()
        .map(|c| {
            if hidden(c) {
                format!("\\u{{{:x}}}", c as u32)
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// A proposal's fingerprint: its id, intent, binding, parameters and expiry. A display shows a
/// proposal with it and confirms with it, so a proposal that is not exactly the one shown can't be
/// confirmed by that entry (ruling 2026-12-07, C).
pub fn proposal_digest(p: &crate::store::Proposal) -> String {
    use sha2::Digest;
    let canonical = serde_json::json!({
        "id": p.id,
        "intent": p.intent,
        "binding": p.binding,
        "params": serde_json::Value::Object(p.params.clone()),
        "expires_at": p.expires_at,
    })
    .to_string();
    sha2::Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Confirm, on display `display`, a waiting proposal asked for there, once its PIN is checked
/// (ruling 2026-12-07): the display's confirmation stands in for an adult's. The proposal must
/// have been asked for on this display, still wait, match `digest`, and be an intent this
/// display's audience may act with. Logged as the display's. A refusal leaves it waiting.
pub fn confirm_on_display(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    display: &str,
    proposal: &str,
    digest: &str,
) -> Result<Outcome, StoreError> {
    let actor = Actor::Display(display.to_string());
    let who = actor.log_name();
    let refuse = |reason: &str| -> Result<Outcome, StoreError> {
        store.log(
            &who,
            "intent.decision_refused",
            &bounded(proposal),
            &serde_json::json!({ "reason": reason }),
        )?;
        Ok(Outcome::Denied {
            reason: reason.to_string(),
        })
    };
    let waiting = store
        .waiting_proposals()?
        .into_iter()
        .find(|p| p.id == proposal);
    let Some(p) = waiting else {
        return refuse("no such waiting proposal (decided, expired or unknown)");
    };
    if store.proposal_display(&p.id)?.as_deref() != Some(display) {
        return refuse("that proposal was not asked for on this display");
    }
    if proposal_digest(&p) != digest {
        return refuse("that proposal is not the one shown");
    }
    let Some(i) = find(&p.intent) else {
        return refuse("no such intent");
    };
    if !allowed(store, &actor, &i.name)? {
        return refuse("this display's audience may not do that");
    }
    if !calendar_still_picked(store, &i, p.binding.as_deref(), &p.params, Some(display))? {
        return refuse("the calendar picked for new events has changed since this was proposed");
    }
    let binding = match p.binding.as_deref() {
        Some(id) => store.binding(id)?,
        None => None,
    };
    // A Den Dash timer or chore needs no binding (crate::timers, crate::chores).
    if i.capability.is_some()
        && binding.is_none()
        && !crate::timers::runs_here(&i.name, &p.params)
        && !crate::chores::runs_here(&i.name, &p.params)
    {
        return refuse("the proposal's binding is gone");
    }
    let Some(p) = store.claim_proposal(proposal, true, &who)? else {
        return refuse("no such waiting proposal (decided, expired or unknown)");
    };
    run(
        store,
        reg,
        exec,
        &who,
        &i,
        binding.as_ref(),
        &p.params,
        Some(proposal),
        None,
        Some(&actor),
    )
}

/// An adult's answer to a proposal.
pub fn decide(
    store: &Store,
    reg: &Registry,
    exec: &dyn Executor,
    actor: &Actor,
    proposal: &str,
    confirm: bool,
) -> Result<Outcome, StoreError> {
    let who = actor.log_name();
    let refuse = |reason: &str| -> Result<Outcome, StoreError> {
        store.log(
            &who,
            "intent.decision_refused",
            &bounded(proposal),
            &serde_json::json!({ "reason": reason }),
        )?;
        Ok(Outcome::Denied {
            reason: reason.to_string(),
        })
    };
    if !may_confirm(store, actor)? {
        return refuse("only an adult can confirm or decline");
    }
    let waiting = store
        .waiting_proposals()?
        .into_iter()
        .find(|p| p.id == proposal);
    let Some(i) = waiting.as_ref().and_then(|p| find(&p.intent)) else {
        return refuse("no such waiting proposal (decided, expired or unknown)");
    };
    // The confirming adult must be allowed the intent themselves, and its binding must still be
    // there; both checked before the proposal is claimed, so a refusal leaves it waiting. (The
    // proposer's grant was checked when they proposed it and is not checked again: an adult's
    // confirmation is what lets it run.)
    if confirm && !allowed(store, actor, &i.name)? {
        return refuse("the confirming adult is not granted this intent");
    }
    let binding = match waiting.as_ref().and_then(|p| p.binding.as_deref()) {
        Some(id) => store.binding(id)?,
        None => None,
    };
    // A Den Dash timer or chore needs no binding (crate::timers, crate::chores).
    let core_timer = waiting.as_ref().is_some_and(|p| {
        crate::timers::runs_here(&i.name, &p.params) || crate::chores::runs_here(&i.name, &p.params)
    });
    if confirm && i.capability.is_some() && binding.is_none() && !core_timer {
        return refuse("the proposal's binding is gone");
    }
    if confirm
        && let Some(p) = waiting.as_ref()
        && !calendar_still_picked(
            store,
            &i,
            p.binding.as_deref(),
            &p.params,
            store.proposal_display(&p.id)?.as_deref(),
        )?
    {
        return refuse("the calendar picked for new events has changed since this was proposed");
    }
    // Claimed atomically: a proposal is decided once, and only while it is waiting.
    let Some(p) = store.claim_proposal(proposal, confirm, &who)? else {
        return refuse("no such waiting proposal (decided, expired or unknown)");
    };
    if !confirm {
        return Ok(Outcome::Denied {
            reason: "declined".into(),
        });
    }
    run(
        store,
        reg,
        exec,
        &who,
        &i,
        binding.as_ref(),
        &p.params,
        Some(proposal),
        None,
        Some(actor),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_due_is_a_day_or_a_time_and_a_time_with_no_offset_is_the_household_s() {
        let store = Store::open_in_memory().unwrap();
        store.set_time_zone(Some("America/Denver"), "test").unwrap();
        let i = find("tasks.add_item").unwrap();
        let p = |due: Option<&str>| {
            let mut m = serde_json::Map::new();
            m.insert("list".into(), "reminders".into());
            m.insert("text".into(), "call".into());
            if let Some(d) = due {
                m.insert("due".into(), d.into());
            }
            m
        };
        // Optional.
        assert!(check_params(&i, &p(None)).is_ok());
        for bad in [
            "tomorrow",
            "2026-13-01",
            "2026-12-07T25:00",
            "2026-12-07 21:30",
            "2026-12-07T21:30[UTC]",
        ] {
            assert!(check_params(&i, &p(Some(bad))).is_err(), "{bad}");
        }
        for (given, sent) in [
            ("2026-12-08", "2026-12-08"),
            // The household's time: 21:30 in Denver in December is UTC-7.
            ("2026-12-07T21:30", "2026-12-07T21:30:00-07:00"),
            ("2026-12-07T21:30:15", "2026-12-07T21:30:15-07:00"),
            // A moment keeps its instant, said in the household's offset.
            ("2026-12-08T04:30:00Z", "2026-12-07T21:30:00-07:00"),
            ("2026-12-07T23:30:00-05:00", "2026-12-07T21:30:00-07:00"),
        ] {
            let mut m = p(Some(given));
            assert!(check_params(&i, &m).is_ok(), "{given}");
            normalize_params(&store, &i, &mut m).unwrap().unwrap();
            assert_eq!(m["due"], sent, "{given}");
        }
        // A time in a daylight-saving gap (02:30 on 2026-03-08 doesn't exist in Denver) moves
        // forward an hour, as the clocks do.
        let mut m = p(Some("2026-03-08T02:30"));
        normalize_params(&store, &i, &mut m).unwrap().unwrap();
        assert_eq!(m["due"], "2026-03-08T03:30:00-06:00");
        // One that can't be placed at all is refused.
        let mut m = p(Some("9999-12-31T23:59"));
        store
            .set_time_zone(Some("Pacific/Kiritimati"), "test")
            .unwrap();
        assert!(normalize_params(&store, &i, &mut m).unwrap().is_err());
    }

    #[test]
    fn a_proposal_is_said_in_den_dash_s_words_and_known_by_its_digest() {
        let store = Store::open_in_memory().unwrap();
        let mut params = serde_json::Map::new();
        params.insert("list".into(), "groceries".into());
        params.insert("item".into(), "g1".into());
        let p = crate::store::Proposal {
            id: "p1".into(),
            intent: "tasks.remove_item".into(),
            binding: Some("gone".into()),
            params,
            proposed_by: "person:house-helper (token t1)".into(),
            expires_at: 100,
            status: "proposed".into(),
        };
        assert_eq!(
            proposal_words(&store, &p).unwrap(),
            "Remove item (tasks): item \u{201c}g1\u{201d}, list \u{201c}groceries\u{201d}, on gone"
        );
        // A value that would read backwards, or hide a character, shows what it is.
        let mut tricky = p.clone();
        tricky
            .params
            .insert("item".into(), "milk\u{202e}kcol\u{200b}".into());
        let w = proposal_words(&store, &tricky).unwrap();
        assert!(w.contains("milk\\u{202e}kcol\\u{200b}"), "{w}");
        assert!(!w.contains('\u{202e}') && !w.contains('\u{200b}'), "{w}");
        let d = proposal_digest(&p);
        assert_eq!(d.len(), 64);
        let mut changed = p.clone();
        changed.params.insert("item".into(), "g2".into());
        assert_ne!(
            proposal_digest(&changed),
            d,
            "other arguments, another digest"
        );
        let mut later = p.clone();
        later.expires_at = 101;
        assert_ne!(proposal_digest(&later), d);
    }

    #[test]
    fn every_capability_action_is_an_intent_and_the_core_ones_are_sensitive() {
        let names: Vec<String> = all().into_iter().map(|i| i.name).collect();
        assert!(names.contains(&"lights.turn_on".to_string()));
        assert!(names.contains(&"tasks.remove_item".to_string()));
        assert!(find("tasks.remove_item").unwrap().default_sensitive);
        assert!(!find("lights.turn_on").unwrap().default_sensitive);
        // An ask for a reward, or its withdrawal, only holds or releases coins (ADR 0005).
        for i in all().into_iter().filter(|i| i.capability.is_none()) {
            // A sprint is everyday, and so are notes: an agent's alone waits for an adult (ADR 0006).
            let everyday = at_the_wall(&i.name)
                || crate::notes::is_intent(&i.name)
                || crate::sprint::is_intent(&i.name)
                || crate::practice::is_intent(&i.name);
            assert_eq!(i.default_sensitive, !everyday, "{}", i.name);
        }
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "names are unique");
    }

    #[test]
    fn agents_may_call_capability_intents_and_the_ledger_s_not_settings_changes() {
        assert!(agent_callable(&find("lights.turn_on").unwrap()));
        assert!(agent_callable(&find("ledger.post").unwrap()));
        assert!(find("ledger.post").unwrap().default_sensitive);
        assert!(!agent_callable(&find("settings.bind").unwrap()));
        assert!(!agent_callable(&find("grants.change").unwrap()));
        assert!(!agent_callable(&find(REWARDS_DECIDE).unwrap()));
        assert!(find(REWARDS_DECIDE).unwrap().default_sensitive);
    }

    #[test]
    fn patterns_match_whole_segments() {
        assert!(pattern_matches("*", "lights.turn_on"));
        assert!(pattern_matches("lights.*", "lights.turn_on"));
        assert!(!pattern_matches("light.*", "lights.turn_on"));
        assert!(!pattern_matches("lights.turn", "lights.turn_on"));
        assert!(pattern_matches("tasks.add_item", "tasks.add_item"));
        assert!(
            valid_pattern("*") && valid_pattern("media_player.*") && valid_pattern("settings.bind")
        );
        assert!(
            !valid_pattern("doors.*") && !valid_pattern("lights.explode") && !valid_pattern("")
        );
    }
}
