//! The HTTP server: health endpoints, the first-run setup page, display pages and a read-only API.
//!
//! Cards come from packs: each card's template renders to a view tree (D13). A display page is
//! the browser renderer (D42, `crate::ui`) on top of this module's server-drawn HTML: the HTML is
//! the first paint and the fallback without scripts, then the renderer draws the same view trees
//! from the JSON API and keeps them fresh. Nothing here writes after setup: writes,
//! including installing packs from the browser, arrive together with authentication (pairing
//! codes, PINs and tokens, D17 and D32). Until then packs are installed with `den-dash pack`.

use crate::api_caller::{Caller, caller, unauthorized};
use crate::capability::{Capability, provider};
use crate::fixture;
use crate::pack::{self, DataSource, Registry, View};
use crate::samples;
use crate::store::{DisplayView, Layout, Store, StoreError};
use crate::ui;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// How long a stop waits for requests still being answered before it drops them.
pub const DRAIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Serve until `stop` resolves (SIGTERM or Ctrl-C), then stop promptly: no new connections;
/// long-lived responses (a display's event stream, an assistant's answer) end at once, so their
/// clients reconnect to the next process; other requests get up to [`DRAIN`] to finish and are
/// then dropped; the integrations' connections are closed. A stop never waits on a screen that
/// stays connected.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
    stop: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let signalled = {
        let state = state.clone();
        async move {
            stop.await;
            tracing::info!("shutting down");
            state.begin_shutdown();
        }
    };
    // The client's address is read by a kiosk's attach, which must come from this machine itself
    // (crate::kiosk::local), and by the screens' network allowlist when it is set
    // (crate::display_networks).
    let served = axum::serve(
        listener,
        router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(signalled);
    let mut stopping = state.shutting_down();
    let bounded = async move {
        let _ = stopping.wait_for(|s| *s).await;
        tokio::time::sleep(DRAIN).await;
    };
    tokio::select! {
        r = served => r?,
        _ = bounded => tracing::warn!(
            "requests still open {} s after the stop began: dropped",
            DRAIN.as_secs()
        ),
    }
    state.integrations.close_all();
    Ok(())
}

/// `stream`, ended as soon as the server begins to stop: for a response that may stay open for
/// minutes or all day (a display's event stream, an assistant's answer), so a stop never waits on
/// it. Its client reconnects to the next process.
pub fn until_shutdown<S: futures_util::Stream>(
    st: &AppState,
    stream: S,
) -> impl futures_util::Stream<Item = S::Item> + use<S> {
    use futures_util::StreamExt as _;
    let mut down = st.shutting_down();
    stream.take_until(async move {
        let _ = down.wait_for(|stopping| *stopping).await;
    })
}

pub struct AppState {
    pub store: Store,
    /// The photo each display's screen shows now (binding, photo), as its page reports it: the
    /// picture "this picture" means. Kept in memory; a restart forgets it until the next report.
    showing: Mutex<std::collections::HashMap<String, (String, String)>>,
    /// Set when the server is stopping: long-lived responses (a display's event stream, an
    /// assistant's answer) end at once, so the process can exit and screens reconnect to the next.
    shutdown: tokio::sync::watch::Sender<bool>,
    /// The one-time code that first-run setup requires; `None` once the install is set up.
    setup_code: Mutex<Option<String>>,
    /// Where the setup code was written instead of printed (see `keep_setup_code_in`), removed
    /// once setup is done.
    setup_code_file: Mutex<Option<PathBuf>>,
    /// Where installed packs live; `None` serves the built-in packs only.
    packs_dir: Option<PathBuf>,
    /// The packs in use, and the store's `packs_rev` they were loaded at.
    /// The packs in use: the `packs_rev` they were loaded at, and when the theme rules were last
    /// looked at (the theme a rule picks can change at midnight with no new revision).
    registry: Mutex<Option<(i64, Arc<Registry>, std::time::Instant)>>,
    /// Carries out intents that may run (D44).
    pub executor: Box<dyn crate::intent::Executor>,
    /// Runs component integrations and caches what they read.
    pub integrations: Arc<crate::integration_host::Integrations>,
    /// Wrong pairing codes and PINs, per display (D32, D37).
    pub(crate) limits: crate::display_web::Limiter,
    /// Pairing codes dropped because the admin's browser held them, recognised for a while.
    pub(crate) dropped_codes: crate::display_web::DroppedCodes,
    /// Pictures served at /media: kept for a while, and fetched a few at a time.
    pub pictures: crate::media::Pictures,
    /// The asks an assistant is answering now, by display: what its service actor may do and see
    /// over MCP meanwhile is held to those displays' audiences (crate::assistant::Asks).
    pub asks: crate::assistant::Asks,
    /// What each display's screens should hear at once (crate::display_events).
    pub display_events: crate::display_events::DisplayEvents,
    /// Who hears when a display's ear changes (crate::voice).
    pub(crate) voice: crate::voice::Hub,
    /// Events displays added themselves, for their Undo (crate::display_web::RecentAdds).
    pub(crate) recent_adds: crate::display_web::RecentAdds,
    /// Kiosk tickets waiting to be spent (ADR 0003, crate::kiosk).
    pub(crate) kiosk: crate::kiosk::Kiosk,
    /// The networks screens may connect from (`--display-networks`); unset, any.
    display_networks: std::sync::OnceLock<crate::display_networks::Networks>,
    /// Automatic updates' files and what the web app keeps for them (D66, crate::updates).
    pub updates: crate::updates::Updates,
}

impl AppState {
    /// Display `display`'s screen shows photo `photo` of binding `binding` now, or (`None`) none.
    pub fn set_showing(&self, display: &str, photo: Option<(String, String)>) {
        let mut m = self.showing.lock().unwrap_or_else(|p| p.into_inner());
        match photo {
            Some(p) => m.insert(display.to_string(), p),
            None => m.remove(display),
        };
    }

    /// The photo display `display`'s screen shows now: (binding, photo).
    pub fn showing(&self, display: &str) -> Option<(String, String)> {
        self.showing
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(display)
            .cloned()
    }

    /// The server is stopping: end every long-lived response now (see [`until_shutdown`]).
    pub fn begin_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Whether the server is stopping, to wait on.
    pub fn shutting_down(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    /// A server that uses the built-in packs only.
    pub fn new(store: Store, setup_code: Option<String>) -> Arc<Self> {
        Self::with_packs(store, setup_code, None)
    }

    /// A server that also uses the packs installed under `packs_dir`.
    pub fn with_packs(
        store: Store,
        setup_code: Option<String>,
        packs_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        // One host for the executor and the cards, so a sample list item ticked off shows as done.
        let integrations = Arc::new(crate::integration_host::Integrations::inert());
        Self::with_integrations(
            store,
            setup_code,
            packs_dir,
            Box::new(crate::intent::Providers::new(integrations.clone())),
            integrations,
        )
    }

    /// A server that carries out intents with `executor` (tests use a recording one).
    pub fn with_executor(
        store: Store,
        setup_code: Option<String>,
        packs_dir: Option<PathBuf>,
        executor: Box<dyn crate::intent::Executor>,
    ) -> Arc<Self> {
        Self::with_integrations(
            store,
            setup_code,
            packs_dir,
            executor,
            Arc::new(crate::integration_host::Integrations::inert()),
        )
    }

    /// A server with everything given: the one `den-dash` runs, with integrations polling.
    pub fn with_integrations(
        store: Store,
        setup_code: Option<String>,
        packs_dir: Option<PathBuf>,
        executor: Box<dyn crate::intent::Executor>,
        integrations: Arc<crate::integration_host::Integrations>,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            setup_code: Mutex::new(setup_code),
            packs_dir,
            registry: Mutex::new(None),
            executor,
            integrations,
            limits: Default::default(),
            dropped_codes: Default::default(),
            setup_code_file: Mutex::new(None),
            pictures: Default::default(),
            asks: Default::default(),
            display_events: Default::default(),
            shutdown: tokio::sync::watch::channel(false).0,
            showing: Mutex::default(),
            voice: Default::default(),
            recent_adds: Default::default(),
            kiosk: Default::default(),
            display_networks: std::sync::OnceLock::new(),
            updates: Default::default(),
        })
    }

    /// Take `at` for now, whatever the real clock says: the store's clock ([`Store::fix_clock`]),
    /// which the cards, the intent path and the event log all read.
    pub fn fix_clock(&self, at: jiff::Timestamp) {
        if let Err(e) = self.store.fix_clock(at) {
            tracing::warn!("fixing the clock: {e}");
        }
        // The date may have moved a theme rule on: look at the rules again at the next request.
        if let Some((_, _, checked)) = self
            .registry
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
        {
            *checked = std::time::Instant::now() - std::time::Duration::from_secs(3600);
        }
    }

    /// Hold screens' routes to these networks (`--display-networks`, crate::display_networks). Set
    /// once, at start; a second call changes nothing.
    pub fn set_display_networks(&self, nets: crate::display_networks::Networks) {
        let _ = self.display_networks.set(nets);
    }

    /// The networks screens may connect from, when the allowlist is set.
    pub fn display_networks(&self) -> Option<&crate::display_networks::Networks> {
        self.display_networks.get()
    }

    /// Now, as Den Dash takes it: the store's clock ([`Store::now`]).
    pub fn now(&self) -> jiff::Timestamp {
        self.store.now()
    }

    /// The packs in use, reloaded when `den-dash pack` or `den-dash theme` has changed them.
    pub fn registry(&self) -> Result<Arc<Registry>, StoreError> {
        Ok(self.registry_at()?.1)
    }

    /// The packs in use and the `packs_rev` they were loaded at, which names a theme's files
    /// (crate::theme_web).
    pub fn registry_at(&self) -> Result<(i64, Arc<Registry>), StoreError> {
        /// How often the theme rules are looked at again with no new revision.
        const RECHECK: std::time::Duration = std::time::Duration::from_secs(60);
        let rev = self.store.packs_rev()?;
        let mut guard = self.registry.lock().unwrap_or_else(|p| p.into_inner());
        let mut current = match guard.as_ref() {
            Some((at, r, checked)) if *at == rev => {
                if checked.elapsed() < RECHECK {
                    return Ok((rev, r.clone()));
                }
                r.clone()
            }
            _ => Arc::new(self.load_registry(self.store.active_theme()?.as_deref())?),
        };
        // A theme rule that holds today picks the theme; else the one chosen with
        // `den-dash theme use` (crate::theme_rules).
        let rules = self.store.theme_rules()?;
        let wanted = if rules.is_empty() {
            None
        } else {
            let has = |t: &str| current.pack(t).is_some_and(|p| p.theme.is_some());
            crate::theme_rules::in_effect(&rules, crate::theme_rules::date_vars(&self.store)?, has)
                .map(|(_, t)| t)
        };
        let wanted = match wanted {
            Some(t) => Some(t),
            None => self.store.active_theme()?,
        };
        let wanted_id = wanted.as_deref().unwrap_or(crate::pack::DEFAULT_THEME);
        // Only for a theme that is there: a chosen one since removed stays on what the registry
        // fell back to, rather than reloading every minute.
        let mut rev = rev;
        if current.theme_id() != wanted_id
            && current.pack(wanted_id).is_some_and(|p| p.theme.is_some())
        {
            let switched_by_date = guard.as_ref().is_some_and(|(at, _, _)| *at == rev);
            current = Arc::new(self.load_registry(wanted.as_deref())?);
            // The date moved a rule on, with nothing saved: a new revision, so the theme's file
            // addresses (/theme/<rev>/...) change and screens load the new theme's art and fonts.
            if switched_by_date {
                rev = self.store.bump_packs_rev()?;
            }
        }
        *guard = Some((rev, current.clone(), std::time::Instant::now()));
        Ok((rev, current))
    }

    fn load_registry(&self, theme: Option<&str>) -> Result<Registry, StoreError> {
        Ok(match &self.packs_dir {
            Some(dir) => Registry::load(&self.store.installed_packs()?, dir, theme),
            None => Registry::load(&[], std::path::Path::new(""), theme),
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
        if let Some(f) = self
            .setup_code_file
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            let _ = std::fs::remove_file(f);
        }
    }

    /// The setup code was written to `path` rather than printed: remove it once setup is done.
    pub fn keep_setup_code_in(&self, path: PathBuf) {
        *self
            .setup_code_file
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(path);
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

pub(crate) fn normalize_code(code: &str) -> String {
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
        .route("/d/{display}/attach", get(crate::kiosk::attach))
        .route("/ui/app.js", get(ui_js))
        .route("/ui/app.css", get(ui_css))
        .route("/ui/base.css", get(base_css))
        .route("/theme.css", get(theme_css))
        .route("/theme/{rev}/{kind}/{slot}", get(crate::theme_web::file))
        .route("/api/v0/people", get(api_people))
        .route("/api/v0/places", get(api_places))
        .route("/api/v0/displays", get(api_displays))
        .route("/api/v0/displays/{display}", get(api_display))
        .route("/api/v0/displays/{display}/scenes/{scene}", get(api_scene))
        .route("/api/v0/packs", get(api_packs))
        .route("/media/{binding}/{id}", get(crate::media::media))
        .route("/media/{binding}/{id}/clip", get(crate::media::clip))
        .merge(crate::settings::routes())
        .merge(crate::display_web::routes())
        .merge(crate::household_web::routes())
        .merge(crate::chores_web::routes())
        .merge(crate::intent_web::routes())
        .merge(crate::ledger_web::routes())
        .merge(crate::rewards_web::routes())
        .merge(crate::notes_web::routes())
        .merge(crate::practice_web::routes())
        .merge(crate::sprint_web::routes())
        .merge(crate::updates_web::routes())
        .merge(crate::mcp::routes())
        .merge(crate::assistant::routes())
        .merge(crate::display_events::routes())
        .merge(crate::agents_web::routes())
        .merge(crate::photos_web::routes())
        .merge(crate::push::routes())
        // Screens' routes, held to --display-networks when it is set (crate::display_networks).
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::display_networks::guard,
        ))
        .with_state(state)
}

/// This server process's start: a different random value after every restart, so a screen can tell
/// that the server went away and came back (and refresh everything), as the version tells it a new
/// screen script ships (and reloads the page). Random, so it says nothing about when or as which
/// process the server started.
pub fn start_id() -> &'static str {
    static START: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    START.get_or_init(|| crate::settings::new_token()[..16].to_string())
}

/// /readyz says which version answered and since when it has run (`start_id`): the one place a
/// screen's watch reads them. No other route says (#75: strangers learn nothing they needn't).
fn server_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        "x-den-dash-version",
        header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    if let Ok(v) = header::HeaderValue::from_str(start_id()) {
        h.insert("x-den-dash-start", v);
    }
    res
}

// --- health (D24: probes need no host allowlist and no setup) --------------------------------

async fn healthz() -> &'static str {
    "ok\n"
}

async fn readyz(State(st): State<Arc<AppState>>) -> Response {
    server_headers(match st.store.ping() {
        Ok(()) => (StatusCode::OK, "ready\n").into_response(),
        Err(e) => {
            tracing::warn!("readiness check failed: {e}");
            (StatusCode::SERVICE_UNAVAILABLE, "not ready\n").into_response()
        }
    })
}

// --- pages --------------------------------------------------------------------------------------

async fn index(
    State(st): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    if !st.store.is_set_up()? {
        return Ok(Redirect::to("/setup").into_response());
    }
    let name = st
        .store
        .install_name()?
        .unwrap_or_else(|| "Den Dash".into());
    let mut body = format!("<h1>{}</h1>", esc(&name));
    let steps = st.store.first_steps()?;
    if !steps.done() {
        body.push_str(&next_steps(
            steps,
            crate::settings::signed_in(&st, &headers)?,
        ));
    }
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
    Ok(Html(page(st.registry()?.as_ref(), &name, &body)).into_response())
}

/// Where the install guide says how to get an admin code.
pub const ADMIN_CODE_DOC: &str =
    "https://github.com/RobotDen/den-dash/blob/main/docs/install.md#getting-an-admin-code";

/// The walkthroughs for connecting Home Assistant, calendars, Immich and Music Assistant.
pub const INTEGRATIONS_DOC: &str =
    "https://github.com/RobotDen/den-dash/blob/main/docs/integrations/README.md";

/// What to do next on a new install, until [`crate::store::FirstSteps::done`]: get an admin code,
/// sign in and pair a screen, connect a service. A step already done is marked so; the one to
/// do now has the large button.
fn next_steps(steps: crate::store::FirstSteps, signed_in: bool) -> String {
    let admin = steps.admin || signed_in;
    let list = [
        (
            admin,
            format!(
                "<span><strong>Get an admin code</strong> on the machine Den Dash runs on.</span>\
                 <a class=\"step-action\" href=\"{ADMIN_CODE_DOC}\">How</a>"
            ),
        ),
        (
            admin && steps.paired > 0,
            "<span><strong>Sign in, then pair this screen:</strong> open a display here, and enter \
             the code it shows under Settings, Displays.</span>\
             <a class=\"step-action\" href=\"/admin\">Sign in</a>"
                .to_string(),
        ),
        (
            steps.bound > 0,
            format!(
                "<span><strong>Connect Home Assistant</strong> and your other services \
                 (<a href=\"{INTEGRATIONS_DOC}\">step by step</a>).</span>\
                 <a class=\"step-action\" href=\"/settings\">Settings</a>"
            ),
        ),
    ];
    let now = list.iter().position(|(done, _)| !done);
    let mut out = String::from(
        "<section class=\"next-steps card\" aria-labelledby=\"next-steps\">\
         <h2 id=\"next-steps\">Next steps</h2><ol>",
    );
    for (i, (done, text)) in list.iter().enumerate() {
        let class = if *done {
            "done"
        } else if Some(i) == now {
            "now"
        } else {
            "later"
        };
        let _ = write!(out, "<li class=\"{class}\">{text}</li>");
    }
    out.push_str("</ol></section>");
    out
}

async fn setup_page(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    if st.store.is_set_up()? {
        return Ok(Redirect::to("/").into_response());
    }
    Ok(Html(setup_form(st.registry()?.as_ref(), None)).into_response())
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
                st.registry()?.as_ref(),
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
            Html(setup_form(
                st.registry()?.as_ref(),
                Some("That setup code is not right. It is printed where Den Dash was started."),
            )),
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
            // A sample install starts with its capabilities bound to the sample data.
            if form.start != "empty" {
                crate::settings::bind_samples_for(&st.store, "setup", &form.start)?;
            }
            tracing::info!("first-run setup complete (start: {})", form.start);
            Ok(Redirect::to("/").into_response())
        }
        Err(StoreError::AlreadySetUp) => Ok((
            StatusCode::CONFLICT,
            Html(page(
                st.registry()?.as_ref(),
                "Already set up",
                "<p>This install is already set up.</p>",
            )),
        )
            .into_response()),
        Err(StoreError::Invalid(msg)) => Ok((
            StatusCode::BAD_REQUEST,
            Html(setup_form(st.registry()?.as_ref(), Some(&msg))),
        )
            .into_response()),
        Err(e) => Err(e.into()),
    }
}

fn setup_form(reg: &Registry, error: Option<&str>) -> String {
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
    page(reg, "Set up Den Dash", &body)
}

#[derive(Deserialize)]
struct SceneQuery {
    scene: Option<String>,
}

async fn display_page(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<SceneQuery>,
    headers: axum::http::HeaderMap,
    uri: axum::http::Uri,
) -> Result<Response, AppError> {
    let reg = st.registry()?;
    let Some(mut d) = st.store.display(&id)? else {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(page(&reg, "Not found", "<p>No such display.</p>")),
        )
            .into_response());
    };
    crate::theme_web::words_for_scenes(&st.store, &reg, &mut d)?;
    // Only this display's paired screens and the admin see it; anyone else is shown a code (D32).
    let Some(access) = crate::display_web::access(&st, &headers, &id)? else {
        let back = uri
            .path_and_query()
            .map(|p| p.as_str().to_string())
            .unwrap_or_else(|| format!("/d/{id}"));
        return Ok(crate::display_web::pair_screen(&st, &headers, &d, &back)?);
    };
    let scene_id = q.scene.unwrap_or_else(|| d.home_scene.clone());
    let Some(scene) = d.scenes.iter().find(|s| s.id == scene_id) else {
        return Ok((
            StatusCode::NOT_FOUND,
            Html(page(
                &reg,
                "Not found",
                "<p>No such scene on this display.</p>",
            )),
        )
            .into_response());
    };
    let mut body = render_scene(
        &st.store,
        &reg,
        &st.integrations,
        &d,
        &scene.id,
        &scene.layout,
        st.now(),
        matches!(access, crate::display_web::Access::Device { .. }),
    )?;
    // The admin's browser previews the display: say so, and why it can't be one of its screens.
    if matches!(access, crate::display_web::Access::Admin) {
        body.insert_str(
            0,
            &format!(
                "<p class=\"dd-preview-note\">{}</p>",
                esc(crate::display_web::ADMIN_BROWSER_NOTE)
            ),
        );
    }
    let mut res =
        ui::with_display_csp(Html(display_doc(&d.name, &body, scene.layout.dim)).into_response());
    if let crate::display_web::Access::Device { token, .. } = &access
        && let Ok(v) = crate::display_web::renew_device_cookie(&headers, token).parse()
    {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    // The admin's browser may still hold a code it was shown before signing in: drop it.
    if matches!(access, crate::display_web::Access::Admin) {
        for c in crate::display_web::drop_admin_pairing(&st, &headers)? {
            if let Ok(v) = c.parse() {
                res.headers_mut().append(header::SET_COOKIE, v);
            }
        }
    }
    Ok(res)
}

async fn ui_js() -> Response {
    ui::asset("text/javascript; charset=utf-8", ui::APP_JS)
}

async fn ui_css() -> Response {
    ui::asset("text/css; charset=utf-8", ui::APP_CSS)
}

/// The server-drawn pages' own style sheet, for display pages (which may not carry inline styles).
async fn base_css() -> Response {
    ui::asset("text/css; charset=utf-8", STYLE)
}

/// The active theme's tokens as a style sheet, with its fonts and art (crate::theme_web).
async fn theme_css(State(st): State<Arc<AppState>>) -> Result<Response, AppError> {
    let (rev, reg) = st.registry_at()?;
    Ok(ui::asset(
        "text/css; charset=utf-8",
        crate::theme_web::css(rev, &reg),
    ))
}

#[allow(clippy::too_many_arguments)]
fn render_scene(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    d: &DisplayView,
    scene_id: &str,
    layout: &Layout,
    now: jiff::Timestamp,
    for_screen: bool,
) -> Result<String, StoreError> {
    let zone = crate::zone::household(store)?;
    let mut out = String::new();
    let _ = write!(
        out,
        "<nav><strong>{}</strong>{}",
        esc(&d.name),
        match (d.safe_mode, d.while_locked) {
            (false, _) => "",
            // D59: what the PIN is for, on this display.
            (true, crate::fixture::WhileLocked::Everyday) => {
                " <span class=\"badge\">safe mode: the PIN is for changes that need an adult</span>"
            }
            (true, crate::fixture::WhileLocked::Pin) =>
                " <span class=\"badge\">safe mode: read-only</span>",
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
    for sc in scene_cards(store, reg, ints, d, layout, &zone.tz, now, for_screen)? {
        let card = &sc.card;
        let _ = write!(
            out,
            "<section class=\"card card-{kind}\" style=\"grid-column: {x} / span {w}; grid-row: {y} / span {h};\">",
            kind = esc(&card.kind),
            x = card.x + 1,
            w = card.w,
            y = card.y + 1,
            h = card.h,
        );
        if sc.unbound {
            out.push_str(
                "<p class=\"v-text v-caption dd-unbound\">Only you see this: nothing is connected to this card. Connect it on Settings.</p>",
            );
        }
        match &sc.view {
            Some(view) => draw(view, &mut out),
            None => out.push_str("<p class=\"v-text v-caption\">This card is not available.</p>"),
        }
        out.push_str("</section>");
    }
    out.push_str("</main>");
    Ok(out)
}

/// One card of a scene as a screen or the admin's preview gets it.
pub(crate) struct ShownCard<'a> {
    pub card: std::borrow::Cow<'a, fixture::Card>,
    pub view: Option<View>,
    /// A capability card with nothing bound: a screen leaves it out; the admin's preview shows it
    /// with a hint.
    pub unbound: bool,
}

/// Whether a card asks for a capability that nothing is bound to (no binding named by its settings
/// and no default one), and would only say "No ... is connected". A picture show isn't: with nothing
/// to show it shows the time. Nor is a timers card: Den Dash's own timers need no binding.
fn unbound(store: &Store, reg: &Registry, card: &fixture::Card) -> Result<bool, StoreError> {
    let Some(c) = reg.card(&card.kind) else {
        return Ok(false);
    };
    let DataSource::Capability(cap) = c.entry.data else {
        return Ok(false);
    };
    if matches!(
        card.settings.get("show").and_then(|v| v.as_str()),
        Some("slideshow" | "this-day")
    ) {
        return Ok(false);
    }
    // Den Dash keeps timers itself (crate::timers): a timers card always has something to show.
    if cap == Capability::Timers {
        return Ok(false);
    }
    // Nor a tasks card that shows Den Dash's chores (every list, or its list) while it keeps
    // some (crate::chores). A card for another list (the groceries) still needs a binding.
    if cap == Capability::Tasks
        && card
            .settings
            .get("list")
            .and_then(|v| v.as_str())
            .is_none_or(|l| l == crate::chores::LIST)
        && store.has_chores()?
    {
        return Ok(false);
    }
    let bound = match card.settings.get("binding").and_then(|v| v.as_str()) {
        Some(id) => store.binding(id)?.is_some_and(|b| b.capability == cap),
        None => store.default_binding(cap)?.is_some(),
    };
    Ok(!bound)
}

/// A scene's cards for a screen (`for_screen`) or the admin's preview. A screen gets no card that
/// would only say nothing is connected: an unbound board never shows a wall of empty boxes. On a
/// fresh install, with nothing bound at all, it gets one calm card that says what to do instead, in
/// the largest space the left-out cards leave.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scene_cards<'a>(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    d: &DisplayView,
    layout: &'a Layout,
    tz: &jiff::tz::TimeZone,
    now: jiff::Timestamp,
    for_screen: bool,
) -> Result<Vec<ShownCard<'a>>, StoreError> {
    let mut out = Vec::new();
    let mut left_out: Vec<&fixture::Card> = Vec::new();
    for c in &layout.cards {
        let unbound = unbound(store, reg, c)?;
        if unbound && for_screen {
            left_out.push(c);
            continue;
        }
        out.push(ShownCard {
            card: std::borrow::Cow::Borrowed(c),
            view: card_view(store, reg, ints, c, Some(d), tz, now)?,
            unbound,
        });
    }
    if let Some(at) = left_out.iter().max_by_key(|c| c.w * c.h)
        && store.bindings()?.is_empty()
    {
        let kept: Vec<&fixture::Card> = out.iter().map(|s| s.card.as_ref()).collect();
        let (x, y, w, h) =
            largest_free(&layout.grid, &kept, &left_out).unwrap_or((at.x, at.y, at.w, at.h));
        out.push(ShownCard {
            card: std::borrow::Cow::Owned(fixture::Card {
                id: "set-up".into(),
                kind: "set-up".into(),
                x,
                y,
                w,
                h,
                settings: serde_json::json!({}),
            }),
            view: Some(set_up_view()),
            unbound: false,
        });
    }
    Ok(out)
}

/// The largest rectangle of the grid made of cells that one of `within` covered and none of
/// `cards` covers, as (x, y, w, h): the first in reading order among the largest. `None` when
/// there is no such cell.
fn largest_free(
    grid: &fixture::Grid,
    cards: &[&fixture::Card],
    within: &[&fixture::Card],
) -> Option<(u32, u32, u32, u32)> {
    let (cols, rows) = (grid.columns.min(64), grid.rows.min(64));
    let on = |c: &fixture::Card, cx: u32, cy: u32| {
        cx >= c.x && cx < c.x + c.w && cy >= c.y && cy < c.y + c.h
    };
    let taken = |cx: u32, cy: u32| {
        cards.iter().any(|c| on(c, cx, cy)) || !within.iter().any(|c| on(c, cx, cy))
    };
    // From each top-left cell, grow down a row at a time; each row can only narrow the widest
    // free width, so a rectangle is never checked twice (cubic in the grid's side, not quartic).
    let mut best: Option<(u32, u32, u32, u32)> = None;
    for y in 0..rows {
        for x in 0..cols {
            let mut width = cols - x;
            for h in 1..=rows - y {
                let row = y + h - 1;
                width = (0..width).find(|&w| taken(x + w, row)).unwrap_or(width);
                if width == 0 {
                    break;
                }
                if best.is_none_or(|(_, _, bw, bh)| width * h > bw * bh) {
                    best = Some((x, y, width, h));
                }
            }
        }
    }
    best
}

/// The calm card an unbound board shows in place of its empty ones.
fn set_up_view() -> View {
    use crate::pack::view::{Direction, TextStyle};
    let text = |style: TextStyle, text: &str| View::Text {
        style,
        text: text.into(),
    };
    View::Stack {
        direction: Direction::Column,
        sheet: false,
        children: vec![
            text(TextStyle::Title, "Nearly ready"),
            text(TextStyle::Body, "Nothing is connected to this display yet."),
            text(
                TextStyle::Caption,
                "An adult can connect a calendar, the weather and more on Settings, from a phone or a computer.",
            ),
        ],
    }
}

/// Render a card's view tree: find its template in the packs, hand it the data its source names,
/// and render. `None` when no pack provides the card's kind.
fn card_view(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    card: &fixture::Card,
    display: Option<&DisplayView>,
    tz: &jiff::tz::TimeZone,
    now: jiff::Timestamp,
) -> Result<Option<View>, StoreError> {
    let Some(c) = reg.card(&card.kind) else {
        return Ok(None);
    };
    let place = match display {
        Some(d) => display_place(store, d)?,
        None => None,
    };
    let extra = match c.entry.data {
        DataSource::Time => serde_json::json!({
            "now": now.to_string(),
        }),
        // The household's balances (D16): whoever sees the card sees everyone's, as on a fridge.
        DataSource::Ledger => {
            serde_json::json!({ "ledger": crate::ledger::report(store, reg, 5)? })
        }
        // The household's rewards (D50, ADR 0005): like the balances, whoever sees the card sees
        // everyone's requests; the panel of their own coins only for the person this screen is
        // unlocked as (D49). The last day's answers.
        DataSource::Rewards => {
            // Household-facing unless an adult chooses (D50, as approved): who asked for what, and
            // their coins, are the household's. A display that guests see shows nothing of it, and
            // nothing is read, until **Show rewards here** is on for it.
            if let Some(d) = display.filter(|d| !shows_rewards(d)) {
                use crate::pack::view::TextStyle;
                // Why: an adult turned it off here, or guests see this display.
                let text = if d.show_rewards == Some(false) {
                    "Rewards are turned off on this display. An adult can turn on Show rewards \
                     here on Settings → Displays."
                } else {
                    "Not shown on a display guests see: rewards are the household's. An adult \
                     can turn on Show rewards here on Settings → Displays."
                };
                return Ok(Some(View::Text {
                    text: text.into(),
                    style: TextStyle::Caption,
                }));
            }
            let viewer = display.and_then(|d| d.viewer.as_deref());
            let since = now.as_second() - 24 * 60 * 60;
            serde_json::json!({ "rewards": store.rewards_board(viewer, since)? })
        }
        // The typed notes (D53, ADR 0006): household-facing, as rewards are; a private one's text
        // only for the person this screen is unlocked as.
        DataSource::Notes => {
            if let Some(d) = display.filter(|d| !crate::notes::shown_on(d)) {
                let text = if d.show_notes == Some(false) {
                    "Notes are turned off on this display. An adult can turn on Show notes here on \
                     Settings → Displays."
                } else {
                    "Not shown on a display guests see: notes are the household's. An adult can \
                     turn on Show notes here on Settings → Displays."
                };
                return Ok(Some(View::Text {
                    text: text.into(),
                    style: crate::pack::view::TextStyle::Caption,
                }));
            }
            let see = display.map(|d| d.audience.see.as_slice());
            let viewer = display.and_then(|d| d.viewer.as_deref());
            serde_json::json!({ "notes": store.notes_board(see, viewer)? })
        }
        DataSource::Sprint => serde_json::json!({ "sprint": crate::sprint::shown(store)? }),
        // Only for the person this screen is unlocked as: anyone else is told to unlock it.
        DataSource::Practice => {
            let viewer = display.and_then(|d| d.viewer.as_deref());
            let deck = card.settings.get("deck").and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            });
            serde_json::json!({ "practice": crate::practice::shown(store, deck, viewer)? })
        }
        // What is drawn on this card, on this display (D53).
        DataSource::Sketch => {
            let strokes = match display {
                Some(d) => store.sketch(&d.id, &card.id)?,
                None => Vec::new(),
            };
            serde_json::json!({ "sketch": { "id": card.id, "strokes": strokes } })
        }
        DataSource::List => {
            let id = card.settings.get("list").and_then(|v| v.as_str());
            let list = match id {
                Some(id) => match store.list(id)? {
                    Some(l) => serde_json::to_value(l)?,
                    // Removed since the card was placed: the card says so, instead of an empty list.
                    None => serde_json::json!({ "id": id, "removed": true, "items": [] }),
                },
                None => serde_json::Value::Null,
            };
            serde_json::json!({ "list": list })
        }
        DataSource::Capability(cap) => {
            let today = now.to_zoned(tz.clone()).date();
            match capability_data(store, reg, ints, cap, &card.settings, display, today, now)? {
                // What day it is, worked out here once: ended events, today, overdue (crate::today).
                Some(mut d) => {
                    // The display's place: its speaker and its lights first (crate::here).
                    crate::here::arrange(cap, &mut d, &card.settings, place.as_ref());
                    let names = match cap {
                        Capability::Tasks => store
                            .people()?
                            .into_iter()
                            .map(|p| (p.id, p.name))
                            .collect(),
                        _ => Default::default(),
                    };
                    // The household's birthdays, each on its next day (D51): the countdown counts
                    // down to them, and the calendar cards show them on their day.
                    if cap == Capability::Calendar {
                        // Household-facing by default, as who's home is (D51): none on a display
                        // that shows to guests, since a birthday is a common identity-check answer,
                        // unless an adult switched them on there (D62, a family board whose guests
                        // are family). Then, as everywhere, only the people its audience may see,
                        // as its people API lists them (D37). The admin's preview shows everyone's.
                        let shown = display.is_none_or(shows_birthdays);
                        let birthdays: Vec<_> = if shown {
                            store
                                .birthdays()?
                                .into_iter()
                                .filter(|b| {
                                    display.is_none_or(|d| {
                                        crate::api_caller::audience_sees_role(d, &b.role)
                                    })
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        add_birthdays(&birthdays, &mut d, tz, now);
                    }
                    crate::today::annotate(cap, &mut d, tz, now, &names);
                    // A this-day picture show (crate::this_day): the on-this-day photos, and the
                    // day's first event from the default calendar, if this display may see it.
                    // Clips (D52) only on a show that lets them play; elsewhere they're left out.
                    if cap == Capability::Photos {
                        crate::this_day::keep_clips(&mut d, &card.settings);
                    }
                    if cap == Capability::Photos && crate::this_day::wanted(&card.settings) {
                        crate::this_day::add_photos(&mut d, tz, now);
                        // The display's own calendar choice (Settings → Displays → Calendars, D60):
                        // the binding and calendars its calendar cards show.
                        let chosen = display
                            .map(crate::this_day::calendar_choice)
                            .unwrap_or_else(|| serde_json::json!({}));
                        let cal = capability_data(
                            store,
                            reg,
                            ints,
                            Capability::Calendar,
                            &chosen,
                            display,
                            today,
                            now,
                        )?;
                        if let Some(mut cal) = cal {
                            crate::here::arrange(Capability::Calendar, &mut cal, &chosen, None);
                            crate::today::annotate(
                                Capability::Calendar,
                                &mut cal,
                                tz,
                                now,
                                &Default::default(),
                            );
                            if let (Some(e), Some(p)) = (
                                crate::this_day::first_event(&cal["calendar"]),
                                d.get_mut("photos").and_then(|p| p.as_object_mut()),
                            ) {
                                p.insert("first_event".into(), e);
                            }
                        }
                    }
                    // The week and month cards' days, worked out once here with the card's own
                    // calendars left out, so their templates' conditions stay simple.
                    if cap == Capability::Calendar
                        && let Some(view) = calendar_view(&card.kind)
                    {
                        crate::today::calendar_days(&mut d, tz, now, &card.settings, view);
                    }
                    // A floor plan (crate::floor_plan): the plan's rooms with their lights, and
                    // motion from the sensors this display may see.
                    if cap == Capability::Lights && crate::floor_plan::is_card(&card.kind) {
                        let sensors = capability_data(
                            store,
                            reg,
                            ints,
                            Capability::Sensors,
                            &serde_json::json!({}),
                            display,
                            today,
                            now,
                        )?;
                        let plan = crate::floor_plan::data(
                            reg,
                            &card.settings,
                            &d["lights"],
                            sensors.as_ref().map(|s| &s["sensors"]),
                            display.map(|d| d.place.as_str()),
                        );
                        // No plan: an empty one, so the card can say so (`has(plan.rooms)`).
                        if let Some(o) = d.as_object_mut() {
                            o.insert("plan".into(), plan.unwrap_or_else(|| serde_json::json!({})));
                        }
                    }
                    // The time too, for a card that shows it when it has nothing else (a picture
                    // show with no pictures).
                    if let Some(o) = d.as_object_mut() {
                        o.insert("now".into(), now.to_string().into());
                    }
                    d
                }
                // Outside the display's audience: nothing of it is read or sent (D37).
                None => return Ok(Some(not_shown_here())),
            }
        }
    };
    let mut data = pack::card_data(&card.id, &card.settings, extra);
    // Where the display stands, for any card: `display.place`, the place's name.
    if let Some(d) = display
        && let Some(o) = data.as_object_mut()
    {
        let name = place.map_or_else(|| d.place.clone(), |p| p.name);
        o.insert("display".into(), serde_json::json!({ "place": name }));
    }
    let mut view = c.template.render_in(&data, tz);
    crate::theme_web::words_for_card(reg, &card.kind, &card.settings, &mut view);
    if let Some(d) = display {
        let actor = crate::intent::Actor::Display(d.id.clone());
        keep_usable(store, &actor, &mut view, &mut Default::default())?;
        drop_unused_choices(&mut view);
    }
    Ok(Some(view))
}

/// The calendar view a card reads (`calendar.week` or `calendar.month`): the week and the month cards.
fn calendar_view(kind: &str) -> Option<crate::today::CalendarView> {
    match kind.strip_prefix("basic-cards/").unwrap_or(kind) {
        "week" => Some(crate::today::CalendarView::Week),
        "month" => Some(crate::today::CalendarView::Month),
        _ => None,
    }
}

/// A display's place, with the name the household gave it; `None` when the place is gone.
fn display_place(store: &Store, d: &DisplayView) -> Result<Option<crate::here::Place>, StoreError> {
    Ok(store
        .places()?
        .into_iter()
        .find(|p| p.id == d.place)
        .map(|p| crate::here::Place {
            id: p.id,
            name: p.name,
        }))
}

/// Whether display `d`'s calendar cards show the household's birthdays (D62): an adult's choice
/// on Settings → Displays, else by its audience: not where guests see it (D51).
pub fn shows_birthdays(d: &crate::store::DisplayView) -> bool {
    d.show_birthdays
        .unwrap_or_else(|| !crate::api_caller::audience_sees_role(d, "guest"))
}

/// Whether display `d`'s rewards card shows the household's rewards and requests (D50): an adult's
/// choice on Settings → Displays, else by its audience: not where guests see it.
pub fn shows_rewards(d: &crate::store::DisplayView) -> bool {
    d.show_rewards
        .unwrap_or_else(|| !crate::api_caller::audience_sees_role(d, "guest"))
}

/// The calendar every birthday is on (no provider's calendar id has a slash).
pub const BIRTHDAYS_CALENDAR: &str = "den-dash/birthdays";

/// Add each birthday to a calendar card's events as an all-day event on its
/// next day, today included, in the household's zone: "Ada's birthday" on `BIRTHDAYS_CALENDAR`, with
/// `birthday = true`. 29 February is 28 February in a year without it. Nothing when the card has no
/// events (nothing bound).
fn add_birthdays(
    birthdays: &[crate::store::Birthday],
    d: &mut serde_json::Value,
    tz: &jiff::tz::TimeZone,
    now: jiff::Timestamp,
) {
    let Some(events) = d
        .get_mut("calendar")
        .and_then(|c| c.get_mut("events"))
        .and_then(|e| e.as_array_mut())
    else {
        return;
    };
    let today = now.to_zoned(tz.clone()).date();
    let on = |year: i16, m: i8, day: i8| {
        jiff::civil::Date::new(year, m, day)
            .or_else(|_| jiff::civil::Date::new(year, m, day - 1))
            .ok()
    };
    for crate::store::Birthday {
        id,
        name,
        birthday: mmdd,
        ..
    } in birthdays
    {
        let Some((m, day)) = mmdd
            .split_once('-')
            .and_then(|(m, d)| Some((m.parse::<i8>().ok()?, d.parse::<i8>().ok()?)))
        else {
            continue;
        };
        let Some(next) = on(today.year(), m, day)
            .filter(|n| *n >= today)
            .or_else(|| on(today.year() + 1, m, day))
        else {
            continue;
        };
        let Ok(end) = next.tomorrow() else {
            continue;
        };
        events.push(serde_json::json!({
            "id": format!("birthday-{id}"),
            "calendar": BIRTHDAYS_CALENDAR,
            "title": format!("{name}'s birthday"),
            "start": next.to_string(),
            "end": end.to_string(),
            "all_day": true,
            "birthday": true,
        }));
    }
}

/// Leave out a card's on-screen choice options that no button or entry left on it uses (they were
/// for one this display may not use): Today or Tomorrow with no Add field, Play on with no tiles.
fn drop_unused_choices(v: &mut View) {
    fn used(v: &View, out: &mut std::collections::BTreeSet<String>) {
        match v {
            View::Button { choose, .. } | View::Entry { choose, .. } => {
                out.extend(choose.values().cloned())
            }
            View::Stack { children: vs, .. }
            | View::List { items: vs }
            | View::Slides { items: vs, .. } => vs.iter().for_each(|c| used(c, out)),
            _ => {}
        }
    }
    fn drop(v: &mut View, keep: &std::collections::BTreeSet<String>) {
        if let View::Stack { children: vs, .. }
        | View::List { items: vs }
        | View::Slides { items: vs, .. } = v
        {
            vs.retain(|c| !matches!(c, View::Choose { name, .. } if !keep.contains(name)));
            vs.iter_mut().for_each(|c| drop(c, keep));
        }
    }
    let mut keep = Default::default();
    used(v, &mut keep);
    drop(v, &keep);
}

/// Leave out the buttons a display may not use: an intent the roles its audience lets act there
/// may not ask for (D32, D37). Every tap is checked again when it comes, as any request is.
/// Whether `v` itself stays.
fn keep_usable(
    store: &Store,
    actor: &crate::intent::Actor,
    v: &mut View,
    allowed: &mut std::collections::HashMap<String, bool>,
) -> Result<bool, StoreError> {
    match v {
        View::Button { intent, .. } | View::Slider { intent, .. } | View::Entry { intent, .. } => {
            if let Some(&ok) = allowed.get(intent.as_str()) {
                return Ok(ok);
            }
            let ok = crate::intent::allowed(store, actor, intent)?;
            allowed.insert(intent.clone(), ok);
            Ok(ok)
        }
        View::Stack { children: vs, .. }
        | View::List { items: vs }
        | View::Slides { items: vs, .. } => {
            let mut kept = Vec::with_capacity(vs.len());
            for mut c in std::mem::take(vs) {
                if keep_usable(store, actor, &mut c, allowed)? {
                    kept.push(c);
                }
            }
            *vs = kept;
            Ok(true)
        }
        // A sketch stays; a display that may not draw shows it without its pad.
        View::Sketch { draw, .. } => {
            *draw = crate::intent::allowed(store, actor, crate::notes::STROKE)?;
            Ok(true)
        }
        // A floor plan stays; a room the display may not switch is drawn without its tap.
        View::Plan { rooms, .. } => {
            for r in rooms {
                if let Some(intent) = &r.intent {
                    let ok = match allowed.get(intent.as_str()) {
                        Some(&ok) => ok,
                        None => {
                            let ok = crate::intent::allowed(store, actor, intent)?;
                            allowed.insert(intent.clone(), ok);
                            ok
                        }
                    };
                    if !ok {
                        r.intent = None;
                        r.lights.clear();
                    }
                }
            }
            Ok(true)
        }
        _ => Ok(true),
    }
}

/// A card on a capability gets the data of the binding its settings name (`binding`), or of the
/// capability's default binding, under the capability's id; `source` says where it came from. With
/// no binding, or a provider that can't answer, the data is null and the card shows its empty
/// state.
#[allow(clippy::too_many_arguments)]
pub(crate) fn capability_data(
    store: &Store,
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    cap: Capability,
    settings: &serde_json::Value,
    display: Option<&DisplayView>,
    today: jiff::civil::Date,
    now: jiff::Timestamp,
) -> Result<Option<serde_json::Value>, StoreError> {
    let binding = match settings.get("binding").and_then(|v| v.as_str()) {
        Some(id) => store.binding(id)?.filter(|b| b.capability == cap),
        None => store.default_binding(cap)?,
    };
    if let (Some(d), Some(b)) = (display, &binding)
        && !audience_may_see(store, d, b)?
    {
        return Ok(None);
    }
    let (data, source) = match &binding {
        None => (serde_json::Value::Null, provider::source_json(None, None)),
        Some(b) => binding_data(reg, ints, b, today),
    };
    let (mut data, mut source) = (data, source);
    if cap == Capability::Timers {
        crate::timers::merge_into(store, now, &mut data, &mut source)?;
    }
    if cap == Capability::Tasks {
        crate::chores::merge_into(store, today, &mut data, &mut source)?;
    }
    // A photo the household hid never shows again, on any card (photos.hide).
    if cap == Capability::Photos
        && let Some(b) = &binding
        && let Some(photos) = data.get_mut("photos").and_then(|p| p.as_array_mut())
    {
        let hidden = store.hidden_photo_ids(&b.id)?;
        if !hidden.is_empty() {
            photos.retain(|p| {
                p.get("id")
                    .and_then(|i| i.as_str())
                    .is_none_or(|i| !hidden.contains(i))
            });
        }
    }
    let mut out = serde_json::Map::new();
    out.insert(cap.id().into(), data);
    out.insert("source".into(), source);
    Ok(Some(serde_json::Value::Object(out)))
}

/// One binding's data as cards get it, and its `source`: a component's from the integrations
/// host's cache, any other provider's read now (a sample's ticks, dates and pictures applied).
/// Nothing of Den Dash's own (its timers, chores) is added. A failed read is null data, with the
/// problem in `source`.
pub(crate) fn binding_data(
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    b: &crate::capability::Binding,
    today: jiff::civil::Date,
) -> (serde_json::Value, serde_json::Value) {
    let cap = b.capability;
    if is_live(reg, b) {
        return live_data(reg, ints, b);
    }
    match provider::read(reg, b) {
        Ok(d) => {
            let mut v = serde_json::to_value(ints.with_sample_ticks(b, d)).unwrap_or_default();
            // An invented sample's dates move with today, so it never goes stale.
            if let Some(from) = reg
                .integration(&b.provider)
                .and_then(|i| i.entry.dates_from.clone())
            {
                crate::today::shift_dates(&mut v, crate::today::days_since(&from, today));
            }
            // The sample household's photos have pictures the portal serves (samples.rs).
            if cap == Capability::Photos
                && let Some(photos) = v.get_mut("photos").and_then(|p| p.as_array_mut())
            {
                for p in photos {
                    let id = p
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or_default()
                        .to_string();
                    if crate::samples::sample_picture(&b.provider, &id).is_some() {
                        p["url"] = format!("/media/{}/{id}", b.id).into();
                        // A sample clip (D52) plays from the binary too (samples.rs).
                        if let Some(c) = p.get_mut("clip").and_then(|c| c.as_object_mut()) {
                            c.insert("url".into(), format!("/media/{}/{id}/clip", b.id).into());
                        }
                    }
                }
            }
            (v, provider::source_json(Some(b), None))
        }
        Err(e) => {
            tracing::warn!("binding {}: {e}", b.id);
            let mut source = provider::source_json(Some(b), Some(&e));
            source["problem"] = serde_json::json!(problem(reg, b, Some(&e), None));
            (serde_json::Value::Null, source)
        }
    }
}

/// Who may see a capability's data when an admin hasn't said (D37): lab status only adults and
/// service actors; who's home and away (presence) the household (adults, children) and service
/// actors, never a guest-facing screen; everything else, anyone the display shows to.
pub fn default_audience(cap: Capability) -> Option<Vec<fixture::Role>> {
    match cap {
        Capability::Status => Some(vec![fixture::Role::Adult, fixture::Role::Service]),
        Capability::Presence => Some(vec![
            fixture::Role::Adult,
            fixture::Role::Child,
            fixture::Role::Service,
        ]),
        _ => None,
    }
}

/// Whether a display may show a binding's data: every role the display shows to must be one the
/// binding's audience allows (D37). A display's audience is who may be standing in front of it.
pub fn audience_may_see(
    store: &Store,
    d: &DisplayView,
    b: &crate::capability::Binding,
) -> Result<bool, StoreError> {
    let allowed = match store.binding_audience(&b.id)? {
        Some(roles) => Some(roles),
        None => default_audience(b.capability),
    };
    Ok(match allowed {
        None => true,
        Some(roles) => d.audience.see.iter().all(|r| roles.contains(r)),
    })
}

/// The face of a card whose data this display's audience may not see.
fn not_shown_here() -> View {
    use crate::pack::view::{Direction, TextStyle};
    View::Stack {
        direction: Direction::Column,
        sheet: false,
        children: vec![
            View::Text {
                text: "Not shown on this display.".into(),
                style: TextStyle::Caption,
            },
            View::Text {
                text: "An adult can allow it on Settings: the binding's audience, who may see it."
                    .into(),
                style: TextStyle::Caption,
            },
        ],
    }
}

/// Whether a binding's data comes from the integrations host's cache: a component's (polled or
/// connected), or a connector's (pushed).
pub(crate) fn is_live(reg: &Registry, b: &crate::capability::Binding) -> bool {
    reg.integration(&b.provider).is_some_and(|i| {
        matches!(
            i.entry.source,
            pack::IntegrationSource::Component | pack::IntegrationSource::Connector
        )
    })
}

/// A component binding's data comes from the integrations host's cache, never from a call made
/// while the page waits. `source.updated` says when it was fetched; `source.stale` is true when
/// the last poll failed and the card shows older data. Before the first poll, there is no data.
fn live_data(
    reg: &Registry,
    ints: &crate::integration_host::Integrations,
    b: &crate::capability::Binding,
) -> (serde_json::Value, serde_json::Value) {
    let read = ints.read(b);
    let data = read.as_ref().and_then(|r| r.data.as_ref());
    let error = match (&read, data) {
        (_, Some(_)) => None,
        (Some(r), None) => Some(r.error.clone().unwrap_or_else(|| "no data yet".into())),
        (None, None) => Some("not read yet".to_string()),
    };
    if let Some(e) = read.as_ref().and_then(|r| r.error.as_ref()) {
        tracing::debug!("binding {}: {e}", b.id);
    }
    let mut source = provider::source_json(Some(b), error.as_deref());
    if let Some(r) = &read {
        source["updated"] = serde_json::json!(r.updated);
        source["stale"] = serde_json::json!(data.is_some() && r.error.is_some());
        // A working binding's note a card may say calmly (Immich with nothing to show, say).
        if let Some(h) = r
            .note
            .as_deref()
            .and_then(|n| crate::plain::card_hint(&b.provider, n))
        {
            source["hint"] = serde_json::json!(h);
        }
    }
    // Bound, but nothing to show: say why, so the card never claims nothing is connected.
    if data.is_none() {
        let (error, cause) = read
            .as_ref()
            .map(|r| (r.error.as_deref(), r.cause.as_deref()))
            .unwrap_or_default();
        source["problem"] = serde_json::json!(problem(reg, b, error, cause));
    }
    (
        data.map(|d| serde_json::to_value(d).unwrap_or_default())
            .unwrap_or(serde_json::Value::Null),
        source,
    )
}

/// What a bound card shows when its binding has nothing to give it: waiting for the first answer,
/// or why not, in `plain` words (never an address or a secret: display pages are public), with
/// Settings as the place for the next step.
fn problem(
    reg: &Registry,
    b: &crate::capability::Binding,
    error: Option<&str>,
    cause: Option<&str>,
) -> String {
    let Some(e) = error else {
        return "Waiting for the first answer.".into();
    };
    let name = reg
        .integration(&b.provider)
        .map(|i| i.entry.name.clone())
        .unwrap_or_else(|| b.provider.clone());
    let p = crate::plain::binding(&name, &b.provider, e, cause);
    if e.starts_with(crate::integration_host::START_FAILED) {
        format!("{} See Settings.", p.what)
    } else {
        format!("Not working: {} See Settings.", p.what)
    }
}

/// Draw a view tree as HTML. Every string is escaped; the class names come from this module only.
fn draw(v: &View, out: &mut String) {
    use crate::pack::view::{Direction, TextStyle, Tone};
    match v {
        View::Stack {
            direction,
            sheet,
            children,
        } => {
            // A still page can't open a sheet: its first child (what a tap would open it from).
            let children = if *sheet {
                &children[..children.len().min(1)]
            } else {
                &children[..]
            };
            let dir = match direction {
                Direction::Column => "column",
                Direction::Row => "row",
            };
            let _ = write!(out, "<div class=\"v-stack v-{dir}\">");
            for c in children {
                draw(c, out);
            }
            out.push_str("</div>");
        }
        View::Text { text, style } => {
            let style = match style {
                TextStyle::Display => "display",
                TextStyle::Title => "title",
                TextStyle::Body => "body",
                TextStyle::Caption => "caption",
                TextStyle::Empty => "caption v-empty",
            };
            let _ = write!(out, "<p class=\"v-text v-{style}\">{}</p>", esc(text));
        }
        View::Badge { text, tone } => {
            let tone = match tone {
                Tone::Neutral => "neutral",
                Tone::Accent => "accent",
                Tone::Warning => "warning",
            };
            let _ = write!(out, "<span class=\"v-badge v-{tone}\">{}</span>", esc(text));
        }
        // The words beside an icon say what it means.
        View::Icon { .. } => {}
        // Sound is the browser renderer's; the server-drawn page has none.
        View::Chime { .. } => {}
        // A still page can't count; the card says when it ends beside it.
        View::Countdown { .. } => {}
        // The server-drawn page is read-only: a button needs the browser renderer.
        View::Button { .. } | View::Slider { .. } | View::Entry { .. } | View::Choose { .. } => {}
        View::Sketch { .. } => {
            out.push_str("<p class=\"v-text v-caption\">A sketch</p>");
        }
        // A still page can't draw the plan: its rooms as a list, which lit and where there is motion.
        View::Plan { rooms, .. } => {
            out.push_str("<ul class=\"v-list\">");
            for r in rooms {
                let mut notes = Vec::new();
                if r.lit {
                    notes.push("lights on");
                }
                if r.motion {
                    notes.push("motion");
                }
                if r.here {
                    notes.push("here");
                }
                let _ = write!(
                    out,
                    "<li>{}{}</li>",
                    esc(&r.name),
                    if notes.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", notes.join(", "))
                    }
                );
            }
            out.push_str("</ul>");
        }
        // A conversation needs the browser renderer; the server-drawn page names who it is with.
        View::Chat { name, .. } => {
            let _ = write!(out, "<p class=\"v-text v-caption\">{}</p>", esc(name));
        }
        View::Image { src, alt, fit, .. } => {
            // The renderer only makes these from /media paths; checked again here all the same.
            if crate::capability::model::is_media_path(src) {
                let fit = match fit {
                    crate::pack::view::Fit::Cover => "cover",
                    crate::pack::view::Fit::Contain => "contain",
                };
                let _ = write!(
                    out,
                    "<img class=\"v-image v-{fit}\" src=\"{}\" alt=\"{}\" loading=\"lazy\">",
                    esc(src),
                    esc(alt)
                );
            }
        }
        View::List { items } => {
            out.push_str("<ul class=\"v-list\">");
            for i in items {
                out.push_str("<li>");
                draw(i, out);
                out.push_str("</li>");
            }
            out.push_str("</ul>");
        }
        // A still page shows a picture show's first slide.
        View::Slides { items, .. } => {
            if let Some(first) = items.first() {
                draw(first, out);
            }
        }
    }
}

// --- read-only API ------------------------------------------------------------------------------

/// The household's people. The admin sees everyone; a paired screen, the people whose role its
/// display's audience sees (D37); an agent, itself and the person it acts for.
async fn api_people(
    State(st): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let Some(who) = caller(&st, &headers)? else {
        return Ok(unauthorized());
    };
    let people = st.store.people()?;
    let people: Vec<_> = match who {
        Caller::Admin => people,
        Caller::Display(d) => people
            .into_iter()
            .filter(|p| crate::api_caller::audience_sees_role(&d, &p.role))
            .collect(),
        Caller::Agent(crate::intent::Actor::Service {
            person, for_person, ..
        }) => people
            .into_iter()
            .filter(|p| p.id == person || for_person.as_deref() == Some(p.id.as_str()))
            .collect(),
        Caller::Agent(_) => Vec::new(),
    };
    Ok(Json(people).into_response())
}

/// The household's places. The admin and agents see them all (rooms, no people); a paired
/// screen, its display's place.
async fn api_places(
    State(st): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let Some(who) = caller(&st, &headers)? else {
        return Ok(unauthorized());
    };
    let places = st.store.places()?;
    let places: Vec<_> = match who {
        Caller::Admin | Caller::Agent(_) => places,
        Caller::Display(d) => places.into_iter().filter(|p| p.id == d.place).collect(),
    };
    Ok(Json(places).into_response())
}

/// The displays. The admin sees them all; a paired screen, its own; an agent, none (it reaches
/// the household through /mcp, not through displays).
async fn api_displays(
    State(st): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let Some(who) = caller(&st, &headers)? else {
        return Ok(unauthorized());
    };
    let displays = st.store.displays()?;
    let displays: Vec<_> = match who {
        Caller::Admin => displays,
        Caller::Display(d) => displays.into_iter().filter(|x| x.id == d.id).collect(),
        Caller::Agent(_) => Vec::new(),
    };
    Ok(Json(displays).into_response())
}

async fn api_display(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    // Who may ask comes first, so a stranger learns nothing about which displays exist.
    let Some(access) = crate::display_web::access(&st, &headers, &id)? else {
        return Ok(crate::display_web::not_paired());
    };
    let Some(mut d) = st.store.display(&id)? else {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no such display" })),
        )
            .into_response());
    };
    crate::theme_web::words_for_scenes(&st.store, &*st.registry()?, &mut d)?;
    let mut v = serde_json::to_value(&d).map_err(|e| AppError(e.into()))?;
    v["locked"] = access.locked(&d).into();
    // Who may unlock this display as themselves, with their own PIN (D49): ids and names only.
    v["unlock_as"] = crate::display_web::may_unlock_as(&st, &d)?
        .into_iter()
        .map(|p| serde_json::json!({ "id": p.id, "name": p.name }))
        .collect::<Vec<_>>()
        .into();
    // Who this screen is unlocked as right now, if a person's own PIN unlocked it.
    // With the seconds its unlock has left, on the server's clock, for the bar's "minutes left".
    if let Some(p) = crate::display_web::unlocked_as(&st, &headers, &id)? {
        let left = match &access {
            crate::display_web::Access::Device { token, .. } => {
                st.store.device(token)?.map_or(0, |d| d.unlocked_secs_left)
            }
            crate::display_web::Access::Admin => 0,
        };
        v["unlocked_as"] = serde_json::json!({ "id": p.id, "name": p.name, "seconds_left": left });
    }
    // Only a paired screen acts as the display; the admin's browser previews it.
    v["acts"] = matches!(access, crate::display_web::Access::Device { .. }).into();
    // The admin's preview says why this browser can't be one of the display's screens.
    if matches!(access, crate::display_web::Access::Admin) {
        v["preview_note"] = crate::display_web::ADMIN_BROWSER_NOTE.into();
    }
    v["rules"] = st
        .store
        .display_rules(&id)?
        .unwrap_or(serde_json::json!([]));
    // Scene time rules are the household's local time, whatever the screen's own clock says.
    v["time_zone"] = crate::zone::household(&st.store)?.name.into();
    // Agents' proposals waiting for an adult, on a display that shows to adults alone: a notice,
    // never a way to confirm (step 1b).
    v["waiting"] = crate::intent::waiting_notice(&st.store, &d)?.into();
    Ok(Json(v).into_response())
}

/// One scene with every card's view tree rendered, and the theme's semantic tokens: what a client
/// needs to draw the scene itself.
async fn api_scene(
    State(st): State<Arc<AppState>>,
    Path((display, scene)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    let not_found = |what: &str| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("no such {what}") })),
        )
            .into_response()
    };
    let Some(access) = crate::display_web::access(&st, &headers, &display)? else {
        return Ok(crate::display_web::not_paired());
    };
    let Some(mut d) = st.store.display(&display)? else {
        return Ok(not_found("display"));
    };
    // Who this screen is unlocked as (D49), for a card's own panel (the rewards card's).
    d.viewer = crate::display_web::unlocked_as(&st, &headers, &display)?.map(|p| p.id);
    crate::theme_web::words_for_scenes(&st.store, &*st.registry()?, &mut d)?;
    let Some(s) = d.scenes.iter().find(|s| s.id == scene) else {
        return Ok(not_found("scene"));
    };
    let (rev, reg) = st.registry_at()?;
    let zone = crate::zone::household(&st.store)?;
    let for_screen = matches!(access, crate::display_web::Access::Device { .. });
    let mut cards = Vec::new();
    for sc in scene_cards(
        &st.store,
        &reg,
        &st.integrations,
        &d,
        &s.layout,
        &zone.tz,
        st.now(),
        for_screen,
    )? {
        let c = &sc.card;
        let mut card = serde_json::json!({
            "id": c.id, "kind": c.kind, "x": c.x, "y": c.y, "w": c.w, "h": c.h,
            "view": sc.view,
        });
        if sc.unbound {
            card["unbound"] = true.into();
        }
        cards.push(card);
    }
    let mut out = serde_json::json!({
        "display": d.id,
        "scene": s.id,
        "name": s.name,
        "grid": s.layout.grid,
        "dim": s.layout.dim,
        "theme": crate::theme_web::scene_theme(rev, &reg),
        "cards": cards,
    });
    // What this display's ear is doing, for the first draw; the event stream keeps it current
    // (crate::voice). Absent when it has none.
    if let Some(v) = crate::voice::state_for_display(&st, &d.id)? {
        out["voice"] = serde_json::json!({ "satellite": v.satellite, "state": v.state });
    }
    Ok(Json(out).into_response())
}

/// The packs in use: built in and installed, what each provides, and the theme.
async fn api_packs(
    State(st): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
) -> Result<Response, AppError> {
    if caller(&st, &headers)?.is_none() {
        return Ok(unauthorized());
    }
    let reg = st.registry()?;
    let packs: Vec<_> = reg
        .packs()
        .map(|p| {
            serde_json::json!({
                "id": p.manifest.id,
                "name": p.manifest.name,
                "version": p.manifest.version,
                "description": p.manifest.description,
                "license": p.manifest.license,
                "source": p.source,
                "theme": p.theme.is_some(),
                "cards": p.cards.keys().collect::<Vec<_>>(),
            })
        })
        .collect();
    Ok(Json(serde_json::json!({ "theme": reg.theme_id(), "packs": packs })).into_response())
}

// --- helpers ------------------------------------------------------------------------------------

/// A store failure becomes a 500 with a generic message; the detail goes to the log only.
pub(crate) struct AppError(pub(crate) StoreError);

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

/// The page's own style sheet. Colours, type, spacing and radius come from the theme's semantic
/// tokens (custom properties set by the active theme pack).
const STYLE: &str = "body{font-family:var(--dd-font-body);margin:0;padding:1rem;background:var(--dd-background);color:var(--dd-text)}\
    h1,h2,h3{font-family:var(--dd-font-display)}a{color:var(--dd-accent)}\
    .muted{color:var(--dd-muted)}.error{color:var(--dd-warning)}\
    form.inline{display:inline;margin-left:.5rem}ul.screens{margin:.25rem 0 .75rem;padding-left:1.25rem}\
    .badge,.v-badge{font-size:.8rem;border-radius:var(--dd-radius);padding:.1rem .4rem;background:var(--dd-border);color:var(--dd-text)}\
    .v-accent{background:var(--dd-accent);color:var(--dd-on-accent)}.v-warning{background:var(--dd-warning);color:var(--dd-on-accent)}\
    nav{display:flex;gap:1rem;align-items:baseline;margin-bottom:var(--dd-gap)}nav .current{font-weight:600}\
    .grid{display:grid;gap:var(--dd-gap);height:calc(100vh - 4rem)}\
    .card{background:var(--dd-surface);border:1px solid var(--dd-border);border-radius:var(--dd-radius);padding:var(--dd-padding);overflow:hidden}\
    .v-stack{display:flex;gap:var(--dd-gap)}.v-column{flex-direction:column}.v-row{flex-direction:row;flex-wrap:wrap;align-items:baseline}\
    .v-text{margin:0}.v-display{font-family:var(--dd-font-display);font-size:clamp(1.5rem,6vw,5rem);font-variant-numeric:tabular-nums;line-height:1}\
    .v-title{font-family:var(--dd-font-display);font-weight:600;font-size:1.15rem}.v-caption{color:var(--dd-muted);font-size:.9rem}\
    .v-list{margin:0;padding-left:1.1rem}\
    .v-image{display:block;width:100%;height:100%;object-fit:cover;border-radius:var(--dd-radius)}.v-image.v-contain{object-fit:contain}\
    .next-steps{margin-bottom:var(--dd-gap)}.next-steps h2{margin:0 0 .5rem}\
    .next-steps ol{margin:0;padding:0;list-style:none;counter-reset:step;display:grid;gap:.5rem}\
    .next-steps li{counter-increment:step;display:flex;gap:.75rem;align-items:center;justify-content:space-between;flex-wrap:wrap}\
    .next-steps li::before{content:counter(step);font-family:var(--dd-font-display);font-weight:600;min-width:1.5rem}\
    .next-steps li>span{flex:1 1 16rem}.next-steps li.done{color:var(--dd-muted)}.next-steps li.done::before{content:\"\\2713\"}\
    .step-action{display:inline-flex;align-items:center;justify-content:center;min-height:48px;min-width:48px;padding:0 1rem;\
    border-radius:var(--dd-radius);border:1px solid var(--dd-border);text-decoration:none}\
    .next-steps li.now .step-action{background:var(--dd-accent);color:var(--dd-on-accent);border-color:var(--dd-accent)}\
    .next-steps li.done .step-action{display:none}\
    .pair-code{font-family:var(--dd-font-display);font-size:clamp(2.5rem,12vw,7rem);letter-spacing:.08em;margin:2rem 0;font-variant-numeric:tabular-nums}";

fn head(reg: &Registry, title: &str, extra: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">{extra}\
         <title>{}</title><style>{}{STYLE}</style></head>",
        esc(title),
        reg.theme().css()
    )
}

pub(crate) fn page(reg: &Registry, title: &str, body: &str) -> String {
    format!("{}<body>{body}</body></html>", head(reg, title, ""))
}

/// A display page: the server-drawn scene inside `#app`, which the renderer (D42) replaces once it
/// has loaded the same scene from the API. Style sheets and the script come from this server (the
/// page's policy allows nothing inline); without scripts the page refreshes itself instead.
/// A display page as the server draws it. A dim scene (a night scene) carries `dd-dim` on the html
/// element from the start, so the page is dark before the script runs, and without it.
fn display_doc(title: &str, body: &str, dim: bool) -> String {
    format!(
        "<!doctype html><html lang=\"en\"{}><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <noscript><meta http-equiv=\"refresh\" content=\"30\"></noscript>\
         <title>{}</title>\
         <link rel=\"stylesheet\" href=\"/theme.css\">\
         <link rel=\"stylesheet\" href=\"/ui/base.css\">\
         <link rel=\"stylesheet\" href=\"/ui/app.css\">\
         <script type=\"module\" src=\"/ui/app.js\"></script>\
         </head><body><div id=\"app\">{body}</div></body></html>",
        if dim { " class=\"dd-dim\"" } else { "" },
        esc(title)
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_set_up_card_takes_the_largest_free_space() {
        let card = |x, y, w, h| fixture::Card {
            id: "c".into(),
            kind: "k".into(),
            x,
            y,
            w,
            h,
            settings: serde_json::json!({}),
        };
        let grid = fixture::Grid {
            columns: 4,
            rows: 3,
        };
        let all = card(0, 0, 4, 3);
        // A clock top left and one card in the middle: the free 2x2 below the clock wins.
        let (a, b) = (card(0, 0, 1, 1), card(2, 1, 1, 1));
        assert_eq!(
            super::largest_free(&grid, &[&a, &b], &[&all]),
            Some((0, 1, 2, 2))
        );
        // Nothing kept: the whole grid.
        assert_eq!(super::largest_free(&grid, &[], &[&all]), Some((0, 0, 4, 3)));
        // Everything taken: none.
        assert_eq!(super::largest_free(&grid, &[&all], &[&all]), None);
        // Only where left-out cards were: a night board's clock over two cards gives their row,
        // not the empty margins beside them.
        let (clock, left, right) = (card(1, 0, 2, 1), card(1, 1, 1, 2), card(2, 1, 1, 2));
        assert_eq!(
            super::largest_free(&grid, &[&clock], &[&left, &right]),
            Some((1, 1, 2, 2))
        );
    }

    use super::*;
    use crate::capability::Binding;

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

    fn status(settings: serde_json::Value) -> fixture::Card {
        fixture::Card {
            id: "status".into(),
            kind: "status".into(),
            x: 0,
            y: 0,
            w: 4,
            h: 4,
            settings,
        }
    }

    #[test]
    fn a_status_card_shows_one_group_with_its_states() {
        let store = Store::open_in_memory().unwrap();
        let reg = Registry::builtin_only();
        let ints = crate::integration_host::Integrations::inert();
        let v = card_view(
            &store,
            &reg,
            &ints,
            &status(serde_json::json!({})),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(texts(&v).contains("No status source is connected"));

        crate::settings::bind_samples(&store, "test").unwrap();
        let v = card_view(
            &store,
            &reg,
            &ints,
            &status(serde_json::json!({ "group": "tasks", "title": "Running tasks" })),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        let t = texts(&v);
        assert!(
            t.contains("Running tasks") && t.contains("Nightly image build"),
            "{t}"
        );
        assert!(
            t.contains("60%") && t.contains("Stopped: gripper pad worn"),
            "{t}"
        );
        assert!(!t.contains("atlas"), "only the tasks group: {t}");
        // A failing task gets the warning tone, a running one the accent.
        assert!(
            t.contains(r#""tone":"warning""#) && t.contains(r#""tone":"accent""#),
            "{t}"
        );

        // No group: every item, up to max_items.
        let v = card_view(
            &store,
            &reg,
            &ints,
            &status(serde_json::json!({ "max_items": 3 })),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        let t = texts(&v);
        assert!(
            t.contains("atlas") && !t.contains("Nightly image build"),
            "{t}"
        );
    }

    fn agenda(settings: serde_json::Value) -> fixture::Card {
        fixture::Card {
            id: "agenda".into(),
            kind: "agenda".into(),
            x: 0,
            y: 0,
            w: 4,
            h: 4,
            settings,
        }
    }

    #[test]
    fn a_card_outside_the_displays_audience_carries_none_of_its_data() {
        let store = Store::open_in_memory().unwrap();
        store
            .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
            .unwrap();
        crate::settings::bind_samples(&store, "test").unwrap();
        let reg = Registry::builtin_only();
        // The kitchen panel shows to adults, children and guests.
        let panel = store.display("kitchen-panel").unwrap().unwrap();
        let calendar = store
            .default_binding(Capability::Calendar)
            .unwrap()
            .unwrap();
        let shown = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({})),
            Some(&panel),
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(texts(&shown).contains("Grandpa Teo visits"));

        // Limited to adults, the calendar is not shown there: not one event in the view.
        store
            .set_binding_audience(&calendar.id, Some(&[fixture::Role::Adult]), "test")
            .unwrap();
        let hidden = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({})),
            Some(&panel),
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        let t = texts(&hidden);
        assert!(t.contains("Not shown on this display"), "{t}");
        assert!(
            !t.contains("Grandpa Teo visits") && !t.contains("Sample calendar"),
            "{t}"
        );
        // A display for adults only still shows it.
        let mut adults = store.display("kitchen-panel").unwrap().unwrap();
        adults.audience.see = vec![fixture::Role::Adult];
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({})),
            Some(&adults),
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(texts(&v).contains("Grandpa Teo visits"));
    }

    fn texts(v: &View) -> String {
        serde_json::to_string(v).unwrap()
    }

    /// The sample household's day (its data's `dates_from`), in the morning: its dates are as
    /// written, Friday's swimming lesson is over, and Saturday's and Sunday's events are to come.
    fn test_now() -> jiff::Timestamp {
        "2026-12-05T08:00:00Z".parse().unwrap()
    }

    #[test]
    fn a_card_on_a_capability_reads_its_binding() {
        let store = Store::open_in_memory().unwrap();
        let reg = Registry::builtin_only();

        // No binding yet: the card shows its empty state, and nothing fails.
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({})),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(
            texts(&v).contains("No calendar is connected"),
            "{}",
            texts(&v)
        );

        // Bound to the sample data by default: the events come through, sorted by start.
        crate::settings::bind_samples(&store, "test").unwrap();
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({ "max_items": 2 })),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        let t = texts(&v);
        // Titled "Calendar", not with the binding's name.
        assert!(
            t.contains(r#"{"type":"text","text":"Calendar","style":"title"}"#)
                && t.contains("Grandpa Teo visits"),
            "{t}"
        );
        assert!(!t.contains("Sample calendar"), "{t}");
        assert!(t.find("Grandpa Teo visits") < t.find("Lasagne"), "{t}");
        assert!(!t.contains("Bike repair"), "max_items holds: {t}");

        // A card's settings may name another binding of the same capability...
        store
            .save_binding(
                &Binding {
                    id: "school".into(),
                    capability: Capability::Calendar,
                    provider: "sample-data/household".into(),
                    label: "School calendar".into(),
                    settings: Default::default(),
                    is_default: false,
                    secret_keys: vec![],
                },
                "test",
            )
            .unwrap();
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({ "binding": "school" })),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(texts(&v).contains("Grandpa Teo visits"));
        let school = capability_data(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            Capability::Calendar,
            &serde_json::json!({ "binding": "school" }),
            None,
            test_now().to_zoned(jiff::tz::TimeZone::UTC).date(),
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(school["source"]["binding"], "school");
        assert_eq!(school["source"]["label"], "School calendar");
        // ...but not one of another capability: that is no binding at all.
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({ "binding": "sample-weather" })),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        assert!(texts(&v).contains("No calendar is connected"));

        // A binding whose provider is gone shows the empty state too, not an error page.
        store
            .save_binding(
                &Binding {
                    id: "gone".into(),
                    capability: Capability::Calendar,
                    provider: "removed-pack/cal".into(),
                    label: "Gone".into(),
                    settings: Default::default(),
                    is_default: true,
                    secret_keys: vec![],
                },
                "test",
            )
            .unwrap();
        let v = card_view(
            &store,
            &reg,
            &crate::integration_host::Integrations::inert(),
            &agenda(serde_json::json!({})),
            None,
            &jiff::tz::TimeZone::UTC,
            test_now(),
        )
        .unwrap()
        .unwrap();
        // Bound, but to an integration that isn't there: said so, never "not connected".
        let t = texts(&v);
        assert!(!t.contains("No calendar is connected"), "{t}");
        assert!(
            t.contains("Not working: The integration this binding uses isn't installed any more. See Settings."),
            "{t}"
        );
    }

    #[test]
    fn esc_escapes_markup() {
        assert_eq!(
            esc("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }

    #[test]
    fn a_birthday_is_on_its_next_day() {
        let b = |id: &str, mmdd: &str| crate::store::Birthday {
            id: id.into(),
            name: id.into(),
            role: "child".into(),
            birthday: mmdd.into(),
        };
        let birthdays = [
            b("ada", "12-05"),   // today
            b("rowan", "12-04"), // yesterday: next year
            b("pip", "02-29"),   // 2027 has no 29 February: the 28th
        ];
        let mut d = serde_json::json!({ "calendar": { "events": [] } });
        let tokyo = crate::zone::lookup("Asia/Tokyo").unwrap();
        // 23:30 UTC on the 4th is the 5th in Tokyo.
        add_birthdays(
            &birthdays,
            &mut d,
            &tokyo,
            "2026-12-04T23:30:00Z".parse().unwrap(),
        );
        let ev = d["calendar"]["events"].as_array().unwrap();
        let starts: Vec<&str> = ev.iter().map(|e| e["start"].as_str().unwrap()).collect();
        assert_eq!(starts, ["2026-12-05", "2027-12-04", "2027-02-28"]);
        assert_eq!(ev[0]["title"], "ada's birthday");
        assert_eq!(ev[0]["end"], "2026-12-06");
        assert_eq!(ev[0]["calendar"], BIRTHDAYS_CALENDAR);
        assert_eq!(ev[0]["birthday"], true);
        // Nothing bound: no events to add to.
        let mut none = serde_json::json!({ "calendar": null });
        add_birthdays(
            &birthdays,
            &mut none,
            &tokyo,
            "2026-12-04T23:30:00Z".parse().unwrap(),
        );
        assert_eq!(none, serde_json::json!({ "calendar": null }));
    }

    #[test]
    fn a_still_page_draws_a_sheet_as_its_first_child_alone() {
        use crate::pack::view::{Direction, TextStyle};
        let text = |t: &str| View::Text {
            text: t.into(),
            style: TextStyle::Body,
        };
        let stack = |sheet: bool| View::Stack {
            direction: Direction::Column,
            sheet,
            children: vec![text("Pip: Feed the cat"), text("in the sheet")],
        };
        let mut out = String::new();
        draw(&stack(true), &mut out);
        assert!(
            out.contains("Pip: Feed the cat") && !out.contains("in the sheet"),
            "{out}"
        );
        let mut out = String::new();
        draw(&stack(false), &mut out);
        assert!(
            out.contains("Pip: Feed the cat") && out.contains("in the sheet"),
            "{out}"
        );
    }

    #[test]
    fn a_choice_with_nothing_left_to_use_it_goes() {
        use crate::pack::view::Direction;
        let choose = |name: &str, value: &str| View::Choose {
            name: name.into(),
            value: value.into(),
            text: value.into(),
            initial: value.into(),
        };
        let button = |choose: &[(&str, &str)]| View::Button {
            text: "x".into(),
            intent: "media_player.play_item".into(),
            binding: None,
            params: Default::default(),
            choose: choose
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let mut v = View::Stack {
            direction: Direction::Column,
            sheet: false,
            children: vec![
                View::Stack {
                    direction: Direction::Row,
                    sheet: false,
                    children: vec![choose("speaker", "a"), choose("day", "today")],
                },
                View::List {
                    items: vec![button(&[("player", "speaker")])],
                },
            ],
        };
        drop_unused_choices(&mut v);
        let j = serde_json::to_value(&v).unwrap();
        // The speaker choice stays (a tile uses it); the day choice goes (nothing left uses it).
        assert_eq!(j["children"][0]["children"].as_array().unwrap().len(), 1);
        assert_eq!(j["children"][0]["children"][0]["name"], "speaker");
    }
}
