//! Forwarding the updater's lines (ADR 0009, "Telling the operator, in one line"). Each line in
//! `state.json`'s `lines` numbered above the last one forwarded becomes, once:
//! - an event: `update.installed`, `update.rolled_back`, `update.held` or `update.failed`, with the
//!   versions and the fixed reason code, never the text;
//! - a line on the Settings banner, until an admin dismisses it;
//! - `update.notify` to the notify target, if one is picked. A send that fails is tried once more
//!   at the next read, then dropped (the banner and the event log have the line).
//!
//! The last line forwarded is kept in a small file beside the database, not in it (ruling n2):
//! an export or a restore never moves it back, so a restore never repeats lines. Without that file
//! (a first start), every line already in `state.json` counts as forwarded, so nothing old is sent.
//! The same holds when `state.json`'s highest line is below the last one forwarded (the updater's
//! state started again): those lines count as forwarded, and the ones after them are new.

use super::{StateRead, read_capped, read_state, state, write_atomic};
use crate::store::StoreError;
use crate::store::updates::BannerLine;
use crate::web::AppState;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

/// How often `state.json` is looked at.
pub const EVERY_SECS: u64 = 30;

/// What the forwarder remembers between reads.
#[derive(Default)]
pub struct Forwarder {
    /// `state.json`'s modification time when it was last read.
    seen: Option<SystemTime>,
    /// The last line forwarded, as far as this run knows (if its file can't be written).
    handled: Option<u64>,
    /// Lines whose send failed once: tried once more at the next read.
    retry: Vec<state::Line>,
}

/// What one read did, for the log and the tests.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Done {
    pub forwarded: Vec<u64>,
    pub sent: Vec<u64>,
    pub failed: Vec<u64>,
}

/// The last line forwarded, from its file: None without one.
fn read_handled(path: &Path) -> Option<u64> {
    let bytes = read_capped(path, 64).ok()?;
    std::str::from_utf8(&bytes).ok()?.trim().parse().ok()
}

fn write_handled(path: &Path, n: u64) {
    if let Err(e) = write_atomic(path, format!("{n}\n").as_bytes()) {
        tracing::warn!(
            "keeping the last update line forwarded in {}: {e}",
            path.display()
        );
    }
}

/// The line as it goes to a phone: one line, at most [`state::MAX_LINE_TEXT`] characters.
fn one_line(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(state::MAX_LINE_TEXT)
        .collect()
}

/// Send `line` to the notify target, if one is picked: Ok(None) when none is.
fn send(st: &AppState, line: &state::Line) -> Result<Option<Result<(), String>>, StoreError> {
    if st.store.update_notify_target()?.is_none() {
        return Ok(None);
    }
    let reg = st.registry()?;
    crate::intent::update_notify(
        &st.store,
        &reg,
        st.executor.as_ref(),
        &st.integrations,
        &one_line(&line.text),
    )
    .map(Some)
}

/// Read `state.json` once, if it changed since the last read, and forward its new lines; and try
/// again, once, the sends that failed at the last read.
pub fn read_once(st: &AppState) -> Result<Done, StoreError> {
    let paths = st.updates.paths();
    let mut done = Done::default();
    let mut f = st.updates.forward.lock().unwrap_or_else(|p| p.into_inner());
    for line in std::mem::take(&mut f.retry) {
        match send(st, &line)? {
            Some(Ok(())) => done.sent.push(line.n),
            Some(Err(e)) => {
                tracing::warn!(
                    "update line {} not sent to the phone, again: {e}; dropped",
                    line.n
                );
                done.failed.push(line.n);
            }
            None => {}
        }
    }
    let modified = std::fs::metadata(&paths.state)
        .and_then(|m| m.modified())
        .ok();
    if modified.is_some() && modified == f.seen {
        return Ok(done);
    }
    let s = match read_state(&paths.state) {
        StateRead::Read(s) => s,
        // No updater yet: whatever it writes later is new.
        StateRead::Missing => {
            if read_handled(&paths.forwarded).is_none() && f.handled.is_none() {
                write_handled(&paths.forwarded, 0);
                f.handled = Some(0);
            }
            return Ok(done);
        }
        // A newer updater's format, or a file that doesn't read: nothing forwarded from it.
        StateRead::Newer(_) | StateRead::Unreadable => {
            f.seen = modified;
            return Ok(done);
        }
    };
    f.seen = modified;
    let last = s.lines.iter().map(|l| l.n).max().unwrap_or(0);
    let handled = match (read_handled(&paths.forwarded), f.handled) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) | (None, Some(a)) => a,
        // A first start: the lines there now are old.
        (None, None) => {
            write_handled(&paths.forwarded, last);
            f.handled = Some(last);
            return Ok(done);
        }
    };
    // The updater's numbers went back (its state was reset, or restored): as on a first start,
    // every line there now counts as forwarded, and lines above it forward as usual. The lines'
    // own `n` is compared: the shared state has no separate line sequence.
    if last < handled {
        tracing::info!(
            "the updater's lines start again (at {last}, after {handled} was forwarded): none of those is sent"
        );
        write_handled(&paths.forwarded, last);
        f.handled = Some(last);
        return Ok(done);
    }
    let mut new: Vec<&state::Line> = s.lines_after(handled).collect();
    new.sort_by_key(|l| l.n);
    for line in new {
        let state::Line { n, at, .. } = *line;
        let kind = super::kind_name(line.kind);
        st.store.log(
            "updater",
            &format!("update.{kind}"),
            line.to.as_deref().unwrap_or(""),
            &serde_json::json!({
                "n": line.n,
                "from": line.from,
                "to": line.to,
                "reason": line.reason.map(super::reason_code),
            }),
        )?;
        st.store.push_update_banner(BannerLine {
            n: line.n,
            at,
            kind: kind.into(),
            text: one_line(&line.text),
        })?;
        match send(st, line)? {
            Some(Ok(())) => done.sent.push(line.n),
            Some(Err(e)) => {
                tracing::warn!(
                    "update line {} not sent to the phone: {e}; tried once more",
                    line.n
                );
                done.failed.push(line.n);
                f.retry.push(line.clone());
            }
            None => {}
        }
        done.forwarded.push(line.n);
        f.handled = Some(line.n);
        write_handled(&paths.forwarded, line.n);
    }
    Ok(done)
}

/// Forward the updater's lines while Den Dash runs: at start, then every [`EVERY_SECS`].
pub async fn keep(st: Arc<AppState>) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(EVERY_SECS));
    loop {
        tick.tick().await;
        let st2 = st.clone();
        match tokio::task::spawn_blocking(move || read_once(&st2)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("forwarding update lines: {e}"),
            Err(e) => tracing::warn!("forwarding update lines: {e}"),
        }
    }
}
