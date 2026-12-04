//! Pushing data in: the API for `connector` integrations. A program outside the portal (a cron
//! job on a lab machine, a home-automation rule, a CI pipeline) sends a binding's data as JSON,
//! in the shape of the binding's capability, and cards show it like any other provider's.
//!
//! ```text
//! POST /api/v0/push/<binding id>
//! Content-Type: application/json
//! { ...the capability's data... }
//! ```
//!
//! **Proving who sends it.** The binding's push secret is a setting the connector names, at least
//! [`MIN_PUSH_SECRET`] characters. The admin chooses it when binding (a long random string), and
//! like every secret it is never shown again. A request proves it knows the secret in one of two
//! ways:
//!
//! - `Authorization: Bearer <secret>`, simplest, for a sender on the same network; or
//! - `X-Den-Timestamp: <unix seconds>` and `X-Den-Signature: sha256=<hex>`, an HMAC-SHA256 with
//!   the secret as key over `<timestamp>.<body>`, so the secret never travels and a captured
//!   request can't be replayed more than [`MAX_SKEW_SECS`] later.
//!
//! Both are compared in constant time. Anything else gets the same `401`, whether the binding
//! doesn't exist, isn't a connector or the proof is wrong, so binding ids can't be probed. There
//! are no unauthenticated writes, and a signed-in admin's session cookie does not count.
//!
//! **What is accepted.** At most [`MAX_PUSH_BYTES`] of JSON, checked against the capability's
//! shape before anything is kept. Data is held in memory: a restart shows "not read yet" until
//! the next push, and changing the binding's settings drops it.

use crate::capability::Data;
use crate::pack::IntegrationSource;
use crate::pack::integration::MIN_PUSH_SECRET;
use crate::web::AppState;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

/// The largest body accepted.
pub const MAX_PUSH_BYTES: usize = 1024 * 1024;
/// How far a signed request's timestamp may be from the server's clock, in seconds.
pub const MAX_SKEW_SECS: i64 = 300;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route(
        "/api/v0/push/{binding}",
        post(push).layer(DefaultBodyLimit::max(MAX_PUSH_BYTES)),
    )
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

fn unauthorized() -> Response {
    refuse(StatusCode::UNAUTHORIZED, "not authorized")
}

async fn push(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Who is it for, and may this request write it? Every refusal here looks the same.
    let Ok(Some(b)) = st.store.binding(&id) else {
        return unauthorized();
    };
    let Ok(reg) = st.registry() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "not ready");
    };
    let Some(secret) = reg
        .integration(&b.provider)
        .filter(|i| i.entry.source == IntegrationSource::Connector)
        .and_then(|i| i.entry.push_secret.as_deref())
        .and_then(|k| b.settings.get(k))
        .and_then(|v| v.as_str())
        .filter(|s| s.chars().count() >= MIN_PUSH_SECRET)
    else {
        return unauthorized();
    };
    if !authorized(&headers, &body, secret, now_secs()) {
        tracing::debug!("push to binding {}: refused", b.id);
        return unauthorized();
    }

    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next().unwrap_or("").trim() == "application/json");
    if !is_json {
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "send application/json");
    }
    let value: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return refuse(StatusCode::BAD_REQUEST, "the body is not JSON"),
    };
    let data = match Data::parse(b.capability, value) {
        Ok(d) => d,
        Err(e) => {
            let e: String = e.chars().take(300).collect();
            return refuse(StatusCode::UNPROCESSABLE_ENTITY, &e);
        }
    };
    st.integrations.accept_push(&b, data);
    tracing::debug!("push to binding {}: kept", b.id);
    StatusCode::NO_CONTENT.into_response()
}

/// Whether the request proves it knows `secret`: a bearer token, or a fresh HMAC signature.
fn authorized(headers: &HeaderMap, body: &[u8], secret: &str, now: i64) -> bool {
    let h = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(sig) = h("x-den-signature") {
        let Some(ts) = h("x-den-timestamp").and_then(|t| t.trim().parse::<i64>().ok()) else {
            return false;
        };
        // abs_diff: any i64 a caller sends, however extreme, can't overflow here.
        if now.abs_diff(ts) > MAX_SKEW_SECS as u64 {
            return false;
        }
        let Some(given) = sig.trim().strip_prefix("sha256=").and_then(unhex) else {
            return false;
        };
        let mut msg = Vec::with_capacity(body.len() + 21);
        msg.extend_from_slice(ts.to_string().as_bytes());
        msg.push(b'.');
        msg.extend_from_slice(body);
        let want = hmac_sha256(secret.as_bytes(), &msg);
        return given.len() == want.len() && bool::from(given.ct_eq(&want));
    }
    match h("authorization").and_then(|a| a.strip_prefix("Bearer ")) {
        // Hash both sides first, so the comparison is constant-time whatever the lengths.
        Some(token) => bool::from(
            Sha256::digest(token.trim().as_bytes()).ct_eq(&Sha256::digest(secret.as_bytes())),
        ),
        None => false,
    }
}

/// HMAC-SHA256 (RFC 2104).
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let pad = |byte: u8| k.map(|b| b ^ byte);
    let inner = Sha256::new()
        .chain_update(pad(0x36))
        .chain_update(msg)
        .finalize();
    Sha256::new()
        .chain_update(pad(0x5c))
        .chain_update(inner)
        .finalize()
        .into()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() != 64 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

fn now_secs() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test cases 1, 2 and 6 (a key longer than the block).
        assert_eq!(
            hex(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    const SECRET: &str = "invented-push-secret-0123456789abcdef";

    fn with(pairs: &[(&'static str, String)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn a_bearer_token_must_match_exactly() {
        let ok = with(&[("authorization", format!("Bearer {SECRET}"))]);
        assert!(authorized(&ok, b"{}", SECRET, 0));
        for bad in [
            format!("Bearer {SECRET}x"),
            format!("Bearer {}", &SECRET[1..]),
            format!("bearer {SECRET}"),
            SECRET.to_string(),
            "Bearer ".into(),
        ] {
            assert!(
                !authorized(&with(&[("authorization", bad.clone())]), b"{}", SECRET, 0),
                "{bad}"
            );
        }
        assert!(!authorized(&HeaderMap::new(), b"{}", SECRET, 0));
    }

    #[test]
    fn a_signature_must_be_fresh_and_over_this_body() {
        let now = 1_800_000_000;
        let body = br#"{"groups":[],"items":[]}"#;
        let sign = |ts: i64, body: &[u8]| {
            let mut m = ts.to_string().into_bytes();
            m.push(b'.');
            m.extend_from_slice(body);
            format!("sha256={}", hex(&hmac_sha256(SECRET.as_bytes(), &m)))
        };
        let req = |ts: i64, sig: String| {
            with(&[
                ("x-den-timestamp", ts.to_string()),
                ("x-den-signature", sig),
            ])
        };
        assert!(authorized(&req(now, sign(now, body)), body, SECRET, now));
        assert!(authorized(
            &req(now - 299, sign(now - 299, body)),
            body,
            SECRET,
            now
        ));
        // Too old, from the future, over another body, with another timestamp, or malformed.
        assert!(!authorized(
            &req(now - 301, sign(now - 301, body)),
            body,
            SECRET,
            now
        ));
        assert!(!authorized(
            &req(now + 301, sign(now + 301, body)),
            body,
            SECRET,
            now
        ));
        assert!(!authorized(&req(now, sign(now, b"{}")), body, SECRET, now));
        assert!(!authorized(
            &req(now, sign(now - 1, body)),
            body,
            SECRET,
            now
        ));
        assert!(!authorized(
            &req(now, "sha256=zz".into()),
            body,
            SECRET,
            now
        ));
        // Extreme timestamps never overflow, whatever the server's clock says: they are refused
        // unless they really are within the skew (here, only when equal to the clock).
        for ts in [i64::MIN, i64::MAX, -1] {
            for clock in [now, i64::MIN, i64::MAX] {
                assert_eq!(
                    authorized(&req(ts, sign(ts, body)), body, SECRET, clock),
                    ts == clock,
                    "{ts} at {clock}"
                );
            }
        }
        assert!(!authorized(
            &with(&[("x-den-signature", sign(now, body))]),
            body,
            SECRET,
            now
        ));
        // A signature header present means it decides: a bearer token alongside doesn't rescue it.
        let mixed = with(&[
            ("x-den-signature", "sha256=00".into()),
            ("authorization", format!("Bearer {SECRET}")),
        ]);
        assert!(!authorized(&mixed, body, SECRET, now));
    }
}
