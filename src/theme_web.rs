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
    out
}

/// The theme as a scene's JSON carries it: its id, its semantic tokens, and where its art and
/// sounds are, by slot and event.
pub fn scene_theme(
    st: &AppState,
    reg: &Registry,
) -> Result<serde_json::Value, crate::store::StoreError> {
    let (rev, _) = st.registry_at()?;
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
    Ok(v)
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
