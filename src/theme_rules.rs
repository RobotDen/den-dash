//! Theme rules (seasonal looks): data an admin keeps on **Settings**, each a CEL `when` over the
//! household's date and the theme to use while it holds. The first rule that holds picks the theme;
//! when none does, the theme chosen with `den-dash theme use` (or the default) is used. Evaluated
//! like scene rules (D34, D43): a rule that can't be read or evaluated never holds, and one naming a
//! theme that isn't installed is passed over.

use crate::store::{Store, StoreError};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// What a theme rule's `when` can read: the household's local date.
pub const VARIABLES: &[&str] = &["month", "day", "weekday"];
/// The most theme rules an install keeps.
pub const MAX_RULES: usize = 16;
/// How long all the rules together may take to evaluate.
const BUDGET: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ThemeRule {
    /// CEL over [`VARIABLES`], like `month == 12` or `month == 10 && day >= 20`.
    pub when: String,
    /// The pack whose theme to use while it holds.
    pub theme: String,
}

/// Check one rule before it is kept: `when` reads only [`VARIABLES`], and `theme` is a pack with
/// a theme (`has_theme`).
pub fn check(rule: &ThemeRule, has_theme: impl Fn(&str) -> bool) -> Result<(), String> {
    let when = rule.when.trim();
    if when.is_empty() || when.len() > 200 {
        return Err("A rule's condition is 1 to 200 characters.".into());
    }
    crate::expr::Expr::parse(when, VARIABLES).map_err(|e| {
        format!("That condition can't be used: {e} (it may read month, day and weekday).")
    })?;
    if !has_theme(&rule.theme) {
        return Err("There is no installed pack with that theme.".into());
    }
    Ok(())
}

/// The household's date as the rules read it: month 1 to 12, day 1 to 31, weekday 0 (Sunday) to 6.
pub fn date_vars(store: &Store) -> Result<(i8, i8, i8), StoreError> {
    let tz = crate::zone::household(store)?.tz;
    let d = store.now().to_zoned(tz).date();
    Ok((d.month(), d.day(), d.weekday().to_sunday_zero_offset()))
}

/// The first rule that holds on `(month, day, weekday)` and whose theme `has_theme`: its index and
/// theme. None when no rule holds.
pub fn in_effect(
    rules: &[ThemeRule],
    (month, day, weekday): (i8, i8, i8),
    has_theme: impl Fn(&str) -> bool,
) -> Option<(usize, String)> {
    let vars = crate::expr::Vars::from_object(&serde_json::json!({
        "month": month, "day": day, "weekday": weekday,
    }));
    let deadline = crate::expr::Deadline::after(BUDGET);
    rules.iter().enumerate().find_map(|(i, r)| {
        let holds = crate::expr::Expr::parse(r.when.trim(), VARIABLES)
            .is_ok_and(|e| e.matches(&vars, deadline).unwrap_or(false));
        (holds && has_theme(&r.theme)).then(|| (i, r.theme.clone()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(when: &str, theme: &str) -> ThemeRule {
        ThemeRule {
            when: when.into(),
            theme: theme.into(),
        }
    }

    #[test]
    fn the_first_rule_that_holds_with_an_installed_theme_wins() {
        let has = |t: &str| t == "casita" || t == "sample-theme";
        let rules = [
            rule("month == 12 && day >= 24", "missing"),
            rule("month == 12", "casita"),
            rule("true", "sample-theme"),
        ];
        // The first holds but its theme isn't installed: passed over.
        assert_eq!(
            in_effect(&rules, (12, 25, 4), has),
            Some((1, "casita".into()))
        );
        assert_eq!(
            in_effect(&rules, (7, 1, 2), has),
            Some((2, "sample-theme".into()))
        );
        assert_eq!(in_effect(&rules[..2], (7, 1, 2), has), None);
        // One that can't be evaluated never holds.
        assert_eq!(
            in_effect(&[rule("month == 'x'", "casita")], (12, 1, 1), has),
            None
        );
    }

    #[test]
    fn a_rule_reads_only_the_date_and_names_an_installed_theme() {
        let has = |t: &str| t == "casita";
        assert!(check(&rule("month == 10 && day >= 20", "casita"), has).is_ok());
        assert!(check(&rule("weekday == 0", "casita"), has).is_ok());
        assert!(check(&rule("hour == 3", "casita"), has).is_err());
        assert!(check(&rule("month == 12", "nope"), has).is_err());
        assert!(check(&rule("", "casita"), has).is_err());
        assert!(check(&rule("month ==", "casita"), has).is_err());
    }
}
