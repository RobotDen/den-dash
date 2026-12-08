//! What happens on a display that its screens should hear at once (D46): a voice turn as it
//! goes, a proposal it made, and later the voice satellite's state. One server-sent-events stream
//! per screen, `GET /api/v0/displays/{id}/events`, for a paired screen of that display or the
//! signed-in admin previewing it. Nothing is kept or replayed: a screen that connects later hears
//! only what happens from then on (its first paint comes from the scene).

use crate::display_web::access;
use crate::web::{AppError, AppState};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

/// How often a quiet stream says it is still there.
const KEEP_ALIVE: Duration = Duration::from_secs(15);
/// How many events a slow screen may fall behind before it misses some.
const BACKLOG: usize = 64;

/// The displays' event buses, one per display with a screen listening.
#[derive(Default)]
pub struct DisplayEvents {
    buses: Mutex<HashMap<String, broadcast::Sender<Bytes>>>,
}

impl DisplayEvents {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, broadcast::Sender<Bytes>>> {
        self.buses.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Tell `display`'s screens: `event` with `data` (JSON). Nobody listening: nothing happens.
    pub fn publish(&self, display: &str, event: &str, data: &Value) {
        let mut buses = self.lock();
        if let Some(tx) = buses.get(display) {
            if tx
                .send(Bytes::from(format!("event: {event}\ndata: {data}\n\n")))
                .is_err()
            {
                // Every screen has gone: drop the bus.
                buses.remove(display);
            }
        }
    }

    /// Listen to `display`'s events.
    pub fn subscribe(&self, display: &str) -> broadcast::Receiver<Bytes> {
        self.lock()
            .entry(display.to_string())
            .or_insert_with(|| broadcast::channel(BACKLOG).0)
            .subscribe()
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/v0/displays/{id}/events", get(events))
}

async fn events(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    if access(&st, &headers, &id)?.is_none() {
        return Ok((
            StatusCode::UNAUTHORIZED,
            "not one of this display's screens\n",
        )
            .into_response());
    }
    let rx = st.display_events.subscribe(&id);
    let first = Bytes::from_static(b": connected\n\n");
    let stream = futures_util::stream::unfold((rx, Some(first)), |(mut rx, first)| async move {
        if let Some(f) = first {
            return Some((Ok::<Bytes, std::convert::Infallible>(f), (rx, None)));
        }
        loop {
            match tokio::time::timeout(KEEP_ALIVE, rx.recv()).await {
                Ok(Ok(b)) => return Some((Ok(b), (rx, None))),
                // Fell behind: carry on with what comes next.
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                Err(_) => {
                    return Some((Ok(Bytes::from_static(b": keep-alive\n\n")), (rx, None)));
                }
            }
        }
    });
    let mut res = Body::from_stream(stream).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}
