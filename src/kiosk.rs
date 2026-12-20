//! A kiosk re-attaches to its display by itself (ADR 0003, docs/adr/0003-kiosk-reattaches-by-itself.md).
//!
//! A display's **kiosk key** (made on this machine by root, for one desktop user) is traded for a
//! **ticket** over a Unix socket that systemd hands Den Dash (\`den-dash-kiosk.socket\`): Den Dash
//! checks the caller's uid from the socket itself. The kiosk's browser then opens
//! \`/d/<display>/attach?ticket=…\` on this machine, which spends the ticket for the display's
//! normal device cookie. The key never reaches the browser; the ticket lasts [\`TICKET_SECS\`] and
//! works once. Neither is ever logged.

use crate::store::{KioskKey, StoreError};
use crate::web::{AppError, AppState};
use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::serve::IncomingStream;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

/// How long a ticket lasts, in seconds.
pub const TICKET_SECS: i64 = 30;
/// Refused ticket requests one uid may make in [\`REFUSED_WINDOW_SECS\`] before it is refused at once.
const REFUSED_MAX: u32 = 5;
const REFUSED_WINDOW_SECS: i64 = 60;

/// A new kiosk key: 256 random bits, printed once.
pub fn new_key() -> String {
    format!("ddk_{}", crate::settings::new_token())
}

/// The tickets waiting to be spent, and the refused requests per uid. In memory only.
#[derive(Default)]
pub struct Kiosk {
    tickets: Mutex<HashMap<String, Ticket>>,
    refused: Mutex<HashMap<u32, (i64, u32)>>,
}

struct Ticket {
    display: String,
    key_id: String,
    expires_at: i64,
}

impl Kiosk {
    fn issue(&self, display: &str, key_id: &str, now: i64) -> String {
        let ticket = crate::settings::new_token()[..32].to_string();
        let mut m = self.tickets.lock().unwrap_or_else(|p| p.into_inner());
        m.retain(|_, t| t.expires_at > now);
        m.insert(
            hash(&ticket),
            Ticket {
                display: display.into(),
                key_id: key_id.into(),
                expires_at: now + TICKET_SECS,
            },
        );
        ticket
    }

    /// Spend \`ticket\`: the kiosk key it was made with, if it is waiting, unexpired and for
    /// \`display\`. Gone after this, whatever the answer.
    fn spend(&self, ticket: &str, display: &str, now: i64) -> Option<String> {
        let mut m = self.tickets.lock().unwrap_or_else(|p| p.into_inner());
        let t = m.remove(&hash(ticket))?;
        (t.expires_at > now && t.display == display).then_some(t.key_id)
    }

    /// Whether \`uid\` has been refused too often lately; counts this refusal when \`count\`.
    fn refused(&self, uid: u32, now: i64, count: bool) -> bool {
        let mut m = self.refused.lock().unwrap_or_else(|p| p.into_inner());
        let e = m.entry(uid).or_insert((now, 0));
        if now - e.0 >= REFUSED_WINDOW_SECS {
            *e = (now, 0);
        }
        if count {
            e.1 += 1;
        }
        e.1 >= REFUSED_MAX
    }
}

fn hash(s: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Who is on the other end of the kiosk socket: its uid, from the socket (SO_PEERCRED).
#[derive(Debug, Clone, Copy)]
pub struct Peer {
    pub uid: Option<u32>,
}

impl Connected<IncomingStream<'_, tokio::net::UnixListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, tokio::net::UnixListener>) -> Self {
        Peer {
            uid: stream.io().peer_cred().ok().map(|c| c.uid()),
        }
    }
}

/// What the kiosk socket serves: the ticket route, and nothing else.
pub fn socket_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/d/{display}/kiosk-ticket", post(ticket))
        .with_state(state)
}

/// Serve the kiosk socket until the server stops.
pub async fn serve_socket(listener: tokio::net::UnixListener, state: Arc<AppState>) {
    let mut stopping = state.shutting_down();
    let served = axum::serve(
        listener,
        socket_router(state).into_make_service_with_connect_info::<Peer>(),
    )
    .with_graceful_shutdown(async move {
        let _ = stopping.wait_for(|s| *s).await;
    });
    if let Err(e) = served.await {
        tracing::warn!("kiosk socket: {e}");
    }
}

/// The kiosk socket systemd passed this process (socket activation, \`FileDescriptorName=kiosk\`),
/// if it did.
pub fn activated_socket() -> Option<std::os::unix::net::UnixListener> {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::FileTypeExt;
    let pid: u32 = std::env::var("LISTEN_PID").ok()?.parse().ok()?;
    if pid != std::process::id() {
        return None;
    }
    let n: i32 = std::env::var("LISTEN_FDS").ok()?.parse().ok()?;
    let names = std::env::var("LISTEN_FDNAMES").unwrap_or_default();
    let at = names.split(':').position(|n| n == "kiosk")? as i32;
    if at >= n {
        return None;
    }
    let fd = 3 + at;
    // Only a socket is ours to take: look at the fd before owning it (owning it closes it on drop).
    // SAFETY: systemd passes its sockets as fds 3.. (sd_listen_fds) and LISTEN_PID names this
    // process. ManuallyDrop: this File never closes the fd.
    let peek = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(fd) });
    if !peek.metadata().ok()?.file_type().is_socket() {
        return None;
    }
    // SAFETY: as above; the one named "kiosk" is the Unix stream socket den-dash-kiosk.socket
    // declares, a socket as just checked, and nothing else in this process owns it.
    let passed = unsafe { std::os::unix::net::UnixListener::from_raw_fd(fd) };
    // systemd passes its fds without FD_CLOEXEC. Serve a copy that has it (try_clone duplicates
    // with F_DUPFD_CLOEXEC) and close the one passed, so nothing Den Dash starts inherits the
    // socket. (The one process it starts, the component compiler, also starts with an empty
    // environment, so LISTEN_* don't reach it either.)
    let l = passed.try_clone().ok()?;
    drop(passed);
    l.set_nonblocking(true).ok()?;
    // A socket bound to a path, as the unit declares; anything else is not ours to serve.
    l.local_addr().ok()?.as_pathname()?;
    Some(l)
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": msg }))).into_response()
}

/// POST /d/{display}/kiosk-ticket on the kiosk socket, with the key as a bearer token: a ticket, if
/// the key is live, names this display and was made for the caller's uid.
async fn ticket(
    State(st): State<Arc<AppState>>,
    Path(display): Path<String>,
    req: axum::extract::Request,
) -> Result<Response, AppError> {
    // A display's id has one shape; nothing else gets as far as a log line.
    if !crate::pack::is_id(&display) {
        return Ok(refuse(StatusCode::NOT_FOUND, "no such display"));
    }
    let uid = req
        .extensions()
        .get::<axum::extract::ConnectInfo<Peer>>()
        .and_then(|c| c.0.uid);
    let Some(uid) = uid else {
        return Ok(refuse(StatusCode::FORBIDDEN, "who is asking is unknown"));
    };
    let now = st.now().as_second();
    if st.kiosk.refused(uid, now, false) {
        return Ok(refuse(
            StatusCode::TOO_MANY_REQUESTS,
            "too many refused requests: wait a minute",
        ));
    }
    let key = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let found: Option<KioskKey> = if key.is_empty() {
        None
    } else {
        st.store.kiosk_key(&key)?
    };
    let why = match &found {
        None => Some("no such kiosk key"),
        Some(k) if k.revoked_at.is_some() => Some("that kiosk key was revoked"),
        Some(k) if k.display != display => Some("that kiosk key is for another display"),
        Some(k) if k.uid != uid => Some("that kiosk key was made for another user"),
        Some(_) => None,
    };
    if let Some(why) = why {
        st.kiosk.refused(uid, now, true);
        st.store.log(
            "kiosk",
            "kiosk_key.refused",
            &display,
            &serde_json::json!({ "uid": uid, "reason": why }),
        )?;
        return Ok(refuse(StatusCode::FORBIDDEN, why));
    }
    let k = found.expect("checked above");
    let ticket = st.kiosk.issue(&display, &k.id, now);
    st.store.used_kiosk_key(&k.id)?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(serde_json::json!({
            "ticket": ticket,
            "url": format!("/d/{display}/attach?ticket={ticket}"),
            "expires_in": TICKET_SECS,
        })),
    )
        .into_response())
}

/// Whether a request came from this machine itself (ADR 0003, "The attach URL is local too"): a
/// loopback TCP peer, read from the connection; a loopback \`Host\`; and no forwarding header at all,
/// so a proxy in front can't pass. \`X-Forwarded-For\` is never read as an address.
pub fn local(peer: Option<SocketAddr>, headers: &HeaderMap) -> bool {
    let Some(peer) = peer else {
        return false;
    };
    if !peer.ip().is_loopback() {
        return false;
    }
    let forwarded = [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
        "via",
    ];
    if forwarded.iter().any(|h| headers.contains_key(*h)) {
        return false;
    }
    let Some(host) = headers.get(header::HOST).and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    // The port isn't checked: the request reached this listener, so it is Den Dash's port.
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

#[derive(Deserialize)]
pub struct AttachQuery {
    #[serde(default)]
    ticket: String,
}

/// GET /d/{display}/attach?ticket=…: on this machine only, spend the ticket for the display's device
/// cookie, then go to the display's page. A browser that still has its cookie gets nothing new. The
/// ticket and the key are never logged.
pub(crate) async fn attach(
    State(st): State<Arc<AppState>>,
    Path(display): Path<String>,
    Query(q): Query<AttachQuery>,
    headers: HeaderMap,
    req: axum::extract::Request,
) -> Result<Response, AppError> {
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    if !local(peer, &headers) {
        return Ok((StatusCode::FORBIDDEN, "only from this machine itself\n").into_response());
    }
    // A display's id has one shape; nothing else gets as far as a log line.
    if !crate::pack::is_id(&display) {
        return Ok((StatusCode::NOT_FOUND, "no such display\n").into_response());
    }
    let mut res =
        axum::response::Redirect::to(&format!("/d/{}", urlencode(&display))).into_response();
    *res.status_mut() = StatusCode::SEE_OTHER;
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    let now = st.now().as_second();
    let Some(key_id) = st.kiosk.spend(&q.ticket, &display, now) else {
        let shown = display.as_str();
        tracing::info!("display {shown}: a kiosk attach without a working ticket");
        return Ok(res);
    };
    // Still paired: nothing new.
    if let Some(token) = crate::display_web::device_token(&headers)
        && st
            .store
            .device(&token)?
            .is_some_and(|d| d.display == display)
    {
        return Ok(res);
    }
    if !st
        .store
        .kiosk_key_by_id(&key_id)?
        .is_some_and(|k| k.revoked_at.is_none() && k.display == display)
    {
        return Ok(res);
    }
    let token = crate::settings::new_token();
    st.store.attach_kiosk_device(&display, &key_id, &token)?;
    let shown = display.as_str();
    tracing::info!("display {shown}: a kiosk attached");
    if let Ok(v) = crate::display_web::renew_device_cookie(&headers, &token).parse() {
        res.headers_mut().append(header::SET_COOKIE, v);
    }
    Ok(res)
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// For \`den-dash admin kiosk-key create\`: make display \`display\`'s kiosk key for \`uid\`.
pub fn make_key(
    store: &crate::store::Store,
    display: &str,
    uid: u32,
) -> Result<String, StoreError> {
    let id = crate::settings::new_token()[..12].to_string();
    let key = new_key();
    store.make_kiosk_key(&id, display, uid, &key, "admin")?;
    Ok(key)
}
