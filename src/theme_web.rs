//! Serving a theme's files (format 1, docs/adr/0002-theme-pack-format-1.md): its fonts, art and
//! sounds, each at /theme/<rev>/<kind>/<slot>. The address carries packs_rev, so a new theme is a
//! new address, and never the pack's own file names. The content type is fixed by the kind, and
//! every rule that uses a file is written here, from the manifest: a pack writes no CSS.

use crate::pack::Registry;
use crate::web::{AppError, AppState};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::fmt::Write as _;
use std::sync::Arc;

/// What a piece of art is served with: it is only ever drawn as an image, and even opened on its
/// own it may load and run nothing.
pub const ART_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'";

/// The rules that paint the board, for a theme that gives any of the paint colours (theme::PAINT).
const PAINTED: &str = include_str!("theme_painted.css");

/// The theme's style sheet: its tokens (and night palette), an @font-face rule for each of its
/// fonts, and a custom property for each piece of art, --dd-art-<slot>.
pub fn css(rev: i64, reg: &Registry) -> String {
    let mut out = reg.theme().css().to_string();
    let assets = &reg.theme_pack().assets;
    for (i, (f, _)) in assets.fonts.iter().enumerate() {
        // Every value was checked (assets::FontEntry::validate): a family of plain characters, a
        // weight or two, normal or italic.
        let _ = write!(
            out,
            "@font-face{{font-family:\"{}\";src:url(/theme/{rev}/font/{i}) format(\"woff2\");font-weight:{};font-style:{};font-display:swap}}",
            f.family, f.weight, f.style
        );
    }
    if !assets.art.is_empty() {
        out.push_str(":root{");
        for slot in assets.art.keys() {
            let _ = write!(out, "--dd-art-{slot}:url(/theme/{rev}/art/{slot});");
        }
        out.push('}');
    }
    if reg.theme().paints() {
        out.push_str(PAINTED);
    }
    for slot in assets.art.keys() {
        if let Some(rule) = slot_rule(slot) {
            out.push_str(rule);
        }
    }
    out
}

/// Where Den Dash draws each slot's art (ADR 0002, "The slots"): beside or under what it
/// decorates, never over text, as an image only, and still on a dim scene or with reduced motion.
fn slot_rule(slot: &str) -> Option<&'static str> {
    Some(match slot {
        // Along the foot of the top bar, repeated across, behind what the bar holds: its words sit
        // in the middle of its 48 px, clear of a 10 px edge, and its buttons cover the edge.
        "top-bar-edge" => {
            "html.dd-app .dd-bar{background:var(--dd-art-top-bar-edge) repeat-x left bottom/auto 10px}\
             html.dd-dim .dd-bar{background:none}"
        }
        // Above the clock, centred: a crown for the clock card, in the card's own top padding. Not on a
        // dim scene, whose clock card is only as tall as the clock.
        "card-top" => {
            "html.dd-app .card-clock::before{content:\"\";display:block;flex:none;height:32px;width:30%;             margin:0 auto 4px;background:var(--dd-art-card-top) no-repeat center/contain;pointer-events:none}             html.dd-dim .card-clock::before{display:none}"
        }
        // Once across a new photo, left to right; not on a dim scene, nor with reduced motion.
        "transition" => {
            "@media (prefers-reduced-motion:no-preference){html.dd-app:not(.dd-dim) .v-slide-in{position:relative}             html.dd-app:not(.dd-dim) .v-slide-in::after{content:\"\";position:absolute;top:38%;left:0;width:64px;             height:64px;background:var(--dd-art-transition) no-repeat center/contain;pointer-events:none;             animation:dd-art-cross 1.6s ease-in-out 1 both}             @keyframes dd-art-cross{from{transform:translate(-80px,0)}50%{transform:translate(45vw,-24px)}             to{transform:translate(100vw,0)}}}"
        }
        // Beside a card's empty line, small and muted.
        "empty-state" => {
            "html.dd-app .v-empty::before{content:\"\";display:block;width:96px;height:64px;max-width:40%;\
             margin:0 0 6px;background:var(--dd-art-empty-state) no-repeat left center/contain;opacity:.7}\
             html.dd-dim .v-empty::before{opacity:.3}"
        }
        // In the bar's listening mark, before its word.
        "listening" => {
            "html.dd-app .dd-voice-listening::before{content:\"\";display:inline-block;width:1.4em;height:1.4em;             background:var(--dd-art-listening) no-repeat center/contain}"
        }
        // Along the foot of a painted title, repeated across, clear of its words.
        "title-edge" => {
            "html.dd-app:not(.dd-dim) .card>.v-stack.v-column>.v-title:first-child{\
             background-image:var(--dd-art-title-edge);background-repeat:repeat-x;\
             background-position:left bottom;background-size:auto 8px}"
        }
        // In the foot of a card of its group, only where the page has measured room under what the card
        // says (data-room, --dd-room), so never over or under text.
        "foot-time" => "html.dd-app{--dd-foot-time:var(--dd-art-foot-time)}",
        "foot-people" => "html.dd-app{--dd-foot-people:var(--dd-art-foot-people)}",
        "foot-kitchen" => "html.dd-app{--dd-foot-kitchen:var(--dd-art-foot-kitchen)}",
        "foot-play" => "html.dd-app{--dd-foot-play:var(--dd-art-foot-play)}",
        "foot-home" => "html.dd-app{--dd-foot-home:var(--dd-art-foot-home)}",
        _ => return None,
    })
}

/// The theme as a scene's JSON carries it: its id, its semantic tokens, and where its art and
/// sounds are, by slot and event.
pub fn scene_theme(rev: i64, reg: &Registry) -> serde_json::Value {
    let assets = &reg.theme_pack().assets;
    let mut v = serde_json::json!({ "id": reg.theme_id(), "tokens": reg.theme().resolved() });
    if !assets.art.is_empty() {
        v["art"] = assets
            .art
            .keys()
            .map(|s| (s.clone(), format!("/theme/{rev}/art/{s}").into()))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    if !assets.sounds.is_empty() {
        v["sounds"] = assets
            .sounds
            .keys()
            .map(|s| (s.clone(), format!("/theme/{rev}/sound/{s}").into()))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    if let Some(n) = reg.theme().night() {
        v["night"] = serde_json::json!(n);
    }
    v
}

/// The theme's words for a card (ADR 0002, "words"): its title, unless the card's own settings
/// name one, and its empty line. Only defaults are renamed: a title a household set stays.
pub fn words_for_card(
    reg: &Registry,
    kind: &str,
    settings: &serde_json::Value,
    view: &mut crate::pack::view::View,
) {
    apply_words(
        reg.theme_pack().assets.vocabulary.as_ref(),
        kind,
        settings,
        view,
    );
}

/// words_for_card with the words given.
fn apply_words(
    words: Option<&crate::pack::assets::Vocabulary>,
    kind: &str,
    settings: &serde_json::Value,
    view: &mut crate::pack::view::View,
) {
    use crate::pack::view::{TextStyle, View};
    let Some(words) = words else {
        return;
    };
    let title = words
        .cards
        .get(kind)
        .filter(|_| settings.get("title").is_none());
    let empty = words.empty.get(kind);
    if title.is_none() && empty.is_none() {
        return;
    }
    let mut titled = false;
    fn walk(v: &mut View, f: &mut dyn FnMut(&mut View)) {
        f(v);
        match v {
            View::Stack { children, .. } => children.iter_mut().for_each(|c| walk(c, f)),
            View::List { items, .. } | View::Slides { items, .. } => {
                items.iter_mut().for_each(|c| walk(c, f))
            }
            _ => {}
        }
    }
    walk(view, &mut |v| {
        if let View::Text { text, style } = v {
            match style {
                // The card's first title is its name.
                TextStyle::Title if !titled => {
                    titled = true;
                    if let Some(t) = title {
                        *text = t.clone();
                    }
                }
                TextStyle::Empty => {
                    if let Some(e) = empty {
                        *text = e.clone();
                    }
                }
                _ => {}
            }
        }
    });
}

/// The most characters a household's own name for a scene or a ledger unit may have: as many as a
/// theme's word for it.
pub const OWN_WORD_MAX: usize = 60;

/// A household's own name for a scene or a ledger unit (D63), as typed in Settings: trimmed, 1 to
/// OWN_WORD_MAX characters of plain text. Empty is `None`: give it back its default.
pub fn own_word(typed: &str) -> Result<Option<String>, String> {
    let w = typed.trim();
    if w.is_empty() {
        return Ok(None);
    }
    if w.chars().count() > OWN_WORD_MAX || w.contains(char::is_control) {
        return Err(format!(
            "a name is 1 to {OWN_WORD_MAX} characters of plain text, on one line"
        ));
    }
    Ok(Some(w.to_string()))
}

/// The theme's words for a display's scene names: a scene still called what its template calls
/// it takes the theme's word for it; one an adult renamed (in Settings, D63) keeps its name.
pub fn words_for_scenes(
    store: &crate::store::Store,
    reg: &Registry,
    d: &mut crate::store::DisplayView,
) -> Result<(), crate::store::StoreError> {
    let Some(words) = &reg.theme_pack().assets.vocabulary else {
        return Ok(());
    };
    if words.scenes.is_empty() {
        return Ok(());
    }
    let Some(template) = store
        .display_template(&d.id)?
        .and_then(|t| reg.display_template(&t))
    else {
        return Ok(());
    };
    for s in &mut d.scenes {
        let default = template.template.scenes.iter().find(|t| t.id == s.id);
        if let (Some(word), Some(default)) = (words.scenes.get(&s.id), default)
            && !s.named
            && default.name == s.name
        {
            s.name = word.clone();
        }
    }
    Ok(())
}

/// GET /theme/{rev}/{kind}/{slot}: one of the active theme's files. Anything else, or a file of a
/// theme no longer in use (another rev), is not found.
pub(crate) async fn file(
    State(st): State<Arc<AppState>>,
    Path((rev, kind, slot)): Path<(String, String, String)>,
) -> Result<Response, AppError> {
    let (now, reg) = st.registry_at()?;
    if rev != now.to_string() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let assets = &reg.theme_pack().assets;
    let found: Option<(&'static str, Vec<u8>)> = match kind.as_str() {
        "font" => slot
            .parse::<usize>()
            .ok()
            .and_then(|i| assets.fonts.get(i))
            .map(|(_, b)| ("font/woff2", b.as_ref().clone())),
        "art" => assets
            .art
            .get(&slot)
            .map(|svg| ("image/svg+xml", svg.clone().into_bytes())),
        "sound" => assets
            .sounds
            .get(&slot)
            .map(|(k, b)| (k.content_type(), b.as_ref().clone())),
        _ => None,
    };
    let Some((content_type, body)) = found else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let mut res = (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response();
    if kind == "art" {
        res.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(ART_CSP),
        );
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use crate::pack::view::{TextStyle, View};

    fn text(t: &str, style: TextStyle) -> View {
        View::Text {
            text: t.into(),
            style,
        }
    }

    #[test]
    fn a_card_s_first_title_and_its_empty_line_take_the_theme_s_words() {
        let v = crate::pack::assets::Vocabulary::parse(
            "[cards]\ntimers = \"Pots on the stove\"\n[empty]\ntimers = \"Nothing on the stove.\"\n",
        )
        .unwrap();
        let rename = |settings: serde_json::Value| {
            let mut view = View::Stack {
                direction: crate::pack::view::Direction::Column,
                sheet: false,
                children: vec![
                    text("Timers", TextStyle::Title),
                    text("Kitchen", TextStyle::Title),
                    text("No timers.", TextStyle::Empty),
                    text("No timers.", TextStyle::Caption),
                ],
            };
            super::apply_words(Some(&v), "timers", &settings, &mut view);
            match view {
                View::Stack { children, .. } => children
                    .into_iter()
                    .map(|c| match c {
                        View::Text { text, .. } => text,
                        _ => String::new(),
                    })
                    .collect::<Vec<_>>(),
                _ => unreachable!(),
            }
        };
        assert_eq!(
            rename(serde_json::json!({})),
            [
                "Pots on the stove",
                "Kitchen",
                "Nothing on the stove.",
                "No timers."
            ]
        );
        // A title the household set stays; the empty line still takes the theme's words.
        assert_eq!(
            rename(serde_json::json!({ "title": "Oven" })),
            ["Timers", "Kitchen", "Nothing on the stove.", "No timers."]
        );
    }
}
