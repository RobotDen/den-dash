//! Timers Den Dash keeps itself: started by name and duration (`timers.start`), paused and
//! cancelled by id, and done once their time has passed. Times are Unix seconds, so a timer ends
//! on time across a restart: whether it is running or done is worked out when it is read.

use super::{Result, Store, StoreError};
use rusqlite::{OptionalExtension, params};

/// The most timers running or paused at once.
pub const MAX_TIMERS: i64 = 20;
/// The longest timer, in seconds (a day).
pub const MAX_SECONDS: u64 = 24 * 60 * 60;
/// How long a done timer stays (shown as done, chimed) before it is dropped, in seconds.
pub const DONE_KEPT_SECS: i64 = 15 * 60;
/// What every Den Dash timer's id starts with, so it is never taken for another provider's.
pub const ID_PREFIX: &str = "den-dash-timer-";

/// A stored timer.
#[derive(Debug, Clone, PartialEq)]
pub struct Timer {
    pub id: String,
    pub name: String,
    pub duration_seconds: i64,
    pub started_at: i64,
    /// When it ends (running) or ended (done); `None` while paused.
    pub ends_at: Option<i64>,
    /// How long it had left when it was paused.
    pub remaining_seconds: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerState {
    Running,
    Paused,
    Done,
}

impl Timer {
    /// Where it stands at `now`.
    pub fn state(&self, now: i64) -> TimerState {
        match self.ends_at {
            None => TimerState::Paused,
            Some(t) if t > now => TimerState::Running,
            Some(_) => TimerState::Done,
        }
    }
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Timer> {
    Ok(Timer {
        id: r.get(0)?,
        name: r.get(1)?,
        duration_seconds: r.get(2)?,
        started_at: r.get(3)?,
        ends_at: r.get(4)?,
        remaining_seconds: r.get(5)?,
    })
}

const COLUMNS: &str = "id, name, duration_seconds, started_at, ends_at, remaining_seconds";

impl Store {
    /// Start a timer of `seconds` (1 to [`MAX_SECONDS`]) called `name`, at `now`. Refused when
    /// [`MAX_TIMERS`] are already running or paused.
    pub fn start_timer(&self, name: &str, seconds: u64, now: i64, by: &str) -> Result<Timer> {
        if seconds == 0 || seconds > MAX_SECONDS {
            return Err(StoreError::Invalid(format!(
                "a timer runs 1 second to {} hours",
                MAX_SECONDS / 3600
            )));
        }
        let name = name.trim();
        let conn = self.conn();
        let open: i64 = conn.query_row(
            "SELECT COUNT(*) FROM timers WHERE ends_at IS NULL OR ends_at > ?1",
            [now],
            |r| r.get(0),
        )?;
        if open >= MAX_TIMERS {
            return Err(StoreError::Invalid(format!(
                "{MAX_TIMERS} timers are already running or paused; cancel one first"
            )));
        }
        let id = format!("{ID_PREFIX}{}", &crate::settings::new_token()[..12]);
        let seconds = seconds as i64;
        conn.execute(
            "INSERT INTO timers (id, name, duration_seconds, started_at, ends_at, started_by) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, seconds, now, now + seconds, by],
        )?;
        Ok(Timer {
            id,
            name: name.to_string(),
            duration_seconds: seconds,
            started_at: now,
            ends_at: Some(now + seconds),
            remaining_seconds: None,
        })
    }

    /// The timers at `now`, oldest first. Done timers older than [`DONE_KEPT_SECS`] are dropped.
    pub fn timers(&self, now: i64) -> Result<Vec<Timer>> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM timers WHERE ends_at IS NOT NULL AND ends_at <= ?1",
            [now - DONE_KEPT_SECS],
        )?;
        let mut st = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM timers ORDER BY started_at, id"
        ))?;
        let out = st.query_map([], row)?.collect::<rusqlite::Result<_>>()?;
        Ok(out)
    }

    /// One timer, if Den Dash keeps it.
    pub fn timer(&self, id: &str) -> Result<Option<Timer>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM timers WHERE id = ?1"),
                [id],
                row,
            )
            .optional()?)
    }

    /// Pause a running timer at `now`, keeping what it has left. A paused one stays paused; a done
    /// one can't be.
    pub fn pause_timer(&self, id: &str, now: i64) -> Result<Timer> {
        let t = self
            .timer(id)?
            .ok_or_else(|| StoreError::Invalid("no such timer".into()))?;
        match t.ends_at {
            None => Ok(t),
            Some(ends) if ends <= now => Err(StoreError::Invalid(format!(
                "the timer {} is already done",
                t.name
            ))),
            Some(ends) => {
                let left = ends - now;
                self.conn().execute(
                    "UPDATE timers SET ends_at = NULL, remaining_seconds = ?2 WHERE id = ?1",
                    params![id, left],
                )?;
                Ok(Timer {
                    ends_at: None,
                    remaining_seconds: Some(left),
                    ..t
                })
            }
        }
    }

    /// Resume a paused timer at `now`: it ends what it had left from now. A running one stays as it
    /// is; a done one can't be resumed.
    pub fn resume_timer(&self, id: &str, now: i64) -> Result<Timer> {
        let t = self
            .timer(id)?
            .ok_or_else(|| StoreError::Invalid("no such timer".into()))?;
        match (t.ends_at, t.remaining_seconds) {
            (None, Some(left)) => {
                let ends = now + left;
                self.conn().execute(
                    "UPDATE timers SET ends_at = ?2, remaining_seconds = NULL WHERE id = ?1",
                    params![id, ends],
                )?;
                Ok(Timer {
                    ends_at: Some(ends),
                    remaining_seconds: None,
                    ..t
                })
            }
            (Some(ends), _) if ends <= now => Err(StoreError::Invalid(format!(
                "the timer {} is already done",
                t.name
            ))),
            _ => Ok(t),
        }
    }

    /// Cancel a timer (running, paused or done): it is gone. Whether there was one.
    pub fn cancel_timer(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .execute("DELETE FROM timers WHERE id = ?1", [id])?
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A timer ends on time across a restart: what is kept is when it ends, not a countdown.
    #[test]
    fn a_timer_survives_a_restart_and_is_done_on_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("den.db");
        let now = 1_800_000_000;
        let (id, paused_id) = {
            let s = Store::open(&path).unwrap();
            let t = s.start_timer("Bread", 900, now, "person:ada").unwrap();
            let p = s.start_timer("Laundry", 3600, now, "person:ada").unwrap();
            s.pause_timer(&p.id, now + 600).unwrap();
            (t.id, p.id)
        };
        let s = Store::open(&path).unwrap();
        let t = s.timer(&id).unwrap().unwrap();
        assert_eq!(t.state(now + 899), TimerState::Running);
        assert_eq!(t.state(now + 900), TimerState::Done);
        let p = s.timer(&paused_id).unwrap().unwrap();
        assert_eq!(p.state(now + 100_000), TimerState::Paused);
        assert_eq!(p.remaining_seconds, Some(3000));
        // Resumed later, it ends what it had left from then; resuming a running one changes nothing.
        let r = s.resume_timer(&paused_id, now + 5000).unwrap();
        assert_eq!((r.ends_at, r.remaining_seconds), (Some(now + 8000), None));
        assert_eq!(s.timer(&paused_id).unwrap().unwrap(), r);
        assert_eq!(s.resume_timer(&paused_id, now + 6000).unwrap(), r);
        s.pause_timer(&paused_id, now + 5000).unwrap();
        // Done timers stay a while (shown as done, chimed), then go.
        assert_eq!(s.timers(now + 900 + DONE_KEPT_SECS - 1).unwrap().len(), 2);
        assert_eq!(s.timers(now + 900 + DONE_KEPT_SECS).unwrap().len(), 1);
        // A done timer can't be paused; any can be cancelled.
        let again = s.start_timer("Eggs", 60, now, "person:ada").unwrap();
        assert!(s.pause_timer(&again.id, now + 60).is_err());
        assert!(s.resume_timer(&again.id, now + 60).is_err());
        assert!(s.resume_timer("den-dash-timer-none", now).is_err());
        assert!(s.cancel_timer(&again.id).unwrap());
        assert!(!s.cancel_timer(&again.id).unwrap());
    }

    #[test]
    fn timers_are_bounded() {
        let s = Store::open_in_memory().unwrap();
        let now = 1_800_000_000;
        assert!(s.start_timer("x", 0, now, "a").is_err());
        assert!(s.start_timer("x", MAX_SECONDS + 1, now, "a").is_err());
        for _ in 0..MAX_TIMERS {
            s.start_timer("x", 60, now, "a").unwrap();
        }
        let e = s.start_timer("x", 60, now, "a").unwrap_err().to_string();
        assert!(e.contains("cancel one first"), "{e}");
        // Once they're done, new ones start again.
        s.start_timer("x", 60, now + 60, "a").unwrap();
    }
}
