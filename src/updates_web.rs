//! Settings -> Updates (D66, ADR 0009): the updater's channel and mode, **Check now** and
//! **Install now**, what the updater says (its `state.json`), and the notify target its one line
//! goes to. The updater is root's; this page only writes the two small files it reads and shows
//! the one it writes. Every change is a same-origin form `POST` behind the admin session.

use crate::capability::Capability;
use crate::settings::admin;
use crate::store::StoreError;
use crate::store::updates::NotifyTarget;
use crate::updates::{StateRead, read_settings, read_state, state, write_request, write_settings};
use crate::web::{AppError, AppState, esc, page};
use axum::Router;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use std::fmt::Write as _;
use std::sync::Arc;

const ACTOR: &str = "admin";
const PAGE: &str = "/settings/updates";
/// The command that sets the updater up, for a machine without it.
pub const SET_UP: &str = "sudo den-dash-admin updates on";

type Fields = Vec<(String, String)>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route(PAGE, get(updates_page).post(save))
        .route("/settings/updates/check", post(check))
        .route("/settings/updates/install", post(install))
        .route("/settings/updates/dismiss", post(dismiss))
}

fn field<'a>(f: &'a Fields, name: &str) -> Option<&'a str> {
    f.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

/// When, in the household's time zone.
fn when(tz: &jiff::tz::TimeZone, secs: i64) -> String {
    jiff::Timestamp::from_second(secs)
        .map(|t| {
            t.to_zoned(tz.clone())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// The notify services a line can go to now: (binding, its label, `notify.<name>`), from each Home
/// Assistant binding for Voice satellites.
fn notify_offered(st: &AppState) -> Result<Vec<(String, String, String)>, StoreError> {
    let mut out = Vec::new();
    for b in st.store.bindings()? {
        if b.capability != Capability::Voice || b.provider != crate::intent::NOTIFY_PROVIDER {
            continue;
        }
        for n in st.integrations.notify_services(&b) {
            let target = format!("notify.{n}");
            if crate::intent::notify_service(&target).is_some() {
                out.push((b.id.clone(), b.label.clone(), target));
            }
        }
    }
    Ok(out)
}

fn target_value(binding: &str, service: &str) -> String {
    format!("{binding}|{service}")
}

/// The top of Settings: the updater's lines waiting to be dismissed (ADR 0009), if any.
pub fn banner(st: &AppState) -> Result<String, StoreError> {
    let lines = st.store.update_banner()?;
    if lines.is_empty() {
        return Ok(String::new());
    }
    let tz = crate::zone::household(&st.store)?.tz;
    let mut out = String::from("<section class=\"update-banner\"><h2>Updates</h2><ul>");
    for crate::store::updates::BannerLine { at, text, .. } in &lines {
        let _ = write!(
            out,
            "<li><span class=\"muted\">{}</span> {}</li>",
            esc(&when(&tz, *at)),
            esc(text)
        );
    }
    out.push_str(
        "</ul><form method=\"post\" action=\"/settings/updates/dismiss\">\
         <a href=\"/settings/updates\">Settings → Updates</a> \
         <button type=\"submit\">Dismiss</button></form></section>",
    );
    Ok(out)
}

fn render(
    st: &AppState,
    message: Option<(&str, &str)>,
    confirm: Option<&str>,
) -> Result<String, StoreError> {
    let reg = st.registry()?;
    let paths = st.updates.paths();
    let tz = crate::zone::household(&st.store)?.tz;
    let mut body = String::from(
        "<h1>Updates</h1><p><a href=\"/settings\">Settings</a></p>\
         <p class=\"muted\">Den Dash's updater checks for new releases, checks where they came from, \
         makes an export first, and puts the previous version back if the new one doesn't start. It \
         restarts Den Dash only at a quiet moment: never during a clean-up sprint, a running timer \
         or a voice turn.</p>",
    );
    if let Some((class, m)) = message {
        let _ = write!(body, "<p class=\"{class}\">{}</p>", esc(m));
    }
    let read = read_state(&paths.state);
    match &read {
        StateRead::Missing => {
            let _ = write!(
                body,
                "<p>The updater isn't set up on this machine. On a one-line install, set it up with \
                 <code>{SET_UP}</code>. A container or a Helm install updates with a new image or \
                 chart instead.</p>"
            );
        }
        StateRead::Unreadable => body.push_str(
            "<p class=\"error\">The updater's state can't be read. Its journal says more: \
             <code>journalctl -u den-dash-update</code>.</p>",
        ),
        StateRead::Newer(f) => {
            let _ = write!(
                body,
                "<p class=\"error\">The updater is newer than this page (its state's format is {f}): \
                 it is shown once Den Dash is updated too.</p>"
            );
        }
        StateRead::Read(s) => state_section(&mut body, s, &tz, confirm),
    }
    if matches!(read, StateRead::Read(_)) {
        let chosen = read_settings(&paths.settings).unwrap_or(match &read {
            StateRead::Read(s) => state::Settings {
                channel: s.channel,
                mode: s.mode,
            },
            _ => state::Settings::default(),
        });
        let opt = |v: &str, label: &str, on: bool| {
            format!(
                "<option value=\"{v}\"{}>{label}</option>",
                if on { " selected" } else { "" }
            )
        };
        let _ = write!(
            body,
            "<form method=\"post\" action=\"{PAGE}\"><h2>What it does</h2>\
             <p><label>Releases <select name=\"channel\">{}{}</select></label></p>\
             <p><label>Updates <select name=\"mode\">{}{}{}</select></label></p>\
             <p class=\"muted\">Automatic: install what passes the checks, at a quiet moment; a release \
             with steps for you is only offered. Tell me only: check, and show what is available. Off: \
             no checks. Full releases only takes effect once there is one.</p>",
            opt(
                "prerelease",
                "Pre-releases",
                chosen.channel == state::Channel::Prerelease
            ),
            opt(
                "stable",
                "Full releases only",
                chosen.channel == state::Channel::Stable
            ),
            opt(
                "automatic",
                "Automatic",
                chosen.mode == state::Mode::Automatic
            ),
            opt("notify", "Tell me only", chosen.mode == state::Mode::Notify),
            opt("off", "Off", chosen.mode == state::Mode::Off),
        );
    } else {
        let _ = write!(body, "<form method=\"post\" action=\"{PAGE}\">");
    }
    // The notify target.
    let offered = notify_offered(st)?;
    let stored = st.store.update_notify_target()?;
    body.push_str(
        "<h2>Tell a phone</h2><p class=\"muted\">After each automatic install, rollback or hold, one \
         line, through Home Assistant's notify service you pick here (the Home Assistant app on a \
         phone, say). The line also shows at the top of Settings.</p>",
    );
    if offered.is_empty() && stored.is_none() {
        body.push_str(
            "<p class=\"muted\">No notify services: bind Home Assistant for Voice satellites on \
             Settings, and its notify services show here.</p><input type=\"hidden\" name=\"notify\" value=\"\">",
        );
    } else {
        let several = offered
            .iter()
            .map(|(b, _, _)| b)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            > 1;
        let _ = write!(
            body,
            "<p><label>Send to <select name=\"notify\"><option value=\"\"{}>nobody</option>",
            if stored.is_none() { " selected" } else { "" }
        );
        let mut listed_stored = false;
        for (b, label, t) in &offered {
            let on = stored
                .as_ref()
                .is_some_and(|s| &s.binding == b && &s.service == t);
            listed_stored |= on;
            let _ = write!(
                body,
                "<option value=\"{}\"{}>{}{}</option>",
                esc(&target_value(b, t)),
                if on { " selected" } else { "" },
                if several {
                    format!("{}: ", esc(label))
                } else {
                    String::new()
                },
                esc(t)
            );
        }
        if let (Some(s), false) = (&stored, listed_stored) {
            let _ = write!(
                body,
                "<option value=\"{}\" selected>{} (Home Assistant doesn't list it now)</option>",
                esc(&target_value(&s.binding, &s.service)),
                esc(&s.service)
            );
        }
        body.push_str("</select></label></p>");
    }
    body.push_str("<p><button type=\"submit\">Save</button></p></form>");
    Ok(page(&reg, "Updates", &body))
}

/// What the updater says: its state, and Check now and Install now.
fn state_section(
    body: &mut String,
    s: &state::State,
    tz: &jiff::tz::TimeZone,
    confirm: Option<&str>,
) {
    body.push_str("<h2>Now</h2><ul>");
    match &s.installed {
        Some(state::Installed { version, at }) => {
            let _ = write!(
                body,
                "<li>Installed: v{} <span class=\"muted\">(since {})</span></li>",
                esc(version),
                esc(&when(tz, *at))
            );
        }
        None => {
            let _ = write!(
                body,
                "<li>Installed: v{}</li>",
                esc(env!("CARGO_PKG_VERSION"))
            );
        }
    }
    let mode = match (s.settings_ok, s.mode) {
        (false, _) => "off (couldn't read the settings)",
        (true, state::Mode::Automatic) => "automatic",
        (true, state::Mode::Notify) => "tell me only",
        (true, state::Mode::Off) => "off",
    };
    let _ = write!(body, "<li>The updater: {mode}</li>");
    match &s.last_check {
        Some(state::Check { at, ok, result }) => {
            let _ = write!(
                body,
                "<li>Last check: {} <span class=\"{}\">{}</span></li>",
                esc(&when(tz, *at)),
                if *ok { "muted" } else { "error" },
                esc(result)
            );
        }
        None => body.push_str("<li>Last check: not yet</li>"),
    }
    if let Some(r) = &s.last_result {
        let _ = write!(body, "<li>Last result: {}</li>", esc(r));
    }
    if let Some(p) = &s.phase {
        let _ = write!(
            body,
            "<li>Installing v{} over v{}: {} since {}</li>",
            esc(&p.version),
            esc(&p.from),
            esc(&format!("{:?}", p.step).to_lowercase()),
            esc(&when(tz, p.since))
        );
    }
    body.push_str("</ul>");
    if !s.skipped.is_empty() {
        body.push_str("<h3>Skipped</h3><ul>");
        for k in &s.skipped {
            let _ = write!(body, "<li>v{}: {}</li>", esc(&k.version), esc(&k.text));
        }
        body.push_str("</ul>");
    }
    let _ = write!(
        body,
        "<form method=\"post\" action=\"/settings/updates/check\"><button type=\"submit\">Check now</button></form>"
    );
    if let Some(a) = &s.available {
        let _ = write!(
            body,
            "<h2>Available: v{}</h2><p>{}</p>",
            esc(&a.version),
            esc(&a.notes)
        );
        if let Some(steps) = &a.steps {
            let _ = write!(
                body,
                "<p><strong>Steps for whoever runs Den Dash:</strong> {}</p>",
                esc(steps)
            );
        }
        // What can't be checked never unlocks an install (ADR 0009, as #283 tightened it), and a
        // version skipped for its provenance or its checksum is never offered again.
        if let Err(why) = installable(s, a) {
            let _ = write!(body, "<p class=\"muted\">{}</p>", esc(&why));
            return;
        }
        let skipped = s.skipped.iter().find(|k| k.version == a.version);
        match (skipped, confirm) {
            (Some(k), Some(v)) if v == a.version => {
                let _ = write!(
                    body,
                    "<form method=\"post\" action=\"/settings/updates/install\">\
                     <p class=\"error\">v{} failed on this machine ({}): install it anyway?</p>\
                     <input type=\"hidden\" name=\"anyway\" value=\"{}\">\
                     <button type=\"submit\">Install it anyway</button></form>",
                    esc(&a.version),
                    esc(&k.text),
                    esc(&a.version)
                );
            }
            _ => body.push_str(
                "<form method=\"post\" action=\"/settings/updates/install\">\
                 <button type=\"submit\">Install now</button></form>\
                 <p class=\"muted\">It still waits for a quiet moment. Den Dash restarts: this page \
                 and the screens reconnect by themselves.</p>",
            ),
        }
    }
}

async fn updates_page(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, false) {
        return Ok(r);
    }
    Ok(Html(render(&st, None, None)?).into_response())
}

fn bad(st: &AppState, m: &str) -> Result<Response, AppError> {
    Ok((
        StatusCode::BAD_REQUEST,
        Html(render(st, Some(("error", m)), None)?),
    )
        .into_response())
}

/// Save the channel and mode (to the updater's settings file) and the notify target.
async fn save(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let settings = match (field(&f, "channel"), field(&f, "mode")) {
        (None, None) => None,
        (Some(c), Some(m)) => {
            let channel = match c {
                "prerelease" => state::Channel::Prerelease,
                "stable" => state::Channel::Stable,
                _ => return bad(&st, "Pick Pre-releases or Full releases only."),
            };
            let mode = match m {
                "automatic" => state::Mode::Automatic,
                "notify" => state::Mode::Notify,
                "off" => state::Mode::Off,
                _ => return bad(&st, "Pick Automatic, Tell me only or Off."),
            };
            Some(state::Settings { channel, mode })
        }
        _ => return bad(&st, "Pick both what to install and when."),
    };
    // The notify target: nobody, or a notify service Home Assistant lists now (or the one kept).
    let target = match field(&f, "notify").unwrap_or("") {
        "" => None,
        v => {
            let Some((b, t)) = v.split_once('|') else {
                return bad(&st, "Pick a notify service from the list.");
            };
            let kept = st
                .store
                .update_notify_target()?
                .is_some_and(|s| s.binding == b && s.service == t);
            let listed = notify_offered(&st)?
                .iter()
                .any(|(ob, _, ot)| ob == b && ot == t);
            if crate::intent::notify_service(t).is_none() || !(kept || listed) {
                return bad(&st, "Pick a notify service from the list.");
            }
            Some(NotifyTarget {
                binding: b.into(),
                service: t.into(),
            })
        }
    };
    if let Some(s) = settings {
        let path = st.updates.paths().settings;
        if let Err(e) = write_settings(&path, &s) {
            tracing::warn!("writing {}: {e}", path.display());
            return bad(
                &st,
                "The updater's settings couldn't be written; Den Dash's log says why.",
            );
        }
        st.store.log(
            ACTOR,
            "update.settings_changed",
            "",
            &serde_json::json!({ "channel": s.channel, "mode": s.mode }),
        )?;
    }
    if target != st.store.update_notify_target()? {
        st.store.set_update_notify_target(target.as_ref(), ACTOR)?;
    }
    Ok(Redirect::to(PAGE).into_response())
}

/// Ask the updater for `r`: its request file.
fn ask(st: &AppState, r: state::Request) -> Result<Response, AppError> {
    let path = st.updates.paths().request;
    if let Err(e) = write_request(&path, r) {
        tracing::warn!("writing {}: {e}", path.display());
        return bad(
            st,
            "The updater couldn't be asked; Den Dash's log says why.",
        );
    }
    st.store.log(
        ACTOR,
        "update.requested",
        "",
        &serde_json::json!({ "request": r.as_str() }),
    )?;
    Ok(Html(render(
        st,
        Some((
            "muted",
            "Asked; the updater runs within a few seconds. Reload this page to see what it says.",
        )),
        None,
    )?)
    .into_response())
}

async fn check(State(st): State<Arc<AppState>>, headers: HeaderMap) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    if !matches!(read_state(&st.updates.paths().state), StateRead::Read(_)) {
        return bad(&st, "The updater isn't set up on this machine.");
    }
    ask(&st, state::Request::Check)
}

/// Install now: what `available` names. A version that failed here is asked about first.
async fn install(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(f): Form<Fields>,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    let StateRead::Read(s) = read_state(&st.updates.paths().state) else {
        return bad(&st, "The updater isn't set up on this machine.");
    };
    let Some(a) = &s.available else {
        return bad(&st, "Nothing is available to install.");
    };
    if let Err(why) = installable(&s, a) {
        return bad(&st, &why);
    }
    if s.skipped.iter().any(|k| k.version == a.version)
        && field(&f, "anyway") != Some(a.version.as_str())
    {
        return Ok(Html(render(&st, None, Some(&a.version))?).into_response());
    }
    ask(&st, state::Request::Install)
}

/// Whether Install now may be offered for `a`, and why not: only a release whose provenance checked
/// out, and, if it was skipped, only for a failure on this machine (it may be asked about again).
/// A version skipped as tampered (its provenance, its checksum twice) or for a reason this build
/// doesn't know is never offered.
fn installable(s: &state::State, a: &state::Available) -> Result<(), String> {
    if !a.verified {
        return Err(format!(
            "Where v{} came from can't be checked here, so it can't be installed from this page: \
             update by hand with the installer, or wait until this device's version can check it.",
            a.version
        ));
    }
    match s
        .skipped
        .iter()
        .find(|k| k.version == a.version)
        .map(|k| k.reason)
    {
        None
        | Some(
            state::Reason::NoAnswer
            | state::Reason::MigrationFailed
            | state::Reason::SelfTestFailed
            | state::Reason::WontStart,
        ) => Ok(()),
        Some(_) => Err(format!(
            "v{} was skipped and isn't offered again: {}",
            a.version,
            s.skipped
                .iter()
                .find(|k| k.version == a.version)
                .map(|k| k.text.as_str())
                .unwrap_or("")
        )),
    }
}

async fn dismiss(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    if let Err(r) = admin(&st, &headers, true) {
        return Ok(r);
    }
    st.store.dismiss_update_banner(ACTOR)?;
    Ok(Redirect::to("/settings").into_response())
}
