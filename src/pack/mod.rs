//! Packs: the data-only plugin tier (D3, section 5). A pack is a directory of files with a manifest,
//! `den-pack.toml`, at its root. It can carry a theme (D11), card templates (D13) and integrations
//! (D14, [`integration`]). Nothing in a pack runs: the portal reads its files and checks every one
//! of them before using it.
//!
//! First-party packs use the same format and the same checks as everyone else's (D1). They ship
//! inside the binary, from `packs/` in this repository (the `BUILTIN` list below): cards, a theme,
//! sample data, display templates and integrations (static, component and connector).
//! Others are installed from a Git URL pinned to a commit ([`install`]).

pub mod assets;
pub mod deck;
pub mod display;
pub mod install;
pub mod integration;
pub mod ledger;
pub mod plan;
pub mod theme;
pub mod view;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use integration::{
    Integration, IntegrationEntry, IntegrationSource, SettingField, SettingKind,
};
pub use theme::Theme;
pub use view::{Template, View};

pub const FORMAT_V0: &str = "den-dash/pack@0";
/// Format 1 (ADR 0002): a theme may also carry fonts, art, sounds, words and a night palette.
pub const FORMAT_V1: &str = "den-dash/pack@1";
pub const MANIFEST_FILE: &str = "den-pack.toml";

/// The theme used when none is chosen, or when the chosen one can't be loaded.
pub const DEFAULT_THEME: &str = "sample-theme";
/// The pack that provides the card kinds a fixture names without a pack (`clock`, `list`).
pub const DEFAULT_CARDS: &str = "basic-cards";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<CardEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub integrations: Vec<IntegrationEntry>,
    /// Display templates (D36).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub displays: Vec<display::DisplayEntry>,
    /// Ledger units and rule tables (D16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<ledger::LedgerEntry>,
    /// Floor plans (D58), each in a file of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<plan::PlanEntry>,
    /// Practice decks (D55), each in a file of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decks: Vec<deck::DeckEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeEntry {
    /// The tokens file, relative to the pack's root.
    pub tokens: String,
    /// Format 1: words that rename defaults (assets::Vocabulary).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vocabulary: Option<String>,
    /// Format 1: fonts, at most assets::MAX_FONTS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fonts: Vec<assets::FontEntry>,
    /// Format 1: art by slot (assets::ART_SLOTS), each an SVG file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub art: BTreeMap<String, String>,
    /// Format 1: sounds by event (assets::SOUND_EVENTS), each an Opus or WAV file.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sounds: BTreeMap<String, String>,
}

impl ThemeEntry {
    /// Whether the theme uses anything format 1 added (besides a night palette, which is in the
    /// tokens file).
    fn uses_format_1(&self) -> bool {
        self.vocabulary.is_some()
            || !self.fonts.is_empty()
            || !self.art.is_empty()
            || !self.sounds.is_empty()
    }

    fn validate(&self, format: &str) -> Result<(), String> {
        check_file_path(&self.tokens).map_err(|e| format!("theme.tokens: {e}"))?;
        if self.uses_format_1() && format != FORMAT_V1 {
            return Err(format!(
                "a theme with fonts, art, sounds or words needs format = \"{FORMAT_V1}\""
            ));
        }
        if let Some(v) = &self.vocabulary {
            check_file_path(v).map_err(|e| format!("theme.vocabulary: {e}"))?;
        }
        if self.fonts.len() > assets::MAX_FONTS {
            return Err(format!(
                "a theme carries at most {} fonts",
                assets::MAX_FONTS
            ));
        }
        for f in &self.fonts {
            f.validate()?;
            check_asset_path(&f.file, &["woff2"])
                .map_err(|e| format!("font {}: file: {e}", f.family))?;
            check_asset_path(&f.license_file, &["txt", "md"])
                .map_err(|e| format!("font {}: license_file: {e}", f.family))?;
        }
        for (slot, path) in &self.art {
            if !assets::ART_SLOTS.contains(&slot.as_str()) {
                return Err(format!(
                    "theme.art.{slot} is not a place for art (known: {})",
                    assets::ART_SLOTS.join(", ")
                ));
            }
            check_asset_path(path, &["svg"]).map_err(|e| format!("theme.art.{slot}: {e}"))?;
        }
        for (event, path) in &self.sounds {
            if !assets::SOUND_EVENTS.contains(&event.as_str()) {
                return Err(format!(
                    "theme.sounds.{event} is not an event with a sound (known: {})",
                    assets::SOUND_EVENTS.join(", ")
                ));
            }
            check_asset_path(path, &["opus", "ogg", "wav"])
                .map_err(|e| format!("theme.sounds.{event}: {e}"))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CardEntry {
    pub id: String,
    pub name: String,
    /// What the portal hands the card's template.
    pub data: DataSource,
    /// The template file, relative to the pack's root.
    pub template: String,
}

/// The data a card asks the portal for: written in a manifest as `"time"`, `"list"` or a
/// capability's id (`"calendar"`, `"weather"`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum DataSource {
    /// `now`: the current time (RFC 3339, UTC).
    Time,
    /// `list`: the install's list the card's `settings.list` names, with its items.
    List,
    /// A capability (D14): the card asks for "a calendar", and an admin's binding decides whose.
    /// The template reads it under the capability's id, and `source` says where it came from.
    Capability(crate::capability::Capability),
    /// `ledger`: the household's balances and recent postings (D16).
    Ledger,
    /// `rewards`: the household's rewards and their requests, and the unlocked person's own
    /// coins (D50, ADR 0005).
    Rewards,
    /// `notes`: the typed notes this display may show, and who one can be written to (D53, ADR 0006).
    Notes,
    /// `sketch`: what is drawn on this sketch card (D53, ADR 0006).
    Sketch,
    /// `sprint`: the clean-up sprint, and each person's chores in it (D54, ADR 0007).
    Sprint,
    /// `practice`: what the person at the screen has to learn today (D55, ADR 0008).
    Practice,
}

impl TryFrom<String> for DataSource {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        match s.as_str() {
            "time" => Ok(DataSource::Time),
            "list" => Ok(DataSource::List),
            "ledger" => Ok(DataSource::Ledger),
            "rewards" => Ok(DataSource::Rewards),
            "notes" => Ok(DataSource::Notes),
            "sketch" => Ok(DataSource::Sketch),
            "sprint" => Ok(DataSource::Sprint),
            "practice" => Ok(DataSource::Practice),
            other => crate::capability::Capability::from_id(other)
                .map(DataSource::Capability)
                .ok_or_else(|| {
                    format!(
                        "unknown data {other:?}: time, list, ledger, rewards, notes, sketch, sprint, practice or a capability ({})",
                        crate::capability::Capability::ALL
                            .iter()
                            .map(|c| c.id())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }),
        }
    }
}

impl From<DataSource> for String {
    fn from(d: DataSource) -> String {
        match d {
            DataSource::Time => "time".into(),
            DataSource::List => "list".into(),
            DataSource::Ledger => "ledger".into(),
            DataSource::Rewards => "rewards".into(),
            DataSource::Notes => "notes".into(),
            DataSource::Sketch => "sketch".into(),
            DataSource::Sprint => "sprint".into(),
            DataSource::Practice => "practice".into(),
            DataSource::Capability(c) => c.id().into(),
        }
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let m: Manifest = toml::from_str(text).map_err(|e| e.message().to_string())?;
        m.validate()?;
        Ok(m)
    }

    fn validate(&self) -> Result<(), String> {
        if self.format != FORMAT_V0 && self.format != FORMAT_V1 {
            return Err(format!(
                "format is {:?}; this build reads {FORMAT_V0} and {FORMAT_V1}",
                self.format
            ));
        }
        if !is_id(&self.id) {
            return Err(format!(
                "id {:?}: an id is 1 to 64 of a-z, 0-9 and -, starting with a letter or digit",
                self.id
            ));
        }
        for (field, value, max) in [
            ("name", &self.name, 80),
            ("version", &self.version, 32),
            ("description", &self.description, 300),
            ("license", &self.license, 64),
        ] {
            if value.trim().is_empty()
                || value.chars().count() > max
                || value.contains(char::is_control)
            {
                return Err(format!(
                    "{field} must be 1 to {max} characters of plain text"
                ));
            }
        }
        if self.theme.is_none()
            && self.cards.is_empty()
            && self.integrations.is_empty()
            && self.displays.is_empty()
            && self.ledger.is_none()
            && self.plans.is_empty()
            && self.decks.is_empty()
        {
            return Err(
                "a pack provides a theme, cards, integrations, display templates, ledger rules, floor plans, practice decks, or a mix"
                    .into(),
            );
        }
        let mut plan_ids = std::collections::HashSet::new();
        for p in &self.plans {
            if !is_id(&p.id) {
                return Err(format!("plan id {:?}: a-z, 0-9 and -", p.id));
            }
            if !plan_ids.insert(p.id.as_str()) {
                return Err(format!("plan id {} appears twice", p.id));
            }
            if p.name.trim().is_empty()
                || p.name.chars().count() > 80
                || p.name.contains(char::is_control)
            {
                return Err(format!(
                    "plan {}: name must be 1 to 80 characters of plain text",
                    p.id
                ));
            }
            check_file_path(&p.plan).map_err(|e| format!("plan {}: plan: {e}", p.id))?;
        }
        let mut deck_ids = std::collections::HashSet::new();
        for d in &self.decks {
            if !is_id(&d.id) {
                return Err(format!("deck id {:?}: a-z, 0-9 and -", d.id));
            }
            if !deck_ids.insert(d.id.as_str()) {
                return Err(format!("deck id {} appears twice", d.id));
            }
            if d.name.trim().is_empty()
                || d.name.chars().count() > 80
                || d.name.contains(char::is_control)
            {
                return Err(format!(
                    "deck {}: name must be 1 to 80 characters of plain text",
                    d.id
                ));
            }
            check_file_path(&d.deck).map_err(|e| format!("deck {}: deck: {e}", d.id))?;
        }
        let mut display_ids = std::collections::HashSet::new();
        for d in &self.displays {
            if !is_id(&d.id) {
                return Err(format!("display template id {:?}: a-z, 0-9 and -", d.id));
            }
            if !display_ids.insert(d.id.as_str()) {
                return Err(format!("display template id {} appears twice", d.id));
            }
            for (field, value, max) in [("name", &d.name, 80), ("description", &d.description, 300)]
            {
                if value.trim().is_empty()
                    || value.chars().count() > max
                    || value.contains(char::is_control)
                {
                    return Err(format!(
                        "display template {}: {field} must be 1 to {max} characters of plain text",
                        d.id
                    ));
                }
            }
            check_file_path(&d.template)
                .map_err(|e| format!("display template {}: template: {e}", d.id))?;
        }
        let mut ids = std::collections::HashSet::new();
        for i in &self.integrations {
            i.validate()?;
            if !ids.insert(i.id.as_str()) {
                return Err(format!("integration id {} appears twice", i.id));
            }
        }
        if let Some(t) = &self.theme {
            t.validate(&self.format)?;
        }
        let mut seen = std::collections::HashSet::new();
        for c in &self.cards {
            if !is_id(&c.id) {
                return Err(format!("card id {:?}: a-z, 0-9 and -", c.id));
            }
            if !seen.insert(c.id.as_str()) {
                return Err(format!("card id {} appears twice", c.id));
            }
            if c.name.trim().is_empty() || c.name.chars().count() > 80 {
                return Err(format!("card {}: name must be 1 to 80 characters", c.id));
            }
            check_file_path(&c.template).map_err(|e| format!("card {}: template: {e}", c.id))?;
        }
        Ok(())
    }

    /// Every file the pack needs, manifest first.
    pub fn files(&self) -> Vec<&str> {
        let mut out = vec![MANIFEST_FILE];
        if let Some(t) = &self.theme {
            out.push(&t.tokens);
            out.extend(t.vocabulary.as_deref());
            for f in &t.fonts {
                for p in [&f.file, &f.license_file] {
                    if !out.contains(&p.as_str()) {
                        out.push(p);
                    }
                }
            }
            for p in t.art.values().chain(t.sounds.values()) {
                if !out.contains(&p.as_str()) {
                    out.push(p);
                }
            }
        }
        for c in &self.cards {
            if !out.contains(&c.template.as_str()) {
                out.push(&c.template);
            }
        }
        for d in self.integrations.iter().filter_map(|i| i.data.as_deref()) {
            if !out.contains(&d) {
                out.push(d);
            }
        }
        for d in &self.displays {
            if !out.contains(&d.template.as_str()) {
                out.push(&d.template);
            }
        }
        for p in &self.plans {
            if !out.contains(&p.plan.as_str()) {
                out.push(&p.plan);
            }
        }
        for d in &self.decks {
            if !out.contains(&d.deck.as_str()) {
                out.push(&d.deck);
            }
        }
        out
    }
}

pub fn is_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A file a manifest names: a relative path of plain names, ending in `.toml`.
pub fn check_file_path(p: &str) -> Result<(), String> {
    let ok = !p.is_empty()
        && p.len() <= 200
        && p.ends_with(".toml")
        && p.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{p:?}: a file is a relative path of names (letters, digits, . - _) ending in .toml"
        ))
    }
}

/// Every extension a theme's other files may have (check_asset_path, by kind).
const ASSET_EXTENSIONS: &[&str] = &["woff2", "txt", "md", "svg", "opus", "ogg", "wav"];

/// A file a theme names that isn't TOML (format 1): a relative path of plain names with one of
/// the extensions its kind allows. Its content is checked too; the extension alone proves nothing.
pub fn check_asset_path(p: &str, extensions: &[&str]) -> Result<(), String> {
    let plain = !p.is_empty()
        && p.len() <= 200
        && p.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        });
    let ext_ok = p
        .rsplit_once('.')
        .is_some_and(|(_, e)| extensions.contains(&e));
    if plain && ext_ok {
        Ok(())
    } else {
        Err(format!(
            "{p:?}: a file is a relative path of names (letters, digits, . - _) ending in .{}",
            extensions.join(" or .")
        ))
    }
}

/// Where a pack came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    /// Shipped inside the binary.
    Builtin,
    /// Installed from a Git repository at a commit.
    Git { url: String, commit: String },
}

/// A loaded and checked pack.
#[derive(Debug, Clone)]
pub struct Pack {
    pub manifest: Manifest,
    pub source: Source,
    pub theme: Option<Theme>,
    pub cards: BTreeMap<String, Card>,
    pub integrations: BTreeMap<String, Integration>,
    /// Display templates (D36), by id.
    pub displays: BTreeMap<String, DisplayTemplateEntry>,
    /// Ledger rules (D16), parsed.
    pub ledger_rules: Vec<ledger::Rule>,
    /// Floor plans (D58), by id.
    pub plans: BTreeMap<String, PlanLoaded>,
    /// Practice decks (D55), by id.
    pub decks: BTreeMap<String, DeckLoaded>,
    /// A theme's fonts, art, sounds and words (format 1), each checked.
    pub assets: assets::ThemeAssets,
}

/// A loaded practice deck.
#[derive(Debug, Clone)]
pub struct DeckLoaded {
    pub entry: deck::DeckEntry,
    pub deck: deck::Deck,
}

/// A loaded floor plan.
#[derive(Debug, Clone)]
pub struct PlanLoaded {
    pub entry: plan::PlanEntry,
    pub plan: plan::Plan,
}

/// A loaded display template.
#[derive(Debug, Clone)]
pub struct DisplayTemplateEntry {
    pub entry: display::DisplayEntry,
    pub template: display::DisplayTemplate,
}

#[derive(Debug, Clone)]
pub struct Card {
    pub entry: CardEntry,
    pub template: Template,
}

impl Pack {
    /// Load a pack from its files. `read` returns a file's bytes by its path in the pack, or
    /// `None` if it's missing. The TOML files must be UTF-8 text; a theme's fonts, art and sounds
    /// are checked by their content (assets).
    pub fn load(source: Source, read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Self, String> {
        let file = |p: &str| -> Result<String, String> {
            let bytes = read(p).ok_or(format!("{p} is missing"))?;
            String::from_utf8(bytes).map_err(|_| format!("{p} is not UTF-8 text"))
        };
        let text = file(MANIFEST_FILE).map_err(|_| format!("there is no {MANIFEST_FILE}"))?;
        let manifest = Manifest::parse(&text).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        let read_text = |p: &str| read(p).and_then(|b| String::from_utf8(b).ok());
        let theme = match &manifest.theme {
            Some(t) => {
                Some(Theme::parse(&file(&t.tokens)?).map_err(|e| format!("{}: {e}", t.tokens))?)
            }
            None => None,
        };
        if theme.as_ref().is_some_and(|t| t.night().is_some()) && manifest.format != FORMAT_V1 {
            return Err(format!(
                "a theme with a night palette needs format = \"{FORMAT_V1}\""
            ));
        }
        let assets = match &manifest.theme {
            Some(t) => assets::ThemeAssets::load(t, read, &file)?,
            None => assets::ThemeAssets::default(),
        };
        let mut cards = BTreeMap::new();
        for c in &manifest.cards {
            let template =
                Template::parse(&file(&c.template)?).map_err(|e| format!("{}: {e}", c.template))?;
            cards.insert(
                c.id.clone(),
                Card {
                    entry: c.clone(),
                    template,
                },
            );
        }
        let mut integrations = BTreeMap::new();
        for i in &manifest.integrations {
            // Installing integrations that run code arrives with the component tier's
            // integrations (milestone 1 step 5) and the connector API; until then only data.
            if source != Source::Builtin && i.source != IntegrationSource::Static {
                return Err(format!(
                    "integration {}: installing {:?} integrations is not supported yet; only static ones",
                    i.id, i.source
                )
                .to_lowercase());
            }
            integrations.insert(i.id.clone(), Integration::load(i, &read_text)?);
        }
        let mut displays = BTreeMap::new();
        for d in &manifest.displays {
            let template = display::DisplayTemplate::parse(&file(&d.template)?)
                .map_err(|e| format!("{}: {e}", d.template))?;
            displays.insert(
                d.id.clone(),
                DisplayTemplateEntry {
                    entry: d.clone(),
                    template,
                },
            );
        }
        let ledger_rules = match &manifest.ledger {
            Some(l) => l.load()?,
            None => Vec::new(),
        };
        let mut plans = BTreeMap::new();
        for p in &manifest.plans {
            let plan =
                plan::Plan::parse(&file(&p.plan)?).map_err(|e| format!("{}: {e}", p.plan))?;
            plans.insert(
                p.id.clone(),
                PlanLoaded {
                    entry: p.clone(),
                    plan,
                },
            );
        }
        let mut decks = BTreeMap::new();
        for d in &manifest.decks {
            let deck =
                deck::Deck::parse(&file(&d.deck)?).map_err(|e| format!("{}: {e}", d.deck))?;
            decks.insert(
                d.id.clone(),
                DeckLoaded {
                    entry: d.clone(),
                    deck,
                },
            );
        }
        Ok(Self {
            manifest,
            source,
            theme,
            cards,
            integrations,
            displays,
            ledger_rules,
            plans,
            decks,
            assets,
        })
    }

    /// Load an installed pack from its directory. Only regular files are read: a symbolic link is
    /// treated as missing.
    pub fn load_dir(source: Source, dir: &Path) -> Result<Self, String> {
        Self::load(source, &|p| {
            // A path the manifest's checks allow: a TOML file, or a theme's file of a known kind.
            check_file_path(p)
                .or_else(|_| check_asset_path(p, ASSET_EXTENSIONS))
                .ok()?;
            let path = dir.join(p);
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > install::MAX_FILE_BYTES {
                return None;
            }
            std::fs::read(path).ok()
        })
    }
}

macro_rules! builtin_pack {
    // A pack whose id differs from its directory's name.
    ($id:literal in $dir:literal, [$($file:literal),* $(,)?]) => {
        (
            $id,
            &[$(($file, include_bytes!(concat!("../../packs/", $dir, "/", $file)) as &[u8])),*] as &[(&str, &[u8])],
        )
    };
    ($dir:literal, [$($file:literal),* $(,)?]) => {
        (
            $dir,
            &[$(($file, include_bytes!(concat!("../../packs/", $dir, "/", $file)) as &[u8])),*] as &[(&str, &[u8])],
        )
    };
}

/// The packs inside the binary: (id, [(path, text)]).
/// A built-in pack's files: (path, bytes).
type BuiltinFiles = &'static [(&'static str, &'static [u8])];

const BUILTIN: &[(&str, BuiltinFiles)] = &[
    builtin_pack!(
        "basic-cards",
        [
            "den-pack.toml",
            "cards/clock.toml",
            "cards/list.toml",
            "cards/agenda.toml",
            "cards/status.toml",
            "cards/date.toml",
            "cards/weather.toml",
            "cards/tasks.toml",
            "cards/groceries.toml",
            "cards/dinner.toml",
            "cards/countdown.toml",
            "cards/week.toml",
            "cards/month.toml",
            "cards/timers.toml",
            "cards/lights.toml",
            "cards/floor-plan.toml",
            "cards/presence.toml",
            "cards/now-playing.toml",
            "cards/music.toml",
            "cards/notes.toml",
            "cards/sketch.toml",
            "cards/sprint.toml",
            "cards/practice.toml",
            "decks/times-tables.toml",
            "decks/capitals.toml",
            "cards/photo.toml",
            "cards/chat.toml"
        ]
    ),
    builtin_pack!("sample-theme", ["den-pack.toml", "theme/tokens.toml"]),
    builtin_pack!(
        "casita" in "casita-theme",
        [
            "den-pack.toml",
            "theme/tokens.toml",
            "fonts/fraunces.woff2",
            "fonts/atkinson-hyperlegible-400.woff2",
            "fonts/atkinson-hyperlegible-700.woff2",
            "fonts/OFL-fraunces.txt",
            "fonts/OFL-atkinson-hyperlegible.txt",
            "art/roof-tiles.svg",
            "art/garland.svg",
            "art/tile-border.svg",
            "art/foot-hills.svg",
            "art/foot-flowers.svg",
            "art/foot-kitchen.svg",
            "art/foot-music.svg",
            "art/foot-house.svg",
            "art/butterfly.svg",
            "art/candle.svg",
            "sounds/chime.wav"
        ]
    ),
    builtin_pack!(
        "sample-data",
        [
            "den-pack.toml",
            "data/household.toml",
            "data/lab.toml",
            "plans/house.toml"
        ]
    ),
    builtin_pack!("ical", ["den-pack.toml"]),
    builtin_pack!("home-assistant", ["den-pack.toml"]),
    builtin_pack!("push", ["den-pack.toml"]),
    builtin_pack!("day-board", ["den-pack.toml", "displays/day-board.toml"]),
    builtin_pack!(
        "picture-frame",
        ["den-pack.toml", "displays/picture-frame.toml"]
    ),
    builtin_pack!("immich", ["den-pack.toml"]),
    builtin_pack!(
        "ledger",
        ["den-pack.toml", "cards/balances.toml", "cards/rewards.toml"]
    ),
    builtin_pack!(
        "lab",
        [
            "den-pack.toml",
            "cards/kubernetes.toml",
            "cards/proxmox.toml",
            "cards/gpus.toml",
            "cards/jobs.toml",
            "cards/alerts.toml",
            "cards/sensors.toml",
            "cards/cameras.toml",
            "cards/runbook.toml",
            "cards/experiment-log.toml",
            "displays/command-center.toml",
            "displays/workshop.toml"
        ]
    ),
    builtin_pack!("json-feed", ["den-pack.toml"]),
    builtin_pack!("music-assistant", ["den-pack.toml"]),
    builtin_pack!("mqtt-status", ["den-pack.toml"]),
    builtin_pack!("hermes", ["den-pack.toml"]),
];

/// The prebuilt components inside the binary: (pack id, path, bytes). Each is built from
/// `components/` in this repository by `components/build.sh`, and CI checks that the bytes are
/// what the source builds to and what the manifest pins (D5).
const BUILTIN_COMPONENTS: &[(&str, &str, &[u8])] = &[
    (
        "ical",
        "ical.wasm",
        include_bytes!("../../packs/ical/ical.wasm"),
    ),
    (
        "home-assistant",
        "home-assistant.wasm",
        include_bytes!("../../packs/home-assistant/home-assistant.wasm"),
    ),
    (
        "immich",
        "immich.wasm",
        include_bytes!("../../packs/immich/immich.wasm"),
    ),
    (
        "json-feed",
        "json-feed.wasm",
        include_bytes!("../../packs/json-feed/json-feed.wasm"),
    ),
    (
        "music-assistant",
        "music-assistant.wasm",
        include_bytes!("../../packs/music-assistant/music-assistant.wasm"),
    ),
    (
        "mqtt-status",
        "mqtt-status.wasm",
        include_bytes!("../../packs/mqtt-status/mqtt-status.wasm"),
    ),
];

/// A component's bytes, for a built-in pack. Components in installed packs are not run yet: they
/// arrive with the installer's permission screen (D6).
pub fn builtin_component(pack: &str, path: &str) -> Option<&'static [u8]> {
    BUILTIN_COMPONENTS
        .iter()
        .find(|(p, f, _)| *p == pack && *f == path)
        .map(|(_, _, b)| *b)
}

/// Check a theme's words against what they may rename: the scenes of the display templates and the
/// card kinds of `others` (the built-in packs) and of the pack itself. A key that names nothing
/// is refused (assets::Vocabulary::check).
pub fn check_words(pack: &Pack, others: &[Pack]) -> Result<(), String> {
    let Some(words) = &pack.assets.vocabulary else {
        return Ok(());
    };
    let mut scenes = Vec::new();
    let mut kinds = Vec::new();
    for p in others.iter().chain(std::iter::once(pack)) {
        for d in p.displays.values() {
            scenes.extend(d.template.scenes.iter().map(|s| s.id.clone()));
        }
        for id in p.cards.keys() {
            kinds.push(if p.manifest.id == DEFAULT_CARDS {
                id.clone()
            } else {
                format!("{}/{id}", p.manifest.id)
            });
        }
    }
    words.check(&scenes, &kinds).map_err(|e| {
        format!(
            "{}: {e}",
            pack.manifest
                .theme
                .as_ref()
                .and_then(|t| t.vocabulary.as_deref())
                .unwrap_or("vocabulary")
        )
    })
}

/// The ids of the packs inside the binary; an installed pack can't take one of these ids.
pub fn builtin_ids() -> Vec<&'static str> {
    BUILTIN.iter().map(|(id, _)| *id).collect()
}

/// Load the packs inside the binary. They're checked like any other pack; a failure here is a bug
/// in this repository, caught by the tests.
pub fn builtin() -> Vec<Pack> {
    BUILTIN
        .iter()
        .map(|(id, files)| {
            let pack = Pack::load(Source::Builtin, &|p| {
                files
                    .iter()
                    .find(|(path, _)| *path == p)
                    .map(|(_, b)| b.to_vec())
            })
            .unwrap_or_else(|e| panic!("built-in pack {id}: {e}"));
            assert_eq!(
                pack.manifest.id, *id,
                "built-in pack's id and its manifest's differ"
            );
            pack
        })
        .collect()
}

/// Every pack the portal can draw with: the built-in ones and the installed ones, and which theme
/// is in use.
#[derive(Debug, Clone)]
pub struct Registry {
    packs: BTreeMap<String, Pack>,
    theme: String,
}

/// An installed pack as the store records it.
#[derive(Debug, Clone, Serialize)]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    pub source_url: String,
    pub commit: String,
    pub installed_at: String,
}

/// Where an installed pack's files live: `<packs dir>/<id>/<commit>/`.
pub fn install_dir(packs_dir: &Path, id: &str, commit: &str) -> PathBuf {
    packs_dir.join(id).join(commit)
}

impl Registry {
    /// The built-in packs only, with the default theme.
    pub fn builtin_only() -> Self {
        Self::new(builtin(), None)
    }

    /// The built-in packs plus the installed ones found under `packs_dir`. An installed pack that
    /// no longer loads is left out with a warning, and an unknown theme falls back to the default.
    pub fn load(installed: &[Installed], packs_dir: &Path, theme: Option<&str>) -> Self {
        let mut packs = builtin();
        for i in installed {
            let source = Source::Git {
                url: i.source_url.clone(),
                commit: i.commit.clone(),
            };
            match Pack::load_dir(source, &install_dir(packs_dir, &i.id, &i.commit)) {
                Ok(p) if p.manifest.id == i.id => packs.push(p),
                Ok(p) => tracing::warn!(
                    "pack {}: its files now say id {}; skipped",
                    i.id,
                    p.manifest.id
                ),
                Err(e) => tracing::warn!("pack {} no longer loads, skipped: {e}", i.id),
            }
        }
        Self::new(packs, theme)
    }

    /// A registry of exactly these packs, with the default theme: for tools and tests that need
    /// a pack the binary doesn't ship.
    pub fn from_packs(packs: Vec<Pack>) -> Self {
        Self::new(packs, None)
    }

    fn new(packs: Vec<Pack>, theme: Option<&str>) -> Self {
        let packs: BTreeMap<String, Pack> = packs
            .into_iter()
            .map(|p| (p.manifest.id.clone(), p))
            .collect();
        let theme = match theme {
            Some(t) if packs.get(t).is_some_and(|p| p.theme.is_some()) => t.to_string(),
            Some(t) => {
                tracing::warn!("theme {t} is not available; using {DEFAULT_THEME}");
                DEFAULT_THEME.to_string()
            }
            None => DEFAULT_THEME.to_string(),
        };
        Self { packs, theme }
    }

    pub fn packs(&self) -> impl Iterator<Item = &Pack> {
        self.packs.values()
    }

    pub fn pack(&self, id: &str) -> Option<&Pack> {
        self.packs.get(id)
    }

    pub fn theme_id(&self) -> &str {
        &self.theme
    }

    /// The pack whose theme is in use: its fonts, art, sounds and words (format 1).
    pub fn theme_pack(&self) -> &Pack {
        self.packs
            .get(&self.theme)
            .expect("the registry always holds its theme")
    }

    /// The theme in use.
    pub fn theme(&self) -> &Theme {
        self.packs
            .get(&self.theme)
            .and_then(|p| p.theme.as_ref())
            .expect("the registry always holds its theme")
    }

    /// Every display template the packs in use provide: (`pack-id/template-id`, template).
    pub fn display_templates(&self) -> Vec<(String, &DisplayTemplateEntry)> {
        self.packs
            .values()
            .flat_map(|p| {
                p.displays
                    .iter()
                    .map(move |(id, t)| (format!("{}/{id}", p.manifest.id), t))
            })
            .collect()
    }

    /// Every floor plan the packs in use provide: (`pack-id/plan-id`, plan), in order.
    pub fn plans(&self) -> Vec<(String, &PlanLoaded)> {
        self.packs
            .values()
            .flat_map(|p| {
                p.plans
                    .iter()
                    .map(move |(id, pl)| (format!("{}/{id}", p.manifest.id), pl))
            })
            .collect()
    }

    /// Every practice deck the packs in use offer: (`pack-id/deck-id`, deck), in order.
    pub fn decks(&self) -> Vec<(String, &DeckLoaded)> {
        self.packs
            .values()
            .flat_map(|p| {
                p.decks
                    .iter()
                    .map(move |(id, d)| (format!("{}/{id}", p.manifest.id), d))
            })
            .collect()
    }

    /// A floor plan by `pack-id/plan-id`.
    pub fn plan(&self, id: &str) -> Option<&PlanLoaded> {
        let (pack, p) = id.split_once('/')?;
        self.packs.get(pack)?.plans.get(p)
    }

    /// A display template by `pack-id/template-id`.
    pub fn display_template(&self, id: &str) -> Option<&DisplayTemplateEntry> {
        let (pack, t) = id.split_once('/')?;
        self.packs.get(pack)?.displays.get(t)
    }

    /// The card for a layout's `kind`: `pack-id/card-id`, or a bare card id from `basic-cards`.
    pub fn card(&self, kind: &str) -> Option<&Card> {
        let (pack, card) = kind.split_once('/').unwrap_or((DEFAULT_CARDS, kind));
        self.packs.get(pack)?.cards.get(card)
    }

    /// Every ledger unit the packs declare: (`pack-id/unit-id`, its name).
    pub fn ledger_units(&self) -> Vec<(String, String)> {
        self.packs
            .iter()
            .flat_map(|(pid, p)| {
                p.manifest
                    .ledger
                    .iter()
                    .flat_map(|l| l.units.iter())
                    .map(move |u| (format!("{pid}/{}", u.id), u.name.clone()))
            })
            .collect()
    }

    /// Every ledger rule the packs bring: (`pack-id/rule-id`, its unit as `pack-id/unit-id`, the
    /// rule).
    pub fn ledger_rules(&self) -> Vec<(String, String, &ledger::Rule)> {
        self.packs
            .iter()
            .flat_map(|(pid, p)| {
                p.ledger_rules.iter().map(move |r| {
                    (
                        format!("{pid}/{}", r.entry.id),
                        format!("{pid}/{}", r.entry.unit),
                        r,
                    )
                })
            })
            .collect()
    }

    /// An integration by its provider id, `pack-id/integration-id`.
    pub fn integration(&self, provider: &str) -> Option<&Integration> {
        let (pack, id) = provider.split_once('/')?;
        self.packs.get(pack)?.integrations.get(id)
    }

    /// Every provider of a capability: (provider id, integration).
    pub fn providers(&self, cap: crate::capability::Capability) -> Vec<(String, &Integration)> {
        self.packs
            .values()
            .flat_map(|p| {
                p.integrations
                    .values()
                    .filter(move |i| i.entry.provides.contains(&cap))
                    .map(move |i| (format!("{}/{}", p.manifest.id, i.entry.id), i))
            })
            .collect()
    }
}

/// What a card's template sees: its settings and id, plus the data its source supplies.
pub fn card_data(card_id: &str, settings: &Value, extra: Value) -> Value {
    let mut data = serde_json::json!({ "card": { "id": card_id }, "settings": settings });
    if let (Value::Object(d), Value::Object(e)) = (&mut data, extra) {
        d.extend(e);
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_packs_load_and_provide_the_fixture_card_kinds() {
        let r = Registry::builtin_only();
        assert_eq!(r.theme_id(), DEFAULT_THEME);
        assert!(r.theme().css().contains("--dd-background:"));
        for kind in crate::fixture::CARD_KINDS {
            assert!(r.card(kind).is_some(), "a built-in pack provides {kind}");
            if !kind.contains('/') {
                assert!(r.card(&format!("basic-cards/{kind}")).is_some());
            }
        }
        // The first-party cards (milestone 1 step 9), and nothing that isn't there.
        for kind in [
            "date",
            "weather",
            "tasks",
            "groceries",
            "dinner",
            "countdown",
            "timers",
            "now-playing",
            "photo",
        ] {
            assert!(r.card(kind).is_some(), "basic-cards provides {kind}");
        }
        assert!(r.card("radar").is_none());
        assert!(r.card("nope/clock").is_none());
    }

    #[test]
    fn the_builtin_cards_render_the_sample_data() {
        let r = Registry::builtin_only();
        let clock = r.card("clock").unwrap();
        let v = clock.template.render(&card_data(
            "c",
            &serde_json::json!({ "hour_cycle": "24h", "show_date": true }),
            serde_json::json!({ "now": "2026-12-03T09:30:00Z" }),
        ));
        let text = serde_json::to_string(&v).unwrap();
        assert!(
            text.contains("09:30") && text.contains("December"),
            "{text}"
        );

        let list = r.card("list").unwrap();
        let v = list.template.render(&card_data(
            "l",
            &serde_json::json!({ "list": "shopping", "max_items": 1 }),
            serde_json::json!({ "list": { "id": "shopping", "name": "Shopping", "items": [{ "text": "Oats" }, { "text": "Tea" }] } }),
        ));
        let text = serde_json::to_string(&v).unwrap();
        assert!(
            text.contains("Shopping") && text.contains("Oats") && !text.contains("Tea"),
            "{text}"
        );
    }

    #[test]
    fn a_manifest_is_checked() {
        let good = include_str!("../../packs/basic-cards/den-pack.toml");
        assert!(Manifest::parse(good).is_ok());
        for (from, to, needle) in [
            ("den-dash/pack@0", "den-dash/pack@9", "this build reads"),
            ("id = \"basic-cards\"", "id = \"Basic Cards\"", "an id is"),
            ("cards/clock.toml", "../clock.toml", "relative path"),
            ("cards/clock.toml", "/etc/clock.toml", "relative path"),
            ("cards/clock.toml", "cards/clock.js", "relative path"),
            ("data = \"time\"", "data = \"shell\"", "unknown data"),
            ("license = \"Apache-2.0\"", "license = \"\"", "license"),
        ] {
            let text = good.replacen(from, to, 1);
            assert_ne!(text, good, "{from} must be in the manifest");
            let e = Manifest::parse(&text).expect_err(to);
            assert!(e.contains(needle), "{to}: {e}");
        }
        let e = Manifest::parse(&format!(
            "{good}\n[permissions]\nnetwork = [\"example.com\"]\n"
        ))
        .unwrap_err();
        assert!(e.contains("permissions"), "{e}");
    }

    fn load_git(files: &[(&str, &str)]) -> Result<Pack, String> {
        Pack::load(
            Source::Git {
                url: "https://example.com/p".into(),
                commit: "0".repeat(40),
            },
            &|p| {
                files
                    .iter()
                    .find(|(n, _)| *n == p)
                    .map(|(_, t)| t.as_bytes().to_vec())
            },
        )
    }

    const HEAD: &str = "format = \"den-dash/pack@0\"\nid = \"p\"\nname = \"P\"\nversion = \"1\"\ndescription = \"D\"\nlicense = \"MIT\"\n";

    #[test]
    fn an_installed_pack_may_bring_data_integrations_but_nothing_that_runs_yet() {
        let component = format!(
            "{HEAD}[[integrations]]\nid = \"hub\"\nname = \"Hub\"\nprovides = [\"lights\"]\nsource = \"component\"\ncomponent = \"hub.wasm\"\ncomponent_sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\nhosts = [\"hub.example\"]\n"
        );
        let e = load_git(&[("den-pack.toml", &component)]).unwrap_err();
        assert!(e.contains("not supported yet"), "{e}");

        let fixed = format!(
            "{HEAD}[[integrations]]\nid = \"d\"\nname = \"D\"\nprovides = [\"presence\"]\nsource = \"static\"\ndata = \"d.toml\"\n"
        );
        let ok = "[presence]\npeople = [{ person = \"ada\", name = \"Ada\", state = \"home\" }]\n";
        let p = load_git(&[("den-pack.toml", &fixed), ("d.toml", ok)]).unwrap();
        assert!(
            p.integrations["d"]
                .static_data
                .contains_key(&crate::capability::Capability::Presence)
        );
        // The data file must hold exactly what the integration says it provides, in shape.
        let extra = format!("{ok}[weather]\nlocation = \"X\"\n");
        assert!(
            load_git(&[("den-pack.toml", &fixed), ("d.toml", &extra)])
                .unwrap_err()
                .contains("not a capability")
        );
        assert!(
            load_git(&[("den-pack.toml", &fixed), ("d.toml", "")])
                .unwrap_err()
                .contains("no [presence]")
        );
        let wrong =
            "[presence]\npeople = [{ person = \"ada\", name = \"Ada\", state = \"asleep\" }]\n";
        assert!(load_git(&[("den-pack.toml", &fixed), ("d.toml", wrong)]).is_err());
        // Data files are fetched with the rest of the pack.
        assert!(Manifest::parse(&fixed).unwrap().files().contains(&"d.toml"));
    }

    #[test]
    fn an_unknown_theme_falls_back_to_the_default() {
        let r = Registry::new(builtin(), Some("basic-cards"));
        assert_eq!(r.theme_id(), DEFAULT_THEME);
        let r = Registry::new(builtin(), Some("missing"));
        assert_eq!(r.theme_id(), DEFAULT_THEME);
    }
}
