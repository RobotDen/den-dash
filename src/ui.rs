//! The display renderer (D42): a Preact app built with Vite from `ui/`, embedded in the binary so
//! nothing is fetched from anywhere else at run time. The build output in `ui/dist` is committed, so
//! `cargo build` needs no Node toolchain; CI rebuilds it and fails if the committed copy is stale.
//!
//! A display page carries a strict Content-Security-Policy: scripts, styles and data only from
//! this server, no inline script, no `<style>` elements. Style attributes are allowed because the
//! server-drawn page (shown before the app loads, or when scripts are off) places its cards with
//! them; an attribute can't run code.

use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};

/// The renderer's script, built from `ui/src`.
pub const APP_JS: &str = include_str!("../ui/dist/app.js");
/// The renderer's style sheet, built from `ui/src/style.css`.
pub const APP_CSS: &str = include_str!("../ui/dist/app.css");

/// The policy every display page is served with.
pub const DISPLAY_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
     style-src-attr 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; font-src 'self'; media-src 'self'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// A static asset. `no-cache` makes a browser check back, so a kiosk picks up a new build after
/// an upgrade without a manual reload.
pub fn asset(content_type: &'static str, body: impl Into<String>) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body.into(),
    )
        .into_response()
}

/// Adds the display policy to a response.
pub fn with_display_csp(mut res: Response) -> Response {
    res.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(DISPLAY_CSP),
    );
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_is_embedded_and_loads_nothing_from_elsewhere() {
        assert!(APP_JS.len() > 1000, "ui/dist/app.js looks empty");
        assert!(
            APP_CSS.contains("--dd-"),
            "the style sheet uses the theme tokens"
        );
        for s in [APP_JS, APP_CSS] {
            assert!(!s.contains("//cdn"), "nothing from a CDN");
            assert!(!s.contains("@import"), "no imported style sheets");
        }
    }

    #[test]
    fn the_display_policy_allows_only_this_server() {
        for part in [
            "default-src 'none'",
            "script-src 'self'",
            "style-src 'self'",
            "font-src 'self'",
            "media-src 'self'",
        ] {
            assert!(DISPLAY_CSP.contains(part), "{part}");
        }
        assert!(!DISPLAY_CSP.contains("unsafe-eval"));
        assert!(!DISPLAY_CSP.contains("script-src 'self' 'unsafe-inline'"));
    }
}
