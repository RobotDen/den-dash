//! What happens on a display that its screens should hear at once (D46): a voice turn as it
//! goes, a proposal it made, and what its ear (crate::voice) is doing: `voice_state` once on
//! connect when the display has an ear, and on each change. One server-sent-events stream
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
/// A stream's first words: reconnect a second after a drop (a restart, say) rather than the
/// browser's default few seconds, and that it is connected.
const CONNECTED: &[u8] = b"retry: 1000\n: connected\n\n";
/// How many events a slow screen may fall behind before it misses some.
const BACKLOG: usize = 64;
/// How many streams one display may have open at once: far more screens than a display has,
/// few enough that one stuck client can't pile them up.
pub const MAX_STREAMS: usize = 16;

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
        if let Some(tx) = buses.get(display)
            && tx.send(frame(event, data)).is_err()
        {
            // Every screen has gone: drop the bus.
            buses.remove(display);
        }
    }

    /// Listen to `display`'s events; `None` when it already has [`MAX_STREAMS`] open.
    pub fn subscribe(&self, display: &str) -> Option<broadcast::Receiver<Bytes>> {
        let mut buses = self.lock();
        let tx = buses
            .entry(display.to_string())
            .or_insert_with(|| broadcast::channel(BACKLOG).0);
        (tx.receiver_count() < MAX_STREAMS).then(|| tx.subscribe())
    }
}

/// One server-sent event.
fn frame(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

/// A `voice_state` event, framed exactly as [`DisplayEvents::publish`] frames it, so a stream can
/// tell the same state again.
fn voice_event(data: &Value) -> Bytes {
    frame("voice_state", data)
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
    let Some(rx) = st.display_events.subscribe(&id) else {
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            "this display has too many event streams open\n",
        )
            .into_response());
    };
    // What its ear is doing now, then each change as it happens (the voice watcher publishes
    // them; it runs once anyone listens).
    let _ = st.voice_changes();
    let voice = crate::voice::state_for_display(&st, &id)?
        .map(|v| voice_event(&crate::voice::event_data(Some(&v))));
    let first = match &voice {
        Some(v) => Bytes::from([CONNECTED, v].concat()),
        None => Bytes::from_static(CONNECTED),
    };
    // The stream may stay open all day: whoever opened it must still be let in (a screen not
    // forgotten, an admin still signed in) before each event and each keep-alive, or it ends.
    let stopping = st.clone();
    let still = move || matches!(access(&st, &headers, &id), Ok(Some(_)));
    // The last voice_state this stream sent: the same one again (the watcher publishing a
    // change this stream already sent on connect) is left out, so each state is said once.
    let init = (rx, Some(first), voice);
    let stream = futures_util::stream::unfold(init, move |(mut rx, first, mut said)| {
        let still = still.clone();
        async move {
            if let Some(f) = first {
                return Some((Ok::<Bytes, std::convert::Infallible>(f), (rx, None, said)));
            }
            loop {
                let next = match tokio::time::timeout(KEEP_ALIVE, rx.recv()).await {
                    Ok(Ok(b)) => b,
                    // Fell behind: carry on with what comes next.
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                    Err(_) => Bytes::from_static(b": keep-alive\n\n"),
                };
                if next.starts_with(b"event: voice_state\n") {
                    if said.as_ref() == Some(&next) {
                        continue;
                    }
                    said = Some(next.clone());
                }
                if !still() {
                    return None;
                }
                return Some((Ok(next), (rx, None, said)));
            }
        }
    });
    // A server that is stopping ends it at once; the screen reconnects to the next one.
    let mut res = Body::from_stream(crate::web::until_shutdown(&stopping, stream)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_has_at_most_so_many_streams_and_a_closed_one_frees_its_place() {
        let ev = DisplayEvents::default();
        let mut open: Vec<_> = (0..MAX_STREAMS)
            .map(|_| ev.subscribe("kitchen").expect("room"))
            .collect();
        assert!(ev.subscribe("kitchen").is_none());
        assert!(ev.subscribe("hall").is_some());
        open.pop();
        assert!(ev.subscribe("kitchen").is_some());
    }
}
