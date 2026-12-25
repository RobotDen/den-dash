//! Theme tokens (D11, D40): raw base values, and the semantic aliases the portal draws with.
//!
//! A theme is data only. Every value is checked against a narrow grammar (hex colours, lengths,
//! durations, font family names) before it becomes a CSS custom property, so a theme can't load
//! anything from the network (no `url()`, no `@import`) or break out of the style sheet.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Color,
    Font,
    Spacing,
    Radius,
    Motion,
}

impl Group {
    fn name(self) -> &'static str {
        match self {
            Group::Color => "color",
            Group::Font => "font",
            Group::Spacing => "spacing",
            Group::Radius => "radius",
            Group::Motion => "motion",
        }
    }
}

/// The semantic tokens the portal's widgets use, with the group each must point into. All are
/// required except `motion` and the PAINT colours, so any theme can style any card.
pub const SEMANTIC: &[(&str, Group, bool)] = &[
    ("background", Group::Color, true),
    ("surface", Group::Color, true),
    ("text", Group::Color, true),
    ("muted", Group::Color, true),
    ("accent", Group::Color, true),
    ("on-accent", Group::Color, true),
    ("warning", Group::Color, true),
    ("border", Group::Color, true),
    ("font-body", Group::Font, true),
    ("font-display", Group::Font, true),
    ("gap", Group::Spacing, true),
    ("padding", Group::Spacing, true),
    ("radius", Group::Radius, true),
    ("motion", Group::Motion, false),
    ("bar", Group::Color, false),
    ("hue-time", Group::Color, false),
    ("hue-people", Group::Color, false),
    ("hue-kitchen", Group::Color, false),
    ("hue-play", Group::Color, false),
    ("hue-home", Group::Color, false),
];

/// The optional colours that paint the board: the top bar, and a colour for each group of cards (its
/// title's band, buttons and badges). `on-accent` is written on every one of them.
pub const PAINT: &[&str] = &[
    "bar",
    "hue-time",
    "hue-people",
    "hue-kitchen",
    "hue-play",
    "hue-home",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokensFile {
    base: Base,
    semantic: BTreeMap<String, String>,
    /// Format 1: the palette a dim (night) scene uses instead of the fixed dark one.
    #[serde(default)]
    night: Option<BTreeMap<String, String>>,
}

/// The colours a night palette gives, each pointing at a base colour, and the most each may
/// light (relative luminance): a screen in a dark room stays dark (ADR 0002).
pub const NIGHT: &[(&str, f64)] = &[
    ("background", 0.015),
    ("surface", 0.015),
    ("border", 0.10),
    ("accent", 0.10),
    ("warning", 0.10),
    ("text", 0.45),
    ("muted", 0.45),
    ("on-accent", 0.45),
];

/// The pairs a dim scene draws text with: (text, what it sits on). Links and errors (accent and
/// warning as text) only appear on the settings pages, which are never dim.
pub const NIGHT_TEXT_ON: &[(&str, &str)] = &[
    ("text", "background"),
    ("text", "surface"),
    ("text", "border"),
    ("muted", "background"),
    ("muted", "surface"),
    ("on-accent", "accent"),
    ("on-accent", "warning"),
];

/// The least contrast any text may have, by day or at night (WCAG AA for body text).
pub const MIN_CONTRAST: f64 = 4.5;

/// A colour's relative luminance (WCAG), for an opaque #rgb or #rrggbb.
pub fn luminance(hex: &str) -> Option<f64> {
    let h = hex.strip_prefix('#')?;
    let full: String = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 => h.to_string(),
        _ => return None,
    };
    let c = |i: usize| -> Option<f64> {
        let v = f64::from(u8::from_str_radix(full.get(i..i + 2)?, 16).ok()?) / 255.0;
        Some(if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        })
    };
    Some(0.2126 * c(0)? + 0.7152 * c(2)? + 0.0722 * c(4)?)
}

/// The WCAG contrast ratio of two opaque colours.
pub fn contrast(a: &str, b: &str) -> Option<f64> {
    let (x, y) = (luminance(a)?, luminance(b)?);
    Some((x.max(y) + 0.05) / (x.min(y) + 0.05))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Base {
    color: BTreeMap<String, String>,
    font: BTreeMap<String, Vec<String>>,
    spacing: BTreeMap<String, String>,
    radius: BTreeMap<String, String>,
    #[serde(default)]
    motion: BTreeMap<String, String>,
}

/// A checked theme: its CSS custom properties, and each semantic token's resolved value.
#[derive(Debug, Clone)]
pub struct Theme {
    css: String,
    resolved: BTreeMap<String, String>,
    night: Option<BTreeMap<String, String>>,
}

impl Theme {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: TokensFile = toml::from_str(text).map_err(|e| e.message().to_string())?;
        let mut base: BTreeMap<(&'static str, String), String> = BTreeMap::new();
        let mut add = |group: Group, name: &str, value: String| -> Result<(), String> {
            if !token_name(name) {
                return Err(format!(
                    "base.{}.{name}: a token name is a-z, 0-9 and -",
                    group.name()
                ));
            }
            base.insert((group.name(), name.to_string()), value);
            Ok(())
        };
        for (n, v) in &file.base.color {
            add(Group::Color, n, color(v).ok_or_else(|| bad("color", n, v))?)?;
        }
        for (n, v) in &file.base.font {
            add(
                Group::Font,
                n,
                fonts(v).map_err(|e| format!("base.font.{n}: {e}"))?,
            )?;
        }
        for (n, v) in &file.base.spacing {
            add(
                Group::Spacing,
                n,
                length(v).ok_or_else(|| bad("spacing", n, v))?,
            )?;
        }
        for (n, v) in &file.base.radius {
            add(
                Group::Radius,
                n,
                length(v).ok_or_else(|| bad("radius", n, v))?,
            )?;
        }
        for (n, v) in &file.base.motion {
            add(
                Group::Motion,
                n,
                duration(v).ok_or_else(|| bad("motion", n, v))?,
            )?;
        }

        for name in file.semantic.keys() {
            if !SEMANTIC.iter().any(|(s, ..)| s == name) {
                return Err(format!(
                    "semantic.{name} is not a semantic token (known: {})",
                    SEMANTIC
                        .iter()
                        .map(|(s, ..)| *s)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        let mut css = String::from(":root{");
        for ((group, name), value) in &base {
            // Base tokens live under --dd-base-, apart from the semantic names, so an alias can never
            // point at itself (a base font named "body" next to the semantic "font-body").
            let _ = write!(css, "--dd-base-{group}-{name}:{value};");
        }
        let mut resolved = BTreeMap::new();
        for (name, group, required) in SEMANTIC {
            let Some(target) = file.semantic.get(*name) else {
                if *required {
                    return Err(format!("semantic.{name} is missing"));
                }
                continue;
            };
            let (g, n) = target.split_once('.').unwrap_or(("", target));
            if g != group.name() {
                return Err(format!(
                    "semantic.{name} must point at a {} token (like \"{}.name\")",
                    group.name(),
                    group.name()
                ));
            }
            let Some(value) = base.get(&(group.name(), n.to_string())) else {
                return Err(format!("semantic.{name}: there is no base token {target}"));
            };
            let _ = write!(css, "--dd-{name}:var(--dd-base-{}-{n});", group.name());
            resolved.insert(name.to_string(), value.clone());
        }
        css.push('}');
        for name in PAINT {
            let Some(paint) = resolved.get(*name) else {
                continue;
            };
            let on = &resolved["on-accent"];
            let ratio = contrast(on, paint)
                .ok_or_else(|| format!("semantic.{name}: {paint} and on-accent {on} must be opaque colours, #rgb or #rrggbb"))?;
            if ratio < MIN_CONTRAST {
                return Err(format!(
                    "semantic.{name}: on-accent {on} on {paint} is {ratio:.2}:1, under {MIN_CONTRAST}:1"
                ));
            }
        }
        let night = match &file.night {
            Some(n) => Some(night_palette(n, &base, &mut css)?),
            None => None,
        };
        Ok(Self {
            css,
            resolved,
            night,
        })
    }

    /// Whether the theme paints the board: gives any of the PAINT colours.
    pub fn paints(&self) -> bool {
        PAINT.iter().any(|n| self.resolved.contains_key(*n))
    }

    /// The night palette's colours, when the theme gives one.
    pub fn night(&self) -> Option<&BTreeMap<String, String>> {
        self.night.as_ref()
    }

    /// The `:root { --dd-... }` rule that carries the theme into the page.
    pub fn css(&self) -> &str {
        &self.css
    }

    /// Each semantic token's value, for clients that draw view trees themselves.
    pub fn resolved(&self) -> &BTreeMap<String, String> {
        &self.resolved
    }
}

/// Check a night palette against the darkness and contrast rules, and add its rule to the CSS: on
/// a dim page it takes the place of the fixed dark palette (ui/src/style.css, html.dd-dim).
fn night_palette(
    night: &BTreeMap<String, String>,
    base: &BTreeMap<(&'static str, String), String>,
    css: &mut String,
) -> Result<BTreeMap<String, String>, String> {
    for name in night.keys() {
        if !NIGHT.iter().any(|(n, _)| n == name) {
            return Err(format!(
                "night.{name} is not a night colour (known: {})",
                NIGHT.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")
            ));
        }
    }
    let mut resolved = BTreeMap::new();
    // Specific enough to win over the fixed palette whichever style sheet comes last.
    css.push_str("html.dd-dim:root{");
    for (name, most) in NIGHT {
        let target = night.get(*name).ok_or_else(|| {
            format!("night.{name} is missing: a night palette gives all eight colours")
        })?;
        let n = target.strip_prefix("color.").ok_or_else(|| {
            format!("night.{name} must point at a color token (like \"color.name\")")
        })?;
        let value = base
            .get(&("color", n.to_string()))
            .ok_or_else(|| format!("night.{name}: there is no base token {target}"))?;
        let lum = luminance(value).ok_or_else(|| {
            format!("night.{name}: {value} must be an opaque colour, #rgb or #rrggbb")
        })?;
        if lum > *most {
            return Err(format!(
                "night.{name} {value} is too bright for a dim scene: luminance {lum:.3}, at most {most}"
            ));
        }
        let _ = write!(css, "--dd-{name}:var(--dd-base-color-{n});");
        resolved.insert(name.to_string(), value.clone());
    }
    css.push('}');
    for (fg, bg) in NIGHT_TEXT_ON {
        let ratio = contrast(&resolved[*fg], &resolved[*bg]).unwrap_or(0.0);
        if ratio < MIN_CONTRAST {
            return Err(format!(
                "night: {fg} {} on {bg} {} is {ratio:.2}:1, under {MIN_CONTRAST}:1",
                resolved[*fg], resolved[*bg]
            ));
        }
    }
    Ok(resolved)
}

fn bad(group: &str, name: &str, value: &str) -> String {
    let what = match group {
        "color" => "a hex colour like #1f6f5c",
        "motion" => "a duration like 150ms or 0.2s",
        _ => "a length like 12px, 0.75rem or 1em",
    };
    format!("base.{group}.{name} = {value:?}: expected {what}")
}

fn token_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn color(v: &str) -> Option<String> {
    let hex = v.strip_prefix('#')?;
    (matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| v.to_ascii_lowercase())
}

fn number_with_unit<'a>(v: &'a str, units: &[&str]) -> Option<&'a str> {
    let unit = units.iter().find(|u| v.ends_with(*u))?;
    let num = &v[..v.len() - unit.len()];
    let (int, frac) = num.split_once('.').unwrap_or((num, ""));
    let ok = !int.is_empty()
        && int.len() <= 4
        && frac.len() <= 3
        && int.chars().all(|c| c.is_ascii_digit())
        && frac.chars().all(|c| c.is_ascii_digit())
        && !(num.contains('.') && frac.is_empty());
    ok.then_some(v)
}

fn length(v: &str) -> Option<String> {
    if v == "0" {
        return Some("0".into());
    }
    number_with_unit(v, &["px", "rem", "em"]).map(str::to_string)
}

fn duration(v: &str) -> Option<String> {
    number_with_unit(v, &["ms", "s"]).map(str::to_string)
}

const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
];

fn fonts(names: &[String]) -> Result<String, String> {
    if names.is_empty() || names.len() > 8 {
        return Err("give 1 to 8 font family names".into());
    }
    let mut out = Vec::new();
    for n in names {
        if GENERIC_FAMILIES.contains(&n.as_str()) {
            out.push(n.clone());
            continue;
        }
        let ok = !n.is_empty()
            && n.len() <= 64
            && n.starts_with(|c: char| c.is_ascii_alphanumeric())
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_');
        if !ok {
            return Err(format!(
                "{n:?}: a font family name is letters, digits, spaces, - and _"
            ));
        }
        out.push(format!("\"{n}\""));
    }
    Ok(out.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r##"
        [base.color]
        paper = "#F4F1EA"
        card = "#fff"
        ink = "#1d2433"
        stone = "#6b6f76"
        moss = "#2f6f5e"
        white = "#ffffff"
        amber = "#b26b00"
        line = "#ddd8cc"
        [base.font]
        body = ["Atkinson Hyperlegible", "system-ui", "sans-serif"]
        [base.spacing]
        s = "0.5rem"
        m = "0.75rem"
        [base.radius]
        card = "8px"
        [base.motion]
        quick = "150ms"
        [semantic]
        background = "color.paper"
        surface = "color.card"
        text = "color.ink"
        muted = "color.stone"
        accent = "color.moss"
        on-accent = "color.white"
        warning = "color.amber"
        border = "color.line"
        font-body = "font.body"
        font-display = "font.body"
        gap = "spacing.s"
        padding = "spacing.m"
        radius = "radius.card"
        motion = "motion.quick"
    "##;

    #[test]
    fn a_theme_becomes_css_custom_properties() {
        let t = Theme::parse(GOOD).unwrap();
        assert!(t.css().starts_with(":root{"));
        assert!(t.css().contains("--dd-base-color-paper:#f4f1ea;"));
        assert!(
            t.css()
                .contains("--dd-background:var(--dd-base-color-paper);")
        );
        assert!(
            t.css()
                .contains("--dd-base-font-body:\"Atkinson Hyperlegible\",system-ui,sans-serif;")
        );
        assert_eq!(t.resolved()["radius"], "8px");
    }

    #[test]
    fn no_semantic_token_refers_to_itself() {
        // The sample theme names its base fonts "body" and "display", like the semantic tokens
        // font-body and font-display.
        let sample = include_str!("../../packs/sample-theme/theme/tokens.toml");
        for text in [GOOD, sample] {
            let t = Theme::parse(text).unwrap();
            for decl in t
                .css()
                .trim_start_matches(":root{")
                .trim_end_matches('}')
                .split(';')
            {
                if let Some((name, value)) = decl.split_once(':') {
                    assert_ne!(value, format!("var({name})"), "{name} refers to itself");
                    if !name.starts_with("--dd-base-") {
                        assert!(value.starts_with("var(--dd-base-"), "{decl}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_theme_cannot_reach_the_network_or_escape_the_style_sheet() {
        for (from, to) in [
            ("\"#fff\"", "\"url(https://example.com/x.png)\""),
            ("\"#fff\"", "\"#fff;}body{display:none\""),
            ("\"#fff\"", "\"red\""),
            ("\"0.5rem\"", "\"calc(1px + 1px)\""),
            ("\"0.5rem\"", "\"1rem;@import 'x'\""),
            ("\"150ms\"", "\"1s ease\""),
            ("\"Atkinson Hyperlegible\"", "\"x\\\";}</style><script>\""),
        ] {
            let text = GOOD.replacen(from, to, 1);
            assert_ne!(text, GOOD, "{from} must be in the sample");
            assert!(Theme::parse(&text).is_err(), "{to} must be refused");
        }
    }

    const NIGHT_OK: &str = r##"
        [night]
        background = "color.ember"
        surface = "color.hearth"
        text = "color.gold"
        muted = "color.dusk"
        border = "color.seam-dark"
        accent = "color.door-dark"
        on-accent = "color.wick"
        warning = "color.tile-dark"
    "##;

    fn with_night(night: &str) -> String {
        let colours = r##"
        ember = "#1a120d"
        hearth = "#211812"
        gold = "#c9ab78"
        dusk = "#a88f68"
        seam-dark = "#3a2c22"
        door-dark = "#2c4644"
        wick = "#c2ad86"
        tile-dark = "#4e2a19"
        "##;
        GOOD.replace("[base.color]", &format!("[base.color]{colours}")) + night
    }

    #[test]
    fn a_night_palette_takes_the_place_of_the_fixed_dark_one() {
        let t = Theme::parse(&with_night(NIGHT_OK)).unwrap();
        assert!(
            t.css()
                .contains("html.dd-dim:root{--dd-background:var(--dd-base-color-ember);"),
            "{}",
            t.css()
        );
        assert_eq!(t.night().unwrap()["text"], "#c9ab78");
        assert!(Theme::parse(GOOD).unwrap().night().is_none());
    }

    #[test]
    fn a_night_palette_must_be_dark_and_readable() {
        for (from, to, why) in [
            // The asked-for #e9c88f reads well but lights a dark room (luminance 0.61).
            (
                "gold = \"#c9ab78\"",
                "gold = \"#e9c88f\"",
                "too bright for a dim scene",
            ),
            (
                "ember = \"#1a120d\"",
                "ember = \"#30241b\"",
                "night.background #30241b is too bright",
            ),
            (
                "dusk = \"#a88f68\"",
                "dusk = \"#5a4d3a\"",
                "muted #5a4d3a on background",
            ),
            (
                "ember = \"#1a120d\"",
                "ember = \"#1a120d80\"",
                "opaque colour",
            ),
            ("text = \"color.gold\"", "", "night.text is missing"),
            (
                "text = \"color.gold\"",
                "text = \"spacing.s\"",
                "must point at a color token",
            ),
            (
                "text = \"color.gold\"",
                "text = \"color.nope\"",
                "no base token",
            ),
            (
                "text = \"color.gold\"",
                "text = \"color.gold\"\nglow = \"color.gold\"",
                "not a night colour",
            ),
        ] {
            // A night line changes in the night table, a colour in the base table.
            let text = match with_night(&NIGHT_OK.replacen(from, to, 1)) {
                t if t != with_night(NIGHT_OK) => t,
                _ => with_night(NIGHT_OK).replacen(from, to, 1),
            };
            assert_ne!(text, with_night(NIGHT_OK), "{from}");
            let e = Theme::parse(&text).unwrap_err();
            assert!(e.contains(why), "{to}: {e}");
        }
    }

    /// Every pair of semantic colours the page draws text with: (text, the background it sits on).
    /// The cards and the settings pages draw text, muted text, links (accent) and errors (warning) on
    /// the page and on cards, a badge's text on the border colour, and on-accent on accent and
    /// warning buttons and badges (ui/src/style.css, src/web.rs).
    const TEXT_ON: &[(&str, &str)] = &[
        ("text", "background"),
        ("text", "surface"),
        ("text", "border"),
        ("muted", "background"),
        ("muted", "surface"),
        ("accent", "background"),
        ("accent", "surface"),
        ("warning", "background"),
        ("warning", "surface"),
        ("on-accent", "accent"),
        ("on-accent", "warning"),
    ];

    #[test]
    fn contrast_matches_known_ratios() {
        assert!((contrast("#000000", "#ffffff").unwrap() - 21.0).abs() < 0.01);
        assert!((contrast("#777", "#ffffff").unwrap() - 4.48).abs() < 0.01);
        assert_eq!(contrast("#7777", "#ffffff"), None, "a colour with alpha");
    }

    #[test]
    fn every_built_in_theme_keeps_text_readable() {
        let mut themes = 0;
        for pack in crate::pack::builtin() {
            let Some(theme) = &pack.theme else { continue };
            themes += 1;
            for (fg, bg) in TEXT_ON {
                let (f, b) = (&theme.resolved()[*fg], &theme.resolved()[*bg]);
                let ratio = contrast(f, b).unwrap();
                assert!(
                    ratio >= 4.5,
                    "{}: {fg} {f} on {bg} {b} is {ratio:.2}:1, under 4.5:1",
                    pack.manifest.id
                );
            }
        }
        assert!(themes >= 2, "the sample theme and casita");
    }

    #[test]
    fn paint_colours_are_optional_and_must_carry_the_words_on_them() {
        assert!(!Theme::parse(GOOD).unwrap().paints());
        let with = |line: &str| {
            Theme::parse(&GOOD.replace(
                "motion = \"motion.quick\"",
                &format!("motion = \"motion.quick\"\n{line}"),
            ))
        };
        let t = with("hue-home = \"color.ink\"").unwrap();
        assert!(t.paints());
        assert!(t.css().contains("--dd-hue-home:var(--dd-base-color-ink);"));
        // The accent's own words on the page's colour: too faint for a title.
        let e = with("bar = \"color.paper\"").unwrap_err();
        assert!(
            e.contains("semantic.bar: on-accent") && e.contains("under 4.5:1"),
            "{e}"
        );
    }

    #[test]
    fn semantic_tokens_must_resolve_into_the_right_group() {
        let e = Theme::parse(&GOOD.replace("background = \"color.paper\"", "")).unwrap_err();
        assert!(e.contains("semantic.background is missing"), "{e}");
        let e = Theme::parse(&GOOD.replace("\"color.paper\"", "\"spacing.s\"")).unwrap_err();
        assert!(e.contains("must point at a color token"), "{e}");
        let e = Theme::parse(&GOOD.replace("\"color.paper\"", "\"color.nope\"")).unwrap_err();
        assert!(e.contains("no base token"), "{e}");
        let e = Theme::parse(&GOOD.replace("motion = \"motion.quick\"", "glow = \"motion.quick\""))
            .unwrap_err();
        assert!(e.contains("not a semantic token"), "{e}");
    }
}
