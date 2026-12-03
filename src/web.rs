//! The HTTP server: health endpoints, the first-run setup page, display pages and a read-only API.
//!
//! Pages are plain server-rendered HTML for now; the browser UI (D42) and cards rendered from a
//! view tree (D13) replace the display page in a later step. Nothing here writes after setup:
//! writes arrive together with authentication (pairing codes, PINs and tokens, D17 and D32).

use crate::fixture;
use crate::samples;
use crate::store::{DisplayView, Layout, Store, StoreError};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

pub struct AppState {
    pub store: Store,
    /// The one-time code that first-run setup requires; `None` once the install is set up.
    setup_code: Mutex<Option<String>>,
}

impl AppState {
    pub fn new(store: Store, setup_code: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            store,
            setup_code: Mutex::new(setup_code),
        })
    }

    fn setup_code_matches(&self, given: &str) -> bool {
        let guard = self.setup_code.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_deref() {
            Some(code) => constant_time_eq(
                normalize_code(given).as_bytes(),
                normalize_code(code).as_bytes(),
            ),
            None => false,
        }
    }

    fn clear_setup_code(&self) {
        *self.setup_code.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// A random setup code, two groups of five from an alphabet without look-alike characters (50 bits).
pub fn new_setup_code() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789!";
    // The last alphabet entry is never used: 31 symbols keep it readable; rejection sampling keeps
    // the choice uniform.
    let mut out = String::with_capacity(11);
    let mut buf = [0u8; 1];
    while out.chars().filter(|c| *c != '-').count() < 10 {
        getrandom::fill(&mut buf).expect("the operating system's random source is available");
        let v = buf[0] & 0x1f;
        if v == 31 {
            continue;
        }
        out.push(ALPHABET[v as usize] as char);
        if out.len() == 5 {
            out.push('-');
        }
    }
    out
}

fn normalize_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/", get(index))
        .route("/setup", get(setup_page).post(setup_submit))
        .route("/d/{display}", get(display_page))
        .route("/api/v0/people", get(api_people))
        .route("/api/v0/places", get(api_places))
        .route("/api/v0/displays", get(api_displays))
        .route("/api/v0/displays/{display}", get(api_display))
        .with_state(state)
}

// --- health (D24: probes need no host allowlist and no setup) --------------------------------

async fn healthz() -> &'static str {
    "ok\n"
}

async fn readyz(State(st): State<Arc<AppState>>) -> Response {
    match st.store.ping() {
        Ok(()) => (StatusCode::OK, "ready\n").into_response(),
        Err(e) => {
            tracing::warn!("readiness check failed: {e}");
            (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response()
        }
    }
}

// --- pages --------------------------------------------------------------------------------------

async fn index(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    if !st.store.is_set_up()? {
        return Ok(Redirect::to("/setup").into_response());
    }
    let name = st
        .store
        .install_name()?
        .unwrap_or_else(|| "Den Dash".into());
    let mut body = format!("<h1>{}</h1>", esc(&name));
    let displays = st.store.displays()?;
    if displays.is_empty() {
        body.push_str("<p>No displays yet.</p>");
    } else {
        body.push_str("<h2>Displays</h2><ul>");
        for d in &displays {
            let _ = write!(
                body,
                "<li><a href=\"/d/{id}\">{name}</a> <span class=\"muted\">{place} · {n} scenes</span><br>{purpose}</li>",
                id = esc(&d.id),
                name = esc(&d.name),
                place = esc(&d.place),
                n = d.scenes.len(),
                purpose = esc(&d.purpose),
            );
        }
        body.push_str("</ul>");
    }
    body.push_str("<h2>People</h2><ul>");
    for p in st.store.people()? {
        let kind = p.kind.map(|k| format!(", {k}")).unwrap_or_default();
        let _ = write!(
            body,
            "<li>{} <span class=\"muted\">({}{})</span></li>",
            esc(&p.name),
            esc(&p.role),
            esc(&kind)
        );
    }
    body.push_str("</ul>");
    Ok(Html(page(&name, &body)).into_response())
}

async fn setup_page(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    if st.store.is_set_up()? {
        return Ok(Redirect::to("/").into_response());
    }
    Ok(Html(setup_form(None)).into_response())
}

#[derive(Deserialize)]
struct SetupForm {
    code: String,
    /// A sample's id, or "empty".
    start: String,
    #[serde(default)]
    install_name: String,
    #[serde(default)]
    first_adult: String,
}

async fn setup_submit(
    State(st): State<Arc<AppState>>,
    Form(form): Form<SetupForm>,
) -> Result<Response, AppError> {
    if st.store.is_set_up()? {
        return Ok((
            StatusCode::CONFLICT,
            Html(page(
                "Already set up",
                "<p>This install is already set up.</p>",
            )),
        )
            .into_response());
    }
    if !st.setup_code_matches(&form.code) {
        tracing::warn!("first-run setup refused: wrong setup code");
        return Ok((
            StatusCode::FORBIDDEN,
            Html(setup_form(Some(
                "That setup code is not right. It is printed where Den Dash was started.",
            ))),
        )
            .into_response());
    }
    let result = match (form.start.as_str(), samples::by_id(&form.start)) {
        ("empty", _) => st
            .store
            .install_empty(&form.install_name, &form.first_adult, "setup"),
        (_, Some(text)) => fixture::parse(text)
            .map_err(StoreError::Invalid)
            .and_then(|f| st.store.install_fixture(&f, "setup")),
        _ => Err(StoreError::Invalid("choose how to start".into())),
    };
    match result {
        Ok(()) => {
            st.clear_setup_code();
            tracing::info!("first-run setup complete (start: {})", form.start);
            Ok(Redirect::to("/").into_response())
        }
        Err(StoreError::AlreadySetUp) => Ok((
            StatusCode::CONFLICT,
            Html(page(
                "Already set up",
                "<p>This install is already set up.</p>",
            )),
        )
            .into_response()),
        Err(StoreError::Invalid(msg)) => {
            Ok((StatusCode::BAD_REQUEST, Html(setup_form(Some(&msg)))).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

fn setup_form(error: Option<&str>) -> String {
    let mut body = String::from("<h1>Set up Den Dash</h1>");
    if let Some(msg) = error {
        let _ = write!(body, "<p class=\"error\">{}</p>", esc(msg));
    }
    body.push_str(
        "<form method=\"post\" action=\"/setup\">\
         <p><label>Setup code <input name=\"code\" autocomplete=\"off\" required></label><br>\
         <span class=\"muted\">Printed where Den Dash was started (the terminal or the service log).</span></p>\
         <fieldset><legend>Start with</legend>",
    );
    for (i, (id, label, _)) in samples::SAMPLES.iter().enumerate() {
        let _ = write!(
            body,
            "<p><label><input type=\"radio\" name=\"start\" value=\"{id}\" {checked}> {label}</label></p>",
            checked = if i == 0 { "checked" } else { "" },
            label = esc(label),
            id = esc(id),
        );
    }
    body.push_str(
        "<p><label><input type=\"radio\" name=\"start\" value=\"empty\"> An empty install</label><br>\
         <label>Name of the install <input name=\"install_name\" maxlength=\"80\"></label><br>\
         <label>Your name (the first adult) <input name=\"first_adult\" maxlength=\"80\"></label></p>\
         </fieldset><p><button type=\"submit\">Set up</button></p></form>",
    );
    page("Set up Den Dash", &body)
}

#[derive(Deserialize)]
struct SceneQuery {
    scene: Option<String>,
}

async fn display_page(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<SceneQuery>,
) -> Result<Response, AppError> {
    let Some(d) = st.store.display(&id)? else {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(page("Not found", "<p>No such display.</p>")),
        )
            .into_response());
    };
    let scene_id = q.scene.unwrap_or_else(|| d.home_scene.clone());
    let Some(scene) = d.scenes.iter().find(|s| s.id == scene_id) else {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(page("Not found", "<p>No such scene on this display.</p>")),
        )
            .into_response());
    };
    let body = render_scene(&st.store, &d, &scene.id, &scene.layout)?;
    Ok(Html(display_doc(&d.name, &body)).into_response())
}

fn render_scene(
    store: &Store,
    d: &DisplayView,
    scene_id: &str,
    layout: &Layout,
) -> Result<String, StoreError> {
    let mut out = String::new();
    let _ = write!(
        out,
        "<nav><strong>{}</strong>{}",
        esc(&d.name),
        if d.safe_mode {
            " <span class=\"badge\">safe mode: read-only</span>"
        } else {
            ""
        }
    );
    for s in &d.scenes {
        if s.id == scene_id {
            let _ = write!(out, " <span class=\"current\">{}</span>", esc(&s.name));
        } else {
            let _ = write!(
                out,
                " <a href=\"/d/{}?scene={}\">{}</a>",
                esc(&d.id),
                esc(&s.id),
                esc(&s.name)
            );
        }
    }
    out.push_str("</nav>");
    let _ = write!(
        out,
        "<main class=\"grid\" style=\"grid-template-columns: repeat({c}, 1fr); grid-template-rows: repeat({r}, 1fr);\">",
        c = layout.grid.columns,
        r = layout.grid.rows,
    );
    for card in &layout.cards {
        let _ = write!(
            out,
            "<section class=\"card card-{kind}\" style=\"grid-column: {x} / span {w}; grid-row: {y} / span {h};\">",
            kind = esc(&card.kind),
            x = card.x + 1,
            w = card.w,
            y = card.y + 1,
            h = card.h,
        );
        out.push_str(&render_card(store, card)?);
        out.push_str("</section>");
    }
    out.push_str("</main>");
    Ok(out)
}

fn render_card(store: &Store, card: &fixture::Card) -> Result<String, StoreError> {
    let s = &card.settings;
    Ok(match card.kind.as_str() {
        "clock" => {
            let twelve = s.get("hour_cycle").and_then(|v| v.as_str()) == Some("12h");
            let show_date = s
                .get("show_date")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let now = time::OffsetDateTime::now_utc();
            let clock = if twelve {
                now.format(time::macros::format_description!(
                    "[hour repr:12 padding:none]:[minute] [period]"
                ))
            } else {
                now.format(time::macros::format_description!("[hour]:[minute]"))
            }
            .unwrap_or_default();
            let mut html = format!("<div class=\"clock\">{}</div>", esc(&clock));
            if show_date {
                let date = now
                    .format(time::macros::format_description!(
                        "[weekday], [day padding:none] [month repr:long] [year]"
                    ))
                    .unwrap_or_default();
                let _ = write!(html, "<div class=\"muted\">{} (UTC)</div>", esc(&date));
            }
            html
        }
        "list" => {
            let list_id = s.get("list").and_then(|v| v.as_str()).unwrap_or_default();
            let max = s
                .get("max_items")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            match store.list(list_id)? {
                None => "<p class=\"muted\">(no list)</p>".into(),
                Some(list) => {
                    let mut html = format!("<h3>{}</h3><ul>", esc(&list.name));
                    for item in list.items.iter().take(max.unwrap_or(usize::MAX)) {
                        let _ = write!(html, "<li>{}</li>", esc(&item.text));
                    }
                    html.push_str("</ul>");
                    html
                }
            }
        }
        other => format!("<p class=\"muted\">({} card)</p>", esc(other)),
    })
}

// --- read-only API ------------------------------------------------------------------------------

async fn api_people(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    Ok(Json(st.store.people()?).into_response())
}

async fn api_places(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    Ok(Json(st.store.places()?).into_response())
}

async fn api_displays(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    Ok(Json(st.store.displays()?).into_response())
}

async fn api_display(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    match st.store.display(&id)? {
        Some(d) => Ok(Json(d).into_response()),
        None => Ok((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no such display" })),
        )
            .into_response()),
    }
}

// --- helpers ------------------------------------------------------------------------------------

/// A store failure becomes a 500 with a generic message; the detail goes to the log only.
struct AppError(StoreError);

impl From<StoreError> for AppError {
    fn from(e: StoreError) -> Self {
        AppError(e)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!("request failed: {}", self.0);
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "internal error\n",
        )
            .into_response()
    }
}

/// Escape text for HTML element content and double-quoted attribute values.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

const STYLE: &str = "body{font-family:system-ui,sans-serif;margin:0;padding:1rem;background:#f6f5f2;color:#222}\
    .muted{color:#666}.error{color:#a00}.badge{font-size:.8rem;background:#ddd;border-radius:.3rem;padding:.1rem .4rem}\
    nav{display:flex;gap:1rem;align-items:baseline;margin-bottom:.5rem}nav .current{font-weight:600}\
    .grid{display:grid;gap:.5rem;height:calc(100vh - 4rem)}\
    .card{background:#fff;border-radius:.5rem;padding:.75rem;overflow:hidden}\
    .clock{font-size:clamp(1.5rem,6vw,5rem);font-variant-numeric:tabular-nums}";

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>{}</title><style>{STYLE}</style></head><body>{body}</body></html>",
        esc(title)
    )
}

/// A display page refreshes itself, so the clock and lists stay current without any script.
fn display_doc(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta http-equiv=\"refresh\" content=\"30\">\
         <title>{}</title><style>{STYLE}</style></head><body>{body}</body></html>",
        esc(title)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_codes_are_well_formed_and_differ() {
        let a = new_setup_code();
        let b = new_setup_code();
        assert_eq!(a.len(), 11);
        assert_eq!(a.as_bytes()[5], b'-');
        assert!(a.chars().all(|c| c == '-'
            || (c.is_ascii_alphanumeric() && c != 'I' && c != 'O' && c != '0' && c != '1')));
        assert_ne!(a, b);
    }

    #[test]
    fn setup_code_comparison_ignores_case_and_separators() {
        let st = AppState::new(Store::open_in_memory().unwrap(), Some("ABCDE-FGH23".into()));
        assert!(st.setup_code_matches("abcde fgh23"));
        assert!(st.setup_code_matches("ABCDEFGH23"));
        assert!(!st.setup_code_matches("ABCDE-FGH24"));
        assert!(!st.setup_code_matches(""));
        st.clear_setup_code();
        assert!(!st.setup_code_matches("ABCDE-FGH23"));
    }

    #[test]
    fn esc_escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
