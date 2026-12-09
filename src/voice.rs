//! Voice (D46): a display's ear is a voice satellite (Home Assistant's `assist_satellite`, say),
//! chosen on Settings → Displays as a `voice` binding and the satellite's id in its data. The
//! display page shows what it is doing (listening, processing, responding), so it can show an
//! indicator while someone speaks to it.
//!
//! - [`state_for_display`]: what a display's ear is doing now, for the first draw (the scene's
//!   `voice`) and for the display's event stream.
//! - [`crate::web::AppState::voice_changes`]: the ids of displays whose ear's state changed, as it
//!   happens. Each change is also published as `voice_state` on the display's event stream
//!   (crate::display_events), which sends the state once when a screen connects too. A
//!   connection's component call says when its voice data changes, or its link drops
//!   (`Integrations::voice_ticks`), and so does choosing an ear on Settings; a watcher then works
//!   out which displays now read differently, and sends only those.

use crate::capability::model::{Satellite, SatelliteState};
use crate::capability::{Binding, Capability, Data};
use crate::store::StoreError;
use crate::web::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::broadcast;

/// What a display's ear is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VoiceState {
    /// The satellite's name, as its provider gives it (its id when it isn't known).
    pub satellite: String,
    /// `idle`, `listening`, `processing`, `responding`, or `unavailable` (the provider can't
    /// say: the satellite is off or gone, or the link to the provider is down).
    pub state: &'static str,
}

/// What display `display`'s ear is doing now; `None` when it has no ear, or isn't a display.
pub fn state_for_display(st: &AppState, display: &str) -> Result<Option<VoiceState>, StoreError> {
    let Some((binding, satellite)) = st.store.display_ear(display)? else {
        return Ok(None);
    };
    let unavailable = |name: String| VoiceState {
        satellite: name,
        state: SatelliteState::Unavailable.id(),
    };
    let Some(b) = st
        .store
        .binding(&binding)?
        .filter(|b| b.capability == Capability::Voice)
    else {
        return Ok(Some(unavailable(satellite)));
    };
    Ok(Some(match satellites(st, &b)? {
        Some(list) => match list.into_iter().find(|s| s.id == satellite) {
            Some(s) => VoiceState {
                satellite: s.name,
                state: s.state.id(),
            },
            None => unavailable(satellite),
        },
        None => unavailable(satellite),
    }))
}

/// A voice binding's satellites, when its provider answers now: a held connection's (`None`
/// while its link is down or failing, so a satellite never reads as listening on old data), or a
/// static provider's.
pub fn satellites(st: &AppState, b: &Binding) -> Result<Option<Vec<Satellite>>, StoreError> {
    let data = match st.integrations.read(b) {
        Some(r) if r.error.is_some() => None,
        Some(r) => r.data,
        None => crate::capability::provider::read(st.registry()?.as_ref(), b).ok(),
    };
    Ok(match data {
        Some(Data::Voice(v)) => Some(v.satellites),
        _ => None,
    })
}

/// A `voice_state` event's data on a display's event stream (crate::display_events): the ear's
/// satellite and state, or `{"satellite": null, "state": "unavailable"}` when it has no ear (any
/// more), which a screen shows as nothing, as it does unavailable.
pub fn event_data(v: Option<&VoiceState>) -> serde_json::Value {
    match v {
        Some(v) => serde_json::json!({ "satellite": v.satellite, "state": v.state }),
        None => serde_json::json!({ "satellite": null, "state": SatelliteState::Unavailable.id() }),
    }
}

/// Who hears of ear changes, and what each display's ear last read.
pub struct Hub {
    tx: broadcast::Sender<String>,
    started: AtomicBool,
    last: Mutex<HashMap<String, Option<VoiceState>>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            tx: broadcast::channel(64).0,
            started: AtomicBool::new(false),
            last: Mutex::default(),
        }
    }
}

/// Look at every display with an ear (and every one that had one), and send the ids of those
/// that now read differently.
fn sweep(st: &AppState) -> Result<(), StoreError> {
    let mut displays = st.store.display_ears()?;
    let mut last = st.voice.last.lock().unwrap_or_else(|p| p.into_inner());
    for d in last.keys() {
        if !displays.contains(d) {
            displays.push(d.clone());
        }
    }
    for d in displays {
        let now = state_for_display(st, &d)?;
        if last.get(&d) != Some(&now) {
            // The display's screens hear it at once (nobody listening: nothing happens).
            st.display_events
                .publish(&d, "voice_state", &event_data(now.as_ref()));
            last.insert(d.clone(), now);
            // Nobody listening is fine: the next subscriber reads the state itself.
            let _ = st.voice.tx.send(d);
        }
    }
    last.retain(|_, v| v.is_some());
    Ok(())
}

impl AppState {
    /// The ids of displays whose ear's state changed (or whose ear was chosen or removed), as it
    /// happens. Read the new state with [`state_for_display`]. The first call starts the watcher,
    /// so it must be made on the server's runtime.
    pub fn voice_changes(self: &Arc<Self>) -> broadcast::Receiver<String> {
        let rx = self.voice.tx.subscribe();
        if !self.voice.started.swap(true, Ordering::SeqCst) {
            let st = Arc::clone(self);
            let mut ticks = st.integrations.voice_ticks();
            tokio::spawn(async move {
                loop {
                    let st2 = Arc::clone(&st);
                    match tokio::task::spawn_blocking(move || sweep(&st2)).await {
                        Ok(Err(e)) => tracing::warn!("voice: {e}"),
                        Err(e) => tracing::warn!("voice: {e}"),
                        Ok(Ok(())) => {}
                    }
                    if ticks.changed().await.is_err() {
                        return;
                    }
                }
            });
        }
        rx
    }
}
