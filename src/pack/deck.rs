//! Practice decks (D55, ADR 0008) a pack offers: generic things to learn, which an adult adds to the
//! household on **Settings → Practice**. Adding copies the deck, so the household's is its own to
//! change, and a pack's update never changes what someone is learning.

use serde::{Deserialize, Serialize};

pub const MAX_ITEMS: usize = 2000;
pub const MAX_TEXT: usize = 500;
pub const MAX_PROMPT: usize = 200;
pub const MAX_SOURCE: usize = 120;
/// The most reviews, and new items, a deck may ask of a person in a day.
pub const MAX_PER_DAY: i64 = 50;
pub const MAX_NEW_PER_DAY: i64 = 20;

/// A deck as a manifest lists it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeckEntry {
    pub id: String,
    pub name: String,
    /// The deck's file, relative to the pack's root.
    pub deck: String,
}

/// Something to learn: its text, and what is asked for it, if anything is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// A deck's file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Deck {
    #[serde(default = "per_day")]
    pub per_day: i64,
    #[serde(default = "new_per_day")]
    pub new_per_day: i64,
    pub items: Vec<Card>,
}

fn per_day() -> i64 {
    5
}

fn new_per_day() -> i64 {
    1
}

impl Card {
    pub fn check(&self) -> Result<(), String> {
        let ok = |s: &str, max: usize| {
            !s.trim().is_empty() && s.chars().count() <= max && !s.contains(char::is_control)
        };
        if !ok(&self.text, MAX_TEXT) {
            return Err(format!("an item's text is 1 to {MAX_TEXT} characters"));
        }
        if self.prompt.as_ref().is_some_and(|p| !ok(p, MAX_PROMPT)) {
            return Err(format!("what is asked is 1 to {MAX_PROMPT} characters"));
        }
        if self.source.as_ref().is_some_and(|s| !ok(s, MAX_SOURCE)) {
            return Err(format!("where it is from is 1 to {MAX_SOURCE} characters"));
        }
        Ok(())
    }
}

/// Check a day's two caps.
pub fn check_caps(per_day: i64, new_per_day: i64) -> Result<(), String> {
    if !(1..=MAX_PER_DAY).contains(&per_day) {
        return Err(format!("reviews a day: 1 to {MAX_PER_DAY}"));
    }
    if !(0..=MAX_NEW_PER_DAY).contains(&new_per_day) {
        return Err(format!("new ones a day: 0 to {MAX_NEW_PER_DAY}"));
    }
    Ok(())
}

pub fn check_count(n: usize) -> Result<(), String> {
    if n == 0 || n > MAX_ITEMS {
        return Err(format!("a deck has 1 to {MAX_ITEMS} items"));
    }
    Ok(())
}

impl Deck {
    /// Parse and check a deck's file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let d: Deck = toml::from_str(text).map_err(|e| e.message().to_string())?;
        check_caps(d.per_day, d.new_per_day)?;
        check_count(d.items.len())?;
        for (i, c) in d.items.iter().enumerate() {
            c.check().map_err(|e| format!("item {}: {e}", i + 1))?;
        }
        Ok(d)
    }
}
