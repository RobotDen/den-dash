//! The busy file (ADR 0009, "A quiet moment"): what is going on now that an update's restart would
//! interrupt, for the updater to read before it restarts Den Dash:
//!
//! ```json
//! { "written": 1767312000, "busy": ["sprint", "timer", "voice"] }
//! ```
//!
//! - `sprint`: a clean-up sprint is running;
//! - `timer`: a timer Den Dash keeps is running, not paused (a Home Assistant timer isn't Den
//!   Dash's to interrupt, and a restart doesn't stop it);
//! - `voice`: a voice turn is open on any display, from `voice_started` until its answer has been
//!   said.
//!
//! Written every [`EVERY_SECS`] seconds, and within a second when the list changes. An empty list
//! written in the last 90 seconds is what the updater takes for quiet.

use crate::store::StoreError;
use crate::store::timers::TimerState;
use crate::web::AppState;
use std::sync::Arc;

/// How often the file is written when nothing changes.
pub const EVERY_SECS: i64 = 30;

/// What is busy now, in the file's order.
pub fn now(st: &AppState) -> Result<Vec<&'static str>, StoreError> {
    let mut out = Vec::new();
    if st.store.running_sprint()?.is_some() {
        out.push("sprint");
    }
    let t = st.store.now().as_second();
    if st
        .store
        .timers(t)?
        .iter()
        .any(|x| x.state(t) == TimerState::Running)
    {
        out.push("timer");
    }
    if st.updates.voice_open() {
        out.push("voice");
    }
    Ok(out)
}

/// The file's contents.
pub fn contents(written: i64, busy: &[&str]) -> String {
    serde_json::json!({ "written": written, "busy": busy }).to_string()
}

/// When to write: at once when the list changes, else every [`EVERY_SECS`].
#[derive(Default)]
pub struct Cadence {
    last: Option<(Vec<&'static str>, i64)>,
}

impl Cadence {
    /// Whether to write `busy` at `now` (Unix seconds); if so, it counts as written.
    pub fn due(&mut self, busy: &[&'static str], now: i64) -> bool {
        let due = match &self.last {
            None => true,
            Some((was, at)) => was != busy || now - at >= EVERY_SECS || now < *at,
        };
        if due {
            self.last = Some((busy.to_vec(), now));
        }
        due
    }
}

/// Keep the busy file current while Den Dash runs: looked at every second.
pub async fn keep(st: Arc<AppState>) {
    let mut cadence = Cadence::default();
    let mut said = false;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let st2 = st.clone();
        let busy = match tokio::task::spawn_blocking(move || now(&st2)).await {
            Ok(Ok(b)) => b,
            Ok(Err(e)) => {
                tracing::warn!("the busy file: {e}");
                continue;
            }
            Err(e) => {
                tracing::warn!("the busy file: {e}");
                continue;
            }
        };
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if !cadence.due(&busy, unix) {
            continue;
        }
        let path = st.updates.paths().busy;
        match super::write_atomic(&path, contents(unix, &busy).as_bytes()) {
            Ok(()) => said = false,
            // No runtime directory (a development run, a container): said once, then quiet.
            Err(e) if !said => {
                said = true;
                tracing::info!(
                    "not writing the busy file {} for the updater: {e}",
                    path.display()
                );
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_written_at_once_on_a_change_and_every_30_seconds_otherwise() {
        let mut c = Cadence::default();
        assert!(c.due(&[], 100), "the first time");
        assert!(!c.due(&[], 101));
        assert!(!c.due(&[], 129));
        assert!(c.due(&[], 130), "30 seconds on");
        assert!(c.due(&["timer"], 131), "a change, at once");
        assert!(!c.due(&["timer"], 140));
        assert!(c.due(&[], 141), "and back");
        assert!(c.due(&[], 50), "a clock moved back");
    }

    #[test]
    fn its_contents_are_the_adr_s_shape() {
        assert_eq!(
            contents(1767312000, &["sprint", "timer", "voice"]),
            r#"{"busy":["sprint","timer","voice"],"written":1767312000}"#
        );
        assert_eq!(contents(5, &[]), r#"{"busy":[],"written":5}"#);
    }
}
