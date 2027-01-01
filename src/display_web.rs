//! Displays for real: pairing by an on-screen code (D32), safe mode with a PIN (D37), and the
//! settings page an admin manages displays on.
//!
//! - **Pairing.** A browser that opens `/d/{display}` without being paired is shown a code (10
//!   characters, 5 minutes, one use; once entered, 2 minutes for the screen to pick it
//!   up). The code's hash and the hash of a random pairing token are
//!   stored; the browser keeps both in an `HttpOnly` cookie, so the page can show the code again
//!   while it waits. An admin enters the code on `/settings/displays` (compared in constant time,
//!   5 wrong codes per display lock it for a while). The screen's next refresh claims the pairing:
//!   the pairing is used up and the screen gets a device token (a cookie, stored hashed).
//! - **Access.** A display's page and its API answer only that display's paired screens and the
//!   signed-in admin.
//! - **Safe mode.** A display in safe mode refuses every action until someone unlocks it with its
//!   PIN (an Argon2id hash; 5 wrong tries lock it out for 5 minutes, doubling to an hour). An
//!   unlock lasts 5 minutes on that screen. A display acts with the grants of the roles its
//!   audience lets act there, and never confirms a sensitive intent.

use crate::intent::{self, Actor, Outcome, Request};
use crate::settings::{admin, over_https, same_origin, session_token};
use crate::store::{DisplayView, Pairing, StoreError};
use crate::web::{AppError, AppState, esc, normalize_code, page};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a pairing code shown on a screen lasts until the admin enters it. Short, so codes
/// nobody will enter don't linger on the Displays page; a screen showing one gets a new code when
/// it expires.
pub const PAIRING_TTL_SECS: i64 = 5 * 60;
/// How long an unlock by PIN lasts on a screen.
pub const UNLOCK_SECS: i64 = 5 * 60;
/// The device token's cookie. A browser is paired with one display at a time.
pub const DEVICE_COOKIE: &str = "dd_display";
const PAIRING_COOKIE: &str = "dd_pairing";
/// Browsers keep a cookie for at most 400 days; the display page renews it.
const DEVICE_MAX_AGE: i64 = 400 * 24 * 60 * 60;

/// How many wrong tries a key allows, and what happens then.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub max_failures: u32,
    /// Wrong tries older than this are forgotten.
    pub window: Duration,
    pub first_lockout: Duration,
    /// Each lock-out after the first is twice as long, up to this.
    pub max_lockout: Duration,
    /// When set, the lock-out history (what makes each lock-out longer) is forgotten on a right
    /// answer, and once this long has passed with no wrong answer and no lock-out in force. When
    /// not set, it lasts until a restart.
    pub forgets_after: Option<Duration>,
}

/// PINs on a screen: 5 wrong in 10 minutes lock the display's unlocking for 5 minutes, doubling
/// to an hour. Per display, so any of its screens can trigger it (docs/displays.md).
pub const PIN_POLICY: Policy = Policy {
    max_failures: 5,
    window: Duration::from_secs(10 * 60),
    first_lockout: Duration::from_secs(5 * 60),
    max_lockout: Duration::from_secs(60 * 60),
    forgets_after: None,
};

/// Codes the admin enters: only a signed-in admin can try one, so this only slows a stolen
/// session. 10 wrong in 10 minutes lock pairing that display for a minute; it never grows.
pub const PAIR_POLICY: Policy = Policy {
    max_failures: 10,
    window: Duration::from_secs(10 * 60),
    first_lockout: Duration::from_secs(60),
    max_lockout: Duration::from_secs(60),
    forgets_after: None,
};

/// Counts wrong codes and PINs per key ("pair:{display}", "pin:{display}"). One try per key is
/// in flight at a time, and it is counted as wrong before it is checked: parallel guesses can't
/// all pass the count while the (slow) check runs. In memory: a restart forgets it, which an
/// attacker on the network can't cause.
#[derive(Default)]
pub struct Limiter {
    keys: Mutex<HashMap<String, Window>>,
}

struct Window {
    failures: u32,
    since: Instant,
    locked_until: Option<Instant>,
    lockouts: u32,
    /// The last wrong answer.
    last_wrong: Option<Instant>,
    in_flight: bool,
}

/// Why a try can't start now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// Locked out for this many more seconds.
    Locked(u64),
    /// Another try for the same key is being checked.
    InFlight,
}

impl Busy {
    pub fn retry_after(self) -> u64 {
        match self {
            Busy::Locked(s) => s,
            Busy::InFlight => 1,
        }
    }
}

/// A try in progress. Dropped without [`Attempt::succeeded`], it counts as wrong.
pub struct Attempt<'a> {
    limiter: &'a Limiter,
    key: String,
    policy: Policy,
    ok: bool,
    /// Neither right nor wrong for this key ([`Attempt::uncounted`]).
    neutral: bool,
}

impl Limiter {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Window>> {
        self.keys.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Start a try for `key`, already counted as wrong, unless the key is locked out or another
    /// try for it is in flight.
    pub fn begin(&self, key: &str, policy: Policy) -> Result<Attempt<'_>, Busy> {
        let mut keys = self.lock();
        let now = Instant::now();
        let w = keys.entry(key.to_string()).or_insert(Window {
            failures: 0,
            since: now,
            locked_until: None,
            lockouts: 0,
            last_wrong: None,
            in_flight: false,
        });
        if let Some(t) = w.locked_until.filter(|t| *t > now) {
            return Err(Busy::Locked((t - now).as_secs().max(1)));
        }
        if w.in_flight {
            return Err(Busy::InFlight);
        }
        if let Some(quiet) = policy.forgets_after {
            // Quiet since the later of the last wrong answer and the end of the last lock-out.
            let since = w.last_wrong.max(w.locked_until);
            if since.is_some_and(|t| now.saturating_duration_since(t) >= quiet) {
                w.lockouts = 0;
            }
        }
        if now.duration_since(w.since) > policy.window {
            w.failures = 0;
            w.since = now;
        }
        w.failures += 1;
        w.in_flight = true;
        Ok(Attempt {
            limiter: self,
            key: key.to_string(),
            policy,
            ok: false,
            neutral: false,
        })
    }
}

impl Limiter {
    /// How many more seconds `key` is locked out for, if it is.
    pub fn locked_for(&self, key: &str) -> Option<u64> {
        let now = Instant::now();
        self.lock()
            .get(key)
            .and_then(|w| w.locked_until)
            .filter(|t| *t > now)
            .map(|t| (t - now).as_secs().max(1))
    }
}

impl Attempt<'_> {
    /// The answer was right: the count starts over. The lock-out history stays, unless the
    /// policy forgets it ([`Policy::forgets_after`]).
    pub fn succeeded(mut self) {
        self.ok = true;
    }

    /// The try wasn't this key's to judge: its count is taken back, and nothing is reset. A
    /// person's right PIN on a display (D49) is this for the display's count, so it never clears
    /// the wrong tries at the display's own PIN in between.
    pub fn uncounted(mut self) {
        self.neutral = true;
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let mut keys = self.limiter.lock();
        let Some(w) = keys.get_mut(&self.key) else {
            return;
        };
        w.in_flight = false;
        if self.neutral {
            w.failures = w.failures.saturating_sub(1);
            return;
        }
        if self.ok {
            w.failures = 0;
            if self.policy.forgets_after.is_some() {
                w.lockouts = 0;
            }
            return;
        }
        w.last_wrong = Some(Instant::now());
        if w.failures >= self.policy.max_failures {
            let lock = self
                .policy
                .first_lockout
                .saturating_mul(1 << w.lockouts.min(8))
                .min(self.policy.max_lockout);
            w.locked_until = Some(Instant::now() + lock);
            w.lockouts += 1;
            w.failures = 0;
            w.since = Instant::now();
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/settings/displays", get(displays_page))
        .route("/settings/displays/new", post(new_display))
        .route("/settings/displays/{id}/pair", post(pair_submit))
        .route("/settings/displays/{id}/unpair", post(unpair_submit))
        .route(
            "/settings/displays/{id}/screens/{screen}/forget",
            post(forget_screen_submit),
        )
        .route(
            "/settings/displays/{id}/clear-codes",
            post(clear_codes_submit),
        )
        .route("/settings/displays/{id}/pin", post(pin_submit))
        .route(
            "/settings/displays/{id}/while-locked",
            post(while_locked_submit),
        )
        .route("/settings/displays/{id}/birthdays", post(birthdays_submit))
        .route("/settings/displays/{id}/rewards", post(rewards_submit))
        .route("/settings/displays/{id}/notes", post(notes_submit))
        .route(
            "/settings/displays/{id}/scenes/{scene}/update",
            get(scene_update_page).post(scene_update_submit),
        )
        .route(
            "/settings/displays/{id}/template-scenes",
            post(template_scenes_submit),
        )
        .route("/settings/displays/{id}/voice", post(voice_submit))
        .route(
            "/settings/displays/{id}/scenes/{scene}/dim",
            post(scene_dim_submit),
        )
        .route(
            "/settings/displays/{id}/scenes/{scene}/name",
            post(scene_name_submit),
        )
        .route("/settings/displays/{id}/assistant", post(assistant_submit))
        .route("/settings/displays/{id}/speakers", post(speakers_submit))
        .route("/settings/displays/{id}/lights", post(lights_submit))
        .route("/settings/displays/{id}/calendars", post(calendars_submit))
        .route("/settings/displays/{id}/people", post(people_submit))
        .route("/settings/displays/{id}/clips", post(clips_submit))
        .route(
            "/settings/displays/{id}/kiosk-keys/{key}/revoke",
            post(kiosk_key_revoke),
        )
        .route("/settings/displays/{id}/voice-keys", post(voice_key_make))
        .route(
            "/settings/displays/{id}/voice-keys/{key}/revoke",
            post(voice_key_revoke),
        )
        .route("/api/v0/displays/{id}/unlock", post(unlock))
        .route(
            "/api/v0/displays/{id}/proposals/{proposal}/confirm",
            post(confirm_proposal),
        )
        .route("/api/v0/displays/{id}/lock", post(lock))
        .route("/api/v0/displays/{id}/clip-played", post(clip_played))
        .route("/api/v0/displays/{id}/rewards/ask", post(reward_ask))
        .route(
            "/api/v0/displays/{id}/rewards/withdraw",
            post(reward_withdraw),
        )
        .route(
            "/api/v0/displays/{id}/rewards/requests/{request}/decide",
            post(reward_decide),
        )
        .route("/api/v0/displays/{id}/intents", post(display_intent))
        .route("/api/v0/displays/{id}/rules", get(rules))
}

// --- access ---------------------------------------------------------------------------------------

/// Who may see a display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    /// The signed-in admin, previewing.
    Admin,
    /// One of the display's paired screens.
    Device {
        token: String,
        unlocked: bool,
        /// Who it is unlocked as, with their own PIN (D49), while it is unlocked.
        unlocked_as: Option<String>,
    },
}

impl Access {
    /// Whether actions are refused right now: safe mode, and not unlocked (D37).
    pub fn locked(&self, d: &DisplayView) -> bool {
        match self {
            Access::Admin => false,
            Access::Device { unlocked, .. } => d.safe_mode && !unlocked,
        }
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

pub(crate) fn device_token(headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, DEVICE_COOKIE)
        .filter(|v| v.len() == 64 && v.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The display this request's screen is paired with, if it carries a device token that is.
pub fn paired_display(
    st: &AppState,
    headers: &HeaderMap,
) -> Result<Option<DisplayView>, StoreError> {
    let Some(token) = device_token(headers) else {
        return Ok(None);
    };
    match st.store.device(&token)? {
        Some(d) => st.store.display(&d.display),
        None => Ok(None),
    }
}

/// The admin, a paired screen of `display`, or nobody. A request that presents a bearer token is
/// an agent's, and an agent is never a display's caller, whatever cookie comes with it (the same
/// rule as [`crate::api_caller::caller`]).
pub fn access(
    st: &AppState,
    headers: &HeaderMap,
    display: &str,
) -> Result<Option<Access>, StoreError> {
    if crate::api_caller::presents_bearer(headers) {
        return Ok(None);
    }
    if session_token(headers).is_some() && crate::settings::signed_in(st, headers)? {
        return Ok(Some(Access::Admin));
    }
    let Some(token) = device_token(headers) else {
        return Ok(None);
    };
    Ok(match st.store.device(&token)? {
        Some(d) if d.display == display => {
            // So Settings can tell this screen from the display's others. Bookkeeping only: a
            // failed write never fails the screen's request.
            if let Err(e) = st.store.saw_device(&token, screen_kind(headers).as_deref()) {
                tracing::debug!("display {}: last seen not written: {e}", d.display);
            }
            // Unlocked as a person (D49) who may no longer act here as themselves (their role
            // taken out of the display's audience.act, their PIN or role changed by a household
            // file, the person gone): not unlocked at all. Never left unlocked as the display,
            // which would hand them the display's own grants. The unlock is ended, and every
            // locked() check sees it locked.
            if d.unlocked
                && let Some(p) = &d.unlocked_as
                && person_at(st, display, p)?.is_none()
            {
                st.store.set_unlocked(&token, 0)?;
                return Ok(Some(Access::Device {
                    token,
                    unlocked: false,
                    unlocked_as: None,
                }));
            }
            Some(Access::Device {
                token,
                unlocked: d.unlocked,
                unlocked_as: d.unlocked_as.filter(|_| d.unlocked),
            })
        }
        _ => None,
    })
}

/// What a screen is, in a few fixed words from its user agent ("Chromium on Linux (ARM)",
/// "Safari on iPhone"), so Settings can tell a display's screens apart. Only these words are kept,
/// never the user agent itself; `None` when it says nothing recognisable.
pub fn screen_kind(headers: &HeaderMap) -> Option<String> {
    let ua = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chromium/") {
        "Chromium"
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "A browser"
    };
    let system = if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("CrOS") {
        "ChromeOS"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        "macOS"
    } else if ua.contains("Linux") {
        if ua.contains("aarch64") || ua.contains("armv7") || ua.contains("armv8") {
            "Linux (ARM)"
        } else {
            "Linux"
        }
    } else {
        return (browser != "A browser").then(|| browser.to_string());
    };
    Some(format!("{browser} on {system}"))
}

/// Who is asking for something a display's page fetches besides its own API (pictures, media):
/// the signed-in admin, or a paired screen, by its display. Its device token names exactly one
/// display, so the request needs no display id. `None`: anyone else (a bearer token included).
pub enum Asker {
    Admin,
    Display(Box<DisplayView>),
}

/// Who asks (see [`Asker`]).
pub fn asker(st: &AppState, headers: &HeaderMap) -> Result<Option<Asker>, StoreError> {
    if crate::api_caller::presents_bearer(headers) {
        return Ok(None);
    }
    if session_token(headers).is_some() && crate::settings::signed_in(st, headers)? {
        return Ok(Some(Asker::Admin));
    }
    let Some(token) = device_token(headers) else {
        return Ok(None);
    };
    let Some(device) = st.store.device(&token)? else {
        return Ok(None);
    };
    Ok(st
        .store
        .display(&device.display)?
        .map(|d| Asker::Display(Box::new(d))))
}

/// The guard for anything a display's page fetches besides its own API (pictures, media): may
/// this request see data from `binding`? The signed-in admin may. A paired screen may if its
/// display's audience may see the binding (D37). Anyone else may not.
pub fn request_may_see(
    st: &AppState,
    headers: &HeaderMap,
    binding: &crate::capability::Binding,
) -> Result<bool, StoreError> {
    match asker(st, headers)? {
        None => Ok(false),
        Some(Asker::Admin) => Ok(true),
        Some(Asker::Display(d)) => crate::web::audience_may_see(&st.store, &d, binding),
    }
}

fn cookie(headers: &HeaderMap, name: &str, value: &str, path: &str, max_age: i64) -> String {
    format!(
        "{name}={value}; HttpOnly; SameSite=Strict; Path={path}; Max-Age={max_age}{}",
        if over_https(headers) { "; Secure" } else { "" }
    )
}

/// The device cookie again, so a screen that is used stays paired past the cookie's lifetime.
pub fn renew_device_cookie(headers: &HeaderMap, token: &str) -> String {
    cookie(headers, DEVICE_COOKIE, token, "/", DEVICE_MAX_AGE)
}

/// A JSON refusal for the display API.
pub fn not_paired() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "this screen is not paired with this display" })),
    )
        .into_response()
}

// --- pairing --------------------------------------------------------------------------------------

/// Why the admin's own browser can't be a screen: said on its preview of a display, on the chat card
/// there, and on Displays when a code it was shown is entered.
pub const ADMIN_BROWSER_NOTE: &str = "This browser is signed in to Settings, so it shows a preview and \
     can't be one of this display's screens. To use this device as a screen, open this page in a \
     private window or another browser.";

/// How long a code dropped because the admin's browser held it is recognised.
const DROPPED_SECS: i64 = 10 * 60;

/// Pairing codes dropped because the admin's own browser held them, kept briefly (DROPPED_SECS)
/// and only to say why such a code is refused when it is entered. Hashes only, in memory; nothing
/// here ever approves or pairs anything.
#[derive(Default)]
pub struct DroppedCodes(std::sync::Mutex<Vec<(String, i64)>>);

impl DroppedCodes {
    fn hash(code: &str) -> String {
        use sha2::Digest;
        format!(
            "{:x}",
            sha2::Sha256::digest(normalize_code(code).as_bytes())
        )
    }

    /// Remember that `code` was dropped at `now` (Unix seconds).
    pub fn add(&self, code: &str, now: i64) {
        let mut v = self.0.lock().unwrap_or_else(|e| e.into_inner());
        v.retain(|(_, t)| now - t < DROPPED_SECS);
        // A bound, so a flood of sign-ins can't grow it: the oldest go first.
        if v.len() >= 64 {
            v.remove(0);
        }
        v.push((Self::hash(code), now));
    }

    /// Whether `code` was dropped within DROPPED_SECS of `now`.
    pub fn contains(&self, code: &str, now: i64) -> bool {
        let want = Self::hash(code);
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|(h, t)| now - t < DROPPED_SECS && *h == want)
    }
}

/// The pairing code this browser holds, if any: its pairing token and the code.
fn held_pairing(headers: &HeaderMap) -> Option<(String, String)> {
    cookie_value(headers, PAIRING_COOKIE).and_then(|v| {
        let (req, code) = v.split_once('.')?;
        (req.len() == 64 && req.chars().all(|c| c.is_ascii_hexdigit()) && !code.is_empty())
            .then(|| (req.to_string(), normalize_code(code)))
    })
}

/// `Set-Cookie` values that remove the pairing cookie (at `/`, and at `/d/` where earlier
/// versions set it).
fn clear_pairing_cookie(headers: &HeaderMap) -> [String; 2] {
    [
        cookie(headers, PAIRING_COOKIE, "", "/", 0),
        cookie(headers, PAIRING_COOKIE, "", "/d/", 0),
    ]
}

/// A browser that holds a pairing code turned out to be the admin's (it signed in, or the admin
/// opened a display with it): drop its code, so it doesn't sit on the Displays page waiting for
/// a screen that will never come. Returns the cookies to clear, if there was one.
pub fn drop_admin_pairing(st: &AppState, headers: &HeaderMap) -> Result<Vec<String>, StoreError> {
    let Some((req, code)) = held_pairing(headers) else {
        return Ok(Vec::new());
    };
    if st.store.drop_pairing_request(&req, "admin")? {
        tracing::info!("dropped the pairing code the admin's browser held");
        // Recognised for a while, so entering it on Displays says why it is refused.
        st.dropped_codes
            .add(&code, jiff::Timestamp::now().as_second());
    }
    Ok(clear_pairing_cookie(headers).into())
}

/// What an unpaired browser at `/d/{display}` gets: its code while it waits, or, once an admin
/// has entered the code, its device token and the display.
pub fn pair_screen(
    st: &AppState,
    headers: &HeaderMap,
    d: &DisplayView,
    path_and_query: &str,
) -> Result<Response, StoreError> {
    let reg = st.registry()?;
    let held = held_pairing(headers);
    // A screen that lost its pairing (its cookie gone after a restart, say) is told why it's asked
    // again, if one like it was paired here: its kind and the day it was last seen, nothing more.
    let note = earlier_screen_note(
        screen_kind(headers).as_deref(),
        &st.store.screens(&d.id)?,
        crate::store::now_unix(),
        &crate::zone::household(&st.store)?.tz,
    );
    if let Some((req, code)) = &held {
        match st.store.pairing(&d.id, req, code)? {
            Pairing::Approved => {
                let token = crate::settings::new_token();
                if st
                    .store
                    .claim_pairing(&d.id, req, &token, screen_kind(headers).as_deref())?
                {
                    tracing::info!("display {} paired a screen", d.id);
                    let mut res = Redirect::to(path_and_query).into_response();
                    let h = res.headers_mut();
                    let [a, b] = clear_pairing_cookie(headers);
                    for c in [renew_device_cookie(headers, &token), a, b] {
                        if let Ok(v) = c.parse() {
                            h.append(header::SET_COOKIE, v);
                        }
                    }
                    return Ok(res);
                }
            }
            Pairing::Waiting => return Ok(pairing_page(&reg, d, code, note.as_deref(), None)),
            Pairing::Unknown => {}
        }
    }
    // A new code for this screen.
    let code = normalize_code(&crate::web::new_setup_code());
    let req = crate::settings::new_token();
    if !st.store.add_pairing(&d.id, &code, &req, PAIRING_TTL_SECS)? {
        return Ok(pairing_busy_page(&reg, d));
    }
    // At `/`, so the admin sign-in sees it: a browser that signs in as the admin drops its code.
    let set = cookie(
        headers,
        PAIRING_COOKIE,
        &format!("{req}.{code}"),
        "/",
        PAIRING_TTL_SECS,
    );
    Ok(pairing_page(&reg, d, &code, note.as_deref(), Some(set)))
}

/// Too many screens are already waiting with a code for this display.
fn pairing_busy_page(reg: &crate::pack::Registry, d: &DisplayView) -> Response {
    let body = format!(
        "<h1>Pair this screen</h1><p>Several screens are already waiting to be paired with \
         <strong>{}</strong>. Their codes expire within {} minutes; this page tries again by \
         itself.</p>",
        esc(&d.name),
        PAIRING_TTL_SECS / 60
    );
    let html = page(reg, &format!("Pair: {}", d.name), &body).replacen(
        "<head>",
        "<head><meta http-equiv=\"refresh\" content=\"30\">",
        1,
    );
    let mut res = (StatusCode::SERVICE_UNAVAILABLE, Html(html)).into_response();
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    res
}

fn pairing_page(
    reg: &crate::pack::Registry,
    d: &DisplayView,
    code: &str,
    note: Option<&str>,
    set_cookie: Option<String>,
) -> Response {
    let shown = if code.len() == 10 {
        format!("{}-{}", &code[..5], &code[5..])
    } else {
        code.to_string()
    };
    let body = format!(
        "<h1>Pair this screen</h1>\
         <p>This screen will show <strong>{name}</strong>. On a device signed in to Den Dash, open \
         <strong>Settings → Displays</strong>, find {name}, and enter this code:</p>\
         <p class=\"pair-code\">{code}</p>\
         <p class=\"muted\">The code works once, for {minutes} minutes. This page checks every \
         few seconds and shows the display once it is paired.</p>{note}",
        name = esc(&d.name),
        code = esc(&shown),
        minutes = PAIRING_TTL_SECS / 60,
        note = note
            .map(|n| format!("<p class=\"muted pair-earlier\">{}</p>", esc(n)))
            .unwrap_or_default(),
    );
    let html = page(reg, &format!("Pair: {}", d.name), &body).replacen(
        "<head>",
        "<head><meta http-equiv=\"refresh\" content=\"4\">",
        1,
    );
    let mut res = (StatusCode::OK, Html(html)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if let Some(c) = set_cookie.and_then(|c| c.parse().ok()) {
        h.append(header::SET_COOKIE, c);
    }
    res
}

// --- the settings page ----------------------------------------------------------------------------

#[derive(Deserialize)]
struct DisplaysQuery {
    /// The display a code was just entered for: the page says when its screen has paired.
    waiting: Option<String>,
    /// How many screens it had paired when the code was entered.
    had: Option<i64>,
}

async fn displays_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    q: Result<Query<DisplaysQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    // A malformed query is ignored, after the guard (not refused before it).
    let q = q.map(|Query(q)| q).unwrap_or(DisplaysQuery {
        waiting: None,
        had: None,
    });
    // After a code was entered: once no accepted code is left for that display, its screen has
    // picked it up (or, rarely, let it expire).
    let mut notice = None;
    if let Some(id) = q.waiting.as_deref()
        && let Some(d) = st.store.display(id)?
        && !st.store.pairing_codes(id)?.iter().any(|c| c.accepted)
    {
        // Paired: it has more screens than when the code was entered.
        notice = Some(if st.store.paired_devices(id)? > q.had.unwrap_or(0) {
            format!("{}: the screen is paired.", d.name)
        } else {
            format!(
                "{}: the screen didn't pick its code up in time. Open the display on it again for a new code.",
                d.name
            )
        });
    }
    Ok(Html(displays_html(&st, notice.as_deref().map(|n| ("muted", n)))?).into_response())
}

/// How long ago, roughly: "just now", "1 min", "4 min".
fn age(secs: i64) -> String {
    match secs / 60 {
        0 => "just now".into(),
        m => format!("{m} min ago"),
    }
}

/// A screen not seen for this long is marked stale on Settings → Displays.
const STALE_SECS: i64 = 7 * 24 * 60 * 60;

/// The day of `t` (Unix seconds) in the household's zone, in a few words: "today", "yesterday" or
/// "Tue 8 Dec". A day, never a time: all a screen's sighting needs.
fn seen_day(t: i64, now: i64, tz: &jiff::tz::TimeZone) -> String {
    let day = |s: i64| {
        jiff::Timestamp::from_second(s)
            .ok()
            .map(|t| t.to_zoned(tz.clone()).date())
    };
    match (day(t), day(now)) {
        (Some(d), Some(today)) if d == today => "today".into(),
        (Some(d), Some(today)) if today.yesterday().ok() == Some(d) => "yesterday".into(),
        (Some(d), _) => d.strftime("%a %-d %b").to_string(),
        _ => "some time ago".into(),
    }
}

/// For the pairing page: if this display has a paired screen of the same kind as the browser
/// asking (the same few fixed words, [`screen_kind`]), the one line saying so, with the day it was
/// last seen. Nothing else about that screen, and nothing when the browser's kind isn't known or
/// no such screen was ever seen.
fn earlier_screen_note(
    kind: Option<&str>,
    screens: &[crate::store::Screen],
    now: i64,
    tz: &jiff::tz::TimeZone,
) -> Option<String> {
    let kind = kind?;
    let seen = screens
        .iter()
        .filter(|s| s.kind.as_deref() == Some(kind))
        .filter_map(|s| s.last_seen)
        .max()?;
    Some(format!(
        "This display had a paired screen like this one, last seen {}. If this screen lost its \
         pairing, an adult can remove the old one on Settings → Displays.",
        seen_day(seen, now, tz)
    ))
}

/// How long ago, in words, for a screen's pairing and last sighting.
fn ago(secs: i64) -> String {
    match secs.max(0) {
        s if s < 120 => "just now".into(),
        s if s < 2 * 3600 => format!("{} minutes ago", s / 60),
        s if s < 2 * 86400 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

/// A display's paired screens, one line each, so the admin can tell which device is which and
/// forget a stale one: what it is, when it was paired and when last seen.
fn screens_html(
    display: &str,
    screens: &[crate::store::Screen],
    tz: &jiff::tz::TimeZone,
) -> String {
    if screens.is_empty() {
        return String::new();
    }
    let now = crate::store::now_unix();
    let mut out = String::from("<ul class=\"screens\">");
    for s in screens {
        let seen = match s.last_seen {
            Some(t) if now - t >= STALE_SECS => {
                format!(
                    "<span class=\"error\">not seen since {}</span>",
                    seen_day(t, now, tz)
                )
            }
            Some(t) => format!("last seen {}", ago(now - t)),
            None => "<span class=\"error\">not seen since this was recorded</span>".into(),
        };
        let _ = write!(
            out,
            "<li>{kind} · paired {paired} · {seen} \
             <form class=\"inline\" method=\"post\" action=\"/settings/displays/{d}/screens/{n}/forget\">\
             <button type=\"submit\">Forget this screen</button></form></li>",
            kind = esc(s.kind.as_deref().unwrap_or("A screen")),
            paired = ago(now - s.paired_at),
            d = esc(display),
            n = s.id,
        );
    }
    out.push_str("</ul>");
    out
}

fn displays_html(st: &AppState, notice: Option<(&str, &str)>) -> Result<String, StoreError> {
    displays_html_with(st, notice, None)
}

/// A display's kiosk keys (ADR 0003): each by its id, never the key, with its last use and a Revoke
/// button while it works. Keys are made on the Den Dash machine (`kiosk-setup.sh`), not here.
fn kiosk_keys_html(display: &str, keys: &[crate::store::KioskKey]) -> String {
    if keys.is_empty() {
        return String::new();
    }
    let now = crate::store::now_unix();
    let d = esc(display);
    let mut out = String::from(
        "<h3>Kiosk</h3><p class=\"muted\">A kiosk key lets the kiosk on the Den Dash machine attach \
         its browser to this display again by itself, after a restart or a lost cookie. It is made \
         there by <code>kiosk-setup.sh</code>; revoking it unpairs the screens it attached.</p>\
         <ul class=\"kiosk-keys\">",
    );
    for k in keys {
        let used = match k.last_used {
            Some(t) => format!("last used {}", ago(now - t)),
            None => "never used".into(),
        };
        match k.revoked_at {
            Some(t) => {
                let _ = write!(
                    out,
                    "<li class=\"muted\">Kiosk key <code>{id}</code> · made {made} · {used} · revoked {rev}</li>",
                    id = esc(&k.id),
                    made = ago(now - k.created_at),
                    rev = ago(now - t),
                );
            }
            None => {
                let _ = write!(
                    out,
                    "<li>Kiosk key <code>{id}</code> · made {made} · {used} \
                     <form class=\"inline\" method=\"post\" action=\"/settings/displays/{d}/kiosk-keys/{id}/revoke\">\
                     <button type=\"submit\">Revoke</button></form></li>",
                    id = esc(&k.id),
                    made = ago(now - k.created_at),
                );
            }
        }
    }
    out.push_str("</ul>");
    out
}

/// A display's voice keys (D46): each listed by its id, never the key, with a Revoke button while
/// it works; `shown` is a key just made, shown this once.
fn voice_keys_html(display: &str, keys: &[crate::store::VoiceKey], shown: Option<&str>) -> String {
    let now = crate::store::now_unix();
    let d = esc(display);
    let mut out = String::from(
        "<h3>Voice</h3><p class=\"muted\">A voice key lets a voice satellite's conversation agent \
         ask this display's assistant (<code>POST /v1/chat/completions</code>). A proposal it \
         makes waits on this display.</p>",
    );
    if let Some(k) = shown {
        let _ = write!(
            out,
            "<p class=\"voice-key-new\">New voice key, shown only this once: <code>{}</code><br>\
             <span class=\"muted\">Reloading this page makes another key: revoke any you don't use.</span></p>",
            esc(k)
        );
    }
    if !keys.is_empty() {
        out.push_str("<ul class=\"voice-keys\">");
        for k in keys {
            let used = match k.last_used {
                Some(t) => format!("last used {}", ago(now - t)),
                None => "never used".into(),
            };
            match k.revoked_at {
                Some(t) => {
                    let _ = write!(
                        out,
                        "<li class=\"muted\">Key <code>{id}</code> · made {made} · {used} · revoked {rev}</li>",
                        id = esc(&k.id),
                        made = ago(now - k.created_at),
                        rev = ago(now - t),
                    );
                }
                None => {
                    let _ = write!(
                        out,
                        "<li>Key <code>{id}</code> · made {made} · {used} \
                         <form class=\"inline\" method=\"post\" action=\"/settings/displays/{d}/voice-keys/{id}/revoke\">\
                         <button type=\"submit\">Revoke</button></form></li>",
                        id = esc(&k.id),
                        made = ago(now - k.created_at),
                    );
                }
            }
        }
        out.push_str("</ul>");
    }
    let _ = write!(
        out,
        "<form method=\"post\" action=\"/settings/displays/{d}/voice-keys\">\
         <button type=\"submit\">Make a voice key</button></form>"
    );
    out
}

/// The Displays page; `shown` is (display, key) right after a voice key was made.
fn displays_html_with(
    st: &AppState,
    notice: Option<(&str, &str)>,
    shown: Option<(&str, &str)>,
) -> Result<String, StoreError> {
    let reg = st.registry()?;
    // While a code is accepted but its screen hasn't picked it up, the page checks again every
    // few seconds (and stops once it has).
    let mut refresh = false;
    let mut body = String::from("<h1>Displays</h1><p><a href=\"/settings\">Settings</a></p>");
    if let Some((class, msg)) = notice {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(msg));
    }
    // A new display starts from a template a pack provides (D36).
    let templates = reg.display_templates();
    let places = st.store.places()?;
    if !templates.is_empty() && !places.is_empty() {
        body.push_str(
            "<section><h2>New display</h2><form method=\"post\" action=\"/settings/displays/new\">\
             <p><label>Name <input name=\"name\" maxlength=\"80\" required></label></p><p><label>Place \
             <select name=\"place\">",
        );
        for p in &places {
            let _ = write!(
                body,
                "<option value=\"{}\">{}</option>",
                esc(&p.id),
                esc(&p.name)
            );
        }
        body.push_str("</select></label></p><fieldset><legend>Start from</legend>");
        for (i, (id, t)) in templates.iter().enumerate() {
            let _ = write!(
                body,
                "<p><label><input type=\"radio\" name=\"template\" value=\"{}\"{}> <strong>{}</strong> \
                 <span class=\"muted\">{}</span></label></p>",
                esc(id),
                if i == 0 { " checked" } else { "" },
                esc(&t.entry.name),
                esc(&t.entry.description),
            );
        }
        body.push_str("</fieldset>");
        body.push_str(&card_choices(st, &reg)?);
        body.push_str("<p><button type=\"submit\">Create</button></p></form></section>");
    }
    let assistants = assistant_bindings(st)?;
    let voices = voice_choices(st)?;
    for s in st.store.displays()? {
        let Some(d) = st.store.display(&s.id)? else {
            continue;
        };
        let screens = st.store.screens(&d.id)?;
        let tz = crate::zone::household(&st.store)?.tz;
        let paired = screens.len();
        let has_pin = st.store.display_pin(&d.id)?.is_some();
        let id = esc(&d.id);
        let _ = write!(
            body,
            "<section><h2>{name}</h2><p class=\"muted\"><code>{id}</code> · {purpose} · \
             <a href=\"/d/{id}\">open</a> · {paired} paired screen{s} · {pin}{safe}</p>",
            name = esc(&d.name),
            purpose = esc(&d.purpose),
            s = if paired == 1 { "" } else { "s" },
            pin = if has_pin { "PIN set" } else { "no PIN" },
            safe = match (d.safe_mode, has_pin, d.while_locked) {
                (false, _, _) => "",
                (true, true, crate::fixture::WhileLocked::Everyday) => {
                    " · safe mode: everyday taps work, the PIN is for the rest"
                }
                (true, true, crate::fixture::WhileLocked::Pin) =>
                    " · safe mode: nothing until the PIN",
                (true, false, crate::fixture::WhileLocked::Everyday) => {
                    " · safe mode, and no PIN: everyday taps work, nothing else can be confirmed here"
                }
                (true, false, crate::fixture::WhileLocked::Pin) => {
                    " · safe mode, and no PIN: nobody can unlock it"
                }
            },
        );
        body.push_str(&screens_html(&d.id, &screens, &tz));
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/pair\"><label>Code shown on the \
             screen <input name=\"code\" autocomplete=\"off\" required></label> \
             <button type=\"submit\">Pair</button></form>"
        );
        if paired > 0 {
            let _ = write!(
                body,
                "<form method=\"post\" action=\"/settings/displays/{id}/unpair\">\
                 <button type=\"submit\">Forget its paired screens</button></form>"
            );
        }
        let codes = st.store.pairing_codes(&d.id)?;
        let accepted = codes.iter().filter(|c| c.accepted).count();
        if accepted > 0 {
            refresh = true;
            let _ = write!(
                body,
                "<p class=\"pairing-accepted\">Code accepted: waiting for the screen to pick it up \
                 (it checks every few seconds).</p>"
            );
        }
        // Codes shown on screens nobody has entered yet, with how old each is. Five block new
        // ones; they expire by themselves, and the admin can clear them.
        let ages: Vec<String> = codes
            .iter()
            .filter(|c| !c.accepted)
            .map(|c| age(c.age_secs))
            .collect();
        if !ages.is_empty() {
            let _ = write!(
                body,
                "<form method=\"post\" action=\"/settings/displays/{id}/clear-codes\">\
                 <span class=\"muted\">{n} code{s} waiting, shown {ages}; codes expire after {ttl} \
                 minutes.</span> <button type=\"submit\">Clear waiting codes</button></form>",
                n = ages.len(),
                s = if ages.len() == 1 { "" } else { "s" },
                ages = ages.join(", "),
                ttl = PAIRING_TTL_SECS / 60,
            );
        }
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/pin\"><label>Safe-mode PIN \
             (4 to 12 digits) <input name=\"pin\" inputmode=\"numeric\" autocomplete=\"off\" \
             pattern=\"[0-9]{{4,12}}\"></label> <button type=\"submit\">{}</button>{}</form>",
            if has_pin { "Change PIN" } else { "Set PIN" },
            if has_pin {
                " <button type=\"submit\" name=\"remove\" value=\"1\">Remove PIN</button>"
            } else {
                ""
            },
        );
        // What its locked screens may do in safe mode (D59).
        let every = d.while_locked == crate::fixture::WhileLocked::Everyday;
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/while-locked\"><label>While locked \
             (in safe mode) <select name=\"while_locked\">\
             <option value=\"everyday\"{e}>everyday taps work; ones that need an adult ask for the PIN</option>\
             <option value=\"pin\"{p}>nothing until the PIN</option></select></label> \
             <button type=\"submit\">Save</button></form>",
            e = if every { " selected" } else { "" },
            p = if every { "" } else { " selected" },
        );
        // Whether it shows the household's birthdays (D62): by its audience, or an adult's choice.
        let guests = crate::api_caller::audience_sees_role(&d, "guest");
        let sel = |v: Option<bool>| {
            if d.show_birthdays == v {
                " selected"
            } else {
                ""
            }
        };
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/birthdays\"><label>Show birthdays here \
             <select name=\"show_birthdays\">\
             <option value=\"audience\"{a}>as its audience says: {now}</option>\
             <option value=\"on\"{on}>on: its audience's people's birthdays</option>\
             <option value=\"off\"{off}>off</option></select></label> \
             <button type=\"submit\">Save</button>{warn}</form>",
            a = sel(None),
            on = sel(Some(true)),
            off = sel(Some(false)),
            now = if guests {
                "off, as guests see it"
            } else {
                "on"
            },
            warn = if guests && d.show_birthdays == Some(true) {
                " <span class=\"muted\">Guests see this display: they see these birthdays too.</span>"
            } else {
                ""
            },
        );
        // Whether its rewards card shows the rewards (D50): by its audience, or an adult's choice.
        let rsel = |v: Option<bool>| {
            if d.show_rewards == v { " selected" } else { "" }
        };
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/rewards\"><label>Show rewards here \
             <select name=\"show_rewards\">\
             <option value=\"audience\"{a}>as its audience says: {now}</option>\
             <option value=\"on\"{on}>on: the rewards, who asked for what, and the coins</option>\
             <option value=\"off\"{off}>off</option></select></label> \
             <button type=\"submit\">Save</button>{warn}</form>",
            a = rsel(None),
            on = rsel(Some(true)),
            off = rsel(Some(false)),
            now = if guests {
                "off, as guests see it"
            } else {
                "on"
            },
            warn = if guests && d.show_rewards == Some(true) {
                " <span class=\"muted\">Guests see this display: they see who asked for what, and \
                 the coins, too.</span>"
            } else {
                ""
            },
        );
        // Whether its notes card shows typed notes (D53): by its audience, or an adult's choice.
        let nsel = |v: Option<bool>| {
            if d.show_notes == v { " selected" } else { "" }
        };
        let _ = write!(
            body,
            "<form method=\"post\" action=\"/settings/displays/{id}/notes\"><label>Show notes here \
             <select name=\"show_notes\">\
             <option value=\"audience\"{a}>as its audience says: {now}</option>\
             <option value=\"on\"{on}>on: the notes to people its audience sees</option>\
             <option value=\"off\"{off}>off</option></select></label> \
             <button type=\"submit\">Save</button>{warn}</form>",
            a = nsel(None),
            on = nsel(Some(true)),
            off = nsel(Some(false)),
            now = if guests {
                "off, as guests see it"
            } else {
                "on"
            },
            warn = if guests && d.show_notes == Some(true) {
                " <span class=\"muted\">Guests see this display: they can read these notes too \
                 (a private one only says who it is for).</span>"
            } else {
                ""
            },
        );
        body.push_str(&template_scenes_html(st, &reg, &d)?);
        body.push_str(&scene_updates_html(st, &reg, &d)?);
        body.push_str(&voice_html(st, &d.id, &voices)?);
        body.push_str(&voice_keys_html(
            &d.id,
            &st.store.voice_keys(&d.id)?,
            shown.filter(|(sd, _)| *sd == d.id).map(|(_, k)| k),
        ));
        body.push_str(&kiosk_keys_html(&d.id, &st.store.kiosk_keys(&d.id)?));
        // Its assistant: a chat card to place, change or drop, where the display has one or a
        // template keeps a place for one (the day board's photo), when there's an assistant.
        let chats: Vec<&crate::fixture::Card> = d
            .scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .filter(|c| c.kind == "chat")
            .collect();
        let has_place = !chats.is_empty()
            || assistant_slots(&reg).iter().any(|slot| {
                d.scenes
                    .iter()
                    .any(|s| s.id == slot.scene && s.layout.cards.iter().any(|c| c.id == slot.card))
            });
        // A display that acts for nobody (the command center, a picture frame) could never ask.
        if has_place && !assistants.is_empty() && !d.audience.act.is_empty() {
            // The template's own chat card can't be taken away, only pointed at an assistant.
            let own = chats.iter().any(|c| c.settings.get("replaces").is_none());
            let none_label = (!own).then_some("No chat card");
            let chosen = match chats.first() {
                None => AssistantChoice::None,
                Some(c) => match c.settings.get("binding").and_then(|b| b.as_str()) {
                    Some(b) => AssistantChoice::Binding(b.to_string()),
                    None => AssistantChoice::Default,
                },
            };
            let _ = write!(
                body,
                "<form method=\"post\" action=\"/settings/displays/{id}/assistant\"><label>Assistant \
                 {}</label> <button type=\"submit\">Save</button></form>",
                assistant_select(&assistants, &chosen, none_label)
            );
        }
        body.push_str(&card_settings_html(st, &reg, &d)?);
        // Each scene drawn dark and dim, or as the theme has it: a night scene on a wall in a dark
        // room (a display started from an older template has its scenes as they were then).
        // Each scene's name, as the household calls it (D63): it wins over the theme's word and
        // stays through a template's update. Empty gives back the template's name.
        body.push_str(
            "<p class=\"muted\">Each scene's name, as the household calls it (empty: the template's \
             name):</p><ul>",
        );
        for s in &d.scenes {
            let _ = write!(
                body,
                "<li><form method=\"post\" action=\"/settings/displays/{id}/scenes/{sid}/name\">\
                 <label>{sid} <input name=\"name\" value=\"{name}\" maxlength=\"{max}\"></label> \
                 <button type=\"submit\">Rename</button>{own}</form></li>",
                sid = esc(&s.id),
                name = esc(&s.name),
                max = crate::theme_web::OWN_WORD_MAX,
                own = if s.named {
                    " <span class=\"muted\">(the household's name)</span>"
                } else {
                    ""
                },
            );
        }
        body.push_str("</ul>");
        body.push_str("<p class=\"muted\">Dark and dim, for a scene shown at night:</p><ul>");
        for s in &d.scenes {
            let _ = write!(
                body,
                "<li><form method=\"post\" action=\"/settings/displays/{id}/scenes/{sid}/dim\">{name}: {now} \
                 <button type=\"submit\" name=\"dim\" value=\"{to}\">{label}</button></form></li>",
                sid = esc(&s.id),
                name = esc(&s.name),
                now = if s.layout.dim {
                    "dark and dim"
                } else {
                    "as the theme has it"
                },
                to = if s.layout.dim { "off" } else { "on" },
                label = if s.layout.dim {
                    "Draw as the theme has it"
                } else {
                    "Draw dark and dim"
                },
            );
        }
        body.push_str("</ul></section>");
    }
    let html = page(&reg, "Displays", &body);
    Ok(if refresh {
        html.replacen(
            "<head>",
            "<head><meta http-equiv=\"refresh\" content=\"3\">",
            1,
        )
    } else {
        html
    })
}

#[derive(Deserialize)]
struct TemplateScenesForm {
    template: String,
}

/// The template display `d` came from: the one recorded, or (for a display made before Den Dash
/// recorded templates) the only one it fits. `None` when neither is known.
fn known_template<'r>(
    st: &AppState,
    reg: &'r crate::pack::Registry,
    d: &DisplayView,
) -> Result<Option<(String, &'r crate::pack::DisplayTemplateEntry)>, StoreError> {
    if let Some(t) = st.store.display_template(&d.id)? {
        return Ok(reg.display_template(&t).map(|e| (t, e)));
    }
    let fits: Vec<_> = reg
        .display_templates()
        .into_iter()
        .filter(|(_, t)| template_fits(d, t))
        .collect();
    Ok(match fits.as_slice() {
        [(id, t)] => Some((id.clone(), *t)),
        _ => None,
    })
}

/// Display `d`'s scenes as `fixture` scenes, and every card on it.
fn scenes_of(d: &DisplayView) -> (Vec<crate::fixture::Scene>, Vec<crate::fixture::Card>) {
    let scenes: Vec<crate::fixture::Scene> = d
        .scenes
        .iter()
        .map(|s| crate::fixture::Scene {
            id: s.id.clone(),
            name: s.name.clone(),
            grid: s.layout.grid,
            cards: s.layout.cards.clone(),
            dim: s.layout.dim,
        })
        .collect();
    let cards = scenes.iter().flat_map(|s| s.cards.clone()).collect();
    (scenes, cards)
}

/// What the admin chose for a scene's update: which of the template's new cards to add (`None`:
/// not chosen yet, so every one whose data is there), and the calendars and list for new dinner,
/// countdown and groceries cards (empty: as the display's own cards of the kind have them, or
/// choose later).
#[derive(Debug, Default)]
struct UpdateChoices {
    add: Option<std::collections::BTreeSet<String>>,
    dinner: String,
    countdown: String,
    groceries: String,
}

impl UpdateChoices {
    /// From the comparison's form: `chosen` says the ticks were shown, `add.<card id>` is each
    /// card ticked.
    fn from_form(f: &std::collections::HashMap<String, String>) -> Self {
        let get = |k: &str| f.get(k).map(|v| v.trim().to_string()).unwrap_or_default();
        Self {
            add: f.contains_key("chosen").then(|| {
                f.keys()
                    .filter_map(|k| k.strip_prefix("add."))
                    .map(str::to_string)
                    .collect()
            }),
            dinner: get("dinner_calendar"),
            countdown: get("countdown_calendar"),
            groceries: get("groceries_list"),
        }
    }
}

/// A card the template has and the display's scene doesn't: whether it is added, and why it is
/// left out unless the admin asks for it (its data isn't there).
struct Offer {
    card: crate::fixture::Card,
    added: bool,
    missing: Option<String>,
}

/// A scene's update: the scene as it is, as the update makes it, the template's id, and the new
/// cards on offer.
struct SceneUpdate {
    now: crate::fixture::Scene,
    new: crate::fixture::Scene,
    tid: String,
    offers: Vec<Offer>,
}

/// Why a template's card would show nothing on this install, if it would: no binding for its
/// capability, nobody with coins yet, no such list, or no pack for its kind.
fn card_missing(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
    c: &crate::fixture::Card,
) -> Result<Option<String>, StoreError> {
    use crate::pack::DataSource;
    let Some(entry) = reg.card(&c.kind) else {
        return Ok(Some("no installed pack has this kind of card".into()));
    };
    Ok(match entry.entry.data {
        DataSource::Capability(cap) => {
            let bound = match c.settings.get("binding").and_then(|v| v.as_str()) {
                Some(b) => st.store.binding(b)?.is_some_and(|b| b.capability == cap),
                None => st.store.default_binding(cap)?.is_some(),
            };
            (!bound).then(|| {
                format!(
                    "nothing gives it {} yet: bind one on Settings → Bindings",
                    cap.label().to_lowercase()
                )
            })
        }
        DataSource::Ledger => {
            let r = crate::ledger::report(&st.store, reg, 1)?;
            let none = |k: &str| r[k].as_array().is_none_or(|a| a.is_empty());
            (none("balances") && none("recent"))
                .then(|| "nobody has coins yet: no ledger rule or posting has given any".into())
        }
        DataSource::Notes if !crate::notes::shown_on(d) => Some(
            if d.show_notes == Some(false) {
                "Show notes here is off for this display: turn it on first"
            } else {
                "guests see this display, and notes are the household's: turn on Show notes here \
                 first, if they may"
            }
            .into(),
        ),
        DataSource::Notes | DataSource::Sketch => None,
        DataSource::Practice => st
            .store
            .decks()?
            .is_empty()
            .then(|| "no decks yet: an adult adds one on Settings → Practice".into()),
        DataSource::Sprint => (!st.store.has_chores()?)
            .then(|| "Den Dash keeps no chores yet: add some on Settings → Chores".into()),
        DataSource::Rewards if !crate::web::shows_rewards(d) => Some(
            if d.show_rewards == Some(false) {
                "Show rewards here is off for this display: turn it on first"
            } else {
                "guests see this display, and rewards are the household's: turn on Show rewards \
                 here first, if they may"
            }
            .into(),
        ),
        DataSource::Rewards => st
            .store
            .rewards()?
            .is_empty()
            .then(|| "no rewards yet: an adult adds them on Settings → Rewards".into()),
        DataSource::List => {
            let list = c.settings.get("list").and_then(|v| v.as_str());
            match list {
                Some(l) if st.store.list(l)?.is_some() => None,
                _ => Some("the list it shows isn't there".into()),
            }
        }
        DataSource::Time => None,
    })
}

/// Display `d`'s scene `scene` as it is and as its template's version would make it, with what the
/// admin chose (`ch`): when they differ, or the template has cards the scene doesn't.
fn scene_update(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
    scene: &str,
    ch: &UpdateChoices,
) -> Result<Option<SceneUpdate>, StoreError> {
    let Some((tid, t)) = known_template(st, reg, d)? else {
        return Ok(None);
    };
    let Some(tpl) = t.template.scenes.iter().find(|s| s.id == scene) else {
        return Ok(None);
    };
    let (scenes, cards) = scenes_of(d);
    let Some(now) = scenes.into_iter().find(|s| s.id == scene) else {
        return Ok(None);
    };
    // The template's cards this scene lacks (a chat card in a card's place counts as that card).
    let replaced: Vec<&str> = now
        .cards
        .iter()
        .filter(|c| c.kind == "chat")
        .filter_map(|c| c.settings["replaces"]["id"].as_str())
        .collect();
    let mut offers = Vec::new();
    for c in &tpl.cards {
        let has = now.cards.iter().any(|o| o.id == c.id && o.kind == c.kind)
            || replaced.contains(&c.id.as_str());
        if !has {
            let missing = card_missing(st, reg, d, c)?;
            let added = match &ch.add {
                Some(add) => add.contains(&c.id),
                None => missing.is_none(),
            };
            offers.push(Offer {
                card: c.clone(),
                added,
                missing,
            });
        }
    }
    let leave_out = offers
        .iter()
        .filter(|o| !o.added)
        .map(|o| o.card.id.clone())
        .collect();
    let mut new = crate::fixture::merge_template_scene_leaving_out(&now, tpl, &cards, &leave_out);
    // A name the household gave the scene (D63) isn't the template's to change.
    if d.scenes.iter().any(|s| s.id == scene && s.named) {
        new.name = now.name.clone();
    }
    apply_choices_to(
        std::slice::from_mut(&mut new),
        &ch.dinner,
        &ch.groceries,
        &ch.countdown,
        "",
        "",
    );
    let same = serde_json::to_value(&new).ok() == serde_json::to_value(&now).ok();
    Ok((!same || !offers.is_empty()).then_some(SceneUpdate {
        now,
        new,
        tid,
        offers,
    }))
}

/// A display's scenes that differ from its template's version, each with a link to compare and
/// update it.
fn scene_updates_html(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
) -> Result<String, StoreError> {
    let mut links = Vec::new();
    for s in &d.scenes {
        if scene_update(st, reg, d, &s.id, &UpdateChoices::default())?.is_some() {
            links.push(format!(
                "<a href=\"/settings/displays/{}/scenes/{}/update\">{}</a>",
                esc(&d.id),
                esc(&s.id),
                esc(&s.name)
            ));
        }
    }
    Ok(if links.is_empty() {
        String::new()
    } else {
        format!(
            "<p>Update a scene from its template: {} <span class=\"muted\">(see what changes first)</span></p>",
            links.join(", ")
        )
    })
}

/// A scene's grid as a small picture: each card a box with its kind, where it is.
fn scene_map_html(s: &crate::fixture::Scene) -> String {
    let mut out = format!(
        "<div class=\"scene-map\" style=\"display:grid;grid-template-columns:repeat({},1fr);\
         grid-template-rows:repeat({},1.5rem);gap:2px;max-width:24rem;margin:.5rem 0\">",
        s.grid.columns.max(1),
        s.grid.rows.max(1)
    );
    for c in &s.cards {
        let _ = write!(
            out,
            "<div style=\"grid-column:{}/span {};grid-row:{}/span {};border:1px solid currentColor;\
             border-radius:3px;font-size:.7rem;padding:0 .2rem;overflow:hidden\">{}</div>",
            c.x + 1,
            c.w.max(1),
            c.y + 1,
            c.h.max(1),
            esc(&c.kind)
        );
    }
    out.push_str("</div>");
    out
}

/// One scene, said for a comparison: its name, grid, darkness and cards.
fn scene_html(s: &crate::fixture::Scene) -> String {
    let mut out = format!(
        "<p><strong>{}</strong> · {}×{} grid{}</p><ul>",
        esc(&s.name),
        s.grid.columns,
        s.grid.rows,
        if s.dim { " · dark and dim" } else { "" }
    );
    for c in &s.cards {
        let settings = c.settings.as_object().filter(|m| !m.is_empty()).map(|m| {
            m.iter()
                .filter(|(k, _)| k.as_str() != "replaces")
                .map(|(k, v)| format!("{k} {v}"))
                .collect::<Vec<_>>()
                .join(", ")
        });
        let _ = write!(
            out,
            "<li>{kind} <code>{id}</code> at column {x}, row {y}, {w}×{h}{set}</li>",
            kind = esc(&c.kind),
            id = esc(&c.id),
            x = c.x,
            y = c.y,
            w = c.w,
            h = c.h,
            set = settings
                .filter(|s| !s.is_empty())
                .map(|s| format!(" · {}", esc(&s)))
                .unwrap_or_default(),
        );
    }
    out.push_str("</ul>");
    out
}

/// What updating a scene would change, in a few lines.
fn scene_changes(now: &crate::fixture::Scene, new: &crate::fixture::Scene) -> Vec<String> {
    let mut out = Vec::new();
    if now.name != new.name {
        out.push(format!("named {}", new.name));
    }
    if (now.grid.columns, now.grid.rows) != (new.grid.columns, new.grid.rows) {
        out.push(format!("a {}×{} grid", new.grid.columns, new.grid.rows));
    }
    for c in &new.cards {
        match now.cards.iter().find(|o| o.id == c.id) {
            None => out.push(format!("adds {} ({})", c.kind, c.id)),
            Some(o) if (o.x, o.y, o.w, o.h) != (c.x, c.y, c.w, c.h) => {
                out.push(format!("moves {} ({})", c.kind, c.id))
            }
            Some(o) if o.settings != c.settings || o.kind != c.kind => {
                out.push(format!("changes {} ({})", c.kind, c.id))
            }
            _ => {}
        }
    }
    for o in &now.cards {
        if !new.cards.iter().any(|c| c.id == o.id) {
            out.push(format!("takes away {} ({})", o.kind, o.id));
        }
    }
    out
}

/// Compare a display's scene with its template's version, let the admin choose the new cards and
/// their calendars and list, show the result, and confirm the update. The choices come back here
/// (Show the result) until the admin updates.
async fn scene_update_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, scene)): Path<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    let reg = st.registry()?;
    let ch = UpdateChoices::from_form(&q);
    let Some(SceneUpdate {
        now,
        new,
        tid,
        offers,
    }) = scene_update(&st, &reg, &d, &scene, &ch)?
    else {
        return Ok(Html(displays_html(
            &st,
            Some((
                "muted",
                &format!("{}: that scene is as its template has it.", d.name),
            )),
        )?)
        .into_response());
    };
    let shown = d
        .scenes
        .iter()
        .find(|s| s.id == scene)
        .map(|s| crate::store::scene_digest(&s.name, &s.layout))
        .unwrap_or_default();
    let tname = reg
        .display_template(&tid)
        .map(|t| t.entry.name.clone())
        .unwrap_or_else(|| tid.clone());
    let changes = scene_changes(&now, &new);
    // Dark and dim is the display's own choice: say so when the template's scene differs.
    let template_dim = reg
        .display_template(&tid)
        .and_then(|t| t.template.scenes.iter().find(|s| s.id == scene))
        .map(|s| s.dim);
    let dim_note = match template_dim {
        Some(true) if !now.dim => {
            " The template draws this scene dark and dim and this display doesn't: the update leaves \
             that as it is; use Draw dark and dim, on Displays, to change it."
        }
        Some(false) if now.dim => {
            " This display draws the scene dark and dim, and the update keeps it so."
        }
        _ => "",
    };
    // The template's new cards, each to tick or untick; one whose data isn't there starts unticked.
    let mut cards_html = String::new();
    if !offers.is_empty() {
        cards_html.push_str(
            "<fieldset><legend>The template's new cards</legend><p class=\"muted\">Untick a card to \
             leave it out. Cards left out stay offered here.</p>",
        );
        for o in &offers {
            let _ = write!(
                cards_html,
                "<p><label><input type=\"checkbox\" name=\"add.{id}\"{checked}> {kind} <code>{id}</code>\
                 </label>{why}</p>",
                id = esc(&o.card.id),
                kind = esc(&o.card.kind),
                checked = if o.added { " checked" } else { "" },
                why = o
                    .missing
                    .as_deref()
                    .map(|m| format!(
                        " <span class=\"muted\">Left out unless you tick it: {}.</span>",
                        esc(m)
                    ))
                    .unwrap_or_default(),
            );
        }
        cards_html.push_str("</fieldset>");
    }
    // The same choices as New display, for a new dinner, countdown or groceries card that doesn't
    // get one from the display's own cards of its kind.
    // Asked for a new card that is added, while the admin's choice names its calendar or list, or
    // it has none.
    let needs = |kind: &str, key: &str| {
        offers
            .iter()
            .filter(|o| o.added && o.card.kind == kind)
            .any(|o| {
                offers_chose(&ch, kind)
                    || new
                        .cards
                        .iter()
                        .find(|c| c.id == o.card.id)
                        .is_none_or(|c| c.settings.get(key).is_none())
            })
    };
    let mut choice_html = String::new();
    let calendars = if needs("dinner", "calendar") || needs("countdown", "calendar") {
        choices(
            &st,
            &reg,
            crate::capability::Capability::Calendar,
            "calendar",
            "calendars",
        )?
    } else {
        Vec::new()
    };
    let cur = |v: &str| (!v.is_empty() || q.contains_key("chosen")).then(|| v.to_string());
    if needs("dinner", "calendar") {
        choice_html.push_str(&pick_html(
            "Dinner calendar",
            "dinner_calendar",
            &calendars,
            &["dinner", "meal"],
            "Choose later",
            cur(&ch.dinner).as_deref(),
        ));
    }
    if needs("countdown", "calendar") {
        choice_html.push_str(&pick_html(
            "Countdown calendar",
            "countdown_calendar",
            &calendars,
            &["countdown"],
            "Choose later",
            cur(&ch.countdown).as_deref(),
        ));
    }
    if needs("groceries", "list") {
        let lists = choices(
            &st,
            &reg,
            crate::capability::Capability::Tasks,
            "tasks",
            "lists",
        )?;
        choice_html.push_str(&pick_html(
            "Groceries list",
            "groceries_list",
            &lists,
            &["grocer", "shopping"],
            "Choose later",
            cur(&ch.groceries).as_deref(),
        ));
    }
    if !choice_html.is_empty() {
        choice_html = format!(
            "<fieldset><legend>For the new cards</legend>{choice_html}<p class=\"muted\">As on New \
             display: the dinner card shows that calendar, and the calendar cards leave it out. \
             Without a choice, the card says to choose one.</p></fieldset>"
        );
    }
    let action = format!(
        "/settings/displays/{}/scenes/{}/update",
        esc(&d.id),
        esc(&now.id)
    );
    let body = format!(
        "<h1>Update {scene_name} on {display}</h1><p><a href=\"/settings/displays\">Displays</a></p>\
         <p>From the {tname} template: {changes}. The display's own settings stay: its paired screens, \
         voice keys, PIN, ear, assistant, dark and dim, and the settings it gave its cards. Its cards \
         stay where they are unless a new card needs the room.{dim_note}</p>\
         <form method=\"post\" action=\"{action}\">\
         <input type=\"hidden\" name=\"shown\" value=\"{shown}\"><input type=\"hidden\" name=\"chosen\" value=\"1\">\
         {cards_html}{choice_html}\
         <p><button type=\"submit\" formmethod=\"get\" formaction=\"{action}\">Show the result</button></p>\
         <div style=\"display:flex;gap:2rem;flex-wrap:wrap\"><section><h2>Now</h2>{map_now}{before}</section>\
         <section><h2>After the update</h2>{map_new}{after}</section></div>\
         <p><button type=\"submit\">Update {scene_name}</button> <a href=\"/settings/displays\">Cancel</a></p></form>",
        scene_name = esc(&now.name),
        display = esc(&d.name),
        tname = esc(&tname),
        changes = esc(&if changes.is_empty() {
            "nothing, as chosen".to_string()
        } else {
            changes.join("; ")
        }),
        map_now = scene_map_html(&now),
        map_new = scene_map_html(&new),
        before = scene_html(&now),
        after = scene_html(&new),
        shown = esc(&shown),
    );
    Ok(Html(page(&reg, "Update a scene", &body)).into_response())
}

/// Whether the admin's choices name the calendar or list for a new card of `kind`.
fn offers_chose(ch: &UpdateChoices, kind: &str) -> bool {
    match kind {
        "dinner" => !ch.dinner.is_empty(),
        "countdown" => !ch.countdown.is_empty(),
        "groceries" => !ch.groceries.is_empty(),
        _ => false,
    }
}

/// Update a display's scene from its template, as the comparison showed it, with the cards and
/// choices made there.
async fn scene_update_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, scene)): Path<(String, String)>,
    Form(form): Form<std::collections::HashMap<String, String>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    let reg = st.registry()?;
    let ch = UpdateChoices::from_form(&form);
    let shown = form.get("shown").cloned().unwrap_or_default();
    let new = match scene_update(&st, &reg, &d, &scene, &ch)? {
        Some(u) if serde_json::to_value(&u.new).ok() != serde_json::to_value(&u.now).ok() => u,
        found => {
            let msg = if found.is_some() {
                format!("{}: nothing to change in that scene, as chosen.", d.name)
            } else {
                format!("{}: that scene is as its template has it already.", d.name)
            };
            return Ok(Html(displays_html(&st, Some(("muted", &msg)))?).into_response());
        }
    };
    match st
        .store
        .update_scene_from_template(&id, &new.new, &shown, &new.tid, "admin")
    {
        Ok(()) => {}
        Err(StoreError::Invalid(e)) => {
            return Ok((
                StatusCode::CONFLICT,
                Html(displays_html(&st, Some(("error", &e)))?),
            )
                .into_response());
        }
        Err(e) => return Err(e.into()),
    }
    tracing::info!("display {id}: scene {scene} updated from {}", new.tid);
    Ok(Html(displays_html(
        &st,
        Some((
            "muted",
            &format!("{}: {} is updated from its template.", d.name, new.new.name),
        )),
    )?)
    .into_response())
}

/// Whether display `d` could have been started from template `t`: the same screen size, and
/// every scene it has is one of the template's.
fn template_fits(d: &DisplayView, t: &crate::pack::DisplayTemplateEntry) -> bool {
    d.profile.width == t.template.profile.width
        && d.profile.height == t.template.profile.height
        && d.scenes
            .iter()
            .all(|s| t.template.scenes.iter().any(|ts| ts.id == s.id))
}

/// A display's "Add the template's new scenes" (a template gains scenes over time, Music, say):
/// for a display whose template is known and has scenes it lacks, the button and what it adds;
/// for one made before Den Dash recorded templates, a choice of template to add from.
fn template_scenes_html(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
) -> Result<String, StoreError> {
    let id = esc(&d.id);
    let action = format!("/settings/displays/{id}/template-scenes");
    match st.store.display_template(&d.id)? {
        Some(t) => {
            let Some(entry) = reg.display_template(&t) else {
                return Ok(String::new());
            };
            let have: Vec<String> = d.scenes.iter().map(|s| s.id.clone()).collect();
            let plan = crate::fixture::plan_template_scenes(
                &have,
                &[],
                &entry.template.scenes,
                &entry.template.rules,
            );
            if plan.added.is_empty() {
                return Ok(String::new());
            }
            let names: Vec<String> = plan.added.iter().map(|s| esc(&s.name)).collect();
            // A new scene's card that would show nothing here says why, as Update a scene does.
            let mut why = String::new();
            for scene in &plan.added {
                for c in &scene.cards {
                    if let Some(m) = card_missing(st, reg, d, c)? {
                        let name = reg
                            .card(&c.kind)
                            .map(|e| e.entry.name.clone())
                            .unwrap_or_else(|| c.kind.clone());
                        let _ = write!(
                            why,
                            "<br><span class=\"muted\">{}: {}: {}</span>",
                            esc(&scene.name),
                            esc(&name),
                            esc(&m)
                        );
                    }
                }
            }
            Ok(format!(
                "<form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"template\" \
                 value=\"{t}\"><button type=\"submit\">Add the {tname} template's new scenes</button> \
                 <span class=\"muted\">{scenes}: everything else on this display stays as it is.</span>{why}</form>",
                t = esc(&t),
                tname = esc(&entry.entry.name),
                scenes = names.join(", "),
            ))
        }
        None => {
            // Only templates this display could have come from: one of a picture frame's shape
            // never offers the day board's scenes.
            let have: Vec<String> = d.scenes.iter().map(|s| s.id.clone()).collect();
            let templates: Vec<_> = reg
                .display_templates()
                .into_iter()
                .filter(|(_, t)| template_fits(d, t))
                .filter(|(_, t)| {
                    !crate::fixture::plan_template_scenes(&have, &[], &t.template.scenes, &[])
                        .added
                        .is_empty()
                })
                .collect();
            if let [(tid, t)] = templates.as_slice() {
                return Ok(format!(
                    "<form method=\"post\" action=\"{action}\"><input type=\"hidden\" name=\"template\" \
                     value=\"{tid}\"><button type=\"submit\">Add the {tname} template's new scenes</button> \
                     <span class=\"muted\">This display looks started from {tname}: Den Dash remembers that from \
                     then on, and everything else on it stays as it is.</span></form>",
                    tid = esc(tid),
                    tname = esc(&t.entry.name),
                ));
            }
            if templates.is_empty() {
                return Ok(String::new());
            }
            let mut out = format!(
                "<form method=\"post\" action=\"{action}\"><label>Started from \
                 <select name=\"template\">"
            );
            for (tid, t) in &templates {
                let _ = write!(
                    out,
                    "<option value=\"{}\">{}</option>",
                    esc(tid),
                    esc(&t.entry.name)
                );
            }
            out.push_str(
                "</select></label> <button type=\"submit\">Add the template's new scenes</button> \
                 <span class=\"muted\">Den Dash remembers the template from then on. Only scenes \
                 this display lacks are added; everything else stays as it is.</span></form>",
            );
            Ok(out)
        }
    }
}

/// Add the scenes a display's template has and it lacks (D36), keeping everything else: its
/// pairings, keys, PIN, ear, assistant, dims, cards and own scenes. A display made before
/// templates were recorded names its template here, and it is recorded. Running it again adds
/// nothing.
async fn template_scenes_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<TemplateScenesForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    let bad = |msg: &str| -> Result<Response, AppError> {
        Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(&st, Some(("error", msg)))?),
        )
            .into_response())
    };
    let template = form.template.trim();
    let recorded = st.store.display_template(&id)?;
    if let Some(r) = &recorded
        && r != template
    {
        return bad("That isn't the template this display was started from.");
    }
    let reg = st.registry()?;
    let Some(t) = reg.display_template(template) else {
        return bad("There is no such template.");
    };
    // Named for the first time: it must be one this display could have come from.
    if recorded.is_none() && !template_fits(&d, t) {
        return bad(
            "This display can't have come from that template: its screen size or its scenes differ.",
        );
    }
    let added = match st.store.add_template_scenes(
        &id,
        template,
        &t.template.scenes,
        &t.template.rules,
        "admin",
    ) {
        Ok(a) => a,
        Err(StoreError::Invalid(e)) => return bad(&e),
        Err(e) => return Err(e.into()),
    };
    let msg = if added.is_empty() {
        format!(
            "{}: nothing to add, it has every scene of its template.",
            d.name
        )
    } else {
        tracing::info!(
            "display {id}: added {} scene(s) from {template}",
            added.len()
        );
        let names: Vec<&str> = added
            .iter()
            .map(|a| {
                t.template
                    .scenes
                    .iter()
                    .find(|s| s.id == *a)
                    .map_or(a.as_str(), |s| s.name.as_str())
            })
            .collect();
        format!("{}: added {}.", d.name, names.join(", "))
    };
    Ok(Html(displays_html(&st, Some(("muted", &msg)))?).into_response())
}

#[derive(Deserialize)]
struct NewDisplayForm {
    name: String,
    place: String,
    template: String,
    /// The calendar a dinner card shows (empty: choose later).
    #[serde(default)]
    dinner_calendar: String,
    /// The tasks list a groceries card shows (empty: choose later).
    #[serde(default)]
    groceries_list: String,
    /// The calendar a countdown card counts down to (empty: choose later).
    #[serde(default)]
    countdown_calendar: String,
    /// The album the photo cards and the picture show show (empty: every album).
    #[serde(default)]
    photo_album: String,
    /// The assistant binding the chat cards talk to (empty: the default assistant).
    #[serde(default)]
    assistant: String,
    /// The clocks' hour cycle, "24h" or "12h" (empty: as the template has it).
    #[serde(default)]
    hour_cycle: String,
}

/// The calendars and tasks lists the default bindings give now, as (id, name), for the new display
/// form's dinner and groceries choices.
fn choices(
    st: &AppState,
    reg: &crate::pack::Registry,
    cap: crate::capability::Capability,
    key: &str,
    items: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    choices_for(st, reg, cap, &serde_json::json!({}), key, items)
}

/// [`choices`] for a card with these settings (bound to `settings.binding`, or the default).
fn choices_for(
    st: &AppState,
    reg: &crate::pack::Registry,
    cap: crate::capability::Capability,
    settings: &serde_json::Value,
    key: &str,
    items: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    choices_by(st, reg, cap, settings, key, items, "id")
}

/// [`choices_for`], with each entry's id under `id_key` (a person's is `person`).
fn choices_by(
    st: &AppState,
    reg: &crate::pack::Registry,
    cap: crate::capability::Capability,
    settings: &serde_json::Value,
    key: &str,
    items: &str,
    id_key: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    let today = st
        .now()
        .to_zoned(crate::zone::household(&st.store)?.tz)
        .date();
    let data = crate::web::capability_data(
        &st.store,
        reg,
        &st.integrations,
        cap,
        settings,
        None,
        today,
        st.now(),
    )?;
    Ok(data
        .as_ref()
        .and_then(|d| d.get(key))
        .and_then(|d| d.get(items))
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let id = c.get(id_key)?.as_str()?.to_string();
            let name = c
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or(&id)
                .to_string();
            Some((id, name))
        })
        .collect())
}

/// A select of `options` (id, name) named `name`: `current` chosen when given (an empty one is the
/// empty choice), else the first whose id or name has one of `hint` in it. `empty` names the
/// empty choice: "Choose later", or what nothing chosen means.
fn pick_html(
    label: &str,
    name: &str,
    options: &[(String, String)],
    hint: &[&str],
    empty: &str,
    current: Option<&str>,
) -> String {
    let chosen = match current {
        Some(c) => options.iter().position(|(id, _)| id == c),
        None => options.iter().position(|(id, n)| {
            let (id, n) = (id.to_lowercase(), n.to_lowercase());
            hint.iter().any(|h| id.contains(h) || n.contains(h))
        }),
    };
    let mut s = format!(
        "<p><label>{} <select name=\"{}\"><option value=\"\">{}</option>",
        esc(label),
        name,
        esc(empty)
    );
    for (i, (id, n)) in options.iter().enumerate() {
        let _ = write!(
            s,
            "<option value=\"{}\"{}>{}</option>",
            esc(id),
            if Some(i) == chosen { " selected" } else { "" },
            esc(n)
        );
    }
    s.push_str("</select></label></p>");
    s
}

/// The new display form's choices for a template with a dinner, groceries or countdown card: which
/// calendar is dinner, which list is groceries, and which calendar is counted down to. A calendar or list whose name says so is chosen to start
/// with; "later" leaves the card asking for one.
fn card_choices(st: &AppState, reg: &crate::pack::Registry) -> Result<String, StoreError> {
    let mut out = String::from(
        "<fieldset><legend>For a template with a dinner, groceries or countdown card</legend>",
    );
    let pick =
        |label: &str, name: &str, options: &[(String, String)], hint: &[&str], empty: &str| {
            pick_html(label, name, options, hint, empty, None)
        };
    let calendars = choices(
        st,
        reg,
        crate::capability::Capability::Calendar,
        "calendar",
        "calendars",
    )?;
    out.push_str(&pick(
        "Dinner calendar",
        "dinner_calendar",
        &calendars,
        &["dinner", "meal"],
        "Choose later",
    ));
    out.push_str(&pick(
        "Countdown calendar",
        "countdown_calendar",
        &calendars,
        &["countdown"],
        "Choose later",
    ));
    // The picture show's album: none chosen to start with (every album), as before.
    out.push_str(&pick(
        "Picture album",
        "photo_album",
        &choices(
            st,
            reg,
            crate::capability::Capability::Photos,
            "photos",
            "albums",
        )?,
        &[],
        "Every album",
    ));
    // The assistant: a chat card where the template keeps a place for one (the day board, in its
    // photo's place) or talks to it (the workshop's), when there is an assistant to talk to.
    let assistants = assistant_bindings(st)?;
    if !assistants.is_empty() {
        let _ = write!(
            out,
            "<p><label>Assistant {}</label></p>",
            assistant_select(
                &assistants,
                &AssistantChoice::None,
                Some("No chat card (as the template has it)")
            )
        );
    }
    out.push_str(&pick(
        "Groceries list",
        "groceries_list",
        &choices(
            st,
            reg,
            crate::capability::Capability::Tasks,
            "tasks",
            "lists",
        )?,
        &["grocer", "shopping"],
        "Choose later",
    ));
    out.push_str(
        "<p><label>Clock <select name=\"hour_cycle\"><option value=\"\">As the template has it</option>\
         <option value=\"24h\">24-hour (14:05)</option><option value=\"12h\">12-hour (2:05 PM)</option>\
         </select></label></p>",
    );
    out.push_str(
        "<p class=\"muted\">The dinner card shows that calendar, and the calendar card leaves it out. \
         The countdown card counts down to each event in its calendar. Without a choice, the card says \
         to choose one.</p></fieldset>",
    );
    Ok(out)
}

/// Give a new display's dinner and groceries cards the calendar and list chosen for them, and
/// leave the dinner calendar out of its calendar cards. A card that already names one keeps it.
fn apply_choices(
    d: &mut crate::fixture::Display,
    dinner: &str,
    groceries: &str,
    countdown: &str,
    hour_cycle: &str,
    album: &str,
) {
    apply_choices_to(
        &mut d.scenes,
        dinner,
        groceries,
        countdown,
        hour_cycle,
        album,
    );
}

/// [`apply_choices`] on some scenes: a new display's, or a scene a template update brings.
fn apply_choices_to(
    scenes: &mut [crate::fixture::Scene],
    dinner: &str,
    groceries: &str,
    countdown: &str,
    hour_cycle: &str,
    album: &str,
) {
    let ok = |s: &str| !s.is_empty() && s.len() <= 200 && !s.contains(char::is_control);
    // The dinner calendar shows once: on the dinner card, not on any of the display's calendar
    // cards (the night scene's "next" too).
    let has_dinner = scenes
        .iter()
        .any(|s| s.cards.iter().any(|c| c.kind == "dinner"));
    // So is the countdown calendar: on the countdown card, not in the calendar cards' lists.
    let has_countdown = scenes
        .iter()
        .any(|s| s.cards.iter().any(|c| c.kind == "countdown"));
    for scene in scenes.iter_mut() {
        for c in &mut scene.cards {
            if !c.settings.is_object() {
                c.settings = serde_json::json!({});
            }
            let Some(s) = c.settings.as_object_mut() else {
                continue;
            };
            match c.kind.as_str() {
                "dinner" if ok(dinner) && !s.contains_key("calendar") => {
                    s.insert("calendar".into(), dinner.into());
                }
                "agenda" => {
                    if ok(dinner) && has_dinner && !s.contains_key("skip_calendar") {
                        s.insert("skip_calendar".into(), dinner.into());
                    }
                    if ok(countdown) && has_countdown && !s.contains_key("skip_calendars") {
                        s.insert("skip_calendars".into(), serde_json::json!([countdown]));
                    }
                }
                "groceries" if ok(groceries) && !s.contains_key("list") => {
                    s.insert("list".into(), groceries.into());
                }
                "countdown" if ok(countdown) && !s.contains_key("calendar") => {
                    s.insert("calendar".into(), countdown.into());
                }
                "photo" if ok(album) && !s.contains_key("album") => {
                    s.insert("album".into(), album.into());
                }
                // The household's own way of telling the time, whatever the template has.
                "clock" if matches!(hour_cycle, "24h" | "12h") => {
                    s.insert("hour_cycle".into(), hour_cycle.into());
                }
                _ => {}
            }
        }
    }
}

/// What the Assistant choice asks for (D18): no chat card, one that talks to whichever assistant is
/// the default, or one that talks to a named assistant binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AssistantChoice {
    None,
    Default,
    Binding(String),
}

impl AssistantChoice {
    /// From a form: empty or "none", "default", or a binding id.
    pub(crate) fn parse(s: &str) -> Self {
        match s.trim() {
            "" | "none" => Self::None,
            "default" => Self::Default,
            id => Self::Binding(id.to_string()),
        }
    }
}

/// A scene's cards, by the scene's id, as a display has them.
type SceneCards = (String, Vec<crate::fixture::Card>);

/// Give a display's chat cards the assistant (`binding`, or none for the default), placing one
/// where a template keeps a place for it (`slots`) when the display has no chat card yet. The
/// card a chat card takes the place of is kept in its settings (`replaces`), so dropping the chat
/// card puts it back as it was. False when there's no chat card and no such place.
pub(crate) fn place_chat(
    scenes: &mut [SceneCards],
    slots: &[crate::pack::display::AssistantSlot],
    binding: Option<&str>,
) -> bool {
    let set = |s: &mut serde_json::Value| {
        if !s.is_object() {
            *s = serde_json::json!({});
        }
        if let Some(o) = s.as_object_mut() {
            match binding {
                Some(b) => {
                    o.insert("binding".into(), b.into());
                }
                None => {
                    o.remove("binding");
                }
            }
        }
    };
    let mut found = false;
    for (_, cards) in scenes.iter_mut() {
        for c in cards.iter_mut().filter(|c| c.kind == "chat") {
            set(&mut c.settings);
            found = true;
        }
    }
    if found {
        return true;
    }
    for slot in slots {
        let Some((_, cards)) = scenes.iter_mut().find(|(id, _)| *id == slot.scene) else {
            continue;
        };
        let Some(i) = cards.iter().position(|c| c.id == slot.card) else {
            continue;
        };
        let old = cards[i].clone();
        let mut settings =
            serde_json::json!({ "replaces": serde_json::to_value(&old).unwrap_or_default() });
        set(&mut settings);
        cards[i] = crate::fixture::Card {
            id: "assistant".into(),
            kind: "chat".into(),
            x: old.x,
            y: old.y,
            w: old.w,
            h: old.h,
            settings,
        };
        return true;
    }
    false
}

/// Take away the chat cards that took another card's place, giving that card back as it was. A
/// template's own chat card (the workshop's) stays: it's what the display is for, and nothing
/// could bring it back. False when there was none to take away.
pub(crate) fn drop_chat(scenes: &mut [SceneCards]) -> bool {
    let mut changed = false;
    for (_, cards) in scenes.iter_mut() {
        let before = cards.len();
        let mut out = Vec::with_capacity(before);
        for c in cards.drain(..) {
            let old = (c.kind == "chat")
                .then(|| c.settings.get("replaces"))
                .flatten()
                .and_then(|r| serde_json::from_value::<crate::fixture::Card>(r.clone()).ok());
            match old {
                Some(old) => {
                    changed = true;
                    out.push(old);
                }
                None => out.push(c),
            }
        }
        *cards = out;
    }
    changed
}

/// Every place the installed templates keep for a chat card.
fn assistant_slots(reg: &crate::pack::Registry) -> Vec<crate::pack::display::AssistantSlot> {
    reg.display_templates()
        .into_iter()
        .filter_map(|(_, t)| t.template.assistant.clone())
        .collect()
}

/// Every satellite a display's ear may be (D46): each `voice` binding's, as its provider gives
/// them now, as (binding, satellite id, "binding label: satellite name").
fn voice_choices(st: &AppState) -> Result<Vec<(String, String, String)>, StoreError> {
    let mut out = Vec::new();
    for b in st.store.bindings()? {
        if b.capability != crate::capability::Capability::Voice {
            continue;
        }
        for s in crate::voice::satellites(st, &b)?.unwrap_or_default() {
            let label = format!("{}: {}", b.label, s.name);
            out.push((b.id.clone(), s.id, label));
        }
    }
    Ok(out)
}

/// A display's Voice row (D46): which satellite is its ear, and what it is doing now.
fn voice_html(
    st: &AppState,
    display: &str,
    choices: &[(String, String, String)],
) -> Result<String, StoreError> {
    let ear = st.store.display_ear(display)?;
    let now = crate::voice::state_for_display(st, display)?;
    let mut out = String::new();
    let id = esc(display);
    if choices.is_empty() && ear.is_none() {
        out.push_str(
            "<p class=\"muted\">Voice: no satellites to choose from. Bind <strong>Voice \
             satellites</strong> to a provider that has them (Home Assistant's voice satellites) \
             to give this display an ear.</p>",
        );
        return Ok(out);
    }
    let _ = write!(
        out,
        "<form method=\"post\" action=\"/settings/displays/{id}/voice\"><label>Voice: the \
         satellite that hears for this display <select name=\"ear\"><option value=\"\">None</option>"
    );
    let mut listed = false;
    for (b, s, label) in choices {
        let chosen = ear.as_ref().is_some_and(|(eb, es)| eb == b && es == s);
        listed |= chosen;
        let _ = write!(
            out,
            "<option value=\"{}|{}\"{}>{}</option>",
            esc(b),
            esc(s),
            if chosen { " selected" } else { "" },
            esc(label),
        );
    }
    // Its ear, while its provider doesn't list it now: kept, and shown as such.
    if let (Some((b, s)), false) = (&ear, listed) {
        let _ = write!(
            out,
            "<option value=\"{}|{}\" selected>{} (not answering now)</option>",
            esc(b),
            esc(s),
            esc(s),
        );
    }
    out.push_str("</select></label> <button type=\"submit\">Save</button>");
    if let Some(v) = now {
        let _ = write!(
            out,
            " <span class=\"muted\">{}: {}</span>",
            esc(&v.satellite),
            v.state
        );
    }
    out.push_str("</form>");
    Ok(out)
}

#[derive(Deserialize)]
struct VoiceForm {
    #[serde(default)]
    ear: String,
}

/// Choose a display's ear, or none.
async fn voice_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<VoiceForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let said = if form.ear.is_empty() {
        st.store.set_display_ear(&id, None, "admin")?;
        "This display has no ear now."
    } else {
        // Only a satellite a voice binding lists now.
        let known = form.ear.split_once('|').filter(|(b, s)| {
            voice_choices(&st)
                .map(|c| c.iter().any(|(cb, cs, _)| cb == b && cs == s))
                .unwrap_or(false)
        });
        let Some((b, s)) = known else {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(
                    &st,
                    Some(("error", "Choose one of the satellites listed.")),
                )?),
            )
                .into_response());
        };
        st.store.set_display_ear(&id, Some((b, s)), "admin")?;
        "Voice set."
    };
    // The display's event stream hears of it.
    st.integrations.voice_tick();
    Ok(Html(displays_html(&st, Some(("muted", said)))?).into_response())
}

/// The household's assistant bindings, the default first.
fn assistant_bindings(
    st: &AppState,
) -> Result<Vec<crate::capability::provider::Binding>, StoreError> {
    let mut out: Vec<_> = st
        .store
        .bindings()?
        .into_iter()
        .filter(|b| b.capability == crate::capability::Capability::Assistant)
        .collect();
    out.sort_by_key(|b| !b.is_default);
    Ok(out)
}

/// The Assistant select: no chat card (unless `none_label` is None), the default assistant, or one
/// by name; `chosen` selected.
fn assistant_select(
    bindings: &[crate::capability::provider::Binding],
    chosen: &AssistantChoice,
    none_label: Option<&str>,
) -> String {
    let default = bindings
        .iter()
        .find(|b| b.is_default)
        .map_or("none yet".to_string(), |b| b.label.clone());
    let sel = |c: &AssistantChoice| if c == chosen { " selected" } else { "" };
    let mut s = String::from("<select name=\"assistant\">");
    if let Some(none) = none_label {
        let _ = write!(
            s,
            "<option value=\"none\"{}>{}</option>",
            sel(&AssistantChoice::None),
            esc(none)
        );
    }
    let _ = write!(
        s,
        "<option value=\"default\"{}>The default assistant ({})</option>",
        sel(&AssistantChoice::Default),
        esc(&default)
    );
    for b in bindings {
        let _ = write!(
            s,
            "<option value=\"{}\"{}>{}</option>",
            esc(&b.id),
            sel(&AssistantChoice::Binding(b.id.clone())),
            esc(&b.label)
        );
    }
    s.push_str("</select>");
    s
}

/// A display id from its name: lower-case letters, digits and dashes, made unique.
fn display_id(st: &AppState, name: &str) -> Result<String, StoreError> {
    let mut base: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let base = base.trim_matches('-').chars().take(48).collect::<String>();
    let base = if base.is_empty() {
        "display".to_string()
    } else {
        base
    };
    let mut id = base.clone();
    let mut n = 2;
    while st.store.display(&id)?.is_some() {
        id = format!("{base}-{n}");
        n += 1;
    }
    Ok(id)
}

async fn new_display(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewDisplayForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let name = form.name.trim();
    let bad = |msg: &str| -> Result<Response, AppError> {
        Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(&st, Some(("error", msg)))?),
        )
            .into_response())
    };
    if name.is_empty() || name.chars().count() > 80 || name.contains(char::is_control) {
        return bad("A display's name is 1 to 80 characters.");
    }
    let reg = st.registry()?;
    let Some(t) = reg.display_template(&form.template) else {
        return bad("There is no such template.");
    };
    // An assistant chosen for the chat cards must be one of this install's assistant bindings.
    let assistant = AssistantChoice::parse(&form.assistant);
    if let AssistantChoice::Binding(b) = &assistant
        && !st
            .store
            .binding(b)?
            .is_some_and(|b| b.capability == crate::capability::Capability::Assistant)
    {
        return bad("There is no such assistant.");
    }
    let id = display_id(&st, name)?;
    let mut display = t.template.display(&id, name, &form.place);
    apply_choices(
        &mut display,
        form.dinner_calendar.trim(),
        form.groceries_list.trim(),
        form.countdown_calendar.trim(),
        form.hour_cycle.trim(),
        form.photo_album.trim(),
    );
    // A chat card where this template keeps a place for one, or its own chat card, for the
    // assistant chosen; "none" leaves the template as it is.
    let binding = match &assistant {
        AssistantChoice::None => None,
        AssistantChoice::Default => Some(None),
        AssistantChoice::Binding(b) => Some(Some(b.as_str())),
    };
    if let Some(binding) = binding {
        let slots: Vec<_> = t.template.assistant.iter().cloned().collect();
        let mut scenes: Vec<SceneCards> = display
            .scenes
            .iter()
            .map(|s| (s.id.clone(), s.cards.clone()))
            .collect();
        if place_chat(&mut scenes, &slots, binding) {
            for (s, (_, cards)) in display.scenes.iter_mut().zip(scenes) {
                s.cards = cards;
            }
        }
    }
    match st
        .store
        .create_display_from(&display, Some(&form.template), "admin")
    {
        Ok(()) => {}
        Err(StoreError::Invalid(e)) => return bad(&e),
        Err(e) => return Err(e.into()),
    }
    tracing::info!("display {id} created from {}", form.template);
    Ok(Html(displays_html(
        &st,
        Some((
            "muted",
            &format!("{name} is ready. Open /d/{id} on its screen to pair it."),
        )),
    )?)
    .into_response())
}

#[derive(Deserialize)]
struct CodeForm {
    code: String,
}

async fn pair_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<CodeForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let key = format!("pair:{id}");
    let attempt = match st.limits.begin(&key, PAIR_POLICY) {
        Ok(a) => a,
        Err(busy) => {
            let msg = format!(
                "Too many wrong codes for this display. Try again in {} seconds.",
                busy.retry_after()
            );
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                Html(displays_html(&st, Some(("error", &msg)))?),
            )
                .into_response());
        }
    };
    let code = normalize_code(&form.code);
    if code.len() > 32 || !st.store.approve_pairing(&id, &code, "admin")? {
        drop(attempt);
        tracing::warn!("display {id}: a pairing code was refused");
        // A code the admin's own browser was shown, and dropped for that: say why.
        let msg = if st
            .dropped_codes
            .contains(&code, jiff::Timestamp::now().as_second())
        {
            format!("That code was dropped. {ADMIN_BROWSER_NOTE}")
        } else {
            "That code is wrong, used or expired.".to_string()
        };
        return Ok((
            StatusCode::FORBIDDEN,
            Html(displays_html(&st, Some(("error", &msg)))?),
        )
            .into_response());
    }
    attempt.succeeded();
    // The code is accepted; the screen picks it up on its next check. The Displays page shows
    // that in-between state and says when the screen has paired (it has one more than now).
    let had = st.store.paired_devices(&id)?;
    let to = format!(
        "/settings/displays?waiting={}&had={had}",
        url::form_urlencoded::byte_serialize(id.as_bytes()).collect::<String>()
    );
    Ok(Redirect::to(&to).into_response())
}

/// Drop a display's waiting pairing codes (paired screens stay paired): for when screens nobody
/// will pair have filled its five places.
async fn clear_codes_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let n = st.store.clear_pairings(&id, "admin")?;
    Ok(Html(displays_html(
        &st,
        Some((
            "muted",
            &format!(
                "Cleared {n} waiting code{}. A screen showing one asks for a new code on its next check.",
                if n == 1 { "" } else { "s" }
            ),
        )),
    )?)
    .into_response())
}

/// Forget one paired screen (a stale one, say): its token stops working, and that browser asks
/// to be paired again.
async fn forget_screen_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, screen)): Path<(String, i64)>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if !st.store.forget_screen(&id, screen, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such paired screen\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

async fn unpair_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    st.store.unpair_display(&id, "admin")?;
    Ok(Redirect::to("/settings/displays").into_response())
}

#[derive(Deserialize)]
struct DimForm {
    dim: String,
}

/// Draw one of a display's scenes dark and dim, or as the theme has it.
async fn scene_dim_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, scene)): Path<(String, String)>,
    Form(f): Form<DimForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let dim = match f.dim.as_str() {
        "on" => true,
        "off" => false,
        _ => return Ok((StatusCode::BAD_REQUEST, "dim is on or off\n").into_response()),
    };
    if !st.store.set_scene_dim(&id, &scene, dim, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such scene\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

#[derive(Deserialize)]
struct SceneNameForm {
    #[serde(default)]
    name: String,
}

/// POST /settings/displays/{id}/scenes/{scene}/name: the scene's name, as the household calls it
/// (D63). Empty gives back its template's name.
async fn scene_name_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, scene)): Path<(String, String)>,
    Form(f): Form<SceneNameForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let name = match crate::theme_web::own_word(&f.name) {
        Ok(n) => n,
        Err(e) => return Ok((StatusCode::BAD_REQUEST, format!("{e}\n")).into_response()),
    };
    let reg = st.registry()?;
    let default = st
        .store
        .display_template(&id)?
        .and_then(|t| reg.display_template(&t))
        .and_then(|t| {
            t.template
                .scenes
                .iter()
                .find(|s| s.id == scene)
                .map(|s| s.name.clone())
        });
    let default = match (&name, default) {
        (_, Some(d)) => d,
        (Some(n), None) => n.clone(),
        (None, None) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                "this scene has no template's name to go back to: give it a name\n",
            )
                .into_response());
        }
    };
    if !st
        .store
        .rename_scene(&id, &scene, name.as_deref(), &default, "admin")?
    {
        return Ok((StatusCode::NOT_FOUND, "no such scene\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

/// The cards of a display whose kind is one of `kinds` (with or without `basic-cards/`).
fn cards_of<'a>(d: &'a DisplayView, kinds: &[&str]) -> Vec<&'a crate::fixture::Card> {
    d.scenes
        .iter()
        .flat_map(|s| s.layout.cards.iter())
        .filter(|c| kinds.contains(&c.kind.strip_prefix("basic-cards/").unwrap_or(&c.kind)))
        .collect()
}

/// A card setting that is a list of text, as saved.
fn saved_list(settings: &serde_json::Value, key: &str) -> Vec<String> {
    settings
        .get(key)
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// Checkboxes named `name`, one per (id, name) listed now, ticked when `saved` has it; a saved one
/// that isn't listed now stays, ticked, saying so.
fn ticks(name: &str, listed: &[(String, String)], saved: &[String]) -> String {
    let mut out = String::from("<p>");
    for (id, label) in listed {
        let on = saved
            .iter()
            .any(|s| s == id || s.eq_ignore_ascii_case(label));
        let _ = write!(
            out,
            "<label><input type=\"checkbox\" name=\"{name}\" value=\"{}\"{}> {}</label> ",
            esc(id),
            if on { " checked" } else { "" },
            esc(label)
        );
    }
    for s in saved.iter().filter(|s| {
        !listed
            .iter()
            .any(|(id, l)| id == *s || l.eq_ignore_ascii_case(s))
    }) {
        let _ = write!(
            out,
            "<label><input type=\"checkbox\" name=\"{name}\" value=\"{v}\" checked> {v} (not there now)</label> ",
            v = esc(s)
        );
    }
    out.push_str("</p>");
    out
}

/// A display's card settings an admin picks from lists: the speaker its Music card plays on and the
/// speakers its music cards offer, the lights its Lights cards show, and the people its Who's home
/// cards show. Each list is what the binding of the display's first such card lists now.
fn card_settings_html(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
) -> Result<String, StoreError> {
    use crate::capability::Capability;
    let mut out = String::new();
    let id = esc(&d.id);
    let music = cards_of(d, &["music"]);
    let media = cards_of(d, &["music", "now-playing"]);
    if let Some(first) = music.first().or(media.first()) {
        let players = choices_for(
            st,
            reg,
            Capability::MediaPlayer,
            &first.settings,
            "media_player",
            "players",
        )?;
        let saved = saved_list(&first.settings, "players");
        let _ = write!(
            out,
            "<form method=\"post\" action=\"/settings/displays/{id}/speakers\"><fieldset>\
             <legend>Speakers</legend>"
        );
        if let Some(m) = music.first() {
            let player = m.settings.get("player").and_then(|p| p.as_str());
            out.push_str(
                "<p><label>The Music card plays on <select name=\"player\"><option value=\"\">\
                 The speaker named for this display's place, else the first</option>",
            );
            let mut listed = false;
            for (pid, name) in &players {
                let on = player == Some(pid.as_str());
                listed |= on;
                let _ = write!(
                    out,
                    "<option value=\"{}\"{}>{}</option>",
                    esc(pid),
                    if on { " selected" } else { "" },
                    esc(name)
                );
            }
            if let (Some(p), false) = (player, listed) {
                let _ = write!(
                    out,
                    "<option value=\"{v}\" selected>{v} (not there now)</option>",
                    v = esc(p)
                );
            }
            out.push_str("</select></label></p>");
        }
        if players.is_empty() && saved.is_empty() {
            out.push_str("<p class=\"muted\">No speakers are listed now.</p>");
        } else {
            out.push_str(
                "<p class=\"muted\">Offered under Play on, and shown by Now playing (none ticked: \
                 every speaker):</p>",
            );
            out.push_str(&ticks("players", &players, &saved));
        }
        out.push_str("<button type=\"submit\">Save</button></fieldset></form>");
    }
    if let Some(first) = cards_of(d, &["lights"]).first() {
        let lights = choices_for(
            st,
            reg,
            Capability::Lights,
            &first.settings,
            "lights",
            "lights",
        )?;
        let saved = saved_list(&first.settings, "lights");
        let _ = write!(
            out,
            "<form method=\"post\" action=\"/settings/displays/{id}/lights\"><fieldset>\
             <legend>Lights</legend>"
        );
        if lights.is_empty() && saved.is_empty() {
            out.push_str("<p class=\"muted\">No lights are listed now.</p>");
        } else {
            out.push_str(
                "<p class=\"muted\">Shown on the Lights card, in this order (none ticked: every \
                 light, this display's place first):</p>",
            );
            out.push_str(&ticks("lights", &lights, &saved));
        }
        out.push_str("<button type=\"submit\">Save</button></fieldset></form>");
    }
    out.push_str(&calendars_form_html(st, reg, d)?);
    if let Some(first) = cards_of(d, &["presence"]).first() {
        let people = choices_by(
            st,
            reg,
            Capability::Presence,
            &first.settings,
            "presence",
            "people",
            "person",
        )?;
        let saved = saved_list(&first.settings, "people");
        let _ = write!(
            out,
            "<form method=\"post\" action=\"/settings/displays/{id}/people\"><fieldset>\
             <legend>People</legend>"
        );
        if people.is_empty() && saved.is_empty() {
            out.push_str("<p class=\"muted\">No people are listed now.</p>");
        } else {
            out.push_str(
                "<p class=\"muted\">Shown on Who's home (none ticked: everyone listed). Leave out \
                 a login that isn't a person, such as an assistant's, which is never home or away:</p>",
            );
            out.push_str(&ticks("people", &people, &saved));
        }
        out.push_str("<button type=\"submit\">Save</button></fieldset></form>");
    }
    // Clips (D52): only where the display has a picture show or a this-day show.
    let shows: Vec<_> = cards_of(d, &["photo"])
        .into_iter()
        .filter(|c| {
            matches!(
                c.settings.get("show").and_then(|v| v.as_str()),
                Some("slideshow" | "this-day")
            )
        })
        .collect();
    if !shows.is_empty() {
        let on = shows
            .iter()
            .any(|c| crate::this_day::clips_wanted(&c.settings));
        let _ = write!(
            out,
            "<form method=\"post\" action=\"/settings/displays/{id}/clips\"><fieldset>\
             <legend>Clips</legend><p><label><input type=\"checkbox\" name=\"clips\" value=\"1\"{}> \
             Show clips here</label></p><p class=\"muted\">Short clips from the photos (at most \
             three minutes, at most 1080p) play muted in the picture show, each at most 30 seconds. \
             Off: only photos. A screen that asks for less motion shows a clip's still.</p>\
             <button type=\"submit\">Save</button></fieldset></form>",
            if on { " checked" } else { "" }
        );
    }
    Ok(out)
}

/// The kinds of card the Calendars form sets: the agenda, the week and the month.
const CALENDAR_CARDS: &[&str] = &["agenda", "week", "month"];

/// The Calendars form: which calendar binding a display's agenda, week and month cards read, and
/// which of its calendars they show (none ticked: every one). The calendars listed are the ones
/// the saved binding lists now; a saved one it doesn't list stays, ticked, saying so. When new
/// events (Settings) go to a calendar these cards don't show, the form says so.
fn calendars_form_html(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
) -> Result<String, StoreError> {
    use crate::capability::Capability;
    let mut out = String::new();
    let Some(first) = cards_of(d, CALENDAR_CARDS).first().copied() else {
        return Ok(out);
    };
    let id = esc(&d.id);
    let saved_binding = first.settings.get("binding").and_then(|b| b.as_str());
    let bindings: Vec<_> = st
        .store
        .bindings()?
        .into_iter()
        .filter(|b| b.capability == Capability::Calendar)
        .collect();
    let default = bindings.iter().find(|b| b.is_default);
    let _ = write!(
        out,
        "<form method=\"post\" action=\"/settings/displays/{id}/calendars\"><fieldset>\
         <legend>Calendars</legend>"
    );
    if let Some(warning) = new_events_hidden(st, reg, d)? {
        let _ = write!(out, "<p class=\"error\">{}</p>", esc(&warning));
    }
    let _ = write!(
        out,
        "<p><label>The agenda, week and month cards read <select name=\"binding\">\
         <option value=\"\">The default calendar connection{}</option>",
        default.map_or(String::new(), |b| format!(" ({})", esc(&b.label)))
    );
    let mut listed = false;
    for b in &bindings {
        let on = saved_binding == Some(b.id.as_str());
        listed |= on;
        let _ = write!(
            out,
            "<option value=\"{}\"{}>{}</option>",
            esc(&b.id),
            if on { " selected" } else { "" },
            esc(&b.label)
        );
    }
    if let (Some(b), false) = (saved_binding, listed) {
        let _ = write!(
            out,
            "<option value=\"{v}\" selected>{v} (not there now)</option>",
            v = esc(b)
        );
    }
    out.push_str("</select></label></p>");
    let calendars = choices_for(
        st,
        reg,
        Capability::Calendar,
        &first.settings,
        "calendar",
        "calendars",
    )?;
    let saved = saved_list(&first.settings, "calendars");
    if calendars.is_empty() && saved.is_empty() {
        out.push_str("<p class=\"muted\">No calendars are listed now.</p>");
    } else {
        out.push_str(
            "<p class=\"muted\">Shown on those cards (none ticked: every calendar). This only \
             narrows what the cards show; what the display may do stays as it is. After picking \
             another connection, save, then tick its calendars.</p>",
        );
        out.push_str(&ticks("calendars", &calendars, &saved));
    }
    out.push_str("<button type=\"submit\">Save</button></fieldset></form>");
    Ok(out)
}

/// Whether a calendar card with these settings shows `calendar` of `binding` (`default`: the
/// default calendar binding's id): it reads that binding, its `calendars` (if any) has it, and
/// neither `skip_calendar` nor `skip_calendars` leaves it out.
fn card_shows(
    settings: &serde_json::Value,
    default: Option<&str>,
    binding: &str,
    calendar: &str,
) -> bool {
    let reads = settings.get("binding").and_then(|b| b.as_str()).or(default);
    let allowed = saved_list(settings, "calendars");
    reads == Some(binding)
        && (allowed.is_empty() || allowed.iter().any(|c| c == calendar))
        && !crate::today::skipped(settings, Some(calendar))
}

/// What to tell the admin when the calendar new events go to (Settings) is shown on none of a
/// display's agenda, week and month cards: an event added there would vanish from view. `None`
/// when one of them shows it, when the display has none of those cards, or when no calendar is
/// picked for new events.
fn new_events_hidden(
    st: &AppState,
    reg: &crate::pack::Registry,
    d: &DisplayView,
) -> Result<Option<String>, StoreError> {
    use crate::capability::Capability;
    let cards = cards_of(d, CALENDAR_CARDS);
    let Some((binding, calendar)) = st.store.event_calendar()? else {
        return Ok(None);
    };
    if cards.is_empty() {
        return Ok(None);
    }
    let default = st
        .store
        .default_binding(Capability::Calendar)?
        .map(|b| b.id);
    if cards
        .iter()
        .any(|c| card_shows(&c.settings, default.as_deref(), &binding, &calendar))
    {
        return Ok(None);
    }
    let label = st
        .store
        .binding(&binding)?
        .map_or_else(|| binding.clone(), |b| b.label);
    let name = choices_for(
        st,
        reg,
        Capability::Calendar,
        &serde_json::json!({ "binding": binding }),
        "calendar",
        "calendars",
    )?
    .into_iter()
    .find(|(id, _)| *id == calendar)
    .map_or_else(|| calendar.clone(), |(_, n)| n);
    Ok(Some(format!(
        "New events go to the {name} calendar of {label}, and this display's calendar cards \
         don't show it: an event added here won't appear on them. Pick {label} and tick {name} \
         here, or choose another calendar for new events on Settings."
    )))
}

/// The values a card-settings form sent under `name`: trimmed, without duplicates, each at most 200
/// bytes with no control characters, at most 64; `Err` with what to say when one isn't.
fn picked(form: &[(String, String)], name: &str) -> Result<Vec<String>, &'static str> {
    let mut out: Vec<String> = Vec::new();
    for (k, v) in form {
        if k != name {
            continue;
        }
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        if v.len() > 200 || v.contains(char::is_control) {
            return Err("Choose from the lists shown.");
        }
        if !out.iter().any(|o| o == v) {
            out.push(v.to_string());
        }
    }
    if out.len() > 64 {
        return Err("Choose at most 64.");
    }
    Ok(out)
}

/// Save a list setting on a display's cards: the list, or with nothing picked, no setting.
fn save_list(
    st: &AppState,
    display: &str,
    kinds: &[&str],
    key: &str,
    list: Vec<String>,
) -> Result<Option<usize>, StoreError> {
    let value = (!list.is_empty()).then(|| serde_json::json!(list));
    st.store
        .set_card_setting(display, kinds, key, value.as_ref(), "admin")
}

/// The speaker a display's Music card plays on (none: the place's own, else the first), and the
/// speakers its Music and Now playing cards offer (none: every one).
async fn speakers_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let (player, players) = match (picked(&form, "player"), picked(&form, "players")) {
        (Ok(p), Ok(ps)) if p.len() <= 1 => (p.into_iter().next(), ps),
        (Err(e), _) | (_, Err(e)) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(&st, Some(("error", e)))?),
            )
                .into_response());
        }
        _ => return Ok((StatusCode::BAD_REQUEST, "one player at most\n").into_response()),
    };
    let player = player.map(serde_json::Value::from);
    if st
        .store
        .set_card_setting(&id, &["music"], "player", player.as_ref(), "admin")?
        .is_none()
    {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    save_list(&st, &id, &["music", "now-playing"], "players", players)?;
    Ok(Redirect::to("/settings/displays").into_response())
}

/// The lights a display's Lights cards show (none: every light, the place's own first).
async fn lights_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let lights = match picked(&form, "lights") {
        Ok(l) => l,
        Err(e) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(&st, Some(("error", e)))?),
            )
                .into_response());
        }
    };
    if save_list(&st, &id, &["lights"], "lights", lights)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

/// What a screen says about a clip it played (D52), for the log.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipPlayed {
    binding: String,
    photo: String,
    seconds: u32,
    dropped: u32,
    total: u32,
}

/// The least time between two clip lines in the log from one display.
const CLIP_LINE_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// POST /api/v0/displays/{id}/clip-played: how a clip played on a paired screen (its dropped
/// frames, from the browser), as one line in Den Dash's log, so a small board's playback can be
/// checked there (D52). Only from this display's screens (or the admin's preview), at most one line
/// every [`CLIP_LINE_EVERY`] per display, ids and numbers only. Nothing is kept.
async fn clip_played(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(r): Json<ClipPlayed>,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    if !crate::pack::is_id(&id) || access(&st, &headers, &id)?.is_none() {
        return Ok(not_paired());
    }
    if !crate::capability::provider::is_binding_id(&r.binding)
        || !crate::pack::integration::media_id_ok(&r.photo)
        || r.seconds > 600
        || r.dropped > r.total
        || r.total > 100_000
    {
        return Ok(json_error(StatusCode::BAD_REQUEST, "not a clip's report"));
    }
    static LAST: std::sync::OnceLock<Mutex<HashMap<String, std::time::Instant>>> =
        std::sync::OnceLock::new();
    let due = {
        let mut last = LAST
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let now = std::time::Instant::now();
        let due = last
            .get(&id)
            .is_none_or(|t| now.duration_since(*t) >= CLIP_LINE_EVERY);
        if due {
            last.insert(id.clone(), now);
        }
        due
    };
    if due {
        tracing::info!(
            "display {id}: clip {}/{}: {} of {} frames dropped in {} s",
            r.binding,
            r.photo,
            r.dropped,
            r.total,
            r.seconds
        );
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Whether a display's picture shows play clips (D52): on sets `clips` on its photo cards, off takes
/// it away (a photo card that isn't a show ignores it).
async fn clips_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let on = form.iter().any(|(k, v)| k == "clips" && v == "1");
    let value = on.then_some(serde_json::Value::Bool(true));
    if st
        .store
        .set_card_setting(&id, &["photo"], "clips", value.as_ref(), "admin")?
        .is_none()
    {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

/// The calendar binding a display's agenda, week and month cards read (none: the default
/// calendar binding) and which of its calendars they show (none: every one). Picking another
/// binding keeps only the ticked calendars it lists now. Saved even when the calendar new events
/// go to isn't among them (the admin may be partway through a change), with a warning saying so.
async fn calendars_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let bad = |msg: &str| -> Result<Response, AppError> {
        Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(&st, Some(("error", msg)))?),
        )
            .into_response())
    };
    let (binding, mut calendars) = match (picked(&form, "binding"), picked(&form, "calendars")) {
        (Ok(b), Ok(c)) if b.len() <= 1 => (b.into_iter().next(), c),
        (Err(e), _) | (_, Err(e)) => return bad(e),
        _ => return bad("Choose one calendar connection."),
    };
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    if let Some(b) = &binding
        && !st
            .store
            .binding(b)?
            .is_some_and(|b| b.capability == crate::capability::Capability::Calendar)
    {
        return bad("There is no such calendar connection.");
    }
    let reg = st.registry()?;
    let before = cards_of(&d, CALENDAR_CARDS)
        .first()
        .and_then(|c| c.settings.get("binding"))
        .and_then(|b| b.as_str())
        .map(str::to_string);
    if binding != before {
        // Ticks from the form were the other binding's calendars: only those this one lists stay.
        let settings = serde_json::json!({ "binding": binding });
        let listed = choices_for(
            &st,
            &reg,
            crate::capability::Capability::Calendar,
            &settings,
            "calendar",
            "calendars",
        )?;
        calendars.retain(|c| listed.iter().any(|(l, _)| l == c));
    }
    let value = binding.map(serde_json::Value::from);
    st.store
        .set_card_setting(&id, CALENDAR_CARDS, "binding", value.as_ref(), "admin")?;
    save_list(&st, &id, CALENDAR_CARDS, "calendars", calendars)?;
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    if let Some(warning) = new_events_hidden(&st, &reg, &d)? {
        return Ok(Html(displays_html(
            &st,
            Some(("error", &format!("Saved. {warning}"))),
        )?)
        .into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

/// The people a display's Who's home cards show (none: everyone the presence binding lists).
async fn people_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let people = match picked(&form, "people") {
        Ok(p) => p,
        Err(e) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(&st, Some(("error", e)))?),
            )
                .into_response());
        }
    };
    if save_list(&st, &id, &["presence"], "people", people)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

#[derive(Deserialize)]
struct AssistantForm {
    #[serde(default)]
    assistant: String,
}

/// A display's chat card, after it was made: placed where its template kept a place for one,
/// given another assistant, or dropped (what it took the place of comes back).
async fn assistant_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<AssistantForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let bad = |msg: &str| -> Result<Response, AppError> {
        Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(&st, Some(("error", msg)))?),
        )
            .into_response())
    };
    let Some(d) = st.store.display(&id)? else {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    };
    if d.audience.act.is_empty() {
        return bad("This display acts for nobody, so a chat card there could never ask.");
    }
    let choice = AssistantChoice::parse(&f.assistant);
    if let AssistantChoice::Binding(b) = &choice
        && !st
            .store
            .binding(b)?
            .is_some_and(|b| b.capability == crate::capability::Capability::Assistant)
    {
        return bad("There is no such assistant.");
    }
    let reg = st.registry()?;
    let before: Vec<SceneCards> = d
        .scenes
        .iter()
        .map(|s| (s.id.clone(), s.layout.cards.clone()))
        .collect();
    let mut scenes = before.clone();
    match &choice {
        AssistantChoice::None => {
            let own = scenes
                .iter()
                .flat_map(|(_, cards)| cards.iter())
                .any(|c| c.kind == "chat" && c.settings.get("replaces").is_none());
            if !drop_chat(&mut scenes) && own {
                return bad(
                    "This display's chat card is part of its template: choose which assistant it talks to.",
                );
            }
        }
        AssistantChoice::Default | AssistantChoice::Binding(_) => {
            let binding = match &choice {
                AssistantChoice::Binding(b) => Some(b.as_str()),
                _ => None,
            };
            if !place_chat(&mut scenes, &assistant_slots(&reg), binding) {
                return bad("This display has no place for a chat card.");
            }
        }
    }
    let changed: Vec<&SceneCards> = scenes
        .iter()
        .zip(&before)
        .filter(|((_, cards), (_, was))| {
            serde_json::to_value(cards).ok() != serde_json::to_value(was).ok()
        })
        .map(|(now, _)| now)
        .collect();
    // Every changed scene is checked before any is written, so a card that doesn't fit (one a
    // chat card gives back from a crafted `replaces`) is a plain 400 and changes nothing.
    for (scene, cards) in &changed {
        let grid = d
            .scenes
            .iter()
            .find(|s| s.id == *scene)
            .map(|s| &s.layout.grid);
        if let Some(grid) = grid
            && let Err(e) = crate::fixture::check_cards(grid, cards)
        {
            return bad(&format!("These cards don't fit the display's layout: {e}."));
        }
    }
    for (scene, cards) in changed {
        match st.store.set_scene_cards(&id, scene, cards, "admin") {
            Ok(_) => {}
            Err(StoreError::Invalid(e)) => {
                return bad(&format!("These cards don't fit the display's layout: {e}."));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Redirect::to("/settings/displays").into_response())
}

#[derive(Deserialize)]
struct PinForm {
    #[serde(default)]
    pin: String,
    #[serde(default)]
    remove: Option<String>,
}

/// Whether `pin` is 4 to 12 digits.
pub fn pin_ok(pin: &str) -> bool {
    (4..=12).contains(&pin.len()) && pin.chars().all(|c| c.is_ascii_digit())
}

/// An Argon2id PHC string for a PIN, with a random salt.
pub fn hash_pin(pin: &str) -> Result<String, String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| e.to_string())?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    argon2::Argon2::default()
        .hash_password(pin.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

/// Whether `pin` matches a stored PHC string (compared in constant time by the library).
pub fn verify_pin(pin: &str, phc: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    PasswordHash::new(phc).is_ok_and(|h| {
        argon2::Argon2::default()
            .verify_password(pin.as_bytes(), &h)
            .is_ok()
    })
}

/// Whether `pin` is one of `hashes` (each checked: Argon2id is slow, and there are few). Off the
/// request's thread.
pub async fn pin_among(pin: &str, hashes: Vec<String>) -> bool {
    let pin = pin.to_string();
    tokio::task::spawn_blocking(move || hashes.iter().any(|h| verify_pin(&pin, h)))
        .await
        .unwrap_or(true)
}

/// The words when a display's new PIN is someone's own (D49): never whose.
pub const PIN_IS_A_PERSONS: &str = "That is someone's own PIN; choose another.";
/// The words when a person's new PIN is a display's (D49).
pub const PIN_IS_A_DISPLAYS: &str = "That is a display's PIN; choose another.";

async fn pin_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<PinForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    if form.remove.is_some() {
        st.store.set_display_pin(&id, None, "admin")?;
        return Ok(Html(displays_html(&st, Some(("muted", "PIN removed.")))?).into_response());
    }
    if !pin_ok(&form.pin) {
        return Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(
                &st,
                Some(("error", "A PIN is 4 to 12 digits.")),
            )?),
        )
            .into_response());
    }
    // A display's PIN is the adult key: never also a person's own (D49), or a child's PIN would
    // open the display as it.
    let people: Vec<String> = st
        .store
        .person_pins()?
        .into_iter()
        .map(|(_, h)| h)
        .collect();
    if pin_among(&form.pin, people).await {
        return Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(&st, Some(("error", PIN_IS_A_PERSONS)))?),
        )
            .into_response());
    }
    let pin = form.pin.clone();
    let phc = tokio::task::spawn_blocking(move || hash_pin(&pin))
        .await
        .map_err(|e| AppError(StoreError::Invalid(e.to_string())))?
        .map_err(|e| AppError(StoreError::Invalid(e)))?;
    st.store.set_display_pin(&id, Some(&phc), "admin")?;
    Ok(Html(displays_html(&st, Some(("muted", "PIN set.")))?).into_response())
}

#[derive(Deserialize)]
struct WhileLockedForm {
    while_locked: String,
}

/// What a display's locked screens may do in safe mode (D59): everyday taps, or nothing until the
/// PIN. Logged with what it was.
async fn while_locked_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<WhileLockedForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let Some(to) = crate::fixture::WhileLocked::parse(&form.while_locked) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Html(displays_html(
                &st,
                Some(("error", "Choose what works while locked.")),
            )?),
        )
            .into_response());
    };
    if !st.store.set_while_locked(&id, to, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let msg = match to {
        crate::fixture::WhileLocked::Everyday => {
            "Saved: while locked, everyday taps work; the rest asks for the PIN."
        }
        crate::fixture::WhileLocked::Pin => "Saved: while locked, nothing works until the PIN.",
    };
    Ok(Html(displays_html(&st, Some(("muted", msg)))?).into_response())
}

#[derive(Deserialize)]
struct BirthdaysForm {
    show_birthdays: String,
}

/// Whether a display shows the household's birthdays (D62): as its audience says (not where guests
/// see it), on, or off. Logged with what it was.
async fn birthdays_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<BirthdaysForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let to = match form.show_birthdays.as_str() {
        "audience" => None,
        "on" => Some(true),
        "off" => Some(false),
        _ => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(
                    &st,
                    Some(("error", "Choose whether birthdays show here.")),
                )?),
            )
                .into_response());
        }
    };
    if !st.store.set_show_birthdays(&id, to, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let msg = match to {
        None => "Saved: birthdays show here as its audience says.",
        Some(true) => "Saved: birthdays show here.",
        Some(false) => "Saved: no birthdays here.",
    };
    Ok(Html(displays_html(&st, Some(("muted", msg)))?).into_response())
}

#[derive(Deserialize)]
struct RewardsShownForm {
    show_rewards: String,
}

/// Whether a display's rewards card shows the rewards (D50): as its audience says (not where
/// guests see it), on, or off. Logged with what it was.
async fn rewards_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<RewardsShownForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let to = match form.show_rewards.as_str() {
        "audience" => None,
        "on" => Some(true),
        "off" => Some(false),
        _ => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(
                    &st,
                    Some(("error", "Choose whether rewards show here.")),
                )?),
            )
                .into_response());
        }
    };
    if !st.store.set_show_rewards(&id, to, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let msg = match to {
        None => "Saved: rewards show here as its audience says.",
        Some(true) => "Saved: rewards show here.",
        Some(false) => "Saved: no rewards here.",
    };
    Ok(Html(displays_html(&st, Some(("muted", msg)))?).into_response())
}

#[derive(Deserialize)]
struct NotesShownForm {
    show_notes: String,
}

/// Whether a display's notes card shows typed notes (D53): as its audience says (not where
/// guests see it), on, or off. Logged with what it was.
async fn notes_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(form): Form<NotesShownForm>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let to = match form.show_notes.as_str() {
        "audience" => None,
        "on" => Some(true),
        "off" => Some(false),
        _ => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(displays_html(
                    &st,
                    Some(("error", "Choose whether notes show here.")),
                )?),
            )
                .into_response());
        }
    };
    if !st.store.set_show_notes(&id, to, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let msg = match to {
        None => "Saved: notes show here as its audience says.",
        Some(true) => "Saved: notes show here.",
        Some(false) => "Saved: no notes here.",
    };
    Ok(Html(displays_html(&st, Some(("muted", msg)))?).into_response())
}

/// Make a voice key for a display (D46). The page that shows it once may not be cached.
async fn voice_key_make(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if st.store.display(&id)?.is_none() {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let key_id = crate::settings::new_token()[..12].to_string();
    let key = crate::assistant::new_voice_key();
    st.store.add_voice_key(&key_id, &id, &key, "admin")?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Html(displays_html_with(
            &st,
            Some((
                "muted",
                "Voice key made: copy it into the voice satellite's settings now.",
            )),
            Some((&id, &key)),
        )?),
    )
        .into_response())
}

/// Revoke a display's kiosk key (ADR 0003): it stops working at once, and the screens it attached
/// are unpaired.
async fn kiosk_key_revoke(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if !st.store.revoke_kiosk_key(&id, &key, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such working kiosk key\n").into_response());
    }
    Ok(Html(displays_html(
        &st,
        Some(("muted", "Kiosk key revoked: its screens are unpaired.")),
    )?)
    .into_response())
}

/// Revoke a display's voice key: it stops working at once.
async fn voice_key_revoke(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, key)): Path<(String, String)>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if !st.store.revoke_voice_key(&id, &key, "admin")? {
        return Ok((StatusCode::NOT_FOUND, "no such working voice key\n").into_response());
    }
    Ok(Html(displays_html(&st, Some(("muted", "Voice key revoked.")))?).into_response())
}

// --- on the screen: unlock, lock, act ---------------------------------------------------------------

#[derive(Deserialize)]
struct UnlockBody {
    pin: String,
    /// Unlock as this person, with their own PIN (D49); absent: the display's PIN.
    #[serde(default)]
    person: Option<String>,
}

/// A try's answer when its key is busy: locked out, or another PIN being checked.
fn busy_answer(busy: Busy) -> Response {
    let secs = busy.retry_after();
    let error = match busy {
        Busy::Locked(_) => "too many wrong PINs",
        Busy::InFlight => "another PIN is being checked",
    };
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, secs.to_string())],
        Json(serde_json::json!({ "error": error, "retry_after": secs })),
    )
        .into_response()
}

/// The people who may unlock display `d` as themselves (D49): each with a PIN of their own and a
/// role its audience lets act there. By id and name, in the household's order.
pub fn may_unlock_as(
    st: &AppState,
    d: &DisplayView,
) -> Result<Vec<crate::store::PersonRow>, StoreError> {
    let with_pin: std::collections::HashSet<String> = st
        .store
        .person_pins()?
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    Ok(st
        .store
        .people()?
        .into_iter()
        .filter(|p| with_pin.contains(&p.id))
        .filter(|p| p.role != "service" && d.audience.act.iter().any(|r| r.as_str() == p.role))
        .collect())
}

/// The person the requesting screen is unlocked as right now (D49, ADR 0004's hook): a paired
/// screen of `display`, unlocked with that person's own PIN, the person still known and their role
/// still one the display lets act. `None` otherwise (the admin's preview included). A later
/// feature gated on "a person, at this screen" calls this and acts as [`Actor::AtDisplay`].
pub fn unlocked_as(
    st: &AppState,
    headers: &HeaderMap,
    display: &str,
) -> Result<Option<crate::store::PersonRow>, StoreError> {
    let Some(Access::Device {
        unlocked_as: Some(p),
        ..
    }) = access(st, headers, display)?
    else {
        return Ok(None);
    };
    person_at(st, display, &p)
}

/// Person `person`, if they may still act as themselves on `display`: known, not a service actor,
/// with a role its audience lets act.
fn person_at(
    st: &AppState,
    display: &str,
    person: &str,
) -> Result<Option<crate::store::PersonRow>, StoreError> {
    let Some(d) = st.store.display(display)? else {
        return Ok(None);
    };
    Ok(st
        .store
        .person(person)?
        .filter(|p| p.role != "service" && d.audience.act.iter().any(|r| r.as_str() == p.role)))
}

fn json_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

async fn unlock(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UnlockBody>,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    let Some(Access::Device { token, .. }) = access(&st, &headers, &id)? else {
        return Ok(not_paired());
    };
    if let Some(person) = body.person {
        return unlock_as(&st, &id, &token, &person, body.pin).await;
    }
    let Some(phc) = st.store.display_pin(&id)? else {
        return Ok(json_error(
            StatusCode::CONFLICT,
            "this display has no PIN: an admin sets one in Settings",
        ));
    };
    // One try per display at a time, counted before the (slow) check.
    let key = format!("pin:{id}");
    let attempt = match st.limits.begin(&key, PIN_POLICY) {
        Ok(a) => a,
        Err(busy) => {
            let secs = busy.retry_after();
            let error = match busy {
                Busy::Locked(_) => "too many wrong PINs",
                Busy::InFlight => "another PIN is being checked",
            };
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, secs.to_string())],
                Json(serde_json::json!({ "error": error, "retry_after": secs })),
            )
                .into_response());
        }
    };
    let pin = body.pin;
    let ok = pin_ok(&pin)
        && tokio::task::spawn_blocking(move || verify_pin(&pin, &phc))
            .await
            .unwrap_or(false);
    if !ok {
        drop(attempt);
        tracing::warn!("display {id}: a wrong PIN");
        st.store.log(
            "display",
            "display.unlock_refused",
            &id,
            &serde_json::json!({}),
        )?;
        return Ok(json_error(StatusCode::FORBIDDEN, "wrong PIN"));
    }
    attempt.succeeded();
    st.store.set_unlocked(&token, UNLOCK_SECS)?;
    Ok(Json(serde_json::json!({ "unlocked_for": UNLOCK_SECS })).into_response())
}

/// Who a person's PIN may be typed for at a display.
#[derive(Clone, Copy)]
enum PinFor {
    /// To unlock the screen as them: their role must act there.
    Unlock,
    /// For one ask at the wall (ADR 0005). Who may is the same as for an unlock: a person whose role
    /// acts at that display, checked before any PIN (ADR 0004), so a screen where they can't act
    /// learns nothing of their PIN and never counts against it. The intent path checks the role
    /// again (`role`), as a backstop.
    Ask,
}

/// A person's own PIN typed at display `id` (D49, ADR 0004), checked as an unlock checks it.
/// Counted on the display's count first, so a pad that takes people's PINs gives no more guesses
/// at a display than its own PIN does. Someone it can't be typed for here (unknown, no PIN, a
/// service actor, and for an unlock a role the display doesn't let act) is refused before any PIN
/// is checked, in the same words, and that try counts on the display only. Then on the person's
/// own count too. A wrong PIN is `display.unlock_refused`, with ids only. A right PIN takes back
/// the display's count without clearing it: a person's PIN never resets the tries at the
/// display's own. `Err` is the answer to send instead.
async fn person_pin(
    st: &AppState,
    id: &str,
    person: &str,
    pin: String,
    pin_for: PinFor,
) -> Result<Result<crate::store::PersonRow, Response>, AppError> {
    let display_try = match st.limits.begin(&format!("pin:{id}"), PIN_POLICY) {
        Ok(a) => a,
        Err(busy) => return Ok(Err(busy_answer(busy))),
    };
    let known = crate::pack::is_id(person)
        .then(|| person_at(st, id, person))
        .transpose()?
        .flatten();
    let phc = match &known {
        Some(p) => st.store.person_pin(&p.id)?,
        None => None,
    };
    let (Some(p), Some(phc)) = (known, phc) else {
        drop(display_try);
        st.store.log(
            "display",
            "display.unlock_refused",
            id,
            &serde_json::json!({}),
        )?;
        return Ok(Err(json_error(
            StatusCode::FORBIDDEN,
            match pin_for {
                PinFor::Unlock => "that person can't unlock this display",
                PinFor::Ask => "that person can't ask here",
            },
        )));
    };
    let person_try = match st.limits.begin(&format!("pin:person:{}", p.id), PIN_POLICY) {
        Ok(a) => a,
        // Their own count is locked out: the try still counts at the display.
        Err(busy) => return Ok(Err(busy_answer(busy))),
    };
    let ok = pin_ok(&pin)
        && tokio::task::spawn_blocking(move || verify_pin(&pin, &phc))
            .await
            .unwrap_or(false);
    if !ok {
        drop(display_try);
        drop(person_try);
        tracing::warn!("display {id}: a wrong person's PIN");
        st.store.log(
            "display",
            "display.unlock_refused",
            id,
            &serde_json::json!({ "as": p.id }),
        )?;
        return Ok(Err(json_error(StatusCode::FORBIDDEN, "wrong PIN")));
    }
    display_try.uncounted();
    person_try.succeeded();
    Ok(Ok(p))
}

/// Unlock a screen as `person`, with their own PIN (D49, ADR 0004), checked by [`person_pin`].
async fn unlock_as(
    st: &AppState,
    id: &str,
    token: &str,
    person: &str,
    pin: String,
) -> Result<Response, AppError> {
    let p = match person_pin(st, id, person, pin, PinFor::Unlock).await? {
        Ok(p) => p,
        Err(answer) => return Ok(answer),
    };
    st.store.set_unlocked_as(token, UNLOCK_SECS, Some(&p.id))?;
    Ok(Json(serde_json::json!({
        "unlocked_for": UNLOCK_SECS,
        "as": { "id": p.id, "name": p.name },
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmBody {
    pin: String,
    /// The proposal's digest as the screen was shown it (intent::proposal_digest).
    digest: String,
}

/// Confirm one sensitive proposal asked for on this display (one the assistant made while it
/// answered here, or a tap of the screen's own, D59), with the display's PIN (ruling 2026-12-07; D44 as revised): the PIN stands in for an adult at
/// the screen. One proposal, by its id and digest, asked for on this display and still waiting;
/// the same per-display limiter as unlocking (one count for both), so a pad here gives no extra
/// guesses. A display with no PIN set can't confirm: Settings only. Locked or not, the PIN is the
/// check. A refusal leaves the proposal waiting.
async fn confirm_proposal(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, proposal)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    let Some(Access::Device { .. }) = access(&st, &headers, &id)? else {
        return Ok(not_paired());
    };
    let Ok(body) = serde_json::from_slice::<ConfirmBody>(&body) else {
        return Ok(json_error(
            StatusCode::BAD_REQUEST,
            "send {\"pin\", \"digest\"} as JSON",
        ));
    };
    let Some(phc) = st.store.display_pin(&id)? else {
        return Ok(json_error(
            StatusCode::CONFLICT,
            "this display has no PIN: confirm it in Settings",
        ));
    };
    // Shown here, still waiting, and exactly as shown: checked before a PIN is counted, so a
    // stale screen doesn't spend the display's tries.
    let shown = st
        .store
        .waiting_proposals()?
        .into_iter()
        .find(|p| p.id == proposal)
        .filter(|p| crate::intent::proposal_digest(p) == body.digest);
    if shown.is_none() || st.store.proposal_display(&proposal)?.as_deref() != Some(id.as_str()) {
        return Ok(json_error(
            StatusCode::CONFLICT,
            "this proposal is no longer waiting here as it was shown",
        ));
    }
    match display_pin_typed(&st, &id, body.pin, phc).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!("display {id}: a wrong PIN for a proposal");
            st.store.log(
                &format!("display:{id}"),
                "display.confirm_refused",
                &proposal,
                &serde_json::json!({}),
            )?;
            return Ok(json_error(StatusCode::FORBIDDEN, "wrong PIN"));
        }
        Err(answer) => return Ok(answer),
    }
    let reg = st.registry()?;
    let outcome = crate::intent::confirm_on_display(
        &st.store,
        &reg,
        st.executor.as_ref(),
        &id,
        &proposal,
        &body.digest,
    )?;
    Ok(match outcome {
        crate::intent::Outcome::Executed { result } => {
            Json(serde_json::json!({ "status": "executed", "result": result })).into_response()
        }
        crate::intent::Outcome::Failed { error } => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "status": "failed", "error": error })),
        )
            .into_response(),
        crate::intent::Outcome::Denied { reason } => json_error(StatusCode::CONFLICT, &reason),
        crate::intent::Outcome::Proposed { .. } => {
            json_error(StatusCode::CONFLICT, "it is still only proposed")
        }
    })
}

/// The display's own PIN (hash `phc`) typed for one decision at the screen: a proposal's
/// confirmation, or a yes or no to a request for a reward. On the same per-display count as an
/// unlock (one count for all), so a pad here gives no extra guesses. `Ok(false)` is a wrong PIN,
/// counted; `Err` the answer while the count is busy.
async fn display_pin_typed(
    st: &AppState,
    id: &str,
    pin: String,
    phc: String,
) -> Result<bool, Response> {
    let attempt = match st.limits.begin(&format!("pin:{id}"), PIN_POLICY) {
        Ok(a) => a,
        Err(busy) => return Err(busy_answer(busy)),
    };
    let ok = pin_ok(&pin)
        && tokio::task::spawn_blocking(move || verify_pin(&pin, &phc))
            .await
            .unwrap_or(false);
    if ok {
        attempt.succeeded();
    }
    Ok(ok)
}

async fn lock(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    let Some(Access::Device { token, .. }) = access(&st, &headers, &id)? else {
        return Ok(not_paired());
    };
    st.store.set_unlocked(&token, 0)?;
    Ok(Json(serde_json::json!({ "locked": true })).into_response())
}

// --- rewards at the wall (D50, ADR 0005) -----------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WallBody {
    person: String,
    pin: String,
    /// For an ask: the reward's id.
    #[serde(default)]
    reward: Option<serde_json::Value>,
    /// For a withdrawal: the request's id.
    #[serde(default)]
    request: Option<serde_json::Value>,
}

/// An id sent as a number or as a string, as the intent's `id` parameter takes it.
fn id_param(v: Option<serde_json::Value>) -> Option<serde_json::Value> {
    match v? {
        serde_json::Value::Number(n) => n.as_i64().map(|n| n.to_string().into()),
        s @ serde_json::Value::String(_) => Some(s),
        _ => None,
    }
}

/// An ask or a withdrawal at the wall: a paired screen of the display, the person's own PIN
/// typed for this one ([`person_pin`], as an unlock checks it), then `intent` as
/// [`Actor::AtDisplay`] through the intent path. Safe mode is no bar: the PIN typed for it lifts
/// it for this one, and the screen stays as it was (locked or not). Answers:
///
/// - 200 `{status: "executed", request, state}`;
/// - 400 for a body that isn't `{person, pin, <param>}`;
/// - 403 for a wrong PIN, or someone who can't ask here (unknown, no PIN of their own, an agent);
/// - 409 `{status: "denied", reason}` when the intent path refuses it, in words for the screen
///   (the log has only the code: `balance`, `three_waiting`, `role`, ...);
/// - 429 while the display's or the person's count is locked out.
async fn at_the_wall(
    st: &AppState,
    headers: &HeaderMap,
    id: &str,
    body: &[u8],
    intent: &str,
    param: &str,
) -> Result<Response, AppError> {
    if !same_origin(headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    let Some(Access::Device { .. }) = access(st, headers, id)? else {
        return Ok(not_paired());
    };
    let bad = || {
        Ok(json_error(
            StatusCode::BAD_REQUEST,
            &format!("send {{\"person\", \"{param}\", \"pin\"}} as JSON"),
        ))
    };
    let Ok(mut body) = serde_json::from_slice::<WallBody>(body) else {
        return bad();
    };
    let value = match param {
        "reward" => id_param(body.reward.take()).filter(|_| body.request.is_none()),
        _ => id_param(body.request.take()).filter(|_| body.reward.is_none()),
    };
    let Some(value) = value else {
        return bad();
    };
    let p = match person_pin(st, id, &body.person, body.pin, PinFor::Ask).await? {
        Ok(p) => p,
        Err(answer) => return Ok(answer),
    };
    let mut params = serde_json::Map::new();
    params.insert(param.into(), value);
    let reg = st.registry()?;
    let o = intent::request_at_wall(
        &st.store,
        &reg,
        st.executor.as_ref(),
        id,
        &p.id,
        intent,
        params,
    )?;
    Ok(match o {
        Outcome::Executed { result } => {
            let mut v = serde_json::json!({ "status": "executed" });
            if let (Some(o), serde_json::Value::Object(r)) = (v.as_object_mut(), result) {
                o.extend(r);
            }
            Json(v).into_response()
        }
        Outcome::Denied { reason } => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "status": "denied", "reason": reason })),
        )
            .into_response(),
        // Neither is proposed (an ask is everyday, and always so); a failure is a bad request.
        Outcome::Failed { error } => json_error(StatusCode::BAD_REQUEST, &error),
        Outcome::Proposed { .. } => json_error(StatusCode::CONFLICT, "it was only proposed"),
    })
}

/// POST /api/v0/displays/{id}/rewards/ask, `{person, reward, pin}`: a person asks for a reward,
/// with their PIN every time (ADR 0005: an unlock left open mustn't let a sibling ask in their
/// name). See [`at_the_wall`] for the answers.
async fn reward_ask(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    at_the_wall(&st, &headers, &id, &body, intent::REWARDS_REQUEST, "reward").await
}

/// POST /api/v0/displays/{id}/rewards/withdraw, `{person, request, pin}`: a person withdraws
/// their own waiting request, with their PIN; anyone else's is refused (`not_waiting`). See
/// [`at_the_wall`] for the answers.
async fn reward_withdraw(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    at_the_wall(
        &st,
        &headers,
        &id,
        &body,
        intent::REWARDS_WITHDRAW,
        "request",
    )
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideBody {
    /// `yes` or `no`.
    answer: String,
    pin: String,
}

/// POST /api/v0/displays/{id}/rewards/requests/{request}/decide, `{answer, pin}`: an adult's yes
/// or no at the panel (ADR 0005), with the **display's** PIN typed for it, checked as a
/// proposal's confirmation is ([`display_pin_typed`], the same per-display count). A person's own
/// PIN never decides, an adult's included, and a screen merely unlocked doesn't either. Locked or
/// not, the PIN is the check. Recorded as `display:<id>`. Answers:
///
/// - 200 `{status: "spent" | "declined", request, posting}`;
/// - 400 for a body that isn't `{answer: "yes" | "no", pin}`;
/// - 403 for a wrong PIN (`display.confirm_refused`, ids only);
/// - 404 for a request there isn't; 409 for one no longer waiting (both before any PIN counts,
///   so a stale screen doesn't spend the display's tries), or a display with no PIN ("decide it
///   in Settings");
/// - 409 `{status: "denied", reason}` when the store refuses it (a yes that no longer fits): the
///   words for the screen, and `intent.denied` of `rewards.decide` with only the code and the
///   request's id in the log;
/// - 429 while the display's count is locked out.
async fn reward_decide(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((id, request)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    let Some(Access::Device { .. }) = access(&st, &headers, &id)? else {
        return Ok(not_paired());
    };
    let (yes, pin) = match serde_json::from_slice::<DecideBody>(&body) {
        Ok(b) if b.answer == "yes" || b.answer == "no" => (b.answer == "yes", b.pin),
        _ => {
            return Ok(json_error(
                StatusCode::BAD_REQUEST,
                "send {\"answer\": \"yes\" or \"no\", \"pin\"} as JSON",
            ));
        }
    };
    let Some(phc) = st.store.display_pin(&id)? else {
        return Ok(json_error(
            StatusCode::CONFLICT,
            "this display has no PIN: decide it in Settings",
        ));
    };
    let Some(q) = request
        .parse::<i64>()
        .ok()
        .map(|r| st.store.reward_request(r))
        .transpose()?
        .flatten()
    else {
        return Ok(json_error(StatusCode::NOT_FOUND, "no such request"));
    };
    if q.state != crate::store::rewards::RequestState::Waiting {
        return Ok(json_error(
            StatusCode::CONFLICT,
            "That request isn't waiting any more.",
        ));
    }
    match display_pin_typed(&st, &id, pin, phc).await {
        Ok(true) => {}
        Ok(false) => {
            tracing::warn!("display {id}: a wrong PIN for a reward");
            st.store.log(
                &format!("display:{id}"),
                "display.confirm_refused",
                intent::REWARDS_DECIDE,
                &serde_json::json!({ "request": q.id }),
            )?;
            return Ok(json_error(StatusCode::FORBIDDEN, "wrong PIN"));
        }
        Err(answer) => return Ok(answer),
    }
    let by = format!("display:{id}");
    match st.store.decide_request(q.id, yes, &by) {
        Ok(r) => Ok(Json(serde_json::json!({
            "status": r.state,
            "request": r.id,
            "posting": r.posting,
        }))
        .into_response()),
        Err(StoreError::Refused(x)) => {
            intent::log_refusal(
                &st.store,
                &by,
                intent::REWARDS_DECIDE,
                None,
                &x,
                serde_json::json!({ "request": q.id }),
            )?;
            Ok((
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "status": "denied", "reason": x.message })),
            )
                .into_response())
        }
        Err(StoreError::Invalid(m)) => Ok(json_error(StatusCode::BAD_REQUEST, &m)),
        Err(e) => Err(e.into()),
    }
}

/// How long a display may undo a chore it ticked off, or an event it added, itself, in seconds.
pub const UNDO_SECS: i64 = 10;

/// Events displays added themselves, by the token each one's Undo carries, for UNDO_SECS. Kept
/// in memory only: an undo is a few seconds' second thought, not a record. The event's uid isn't
/// known when the add answers; by the time someone taps Undo, the calendar's data has it.
#[derive(Default)]
pub struct RecentAdds(std::sync::Mutex<std::collections::HashMap<String, RecentAdd>>);

#[derive(Clone)]
struct RecentAdd {
    display: String,
    calendar: String,
    title: String,
    start: String,
    at: std::time::Instant,
}

impl RecentAdds {
    fn prune(m: &mut std::collections::HashMap<String, RecentAdd>) {
        m.retain(|_, r| r.at.elapsed().as_secs() <= UNDO_SECS as u64);
    }

    fn add(&self, r: RecentAdd) -> String {
        let token = crate::settings::new_token()[..24].to_string();
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Self::prune(&mut m);
        m.insert(token.clone(), r);
        token
    }

    /// The add `token` names, if `display` made it within UNDO_SECS.
    fn get(&self, token: &str, display: &str) -> Option<RecentAdd> {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Self::prune(&mut m);
        m.get(token).filter(|r| r.display == display).cloned()
    }

    fn forget(&self, token: &str) {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(token);
    }
}

/// Whether calendar event `e` is the one added as `r`: the same calendar, title and start (a day
/// as written; a time as the same moment, read in the household's zone when it has no offset).
fn is_added(r: &RecentAdd, e: &crate::capability::model::Event, tz: &jiff::tz::TimeZone) -> bool {
    let moment = |s: &str| {
        s.parse::<jiff::Timestamp>().ok().or_else(|| {
            s.parse::<jiff::civil::DateTime>()
                .ok()
                .and_then(|dt| dt.to_zoned(tz.clone()).ok())
                .map(|z| z.timestamp())
        })
    };
    let same_start = if r.start.len() == 10 {
        e.start == r.start
    } else {
        moment(&r.start).is_some_and(|a| moment(&e.start) == Some(a))
    };
    e.calendar == r.calendar && e.title.trim() == r.title.trim() && same_start
}

/// How long a display's add waits for the event to show on its calendar.
const ADDED_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// After a display added an event: wait (at most [`ADDED_WAIT`]) until the calendar it went to
/// shows it, when that calendar's data comes from the integrations host's cache (a component that
/// holds a connection, which is what takes new events: Home Assistant reads the calendar again,
/// or its subscription brings the change). Every card reads a binding's data from that one cache,
/// so the screen's next read shows the event on whichever card reads that calendar. A provider
/// read on each render needs no wait. `named`: the calendar the add named (a dinner calendar),
/// else the one picked for new events.
async fn wait_for_added(
    st: &AppState,
    reg: &crate::pack::Registry,
    display: &str,
    named: Option<&str>,
    title: &str,
    start: &str,
) -> Result<(), StoreError> {
    let picked = st.store.event_calendar()?;
    let target = match named {
        Some(n) if picked.as_ref().is_none_or(|(_, c)| c != n) => {
            crate::intent::dinner_calendars(&st.store, display)?
                .into_iter()
                .find(|(_, c)| c == n)
        }
        _ => picked,
    };
    let Some((bid, calendar)) = target else {
        return Ok(());
    };
    let Some(b) = st.store.binding(&bid)? else {
        return Ok(());
    };
    if !crate::web::is_live(reg, &b) {
        return Ok(());
    }
    let tz = crate::zone::household(&st.store)?.tz;
    let added = RecentAdd {
        display: display.to_string(),
        calendar,
        title: title.to_string(),
        start: start.to_string(),
        at: std::time::Instant::now(),
    };
    let until = std::time::Instant::now() + ADDED_WAIT;
    loop {
        if st
            .executor
            .calendar_events(reg, &b)
            .iter()
            .any(|e| is_added(&added, e, &tz))
            || std::time::Instant::now() >= until
        {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[derive(Deserialize)]
struct IntentBody {
    intent: String,
    #[serde(default)]
    binding: Option<String>,
    #[serde(default)]
    params: serde_json::Map<String, serde_json::Value>,
}

/// The most proposals one display may have waiting for an adult (D59): an 11th is refused.
pub const MAX_WAITING_HERE: i64 = 10;
/// What a tap is told when its display has that many waiting.
pub const TOO_MANY_WAITING: &str = "too many changes are waiting for an adult on this display: confirm or decline some in Settings first";

/// An action from a paired screen, as the display (D32). Refused outright while the display is in
/// safe mode and locked (D37), and for a binding the display's audience may not see.
async fn display_intent(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(mut body): Json<IntentBody>,
) -> Result<Response, AppError> {
    // A card names its binding from its data ("{{ source.binding }}"): empty when nothing is bound
    // (Den Dash's own timers), which is the same as naming none.
    body.binding = body.binding.filter(|b| !b.is_empty());
    if !same_origin(&headers) {
        return Ok(json_error(
            StatusCode::FORBIDDEN,
            "cross-site request refused",
        ));
    }
    // Who may ask comes first, so a stranger learns nothing about which displays exist.
    let Some(acc @ Access::Device { .. }) = access(&st, &headers, &id)? else {
        return Ok(not_paired());
    };
    let Some(d) = st.store.display(&id)? else {
        return Ok(json_error(StatusCode::NOT_FOUND, "no such display"));
    };
    // Unlocked as a person with their own PIN (D49): the display first, held to that person's
    // grants as well, and logged as them. Every check below is the display's, unchanged.
    let as_person = match &acc {
        Access::Device {
            unlocked_as: Some(p),
            ..
        } => match person_at(&st, &id, p)? {
            Some(p) => Some(p),
            // access() already ended such an unlock; should one still slip through, refuse
            // rather than act as the display.
            None => {
                return Ok(json_error(
                    StatusCode::FORBIDDEN,
                    "this screen is locked: unlock it again",
                ));
            }
        },
        Access::Device { .. } | Access::Admin => None,
    };
    let actor = match as_person {
        Some(p) => Actor::AtDisplay {
            display: id.clone(),
            person: p.id,
        },
        None => Actor::Display(id.clone()),
    };
    let deny = |reason: &str| -> Result<Response, AppError> {
        let mut detail = serde_json::json!({ "reason": reason });
        if let Some(at) = actor.at_display_detail()
            && let (Some(o), Some(a)) = (detail.as_object_mut(), at.as_object())
        {
            o.extend(a.clone());
        }
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            &body.intent.chars().take(100).collect::<String>(),
            &detail,
        )?;
        Ok((
            StatusCode::FORBIDDEN,
            Json(Outcome::Denied {
                reason: reason.into(),
            }),
        )
            .into_response())
    };
    // Safe mode (D37) and what a locked screen may do (D59). A display that lets everyday taps
    // work acts as itself while locked (never as a person: nobody unlocked it), and a sensitive tap
    // becomes a proposal this screen may confirm with the PIN (below). Otherwise nothing until the
    // PIN: the answer says so (`unlock`), and the screen opens its pad and taps again once unlocked.
    let own_pin =
        crate::notes::needs_unlock(&body.intent) || crate::practice::is_intent(&body.intent);
    if acc.locked(&d) && (d.while_locked == crate::fixture::WhileLocked::Pin || own_pin) {
        let reason = "this display is in safe mode: unlock it with its PIN first";
        st.store.log(
            &actor.log_name(),
            "intent.denied",
            &body.intent.chars().take(100).collect::<String>(),
            &serde_json::json!({ "reason": reason }),
        )?;
        let mut v = serde_json::to_value(Outcome::Denied {
            reason: reason.into(),
        })
        .map_err(|e| AppError(e.into()))?;
        v["unlock"] = true.into();
        return Ok((StatusCode::FORBIDDEN, Json(v)).into_response());
    }
    // The Undo of an event this display just added: found on the calendar by what was added, and
    // removed at once (crate::intent::undo_added_event).
    if body.intent == crate::intent::REMOVE_EVENT
        && let Some(token) = body.params.get("added").and_then(|v| v.as_str())
    {
        let Some(added) = st.recent_adds.get(token, &id) else {
            return deny("too late to undo that here: remove it in the calendar");
        };
        let Some((bid, _)) = st.store.event_calendar()? else {
            return deny(crate::intent::NO_EVENT_CALENDAR);
        };
        let Some(b) = st.store.binding(&bid)? else {
            return deny(crate::intent::NO_EVENT_CALENDAR);
        };
        if !crate::web::audience_may_see(&st.store, &d, &b)? {
            return deny("that is not shown on this display");
        }
        let reg = st.registry()?;
        let tz = crate::zone::household(&st.store)?.tz;
        let found = st
            .executor
            .calendar_events(&reg, &b)
            .into_iter()
            .find(|e| is_added(&added, e, &tz));
        let Some(e) = found else {
            return deny("that event isn't on the calendar yet: try again in a moment");
        };
        let o = crate::intent::undo_added_event(&st.store, &reg, st.executor.as_ref(), &id, &e.id)?;
        let status = match &o {
            Outcome::Executed { .. } => {
                st.recent_adds.forget(token);
                StatusCode::OK
            }
            Outcome::Proposed { .. } => StatusCode::ACCEPTED,
            Outcome::Failed { .. } => StatusCode::BAD_GATEWAY,
            Outcome::Denied { .. } => StatusCode::FORBIDDEN,
        };
        return Ok((status, Json(o)).into_response());
    }
    // One of Den Dash's own chores (crate::chores): it acts on no binding, whichever the card
    // named, and has no audience of its own (like Den Dash's timers).
    let own_chore = crate::chores::runs_here(&body.intent, &body.params);
    // The binding it would act on: the one named, or the capability's default.
    let target = match body.binding.as_deref() {
        _ if own_chore => None,
        Some(b) => st.store.binding(b)?,
        None => match intent::find(&body.intent).and_then(|i| i.capability) {
            Some(cap) => st.store.default_binding(cap)?,
            None => None,
        },
    };
    if let Some(b) = &target
        && !crate::web::audience_may_see(&st.store, &d, b)?
    {
        return deny("that is not shown on this display");
    }
    let reg = st.registry()?;
    // The chore a tick or its undo is about: its list and item, on the binding it acts on (none
    // for one of Den Dash's own chores).
    let chore = match (&target, body.params.get("list"), body.params.get("item")) {
        (b, Some(serde_json::Value::String(l)), Some(serde_json::Value::String(i)))
            if b.is_some() || own_chore =>
        {
            Some((b.clone(), l.clone(), i.clone()))
        }
        _ => None,
    };
    // The task as its binding (or Den Dash, for its own chores) has it now.
    let task_now = |b: &Option<crate::capability::Binding>, l: &str, i: &str| match b {
        Some(b) => crate::ledger::task(&reg, &st.integrations, b, l, i),
        None => crate::chores::task(&st.store, l, i),
    };
    // A display acts only for the people its audience lets act there (D37): a chore assigned to
    // someone whose role may not act on this display is not this display's to tick off.
    if body.intent == "tasks.complete_item"
        && crate::intent::allowed(&st.store, &actor, &body.intent)?
        && let Some((b, list, item)) = &chore
        && let Some(assignee) = task_now(b, list, item)["assignee"].as_str()
        && let Some(p) = st.store.person(assignee)?
        && !d.audience.act.iter().any(|r| r.as_str() == p.role)
    {
        return deny("that chore is for someone who doesn't act on this display");
    }
    // Undo is this display's own, and short: only a chore this display ticked off in the last
    // UNDO_SECS. After that, reopening it is an adult's job, where the list lives.
    let undoing = match (body.intent.as_str(), &chore) {
        ("tasks.reopen_item", Some((b, l, i))) => {
            match st.store.recent_completion(
                &actor.log_name(),
                b.as_ref().map(|b| b.id.as_str()),
                l,
                i,
                UNDO_SECS,
            )? {
                Some(seq) => Some(seq),
                None => return deny("too late to undo that here: ask an adult"),
            }
        }
        ("tasks.reopen_item", None) => return deny("nothing to undo"),
        _ => None,
    };
    let label = match (body.intent.as_str(), &chore) {
        ("tasks.complete_item", Some((b, l, i))) => {
            task_now(b, l, i)["text"].as_str().map(str::to_string)
        }
        _ => None,
    };
    let intent_name = body.intent.clone();
    let binding_id = target.as_ref().map(|b| b.id.clone());
    // What an event added here was, for its Undo.
    let text = |k: &str| {
        body.params
            .get(k)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let added = (body.intent == crate::intent::ADD_EVENT)
        .then(|| text("title").zip(text("start")))
        .flatten();
    // A tap needing an adult makes a proposal with no PIN on an everyday board (D59): at most
    // MAX_WAITING_HERE wait for an adult per display, so a passer-by can't fill Settings with them.
    if let Some(i) = intent::find(&body.intent)
        && intent::is_sensitive(&st.store, &i)?
        && st.store.waiting_proposals_on(&id)? >= MAX_WAITING_HERE
    {
        return deny(TOO_MANY_WAITING);
    }
    // Asked on this display: a sensitive tap's proposal is this display's, and may be confirmed
    // here with its PIN (the 2026-12-07 path, D59), or by an adult in Settings.
    let named_calendar = text("calendar");
    let named_note = text("sketch").or_else(|| text("note"));
    let reviewed = text("deck").zip(text("item"));
    let o = intent::request_on(
        &st.store,
        &reg,
        st.executor.as_ref(),
        Request {
            actor: &actor,
            intent: &body.intent,
            binding: body.binding.as_deref(),
            params: body.params,
        },
        Some(&id),
    )?;
    let status = match &o {
        Outcome::Executed { .. } => StatusCode::OK,
        Outcome::Proposed { .. } => StatusCode::ACCEPTED,
        Outcome::Failed { .. } => StatusCode::BAD_GATEWAY,
        Outcome::Denied { .. } => StatusCode::FORBIDDEN,
    };
    let mut answer = serde_json::to_value(&o).map_err(|e| AppError(e.into()))?;
    // Waiting for an adult, and this display's: what the screen shows to confirm it with the PIN,
    // in Den Dash's own words, and the digest that binds the confirmation to exactly this proposal.
    if let Outcome::Proposed { id: pid, .. } = &o
        && st.store.proposal_display(pid)?.as_deref() == Some(id.as_str())
        && let Some(p) = st
            .store
            .waiting_proposals()?
            .into_iter()
            .find(|p| &p.id == pid)
    {
        answer["confirm"] = serde_json::json!({
            "id": p.id,
            "words": intent::proposal_words(&st.store, &p)?,
            "digest": intent::proposal_digest(&p),
            "expires_at": p.expires_at,
            "pin": st.store.display_pin(&id)?.is_some(),
        });
    }
    if let Outcome::Executed { .. } = &o {
        // Undone: the coins the tick proposed are withdrawn while they still wait for an adult.
        if let Some(seq) = undoing {
            // Withdrawn by the screen's own second thought: the display's, as the report shows
            // it, whoever it was unlocked as.
            answer["withdrawn"] = st
                .store
                .undo_completion(seq, &format!("display:{id}"))?
                .into();
        }
        // A sketch cleared or a note dismissed: the screen offers to put it back.
        let (put_back, what) = match intent_name.as_str() {
            crate::notes::CLEAR => (Some((crate::notes::UNDO_CLEAR, "sketch")), "sketch cleared"),
            crate::notes::DISMISS => (Some((crate::notes::UNDISMISS, "note")), "note dismissed"),
            _ => (None, ""),
        };
        if let Some((undo, param)) = put_back {
            answer["undo"] = serde_json::json!({
                "intent": undo,
                "params": { param: named_note },
                "label": what,
                "seconds": crate::store::notes::UNDO_SECS,
            });
        }
        if intent_name == crate::practice::REVIEW
            && let Some((deck, item)) = reviewed
        {
            answer["undo"] = serde_json::json!({
                "intent": crate::practice::UNDO,
                "params": { "deck": deck, "item": item },
                "label": "answer noted",
                "seconds": crate::store::practice::UNDO_SECS,
            });
        }
        // An event added here: once its calendar shows it, so the screen's next read of its
        // cards (right after this answer) has it.
        if let Some((title, start)) = &added {
            wait_for_added(&st, &reg, &id, named_calendar.as_deref(), title, start).await?;
        }
        // An event added here: the screen offers to take it back for a short while.
        if let Some((title, start)) = added
            && let Some((_, calendar)) = st.store.event_calendar()?
        {
            let token = st.recent_adds.add(RecentAdd {
                display: id.clone(),
                calendar,
                title: title.clone(),
                start,
                at: std::time::Instant::now(),
            });
            answer["undo"] = serde_json::json!({
                "intent": crate::intent::REMOVE_EVENT,
                "params": { "added": token },
                "label": title,
                "seconds": UNDO_SECS,
            });
        }
        // Ticked off: the screen offers to undo it for a short while.
        if intent_name == "tasks.complete_item"
            && let Some((_, l, i)) = &chore
        {
            answer["undo"] = serde_json::json!({
                "intent": "tasks.reopen_item",
                "binding": binding_id,
                "params": { "list": l, "item": i },
                "label": label,
                "seconds": UNDO_SECS,
            });
        }
    }
    Ok((status, Json(answer)).into_response())
}

// --- scene rules (D34) -------------------------------------------------------------------------

/// What a screen reports when it asks which rule holds: its scene, how long since it was last
/// touched, and its local time. A screen decides only what it shows itself, so its word is taken.
#[derive(Deserialize)]
struct RuleQuery {
    scene: String,
    #[serde(default)]
    idle: u64,
    #[serde(default)]
    hour: u8,
    #[serde(default)]
    minute: u8,
    #[serde(default)]
    weekday: u8,
}

/// How long all of a display's rules together may take to evaluate.
const RULES_BUDGET: Duration = Duration::from_millis(50);

/// Parsed rule expressions, by source: a screen asks every few seconds.
static PARSED: std::sync::LazyLock<Mutex<HashMap<String, crate::expr::Expr>>> =
    std::sync::LazyLock::new(Default::default);

fn parsed(source: &str) -> Result<crate::expr::Expr, String> {
    let mut cache = PARSED.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(e) = cache.get(source) {
        return Ok(e.clone());
    }
    let e = crate::expr::Expr::parse(source, crate::fixture::RULE_VARIABLES)?;
    if cache.len() >= 256 {
        cache.clear();
    }
    cache.insert(source.to_string(), e.clone());
    Ok(e)
}

/// Which of a display's rules hold now, and the first that would move the screen elsewhere:
/// `{ "holds": [bool, ...], "show": { "rule", "scene", "back" } | null }`. The screen goes back by
/// itself: on a touch, or, for `back = "clear"`, once its rule no longer holds.
async fn rules(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<RuleQuery>,
) -> Result<Response, AppError> {
    if access(&st, &headers, &id)?.is_none() {
        return Ok(not_paired());
    }
    let rules: Vec<crate::fixture::SceneRule> = match st.store.display_rules(&id)? {
        Some(v) => serde_json::from_value(v).map_err(|e| AppError(e.into()))?,
        None => return Ok(json_error(StatusCode::NOT_FOUND, "no such display")),
    };
    if q.hour > 23 || q.minute > 59 || q.weekday > 6 {
        return Ok(json_error(
            StatusCode::BAD_REQUEST,
            "hour, minute or weekday out of range",
        ));
    }
    let (sprint, left) = crate::sprint::for_rules(&st.store)?;
    let vars = crate::expr::Vars::from_object(&serde_json::json!({
        "idle_seconds": q.idle,
        "scene": q.scene,
        "hour": q.hour,
        "minute": q.minute,
        "weekday": q.weekday,
        "sprint": sprint,
        "sprint_seconds_left": left,
    }));
    let deadline = crate::expr::Deadline::after(RULES_BUDGET);
    let mut holds = Vec::with_capacity(rules.len());
    let mut show = serde_json::Value::Null;
    let mut first = true;
    for (i, r) in rules.iter().enumerate() {
        // A rule that can't be read or evaluated never holds, so a screen never jumps on an error.
        let h = parsed(&r.when).is_ok_and(|e| e.matches(&vars, deadline).unwrap_or(false));
        // The first that holds decides. If its scene shows already (chosen by hand), the screen stays:
        // a later rule, the idle picture show, doesn't take it off a sprint or the night clock.
        if h && first {
            first = false;
            if r.show != q.scene {
                show = serde_json::json!({ "rule": i, "scene": r.show, "back": r.back });
            }
        }
        holds.push(h);
    }
    Ok(Json(serde_json::json!({ "holds": holds, "show": show })).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ua(s: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::USER_AGENT, s.parse().unwrap());
        h
    }

    #[test]
    fn a_screen_is_told_by_a_few_fixed_words_never_its_user_agent() {
        let pi = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chromium/120.0 Chrome/120.0 Safari/537.36";
        assert_eq!(
            screen_kind(&ua(pi)).as_deref(),
            Some("Chromium on Linux (ARM)")
        );
        let android = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Mobile Safari/537.36";
        assert_eq!(
            screen_kind(&ua(android)).as_deref(),
            Some("Chrome on Android")
        );
        let ipad = "Mozilla/5.0 (iPad; CPU OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/604.1";
        assert_eq!(screen_kind(&ua(ipad)).as_deref(), Some("Safari on iPad"));
        let fx = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0";
        assert_eq!(screen_kind(&ua(fx)).as_deref(), Some("Firefox on Windows"));
        // Whatever it says, only those words come back.
        assert_eq!(screen_kind(&ua("<script>x</script>")), None);
        assert_eq!(screen_kind(&HeaderMap::new()), None);
    }

    #[test]
    fn a_screen_not_seen_for_a_week_stands_out() {
        let now = crate::store::now_unix();
        let screens = [
            crate::store::Screen {
                id: 1,
                paired_at: now - 3 * 86400,
                last_seen: Some(now - 60),
                kind: Some("Chromium on Linux (ARM)".into()),
            },
            crate::store::Screen {
                id: 2,
                paired_at: now - 9 * 86400,
                last_seen: Some(now - 8 * 86400),
                kind: Some("Safari on iPhone".into()),
            },
            crate::store::Screen {
                id: 3,
                paired_at: now - 20 * 86400,
                last_seen: None,
                kind: None,
            },
        ];
        let html = screens_html("hall", &screens, &jiff::tz::TimeZone::UTC);
        let eight = jiff::Timestamp::from_second(now - 8 * 86400)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::UTC)
            .date()
            .strftime("%a %-d %b")
            .to_string();
        assert!(
            html.contains("Chromium on Linux (ARM) · paired 3 days ago · last seen just now"),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                "<span class=\"error\">not seen since {eight}</span>"
            )),
            "{html}"
        );
        assert!(html.contains("A screen · paired 20 days ago · <span class=\"error\">not seen since this was recorded</span>"), "{html}");
        assert!(
            html.contains("/settings/displays/hall/screens/2/forget"),
            "{html}"
        );
        assert_eq!(screens_html("hall", &[], &jiff::tz::TimeZone::UTC), "");
        // Six days is still just "last seen".
        let six = [crate::store::Screen {
            id: 4,
            paired_at: now - 9 * 86400,
            last_seen: Some(now - 6 * 86400),
            kind: None,
        }];
        let html = screens_html("hall", &six, &jiff::tz::TimeZone::UTC);
        assert!(
            html.contains("last seen 6 days ago") && !html.contains("error"),
            "{html}"
        );
    }

    #[test]
    fn a_screen_like_one_paired_before_is_told_why_and_nothing_more() {
        let tz = crate::zone::lookup("Asia/Tokyo").unwrap();
        // 23:30 UTC on Tuesday 15 December is Wednesday the 16th in Tokyo.
        let now = "2026-12-15T23:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        let screen = |id, seen: Option<i64>, kind: Option<&str>| crate::store::Screen {
            id,
            paired_at: now - 30 * 86400,
            last_seen: seen,
            kind: kind.map(str::to_string),
        };
        let pi = "Chromium on Linux (ARM)";
        let screens = [
            screen(1, Some(now - 600), Some("Safari on iPad")),
            screen(2, Some(now - 3 * 86400), Some(pi)),
            screen(3, Some(now - 9 * 86400), Some(pi)),
        ];
        // The most recent of its kind, by day in the household's zone.
        assert_eq!(
            earlier_screen_note(Some(pi), &screens, now, &tz).as_deref(),
            Some(
                "This display had a paired screen like this one, last seen Sun 13 Dec. If this \
                 screen lost its pairing, an adult can remove the old one on Settings → Displays."
            )
        );
        let ipad = earlier_screen_note(Some("Safari on iPad"), &screens, now, &tz).unwrap();
        assert!(ipad.contains("last seen today."), "{ipad}");
        let y = [screen(4, Some(now - 86400), Some(pi))];
        assert!(
            earlier_screen_note(Some(pi), &y, now, &tz)
                .unwrap()
                .contains("last seen yesterday.")
        );
        // Nothing for another kind, an unknown kind, or a screen never seen.
        assert_eq!(
            earlier_screen_note(Some("Firefox on Windows"), &screens, now, &tz),
            None
        );
        assert_eq!(earlier_screen_note(None, &screens, now, &tz), None);
        assert_eq!(
            earlier_screen_note(Some(pi), &[screen(5, None, Some(pi))], now, &tz),
            None
        );
    }

    fn wrong(l: &Limiter, key: &str, p: Policy) {
        drop(l.begin(key, p).unwrap());
    }

    #[test]
    fn five_wrong_pins_lock_a_key_out_and_others_are_untouched() {
        let l = Limiter::default();
        for _ in 0..5 {
            wrong(&l, "pin:hall", PIN_POLICY);
        }
        match l.begin("pin:hall", PIN_POLICY) {
            Err(Busy::Locked(secs)) => assert!((290..=300).contains(&secs), "{secs}"),
            other => panic!("{:?}", other.map(|_| ())),
        }
        assert!(l.begin("pin:kitchen", PIN_POLICY).is_ok());
    }

    #[test]
    fn one_try_at_a_time_and_it_counts_before_the_check() {
        let l = Limiter::default();
        let first = l.begin("pin:hall", PIN_POLICY).unwrap();
        // A second try while the first is being checked is refused, not queued.
        assert_eq!(l.begin("pin:hall", PIN_POLICY).err(), Some(Busy::InFlight));
        first.succeeded();
        assert!(l.begin("pin:hall", PIN_POLICY).is_ok());
    }

    #[test]
    fn a_right_answer_resets_the_count() {
        let l = Limiter::default();
        for _ in 0..4 {
            wrong(&l, "pin:hall", PIN_POLICY);
        }
        l.begin("pin:hall", PIN_POLICY).unwrap().succeeded();
        for _ in 0..4 {
            wrong(&l, "pin:hall", PIN_POLICY);
        }
        assert!(l.begin("pin:hall", PIN_POLICY).is_ok());
    }

    #[test]
    fn wrong_pairing_codes_lock_briefly_and_never_longer() {
        let l = Limiter::default();
        for _ in 0..PAIR_POLICY.max_failures {
            wrong(&l, "pair:hall", PAIR_POLICY);
        }
        match l.begin("pair:hall", PAIR_POLICY) {
            Err(Busy::Locked(secs)) => assert!(secs <= 60, "{secs}"),
            other => panic!("{:?}", other.map(|_| ())),
        }
    }

    /// Two wrong answers lock out for 100 ms, doubling; forgotten after 300 ms of quiet.
    const FORGETFUL: Policy = Policy {
        max_failures: 2,
        window: Duration::from_secs(60),
        first_lockout: Duration::from_millis(100),
        max_lockout: Duration::from_secs(5),
        forgets_after: Some(Duration::from_millis(300)),
    };

    fn lockouts(l: &Limiter, key: &str) -> u32 {
        l.lock().get(key).map_or(0, |w| w.lockouts)
    }

    /// Two wrong answers, once the key isn't locked.
    fn lock_out(l: &Limiter, key: &str, p: Policy) {
        while l.locked_for(key).is_some() {
            std::thread::sleep(Duration::from_millis(10));
        }
        wrong(l, key, p);
        wrong(l, key, p);
    }

    #[test]
    fn a_right_answer_forgets_the_lockout_history_when_the_policy_says_so() {
        let l = Limiter::default();
        lock_out(&l, "k", FORGETFUL);
        lock_out(&l, "k", FORGETFUL);
        assert_eq!(lockouts(&l, "k"), 2);
        std::thread::sleep(Duration::from_millis(250));
        l.begin("k", FORGETFUL).unwrap().succeeded();
        assert_eq!(lockouts(&l, "k"), 0, "the next lock-out is the first again");

        // Without the option (the PIN and pairing policies), the history stays.
        let keep = Policy {
            forgets_after: None,
            ..FORGETFUL
        };
        lock_out(&l, "p", keep);
        std::thread::sleep(Duration::from_millis(150));
        l.begin("p", keep).unwrap().succeeded();
        assert_eq!(lockouts(&l, "p"), 1);
    }

    #[test]
    fn the_lockout_history_decays_after_a_quiet_spell_counted_from_the_end_of_the_lockout() {
        let l = Limiter::default();
        lock_out(&l, "k", FORGETFUL);
        lock_out(&l, "k", FORGETFUL); // locked for 200 ms
        assert_eq!(lockouts(&l, "k"), 2);
        // Just after the lock-out ends, less than 300 ms of quiet: still remembered, so the next
        // lock-out doubles again.
        lock_out(&l, "k", FORGETFUL);
        assert_eq!(lockouts(&l, "k"), 3);
        assert!(l.locked_for("k").is_some());
        // 400 ms lock-out, then 300 ms quiet after it: forgotten, the next is the first again.
        std::thread::sleep(Duration::from_millis(400 + 350));
        wrong(&l, "k", FORGETFUL);
        assert_eq!(lockouts(&l, "k"), 0);
        wrong(&l, "k", FORGETFUL);
        assert_eq!(lockouts(&l, "k"), 1);
        let w = l.lock().get("k").and_then(|w| w.locked_until).unwrap();
        assert!(
            w <= Instant::now() + FORGETFUL.first_lockout,
            "a first-length lock-out"
        );

        // A pause never grows past the maximum, however long it keeps being triggered.
        let many = Policy {
            max_lockout: Duration::from_millis(150),
            forgets_after: Some(Duration::from_secs(60)),
            ..FORGETFUL
        };
        for _ in 0..5 {
            lock_out(&l, "m", many);
            let until = l.lock().get("m").and_then(|w| w.locked_until).unwrap();
            assert!(until <= Instant::now() + many.max_lockout);
        }
    }

    #[test]
    fn pins_are_hashed_with_a_salt_and_verify() {
        let a = hash_pin("2468").unwrap();
        let b = hash_pin("2468").unwrap();
        assert!(a.starts_with("$argon2id$") && !a.contains("2468"));
        assert_ne!(a, b, "salted");
        assert!(verify_pin("2468", &a));
        assert!(!verify_pin("2469", &a));
        assert!(!verify_pin("2468", "not a hash"));
        assert!(pin_ok("0000") && pin_ok("123456789012"));
        assert!(!pin_ok("123") && !pin_ok("12a4") && !pin_ok("1234567890123"));
    }
}

#[cfg(test)]
mod dropped_codes_tests {
    use super::DroppedCodes;

    #[test]
    fn a_dropped_code_is_recognised_briefly_and_by_its_code_only() {
        let d = DroppedCodes::default();
        d.add("ABCDE-FGHIJ", 1_000);
        // Entered in any case and with any separators, as a code is.
        assert!(d.contains("abcde fghij", 1_000 + 60));
        assert!(!d.contains("ABCDE-FGHIK", 1_000 + 60));
        // Forgotten after ten minutes.
        assert!(d.contains("ABCDEFGHIJ", 1_000 + 599));
        assert!(!d.contains("ABCDEFGHIJ", 1_000 + 600));
    }

    #[test]
    fn it_keeps_at_most_64_codes() {
        let d = DroppedCodes::default();
        for i in 0..70 {
            d.add(&format!("CODE{i:06}"), 1_000);
        }
        assert!(!d.contains("CODE000000", 1_000));
        assert!(d.contains("CODE000069", 1_000));
    }
}
