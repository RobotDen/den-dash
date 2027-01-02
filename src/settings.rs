//! The settings pages, where an admin binds capabilities to providers (D14), and the admin sign-in
//! they sit behind.
//!
//! People, roles and grants arrive with intents (milestone 1 step 2), and pairing and PINs with
//! displays (step 10). Until then, settings are reached with a one-time code that only someone on
//! the machine can get: `den-dash admin code` prints one, valid for 15 minutes. Entering it starts
//! an admin session (a random token in an `HttpOnly`, `SameSite=Strict` cookie, stored hashed, 12
//! hours). Every change is a form `POST` that needs the session and a same-origin request, and is
//! written to the event log. Secret settings (tokens) are stored but never shown again.

use crate::capability::{Binding, Capability};
use crate::fixture::Role;
use crate::pack::{Integration, Registry, SettingKind};
use crate::store::StoreError;
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

/// How long a one-time admin code lasts.
pub const CODE_TTL_SECS: i64 = 15 * 60;

/// Codes typed on /admin. Anyone who can reach the page can try one, and behind a reverse proxy
/// every request comes from the proxy, so there is one count for all of them, not one per address:
/// 5 wrong codes in 10 minutes stop the sign-in for a minute, doubling with each lock-out after,
/// up to 15 minutes (a code's own lifetime). It always ends: a right code works again after it, and
/// restarting Den Dash (which keeps this in memory) clears it at once. The doubling is forgotten
/// after a right code, or after 15 minutes with no wrong code and no lock-out in force, so the next
/// lock-out is a minute again. A code is 256 random bits (64 hex characters), so this is not what
/// keeps it from being guessed; it keeps a flood of tries off the page and out of the log.
pub const ADMIN_POLICY: crate::display_web::Policy = crate::display_web::Policy {
    max_failures: 5,
    window: std::time::Duration::from_secs(10 * 60),
    first_lockout: std::time::Duration::from_secs(60),
    max_lockout: std::time::Duration::from_secs(15 * 60),
    forgets_after: Some(std::time::Duration::from_secs(15 * 60)),
};

/// The one limiter key every /admin sign-in counts under.
const ADMIN_KEY: &str = "admin";

/// What a code typed on /admin came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AdminTry {
    SignedIn,
    Wrong,
    /// Not checked, or the try that started a lock-out: wait this many seconds.
    Locked(u64),
}

/// Try a code under `policy`: `check` runs only when the sign-in isn't locked out, one try at a
/// time, counted as wrong before it runs. The try that starts a lock-out writes the one warning
/// about it; nothing in it names the code.
pub(crate) fn admin_try(
    limits: &crate::display_web::Limiter,
    policy: crate::display_web::Policy,
    check: impl FnOnce() -> Result<bool, StoreError>,
) -> Result<AdminTry, StoreError> {
    let attempt = match limits.begin(ADMIN_KEY, policy) {
        Ok(a) => a,
        Err(busy) => return Ok(AdminTry::Locked(busy.retry_after())),
    };
    if check()? {
        attempt.succeeded();
        return Ok(AdminTry::SignedIn);
    }
    drop(attempt);
    Ok(match limits.locked_for(ADMIN_KEY) {
        Some(secs) => {
            tracing::warn!(
                "admin sign-in locked for {secs} s after {} wrong codes in a row",
                policy.max_failures
            );
            AdminTry::Locked(secs)
        }
        None => AdminTry::Wrong,
    })
}
/// How long an admin session lasts.
pub const SESSION_TTL_SECS: i64 = 12 * 60 * 60;
const COOKIE: &str = "dd_admin";
const ACTOR: &str = "admin";

/// A new random token: 32 bytes as hex.
pub fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the operating system's random source is available");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/admin", get(admin_page).post(admin_enter))
        .route("/admin/sign-out", post(admin_sign_out))
        .route("/settings", get(settings_page))
        .route("/settings/time-zone", post(time_zone_submit))
        .route("/settings/theme-rules", post(theme_rule_add))
        .route(
            "/settings/theme-rules/{index}/remove",
            post(theme_rule_remove),
        )
        .route("/settings/event-calendar", post(event_calendar_submit))
        .route("/settings/bind", get(bind_form).post(bind_save))
        .route("/settings/bindings/{id}/default", post(binding_default))
        .route("/settings/bindings/{id}/delete", post(binding_delete))
        .route("/api/v0/capabilities", get(api_capabilities))
        .route("/api/v0/bindings", get(api_bindings))
}

// --- the session ----------------------------------------------------------------------------------

pub(crate) fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
        .filter(|v| v.len() == 64 && v.chars().all(|c| c.is_ascii_hexdigit()))
}

pub(crate) fn signed_in(st: &AppState, headers: &HeaderMap) -> Result<bool, StoreError> {
    match session_token(headers) {
        Some(t) => st.store.admin_session_valid(&t),
        None => Ok(false),
    }
}

/// Whether the browser reached Den Dash over https. Den Dash serves plain HTTP itself, so https
/// means a proxy in front that says so. A forged header can only make the cookie stricter.
pub(crate) fn over_https(headers: &HeaderMap) -> bool {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("");
    h("x-forwarded-proto")
        .split(',')
        .next()
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        || h("forwarded")
            .split([';', ','])
            .any(|p| p.trim().eq_ignore_ascii_case("proto=https"))
}

fn cookie(headers: &HeaderMap, value: &str, max_age: i64) -> String {
    format!(
        "{COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}",
        if over_https(headers) { "; Secure" } else { "" }
    )
}

/// A change must come from this site: if the browser says where the form came from, it must be
/// this host. A request that names no origin at all is accepted on purpose: browsers send `Origin`
/// on every form `POST`, so such a request comes from a non-browser client, and the session cookie
/// is `SameSite=Strict`, so a cross-site page can't make a browser send it anyway.
pub(crate) fn same_origin(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = headers
        .get(header::ORIGIN)
        .or_else(|| headers.get(header::REFERER))
        .and_then(|v| v.to_str().ok());
    match (host, origin) {
        (_, None) => true,
        (Some(h), Some(o)) => {
            let rest = o.split_once("://").map(|(_, r)| r).unwrap_or("");
            rest.split('/').next() == Some(h)
        }
        (None, Some(_)) => false,
    }
}

/// The guard every settings handler starts with: `Err` is the response to send instead.
pub(crate) fn admin(st: &AppState, headers: &HeaderMap, change: bool) -> Result<(), Response> {
    if change && !same_origin(headers) {
        return Err((StatusCode::FORBIDDEN, "cross-site request refused\n").into_response());
    }
    match signed_in(st, headers) {
        Ok(true) => Ok(()),
        Ok(false) if change => Err((StatusCode::FORBIDDEN, "sign in first\n").into_response()),
        Ok(false) => Err(Redirect::to("/admin").into_response()),
        Err(e) => Err(AppError(e).into_response()),
    }
}

macro_rules! guard {
    ($st:expr, $headers:expr, $change:expr) => {
        if let Err(r) = admin(&$st, &$headers, $change) {
            return Ok(r);
        }
    };
}

async fn admin_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if signed_in(&st, &headers)? {
        return Ok(Redirect::to("/settings").into_response());
    }
    Ok(Html(admin_form(st.registry()?.as_ref(), None)).into_response())
}

fn admin_form(reg: &Registry, error: Option<&str>) -> String {
    let mut body = String::from("<h1>Settings</h1>");
    if let Some(e) = error {
        let _ = write!(body, "<p class=\"error\">{}</p>", esc(e));
    }
    body.push_str(
        "<form method=\"post\" action=\"/admin\"><p><label>Admin code \
         <input name=\"code\" autocomplete=\"off\" required></label><br>\
         <span class=\"muted\">On the machine running Den Dash, run <code>den-dash admin code</code>. \
         A code works once, for 15 minutes.</span></p>\
         <p><button type=\"submit\">Sign in</button></p></form>",
    );
    page(reg, "Settings", &body)
}

#[derive(Deserialize)]
struct CodeForm {
    code: String,
}

async fn admin_enter(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<CodeForm>,
) -> Result<Response, AppError> {
    if !same_origin(&headers) {
        return Ok((StatusCode::FORBIDDEN, "cross-site request refused\n").into_response());
    }
    let code: String = form
        .code
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect();
    let tried = admin_try(&st.limits, ADMIN_POLICY, || {
        Ok(!code.is_empty() && st.store.use_admin_code(&code.to_ascii_lowercase())?)
    })?;
    match tried {
        AdminTry::SignedIn => {}
        AdminTry::Wrong => {
            tracing::info!("admin sign-in refused: wrong, used or expired code");
            return Ok((
                StatusCode::FORBIDDEN,
                Html(admin_form(
                    st.registry()?.as_ref(),
                    Some("That code is wrong, used or expired."),
                )),
            )
                .into_response());
        }
        AdminTry::Locked(secs) => {
            let wait = if secs >= 60 {
                format!("{} minutes", secs.div_ceil(60))
            } else {
                "a moment".to_string()
            };
            let msg = format!(
                "Too many wrong codes. The sign-in is paused: try again in {wait}. Restarting Den Dash clears it."
            );
            return Ok((
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, secs.to_string())],
                Html(admin_form(st.registry()?.as_ref(), Some(&msg))),
            )
                .into_response());
        }
    }
    let token = new_token();
    st.store.add_admin_session(&token, SESSION_TTL_SECS)?;
    tracing::info!("admin signed in");
    let mut res = (
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, "/settings".to_string()),
            (
                header::SET_COOKIE,
                cookie(&headers, &token, SESSION_TTL_SECS),
            ),
        ],
    )
        .into_response();
    // A code this browser was shown on a display before signing in would wait for a screen that
    // never comes: this browser is the admin's. Drop it.
    for c in crate::display_web::drop_admin_pairing(&st, &headers)? {
        if let Ok(v) = c.parse() {
            res.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    Ok(res)
}

async fn admin_sign_out(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    if let Some(t) = session_token(&headers) {
        st.store.end_admin_session(&t)?;
    }
    Ok((
        StatusCode::SEE_OTHER,
        [
            (header::LOCATION, "/".to_string()),
            (header::SET_COOKIE, cookie(&headers, "", 0)),
        ],
    )
        .into_response())
}

// --- the bindings page ----------------------------------------------------------------------------

fn provider_name(reg: &Registry, provider: &str) -> String {
    reg.integration(provider)
        .map(|i| format!("{} ({provider})", i.entry.name))
        .unwrap_or_else(|| format!("{provider} (not installed)"))
}

fn redacted(reg: &Registry, b: &Binding) -> serde_json::Map<String, serde_json::Value> {
    match reg.integration(&b.provider) {
        Some(i) => i.entry.redact(&b.settings, &b.secret_keys),
        // Without the manifest there's no telling which settings are secret: show none.
        None => serde_json::Map::new(),
    }
}

async fn settings_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    guard!(st, headers, false);
    Ok(Html(settings_html(&st, None)?).into_response())
}

/// The household's time zone: the one in use, where it came from, and a form to change it.
fn time_zone_section(st: &AppState, error: Option<&str>) -> Result<String, StoreError> {
    let zone = crate::zone::household(&st.store)?;
    let source = match zone.source {
        crate::zone::Source::Setting => "chosen here".to_string(),
        crate::zone::Source::System => "this machine's".to_string(),
        crate::zone::Source::Fallback => {
            "Den Dash couldn't tell this machine's time zone, so it uses UTC until you choose one"
                .to_string()
        }
    };
    let mut out = format!(
        "<h2>Time zone</h2><p>Clocks, dates and scene times use <strong>{}</strong> <span class=\"muted\">({})</span>.</p>",
        esc(&zone.name),
        esc(&source)
    );
    if let Some(e) = error {
        let _ = write!(out, "<p class=\"error\">{}</p>", esc(e));
    }
    out.push_str(
        "<form method=\"post\" action=\"/settings/time-zone\"><label>Time zone \
         <input name=\"time_zone\" list=\"time-zones\" autocomplete=\"off\" placeholder=\"Europe/Lisbon\" maxlength=\"64\"></label> \
         <button type=\"submit\">Use it</button>",
    );
    if zone.source == crate::zone::Source::Setting {
        out.push_str(
            " <button type=\"submit\" name=\"system\" value=\"1\">Use this machine's</button>",
        );
    }
    out.push_str("<datalist id=\"time-zones\">");
    for n in crate::zone::names() {
        let _ = write!(out, "<option value=\"{}\">", esc(&n));
    }
    out.push_str("</datalist></form>");
    Ok(out)
}

/// The theme: the one in use now and why, the one chosen with `den-dash theme use`, and the theme
/// rules (seasonal looks), with a form to add one and a button to remove each.
fn theme_section(
    st: &AppState,
    reg: &crate::pack::Registry,
    error: Option<&str>,
) -> Result<String, StoreError> {
    let rules = st.store.theme_rules()?;
    let has = |t: &str| reg.pack(t).is_some_and(|p| p.theme.is_some());
    let holding =
        crate::theme_rules::in_effect(&rules, crate::theme_rules::date_vars(&st.store)?, has);
    let chosen = st
        .store
        .active_theme()?
        .unwrap_or_else(|| crate::pack::DEFAULT_THEME.to_string());
    let name = |id: &str| {
        reg.pack(id)
            .map_or(id.to_string(), |p| p.manifest.name.clone())
    };
    let mut out = format!(
        "<h2>Theme</h2><p>Displays use <strong>{}</strong> <span class=\"muted\">({})</span>.</p>",
        esc(&name(reg.theme_id())),
        esc(&match &holding {
            Some((i, _)) => format!("rule {} below holds today", i + 1),
            None => format!(
                "the theme chosen with den-dash theme use, {}; no rule below holds today",
                name(&chosen)
            ),
        }),
    );
    out.push_str(
        "<p class=\"muted\">A rule picks a theme for part of the year: the first rule whose condition holds on the \
         household's date is used, else the chosen theme. A condition reads <code>month</code> (1 to 12), \
         <code>day</code> (1 to 31) and <code>weekday</code> (0 is Sunday), like <code>month == 12</code> or \
         <code>month == 10 &amp;&amp; day &gt;= 20</code>.</p>",
    );
    if let Some(e) = error {
        let _ = write!(out, "<p class=\"error\">{}</p>", esc(e));
    }
    if !rules.is_empty() {
        out.push_str("<ol class=\"theme-rules\">");
        for (i, r) in rules.iter().enumerate() {
            let _ = write!(
                out,
                "<li><code>{when}</code>: {theme}{now} <form method=\"post\" action=\"/settings/theme-rules/{i}/remove\" class=\"inline\"><input type=\"hidden\" name=\"when\" value=\"{when}\"><input type=\"hidden\" name=\"theme\" value=\"{theme_id}\"><button type=\"submit\">Remove</button></form></li>",
                when = esc(&r.when),
                theme_id = esc(&r.theme),
                theme = esc(&name(&r.theme)),
                now = match &holding {
                    Some((h, _)) if *h == i => " <span class=\"badge\">in use today</span>",
                    _ if !has(&r.theme) =>
                        " <span class=\"badge v-warning\">not installed: passed over</span>",
                    _ => "",
                },
            );
        }
        out.push_str("</ol>");
    }
    if rules.len() < crate::theme_rules::MAX_RULES {
        out.push_str(
            "<form method=\"post\" action=\"/settings/theme-rules\"><label>When \
             <input name=\"when\" required maxlength=\"200\" placeholder=\"month == 12\" autocomplete=\"off\"></label> \
             <label>use <select name=\"theme\">",
        );
        for p in reg.packs().filter(|p| p.theme.is_some()) {
            let _ = write!(
                out,
                "<option value=\"{}\">{}</option>",
                esc(&p.manifest.id),
                esc(&p.manifest.name)
            );
        }
        out.push_str("</select></label> <button type=\"submit\">Add rule</button></form>");
    }
    Ok(out)
}

#[derive(Deserialize)]
struct ThemeRuleForm {
    when: String,
    theme: String,
}

/// Add a theme rule at the end, once it reads only the date and names an installed theme.
async fn theme_rule_add(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<ThemeRuleForm>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    let reg = st.registry()?;
    let rule = crate::theme_rules::ThemeRule {
        when: form.when.trim().to_string(),
        theme: form.theme.trim().to_string(),
    };
    let mut rules = st.store.theme_rules()?;
    let checked = if rules.len() >= crate::theme_rules::MAX_RULES {
        Err(format!(
            "At most {} theme rules: remove one first.",
            crate::theme_rules::MAX_RULES
        ))
    } else {
        crate::theme_rules::check(&rule, |t| reg.pack(t).is_some_and(|p| p.theme.is_some()))
    };
    if let Err(e) = checked {
        return Ok((
            StatusCode::BAD_REQUEST,
            Html(settings_html_with(&st, None, Some(&e))?),
        )
            .into_response());
    }
    rules.push(rule);
    st.store.set_theme_rules(&rules, ACTOR)?;
    Ok(Redirect::to("/settings").into_response())
}

/// Remove theme rule `index` (from 0), if it is still the rule the page showed there: a page left
/// open while the rules changed elsewhere removes nothing else.
async fn theme_rule_remove(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(index): Path<usize>,
    Form(form): Form<ThemeRuleForm>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    let mut rules = st.store.theme_rules()?;
    let Some(r) = rules.get(index) else {
        return Ok((StatusCode::NOT_FOUND, "no such theme rule\n").into_response());
    };
    if r.when != form.when.trim() || r.theme != form.theme.trim() {
        return Ok((
            StatusCode::CONFLICT,
            Html(settings_html_with(
                &st,
                None,
                Some("The theme rules changed since this page was shown: nothing was removed. Look again."),
            )?),
        )
            .into_response());
    }
    rules.remove(index);
    st.store.set_theme_rules(&rules, ACTOR)?;
    Ok(Redirect::to("/settings").into_response())
}

/// The calendars new events can go to: each calendar of a calendar binding whose provider adds
/// events (its manifest lets it carry out calendar.add_event), as (binding, calendar, label).
fn event_calendars(
    st: &AppState,
    reg: &crate::pack::Registry,
    bindings: &[Binding],
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for b in bindings
        .iter()
        .filter(|b| b.capability == crate::capability::Capability::Calendar)
    {
        let adds = reg
            .integration(&b.provider)
            .and_then(|i| i.entry.connection.as_ref())
            .is_some_and(|c| c.on_act.contains_key(crate::intent::ADD_EVENT));
        if !adds {
            continue;
        }
        if let Some(crate::capability::model::Data::Calendar(c)) =
            st.integrations.read(b).and_then(|r| r.data)
        {
            for cal in c.calendars {
                let label = format!("{}: {}", b.label, cal.name);
                out.push((b.id.clone(), cal.id, label));
            }
        }
    }
    out
}

/// Where new calendar events go (calendar.add_event, from a card, an agent or the assistant).
fn event_calendar_section(
    st: &AppState,
    reg: &crate::pack::Registry,
    bindings: &[Binding],
) -> Result<String, StoreError> {
    let chosen = st.store.event_calendar()?;
    let options = event_calendars(st, reg, bindings);
    let mut out = String::from("<h2>New calendar events</h2>");
    if options.is_empty() {
        out.push_str(
            "<p class=\"muted\">No calendar here can take new events yet: bind Home Assistant for \
             Calendar, and its calendars show here. (A calendar read from an iCal address can't be \
             written to.)</p>",
        );
        return Ok(out);
    }
    out.push_str(
        "<form method=\"post\" action=\"/settings/event-calendar\"><label>Add new events to \
         <select name=\"target\"><option value=\"\">Nowhere (adding events is refused)</option>",
    );
    for (b, c, label) in &options {
        let selected = chosen.as_ref() == Some(&(b.clone(), c.clone()));
        let _ = write!(
            out,
            "<option value=\"{v}\"{sel}>{l}</option>",
            v = esc(&format!("{b}|{c}")),
            sel = if selected { " selected" } else { "" },
            l = esc(label),
        );
    }
    out.push_str(
        "</select></label> <button type=\"submit\">Save</button> <span class=\"muted\">A card's Add, \
         an agent and the assistant add events here, and only here. Den Dash can't take an added \
         event back yet: remove a wrong one in the calendar itself.</span></form>",
    );
    Ok(out)
}

#[derive(Deserialize)]
struct EventCalendarForm {
    #[serde(default)]
    target: String,
}

/// Choose where new calendar events go, among the calendars that can take them, or nowhere.
async fn event_calendar_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<EventCalendarForm>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    let target = form.target.trim();
    if target.is_empty() {
        st.store.set_event_calendar(None, ACTOR)?;
        return Ok(Redirect::to("/settings").into_response());
    }
    let reg = st.registry()?;
    let bindings = st.store.bindings()?;
    let Some((b, c)) = target.split_once('|') else {
        return Ok((StatusCode::BAD_REQUEST, "no such calendar\n").into_response());
    };
    if !event_calendars(&st, &reg, &bindings)
        .iter()
        .any(|(ob, oc, _)| ob == b && oc == c)
    {
        return Ok((StatusCode::BAD_REQUEST, "no such calendar\n").into_response());
    }
    st.store.set_event_calendar(Some((b, c)), ACTOR)?;
    Ok(Redirect::to("/settings").into_response())
}

#[derive(Deserialize)]
struct TimeZoneForm {
    #[serde(default)]
    time_zone: String,
    #[serde(default)]
    system: Option<String>,
}

/// Choose the household's time zone, or go back to the machine's.
async fn time_zone_submit(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<TimeZoneForm>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    if form.system.is_some() {
        st.store.set_time_zone(None, ACTOR)?;
        return Ok(Redirect::to("/settings").into_response());
    }
    let name = form.time_zone.trim();
    match crate::zone::lookup(name) {
        Ok(_) => {
            st.store.set_time_zone(Some(name), ACTOR)?;
            Ok(Redirect::to("/settings").into_response())
        }
        Err(e) => {
            Ok((StatusCode::BAD_REQUEST, Html(settings_html(&st, Some(&e))?)).into_response())
        }
    }
}

fn settings_html(st: &AppState, time_zone_error: Option<&str>) -> Result<String, StoreError> {
    settings_html_with(st, time_zone_error, None)
}

fn settings_html_with(
    st: &AppState,
    time_zone_error: Option<&str>,
    theme_error: Option<&str>,
) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let bindings = st.store.bindings()?;
    let mut body = crate::updates_web::banner(st)?;
    body.push_str(
        "<h1>Settings</h1><p><a href=\"/settings/displays\">Displays: pair screens, PINs, new displays from templates</a></p><p><a href=\"/settings/household\">Household: people, places and lists</a></p><p><a href=\"/settings/chores\">Chores: repeats, turns, coins, and bringing chores in from a list</a></p><p><a href=\"/settings/rewards\">Rewards: what coins buy, and the requests waiting for a yes or no</a></p><p><a href=\"/settings/notes\">Notes: leave someone a note, and the ones still up</a></p><p><a href=\"/settings/practice\">Practice: decks to learn by heart, and how everyone is doing</a></p><p><a href=\"/settings/sprint\">Clean-up sprint: announcements, music and lights</a></p><p><a href=\"/settings/intents\">Intents: proposals, grants and sensitivity</a></p><p><a href=\"/settings/photos\">Photos: hidden photos</a></p><p><a href=\"/settings/updates\">Updates: automatic updates, and a phone to tell</a></p>\
         <form method=\"post\" action=\"/admin/sign-out\"><button>Sign out</button></form>",
    );
    body.push_str(&time_zone_section(st, time_zone_error)?);
    body.push_str(&theme_section(st, &reg, theme_error)?);
    body.push_str(&event_calendar_section(st, &reg, &bindings)?);
    body.push_str(
        "<h2>Capabilities</h2><p class=\"muted\">A card asks for a capability, such as a calendar. \
         Bind each capability to a provider here; a card uses the default binding unless its \
         settings name another.</p>",
    );
    for cap in Capability::ALL {
        let _ = write!(body, "<h3>{}</h3>", esc(cap.label()));
        let mine: Vec<&Binding> = bindings.iter().filter(|b| b.capability == cap).collect();
        if cap == Capability::Photos && !photos_to_show(&reg, &mine) {
            body.push_str(
                "<p>No photo source with pictures is bound, so a picture show shows the time and \
                 the date instead. Bind one below, such as Immich.</p>",
            );
        }
        if mine.is_empty() {
            body.push_str("<p class=\"muted\">Not bound: cards on it show their empty state.</p>");
        } else {
            body.push_str("<ul>");
            for b in mine {
                let settings: Vec<String> = redacted(&reg, b)
                    .iter()
                    .map(|(k, v)| {
                        format!(
                            "{k}: {}",
                            v.as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| v.to_string())
                        )
                    })
                    .collect();
                let _ = write!(
                    body,
                    "<li><strong>{label}</strong> <span class=\"muted\">({id})</span>{def} from {prov}\
                     {settings} <a href=\"/settings/bind?binding={id}\">Edit</a>",
                    label = esc(&b.label),
                    id = esc(&b.id),
                    def = if b.is_default {
                        " <span class=\"badge\">default</span>"
                    } else {
                        ""
                    },
                    prov = esc(&provider_name(&reg, &b.provider)),
                    settings = if settings.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " <span class=\"muted\">[{}]</span>",
                            esc(&settings.join(", "))
                        )
                    },
                );
                body.push_str(&binding_status(st, &reg, b));
                if let Some(from) = st.store.binding_connection_from(&b.id)? {
                    let _ = match st.store.binding(&from)? {
                        Some(src) => write!(
                            body,
                            "<br><span class=\"muted\">Its connection settings, secrets included, were copied from {} ({}).</span>",
                            esc(&src.label),
                            esc(&src.id)
                        ),
                        None => write!(
                            body,
                            "<br><span class=\"muted\">Its connection settings, secrets included, were copied from {}, removed since.</span>",
                            esc(&from)
                        ),
                    };
                }
                if let Some(roles) = st.store.binding_audience(&b.id)? {
                    let _ = write!(
                        body,
                        "<br><span class=\"muted\">Who may see it: {}.</span>",
                        esc(&roles_text(&roles))
                    );
                }
                if b.capability == Capability::Assistant {
                    body.push_str(&assistant_shown_on(st, b)?);
                }
                if !b.is_default {
                    let _ = write!(
                        body,
                        " <form method=\"post\" action=\"/settings/bindings/{id}/default\" style=\"display:inline\"><button>Make default</button></form>",
                        id = esc(&b.id)
                    );
                }
                let _ = write!(
                    body,
                    " <form method=\"post\" action=\"/settings/bindings/{id}/delete\" style=\"display:inline\"><button>Remove</button></form></li>",
                    id = esc(&b.id)
                );
            }
            body.push_str("</ul>");
        }
        let providers = reg.providers(cap);
        if providers.is_empty() {
            body.push_str("<p class=\"muted\">No installed integration provides this yet.</p>");
        } else {
            let _ = write!(
                body,
                "<form method=\"get\" action=\"/settings/bind\"><input type=\"hidden\" name=\"capability\" value=\"{}\">\
                 <label>Bind to <select name=\"provider\">",
                cap.id()
            );
            for (id, i) in providers {
                let _ = write!(
                    body,
                    "<option value=\"{id}\">{name}</option>",
                    id = esc(&id),
                    name = esc(&format!("{} ({id})", i.entry.name))
                );
            }
            body.push_str("</select></label> <button>Next</button></form>");
        }
    }
    Ok(page(&reg, "Settings", &body))
}

#[derive(Deserialize)]
struct BindQuery {
    capability: Option<String>,
    provider: Option<String>,
    binding: Option<String>,
}

async fn bind_form(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<BindQuery>,
) -> Result<Response, AppError> {
    guard!(st, headers, false);
    let reg = st.registry()?;
    let existing = match &q.binding {
        Some(id) => match st.store.binding(id)? {
            Some(b) => Some(b),
            None => return Ok(not_found(&reg, "No such binding.")),
        },
        None => None,
    };
    let cap = existing
        .as_ref()
        .map(|b| b.capability)
        .or_else(|| q.capability.as_deref().and_then(Capability::from_id));
    let provider = existing
        .as_ref()
        .map(|b| b.provider.clone())
        .or(q.provider.clone());
    let (Some(cap), Some(provider)) = (cap, provider) else {
        return Ok(not_found(&reg, "Choose a capability and a provider."));
    };
    let Some(i) = reg
        .integration(&provider)
        .filter(|i| i.entry.provides.contains(&cap))
    else {
        return Ok(not_found(
            &reg,
            "That provider is not installed or does not provide this.",
        ));
    };
    let sources = match &existing {
        Some(_) => Vec::new(),
        None => connection_sources(&st, i, &provider)?,
    };
    Ok(Html(page(
        &reg,
        "Bind",
        &bind_form_html(
            cap,
            &provider,
            i,
            existing.as_ref(),
            &match &existing {
                Some(b) => Some(st.store.binding_audience(&b.id)?),
                None => None,
            },
            &sources,
            None,
            None,
        ),
    ))
    .into_response())
}

/// The bindings a new binding of `provider` may take its connection from: the same provider's,
/// with a secret set (a token). By id and name only: their settings never reach the form.
fn connection_sources(
    st: &AppState,
    i: &Integration,
    provider: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    if i.entry.secret_keys().next().is_none() {
        return Ok(Vec::new());
    }
    Ok(st
        .store
        .bindings()?
        .into_iter()
        .filter(|b| b.provider == provider)
        .filter(|b| {
            b.secret_keys
                .iter()
                .any(|k| b.settings.get(k).is_some_and(|v| v.as_str() != Some("")))
        })
        .map(|b| (b.id, b.label))
        .collect())
}

fn not_found(reg: &Registry, msg: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page(
            reg,
            "Not found",
            &format!("<p>{}</p><p><a href=\"/settings\">Back</a></p>", esc(msg)),
        )),
    )
        .into_response()
}

/// What the admin typed into a bind form that was refused, shown again so nothing but the secrets
/// has to be typed twice.
struct Typed<'a> {
    id: &'a str,
    label: &'a str,
    settings: &'a BTreeMap<String, String>,
    default: bool,
    /// The binding whose connection was chosen, if one was.
    reuse: &'a str,
    /// Who may see it, as chosen on the form (`None`: not on the form).
    audience: Option<Audience>,
}

/// Who may see a binding's data: `None` is its capability's default (D37).
type Audience = Option<Vec<Role>>;

/// The roles a binding's audience is chosen from, in the form's order, with their words.
const AUDIENCE_ROLES: [(Role, &str); 4] = [
    (Role::Adult, "Adults"),
    (Role::Child, "Children"),
    (Role::Guest, "Guests"),
    (Role::Service, "Agents and robots (service actors)"),
];

/// A list of roles in words, like "adults and children".
fn roles_text(roles: &[Role]) -> String {
    let words: Vec<String> = AUDIENCE_ROLES
        .iter()
        .filter(|(r, _)| roles.contains(r))
        .map(|(_, w)| w.to_lowercase())
        .collect();
    match words.as_slice() {
        [] => "nobody".to_string(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The edit form's "Who may see it": the capability's default, or only the roles ticked.
fn audience_html(cap: Capability, current: &Audience) -> String {
    let default = match crate::web::default_audience(cap) {
        Some(roles) => roles_text(&roles),
        None => "anyone the display shows to".to_string(),
    };
    let mut h = format!(
        "<fieldset><legend>Who may see it</legend>\
         <p><label><input type=\"radio\" name=\"aud\" value=\"default\" {}> The default: {}</label><br>\
         <label><input type=\"radio\" name=\"aud\" value=\"only\" {}> Only:</label>",
        if current.is_none() { "checked" } else { "" },
        esc(&default),
        if current.is_some() { "checked" } else { "" },
    );
    for (role, words) in AUDIENCE_ROLES {
        let on = current.as_ref().is_some_and(|r| r.contains(&role));
        let _ = write!(
            h,
            " <label><input type=\"checkbox\" name=\"aud_{}\" value=\"1\" {}> {}</label>",
            role.as_str(),
            if on { "checked" } else { "" },
            esc(words)
        );
    }
    h.push_str(
        "<br><span class=\"muted\">A display shows this binding's data only if everyone it shows to \
         may see it, and an agent only if its roles may.</span></p></fieldset>",
    );
    h
}

/// Who may see the binding, from the form: `None` when the form didn't say (it keeps what it
/// has), `Some(Err)` when "only" was chosen with nobody ticked.
fn audience_from_form(form: &BTreeMap<String, String>) -> Option<Result<Audience, String>> {
    match form.get("aud").map(|s| s.trim()) {
        Some("default") => Some(Ok(None)),
        Some("only") => {
            let roles: Vec<Role> = AUDIENCE_ROLES
                .iter()
                .map(|(r, _)| *r)
                .filter(|r| {
                    form.get(&format!("aud_{}", r.as_str()))
                        .is_some_and(|v| v == "1")
                })
                .collect();
            Some(if roles.is_empty() {
                Err("Tick who may see it, or choose the default.".to_string())
            } else {
                Ok(Some(roles))
            })
        }
        _ => None,
    }
}

/// Whether the default photos binding can give a picture show something to show: a live source
/// (a service whose albums aren't known until it answers), or static data with at least one
/// picture the portal serves. No binding, or the sample's photos without pictures, can't.
fn photos_to_show(reg: &Registry, photos: &[&Binding]) -> bool {
    let Some(b) = photos.iter().find(|b| b.is_default) else {
        return false;
    };
    let is_static = reg
        .integration(&b.provider)
        .is_some_and(|i| i.entry.source == crate::pack::integration::IntegrationSource::Static);
    if !is_static {
        return true;
    }
    match crate::capability::provider::read(reg, b) {
        // The sample household's pictures are built in (samples.rs).
        Ok(crate::capability::model::Data::Photos(p)) => p.photos.iter().any(|p| {
            p.url.is_some() || crate::samples::sample_picture(&b.provider, &p.id).is_some()
        }),
        _ => false,
    }
}

/// Which displays show a chat card for an assistant binding, by name: the cards that name it, and,
/// for the default, the ones that name none. Said plainly when none do. Then what anyone asking
/// there can have it do: what its own grants allow (it acts with its service actor's token, not
/// the display's).
fn assistant_shown_on(st: &AppState, b: &Binding) -> Result<String, StoreError> {
    let mut names = Vec::new();
    for s in st.store.displays()? {
        let Some(d) = st.store.display(&s.id)? else {
            continue;
        };
        let talks = d
            .scenes
            .iter()
            .flat_map(|s| s.layout.cards.iter())
            .any(|c| {
                c.kind == "chat"
                    && match c.settings.get("binding").and_then(|v| v.as_str()) {
                        Some(id) => id == b.id,
                        None => b.is_default,
                    }
            });
        if talks {
            names.push(esc(&d.name));
        }
    }
    let mut reach =
        " <p class=\"muted\">While it answers on a display, it may do only what both its grants \
                 and that display's audience allow.</p>"
            .to_string();
    // An assistant that reaches the house acts as the service actor the binding names, with that
    // actor's token: the hold on what it does while it answers is on that actor only.
    let reg = st.registry()?;
    let reaches = reg
        .integration(&b.provider)
        .is_some_and(|i| i.entry.source != crate::pack::IntegrationSource::Static);
    if reaches {
        let agent = b
            .settings
            .get("agent")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|a| !a.is_empty());
        let service = match agent {
            Some(a) => st
                .store
                .person(a)?
                .filter(|p| p.role == "service")
                .map(|p| (a.to_string(), p.name)),
            None => None,
        };
        match service {
            None => reach.push_str(
                " <p class=\"error\">It names no service actor, so displays' questions to it are refused: \
                 set its Service actor to the agent whose token Hermes uses.</p>",
            ),
            Some((id, name)) => {
                let live = st
                    .store
                    .agent_tokens()?
                    .iter()
                    .any(|t| t.person == id && t.revoked_at.is_none());
                if live {
                    let _ = write!(
                        reach,
                        " <p class=\"muted\">Hermes must use {}'s own token: only that actor is held to \
                         the display while it answers.</p>",
                        esc(&name)
                    );
                } else {
                    let _ = write!(
                        reach,
                        " <p class=\"error\">{} has no active token: issue one on \
                         <a href=\"/settings/agents\">Agents and robots</a> and give it to Hermes. Only that \
                         actor's calls are held to the display while it answers.</p>",
                        esc(&name)
                    );
                }
            }
        }
    }
    let shown = if names.is_empty() {
        " <p class=\"muted\">No display shows a chat card for it yet: choose it as the Assistant on a \
         display, on <a href=\"/settings/displays\">Displays</a>.</p>"
            .to_string()
    } else {
        format!(
            " <p class=\"muted\">Shown on {} (a chat card).</p>",
            names.join(", ")
        )
    };
    Ok(format!("{shown}{reach}"))
}

/// How a component binding is doing, for the settings page: working, not working and why, or not
/// read yet. Not working is said in plain words with the next step (`plain::binding`), never the
/// raw error, an address or a secret. Other bindings (sample data, pushed data) say nothing.
fn binding_status(st: &AppState, reg: &Registry, b: &Binding) -> String {
    let component = reg
        .integration(&b.provider)
        .is_some_and(|i| i.entry.source == crate::pack::IntegrationSource::Component);
    if !component {
        return String::new();
    }
    match st.integrations.read(b) {
        Some(r) => match (&r.error, &r.data) {
            (Some(e), _) => {
                let name = reg
                    .integration(&b.provider)
                    .map(|i| i.entry.name.clone())
                    .unwrap_or_else(|| b.provider.clone());
                let p = crate::plain::binding(&name, &b.provider, e, r.cause.as_deref());
                format!(
                    "<br><span class=\"error\">Not working: {}</span><br><span class=\"next\">What to do: {}</span>",
                    esc(&p.what),
                    esc(&p.next)
                )
            }
            (None, Some(_)) => match r
                .note
                .as_deref()
                .and_then(|n| crate::plain::note(&b.provider, n))
            {
                Some(n) => format!(
                    "<br><span class=\"muted\">Working</span><br><span class=\"next\">{}</span>",
                    esc(n)
                ),
                None => "<br><span class=\"muted\">Working</span>".into(),
            },
            (None, None) => "<br><span class=\"muted\">Waiting for the first answer</span>".into(),
        },
        None => "<br><span class=\"muted\">Waiting for the first answer</span>".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn bind_form_html(
    cap: Capability,
    provider: &str,
    i: &Integration,
    existing: Option<&Binding>,
    audience: &Option<Audience>,
    sources: &[(String, String)],
    typed: Option<&Typed<'_>>,
    error: Option<&str>,
) -> String {
    let mut body = format!("<h1>{} from {}</h1>", esc(cap.label()), esc(&i.entry.name));
    if let Some(e) = error {
        let _ = write!(body, "<p class=\"error\">{}</p>", esc(e));
    }
    let id = existing
        .map(|b| b.id.clone())
        .or_else(|| typed.map(|t| t.id.to_string()))
        .unwrap_or_else(|| format!("{}-{}", cap.id().replace('_', "-"), i.entry.id));
    let _ = write!(
        body,
        "<form method=\"post\" action=\"/settings/bind\">\
         <input type=\"hidden\" name=\"capability\" value=\"{cap}\">\
         <input type=\"hidden\" name=\"provider\" value=\"{prov}\">\
         <input type=\"hidden\" name=\"editing\" value=\"{editing}\">\
         <p><label>Id <input name=\"id\" value=\"{id}\" pattern=\"[a-z0-9][a-z0-9-]*\" maxlength=\"64\" required {ro}></label></p>\
         <p><label>Name <input name=\"label\" value=\"{label}\" maxlength=\"80\" required></label></p>",
        cap = cap.id(),
        prov = esc(provider),
        editing = if existing.is_some() { "1" } else { "" },
        id = esc(&id),
        ro = if existing.is_some() { "readonly" } else { "" },
        label = esc(typed
            .map(|t| t.label)
            .or(existing.map(|b| b.label.as_str()))
            .unwrap_or(&i.entry.name)),
    );
    // A new binding may take its connection (an address, a token) from another of the same
    // provider's, copied on Den Dash's side: the token is never sent to the browser.
    if existing.is_none() && !sources.is_empty() {
        let chosen = typed.map(|t| t.reuse).unwrap_or("");
        body.push_str(
            "<p><label>Use the connection of <select name=\"reuse\"><option value=\"\">none: \
             type it below</option>",
        );
        for (id, label) in sources {
            let _ = write!(
                body,
                "<option value=\"{id}\"{sel}>{label} ({id})</option>",
                id = esc(id),
                label = esc(label),
                sel = if id == chosen { " selected" } else { "" },
            );
        }
        body.push_str(
            "</select></label><br><span class=\"muted\">Settings left empty below are copied from that \
             binding (its address and token, say); Den Dash copies them itself and never shows a \
             secret. A copy: changing or removing either binding later leaves the other as it is.</span></p>",
        );
    }
    for f in &i.entry.settings {
        let current = existing
            .and_then(|b| b.settings.get(&f.key))
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string())
            })
            .unwrap_or_default();
        let field = format!("s_{}", f.key);
        // Secret here, or saved as a secret before: never sent back to the browser.
        let secret = f.kind == SettingKind::Secret
            || existing.is_some_and(|b| b.secret_keys.contains(&f.key));
        // What was typed into a refused form comes back, secrets excepted.
        let current = match typed.and_then(|t| t.settings.get(&f.key)) {
            Some(v) if !secret => v.clone(),
            _ => current,
        };
        let _ = write!(
            body,
            "<p><label>{}{} ",
            esc(&f.label),
            if f.required { " *" } else { "" }
        );
        match f.kind {
            _ if secret => {
                let _ = write!(
                    body,
                    "<input type=\"password\" name=\"{field}\" autocomplete=\"off\" placeholder=\"{}\">",
                    if current.is_empty() {
                        ""
                    } else {
                        "set; leave empty to keep"
                    }
                );
            }
            SettingKind::Choice => {
                let _ = write!(
                    body,
                    "<select name=\"{field}\"><option value=\"\"></option>"
                );
                for c in &f.choices {
                    let _ = write!(
                        body,
                        "<option value=\"{c}\" {sel}>{c}</option>",
                        c = esc(c),
                        sel = if *c == current { "selected" } else { "" }
                    );
                }
                body.push_str("</select>");
            }
            SettingKind::Secret => {
                // A secret is never sent back to the browser.
                let _ = write!(
                    body,
                    "<input type=\"password\" name=\"{field}\" autocomplete=\"off\" placeholder=\"{}\">",
                    if current.is_empty() {
                        ""
                    } else {
                        "set; leave empty to keep"
                    }
                );
            }
            _ => {
                let _ = write!(body, "<input name=\"{field}\" value=\"{}\">", esc(&current));
            }
        }
        body.push_str("</label>");
        if let Some(h) = &f.help {
            let _ = write!(body, "<br><span class=\"muted\">{}</span>", esc(h));
        }
        body.push_str("</p>");
    }
    // Who may see it: on an existing binding's form only (a new one starts with the default).
    if existing.is_some()
        && let Some(current) = typed.and_then(|t| t.audience.clone()).or(audience.clone())
    {
        body.push_str(&audience_html(cap, &current));
    }
    let checked = match typed {
        Some(t) => t.default,
        None => existing.is_none_or(|b| b.is_default),
    };
    let _ = write!(
        body,
        "<p><label><input type=\"checkbox\" name=\"default\" value=\"1\" {}> The default for {}</label></p>\
         <p><button type=\"submit\">Save</button> <a href=\"/settings\">Cancel</a></p></form>",
        if checked { "checked" } else { "" },
        esc(cap.label())
    );
    body
}

async fn bind_save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<BTreeMap<String, String>>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    let reg = st.registry()?;
    let get = |k: &str| {
        form.get(k)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let Some(cap) = Capability::from_id(&get("capability")) else {
        return Ok((StatusCode::BAD_REQUEST, "unknown capability\n").into_response());
    };
    let provider = get("provider");
    let Some(i) = reg
        .integration(&provider)
        .filter(|i| i.entry.provides.contains(&cap))
    else {
        return Ok((
            StatusCode::BAD_REQUEST,
            "unknown provider for this capability\n",
        )
            .into_response());
    };
    let id = get("id");
    let label = get("label");
    let existing = st.store.binding(&id)?;
    let editing = get("editing") == "1";
    let mut settings: BTreeMap<String, String> = form
        .iter()
        .filter_map(|(k, v)| k.strip_prefix("s_").map(|k| (k.to_string(), v.clone())))
        .collect();
    // An empty secret on an edit keeps the stored one, from the same provider only.
    let same_provider_edit = existing
        .as_ref()
        .filter(|b| editing && b.provider == provider);
    // A saved secret is never sent to a new address: when an edit moves an address setting (a
    // `url` or `local_url`), every secret it kept must be typed again.
    let mut secret_problem: Option<String> = None;
    if let Some(old) = same_provider_edit {
        let text = |v: &serde_json::Value| {
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string())
        };
        let address_moved = i.entry.settings.iter().any(|f| {
            matches!(f.kind, SettingKind::Url | SettingKind::LocalUrl)
                && settings.get(&f.key).map(|v| v.trim().trim_end_matches('/'))
                    != old
                        .settings
                        .get(&f.key)
                        .map(text)
                        .as_deref()
                        .map(|v| v.trim().trim_end_matches('/'))
        });
        // Only keys this manifest still declares: a setting a pack update dropped is dropped
        // from the binding too, rather than making every edit fail on a field the admin can't see.
        let declared = |k: &str| i.entry.settings.iter().any(|f| f.key == k);
        let keys: Vec<&str> = i
            .entry
            .secret_keys()
            .chain(old.secret_keys.iter().map(String::as_str))
            .filter(|k| declared(k))
            .collect();
        for key in keys {
            if settings.get(key).is_none_or(|v| v.trim().is_empty())
                && let Some(v) = old.settings.get(key)
            {
                if address_moved {
                    secret_problem = Some(
                        "The address changed: type the token (and any other secret) again. Den \
                         Dash never sends a saved secret to a new address."
                            .to_string(),
                    );
                    continue;
                }
                settings.insert(key.to_string(), text(v));
            }
        }
    }
    // A new binding taking its connection from another of the same provider's: each setting left
    // empty is copied from it, on this side. Never on an edit, and never across providers.
    let reuse = get("reuse");
    let mut reuse_src: Option<Binding> = None;
    let reuse_problem = if reuse.is_empty() {
        None
    } else if editing || existing.is_some() {
        Some("Only a new binding can take another binding's connection.".to_string())
    } else {
        match st.store.binding(&reuse)? {
            Some(src) if src.provider == provider => {
                reuse_src = Some(src);
                None
            }
            _ => Some("That connection is not one of this provider's bindings.".to_string()),
        }
    };
    // Who may see it: taken on an edit only.
    let audience = if editing && existing.is_some() {
        audience_from_form(&form)
    } else {
        None
    };
    let problem = if let Some(p) = reuse_problem {
        Some(p)
    } else if let Some(p) = &secret_problem {
        Some(p.clone())
    } else if let Some(Err(e)) = &audience {
        Some(e.clone())
    } else if !crate::capability::provider::is_binding_id(&id) {
        Some("An id is a-z, 0-9 and -, up to 64 characters.".to_string())
    } else if label.is_empty() || label.chars().count() > 80 {
        Some("A name is 1 to 80 characters.".to_string())
    } else if existing.is_some() && !editing {
        Some(format!("There is already a binding {id}."))
    } else if existing.as_ref().is_some_and(|b| b.capability != cap) {
        Some(format!("Binding {id} is for another capability."))
    } else if editing && existing.as_ref().is_some_and(|b| b.provider != provider) {
        // A binding keeps its provider, so a secret typed for one provider is never handed to
        // another by an edit that leaves it empty.
        Some(format!(
            "Binding {id} keeps its provider; remove it and bind the capability again to change provider."
        ))
    } else {
        None
    };
    // What was typed, before any copy: a refused form comes back with this, so nothing copied
    // from another binding (its token, or even its address) ever reaches the page.
    let typed_settings = settings.clone();
    // The copy itself, only once every other check has passed: each setting left empty is taken
    // from the chosen binding.
    let mut copied_from: Option<String> = None;
    let mut copied_secrets: Vec<String> = Vec::new();
    if problem.is_none()
        && let Some(src) = reuse_src
    {
        for f in &i.entry.settings {
            if settings.get(&f.key).is_none_or(|v| v.trim().is_empty())
                && let Some(v) = src.settings.get(&f.key)
            {
                let v = v
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string());
                settings.insert(f.key.clone(), v);
                if src.secret_keys.contains(&f.key) || f.kind == SettingKind::Secret {
                    copied_secrets.push(f.key.clone());
                }
            }
        }
        copied_from = Some(src.id);
    }
    let checked = match problem {
        Some(p) => Err(p),
        None => i.entry.check_settings(&settings),
    };
    let settings = match checked {
        Ok(s) => s,
        Err(e) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                Html(page(
                    &reg,
                    "Bind",
                    &bind_form_html(
                        cap,
                        &provider,
                        i,
                        existing.as_ref().filter(|_| editing),
                        &match existing.as_ref().filter(|_| editing) {
                            Some(b) => Some(st.store.binding_audience(&b.id)?),
                            None => None,
                        },
                        &if editing {
                            Vec::new()
                        } else {
                            connection_sources(&st, i, &provider)?
                        },
                        Some(&Typed {
                            id: &id,
                            label: &label,
                            settings: &typed_settings,
                            default: get("default") == "1",
                            reuse: &reuse,
                            audience: audience.clone().and_then(Result::ok),
                        }),
                        Some(&e),
                    ),
                )),
            )
                .into_response());
        }
    };
    // Remember which keys are secret: this manifest's, plus any saved as secret before.
    let mut secret_keys: Vec<String> = i
        .entry
        .secret_keys()
        .map(str::to_string)
        .chain(
            existing
                .as_ref()
                .filter(|b| b.provider == provider)
                .map(|b| b.secret_keys.clone())
                .unwrap_or_default(),
        )
        .chain(copied_secrets.iter().cloned())
        .filter(|k| settings.contains_key(k))
        .collect();
    secret_keys.sort();
    secret_keys.dedup();
    // Said only when a secret was copied: a connection typed in full came from nowhere else.
    let from = copied_from.filter(|_| !copied_secrets.is_empty());
    let saved_id = id.clone();
    st.store.save_binding_from(
        &Binding {
            id,
            capability: cap,
            provider,
            label,
            settings,
            is_default: get("default") == "1",
            secret_keys,
        },
        from.as_deref(),
        ACTOR,
    )?;
    // A changed audience is set (and logged as binding.audience_set); an unchanged one isn't.
    let same = |a: &Audience, b: &Audience| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.iter().all(|r| b.contains(r)) && b.iter().all(|r| a.contains(r)),
        _ => false,
    };
    if let Some(Ok(wanted)) = audience
        && !same(&wanted, &st.store.binding_audience(&saved_id)?)
    {
        st.store
            .set_binding_audience(&saved_id, wanted.as_deref(), ACTOR)?;
    }
    Ok(Redirect::to("/settings").into_response())
}

async fn binding_default(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    let Some(mut b) = st.store.binding(&id)? else {
        return Ok(not_found(st.registry()?.as_ref(), "No such binding."));
    };
    b.is_default = true;
    st.store.save_binding(&b, ACTOR)?;
    Ok(Redirect::to("/settings").into_response())
}

async fn binding_delete(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    guard!(st, headers, true);
    if !st.store.delete_binding(&id, ACTOR)? {
        return Ok(not_found(st.registry()?.as_ref(), "No such binding."));
    }
    Ok(Redirect::to("/settings").into_response())
}

// --- the API --------------------------------------------------------------------------------------

/// The capabilities, their actions, and who provides each. It says nothing about the house, but
/// like every API read it needs a caller (the admin, an agent or a paired screen).
async fn api_capabilities(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if crate::api_caller::caller(&st, &headers)?.is_none() {
        return Ok(crate::api_caller::unauthorized());
    }
    let reg = st.registry()?;
    let caps: Vec<_> = Capability::ALL
        .iter()
        .map(|c| {
            serde_json::json!({
                "id": c.id(),
                "label": c.label(),
                "version": crate::capability::INTERFACE_VERSION,
                "actions": c.actions(),
                "providers": reg.providers(*c).into_iter().map(|(id, i)| serde_json::json!({
                    "id": id,
                    "name": i.entry.name,
                    "source": i.entry.source,
                    "settings": i.entry.settings,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(caps).into_response())
}

/// The bindings, for an admin only (their settings can name the house's services), with secrets
/// redacted.
async fn api_bindings(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Some(r) = crate::api_caller::admin_only(&st, &headers)? {
        return Ok(r);
    }
    let reg = st.registry()?;
    let out: Vec<_> = st
        .store
        .bindings()?
        .into_iter()
        .map(|b| {
            let settings = redacted(&reg, &b);
            serde_json::json!({
                "id": b.id, "capability": b.capability, "provider": b.provider,
                "label": b.label, "default": b.is_default, "settings": settings,
            })
        })
        .collect();
    Ok(Json(out).into_response())
}

/// Bind every capability to the built-in sample data, for an install started from the sample
/// household: status lists to the sample lab, everything else to the sample household.
pub fn bind_samples(store: &crate::store::Store, actor: &str) -> Result<(), StoreError> {
    bind_samples_for(store, actor, "sample-household")
}

/// Bind every capability to the built-in sample data, for an install started from the sample
/// named `sample`. The sample lab's status lists, sensors, tasks lists (its runbook and experiment
/// log) and photos (its cameras) come from the lab, and everything else from the sample household;
/// the household gets the lab's status lists and the rest of its own.
pub fn bind_samples_for(
    store: &crate::store::Store,
    actor: &str,
    sample: &str,
) -> Result<(), StoreError> {
    let lab = sample == "sample-lab";
    for cap in Capability::ALL {
        let provider = match cap {
            Capability::Status => "sample-data/lab",
            Capability::Sensors | Capability::Tasks | Capability::Photos if lab => {
                "sample-data/lab"
            }
            _ => "sample-data/household",
        };
        store.save_binding(
            &Binding {
                id: format!("sample-{}", cap.id().replace('_', "-")),
                capability: cap,
                provider: provider.into(),
                label: format!("Sample {}", cap.label().to_lowercase()),
                settings: Default::default(),
                is_default: true,
                secret_keys: vec![],
            },
            actor,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod admin_limit_tests {
    use super::*;
    use crate::display_web::{Limiter, Policy};
    use std::time::Duration;

    const QUICK: Policy = Policy {
        max_failures: 3,
        window: Duration::from_secs(60),
        first_lockout: Duration::from_secs(1),
        max_lockout: Duration::from_secs(1),
        forgets_after: None,
    };

    #[test]
    fn a_lockout_ends_and_a_right_code_works_again() {
        let l = Limiter::default();
        assert_eq!(admin_try(&l, QUICK, || Ok(false)).unwrap(), AdminTry::Wrong);
        assert_eq!(admin_try(&l, QUICK, || Ok(false)).unwrap(), AdminTry::Wrong);
        // The third wrong code starts the lock-out.
        assert!(matches!(
            admin_try(&l, QUICK, || Ok(false)).unwrap(),
            AdminTry::Locked(_)
        ));
        // While it lasts, even a right code isn't checked.
        let mut checked = false;
        let r = admin_try(&l, QUICK, || {
            checked = true;
            Ok(true)
        })
        .unwrap();
        assert!(matches!(r, AdminTry::Locked(_)) && !checked);
        // It ends: a right code signs in, and the count starts over.
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(
            admin_try(&l, QUICK, || Ok(true)).unwrap(),
            AdminTry::SignedIn
        );
        assert_eq!(admin_try(&l, QUICK, || Ok(false)).unwrap(), AdminTry::Wrong);
    }

    #[test]
    fn the_admin_policy_is_bounded() {
        assert_eq!(ADMIN_POLICY.max_failures, 5);
        assert!(ADMIN_POLICY.max_lockout <= Duration::from_secs(CODE_TTL_SECS as u64));
        assert!(ADMIN_POLICY.first_lockout <= ADMIN_POLICY.max_lockout);
    }
}
