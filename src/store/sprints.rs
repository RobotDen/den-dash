//! Clean-up sprints (D54, ADR 0007): one at a time for the household, kept in the database so a
//! restart in the middle of one goes on. What was done in one is read from the event log, where each
//! tick carries the sprint's id.

use super::{Result, Store, StoreError, log_event};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// A sprint's length, in minutes.
pub const MINUTES: std::ops::RangeInclusive<i64> = 5..=60;
/// How long after its end the screens show what was done.
pub const RESULT_SECS: i64 = 60;

/// One thing in the house: a binding, and its provider's id for the thing there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub binding: String,
    pub id: String,
    /// Its name when it was chosen, for the settings page while its provider doesn't answer.
    #[serde(default)]
    pub name: String,
}

/// What the house does in a sprint, as an adult chose it: where it is announced, the music and
/// where it plays, and a scene for the start and one for the end.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct House {
    pub speakers: Vec<Target>,
    pub player: Option<Target>,
    /// What plays: an item of the player's own library, or one a search found (D65), by its URI.
    pub item: Option<Target>,
    pub start_scene: Option<Target>,
    pub end_scene: Option<Target>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sprint {
    pub id: i64,
    pub started_at: i64,
    pub ends_at: i64,
    /// When it was ended and why (`time`, `stopped` or `restored`), once it was.
    pub ended_at: Option<i64>,
    pub end_reason: Option<String>,
    /// The last event before it, so only later ones are read for it.
    after_event: i64,
    /// Who started it (crate::sprint::Starter, as JSON); none for one begun before version 33.
    pub started_by: Option<String>,
    /// The moments the house has marked (crate::sprint::Moment), as bits.
    pub marked: i64,
}

impl Sprint {
    /// Whether it runs at `now`: not ended, and its time isn't up (whether or not that is noted yet).
    pub fn running(&self, now: i64) -> bool {
        self.ended_at.is_none() && self.ends_at > now
    }

    /// Whether the screens show it at `now`: while it runs, and for a minute after.
    pub fn on_show(&self, now: i64) -> bool {
        self.end_reason.as_deref() != Some("restored")
            && self.ended_at.unwrap_or(self.ends_at) + RESULT_SECS > now
    }
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Sprint> {
    Ok(Sprint {
        id: r.get(0)?,
        started_at: r.get(1)?,
        ends_at: r.get(2)?,
        ended_at: r.get(3)?,
        end_reason: r.get(4)?,
        after_event: r.get(5)?,
        started_by: r.get(6)?,
        marked: r.get(7)?,
    })
}

const LAST: &str = "SELECT id, started_at, ends_at, ended_at, end_reason, after_event, \
                    started_by, marked \
                    FROM sprints ORDER BY id DESC LIMIT 1";

impl Store {
    /// The latest sprint, running or not.
    pub fn last_sprint(&self) -> Result<Option<Sprint>> {
        Ok(self.conn().query_row(LAST, [], row).optional()?)
    }

    /// The sprint running now, if one is.
    pub fn running_sprint(&self) -> Result<Option<Sprint>> {
        let now = self.now().as_second();
        Ok(self.last_sprint()?.filter(|s| s.running(now)))
    }

    /// Start a sprint of `minutes`; `items` is how many chores are open, for the log, and `by` who
    /// starts it, as fields. Refused while one runs.
    pub fn start_sprint(
        &self,
        minutes: i64,
        items: usize,
        by: Option<&str>,
        actor: &str,
    ) -> Result<Sprint> {
        if !MINUTES.contains(&minutes) {
            return Err(StoreError::Invalid(format!(
                "a sprint is {} to {} minutes",
                MINUTES.start(),
                MINUTES.end()
            )));
        }
        self.end_due_sprint()?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let last = tx.query_row(LAST, [], row).optional()?;
        if last.is_some_and(|s| s.ended_at.is_none()) {
            return Err(StoreError::Invalid(
                "a sprint is running already: stop it first".into(),
            ));
        }
        tx.execute(
            "INSERT INTO sprints (started_at, ends_at, after_event, started_by) \
             VALUES (?1, ?2, (SELECT COALESCE(MAX(seq), 0) FROM events), ?3)",
            params![now, now + minutes * 60, by],
        )?;
        let s = tx.query_row(LAST, [], row)?;
        log_event(
            &tx,
            actor,
            "sprint.started",
            &s.id.to_string(),
            &json!({ "minutes": minutes, "items": items }),
        )?;
        tx.commit()?;
        Ok(s)
    }

    /// Stop the running sprint. False when none runs.
    pub fn stop_sprint(&self, actor: &str) -> Result<bool> {
        match self.running_sprint()? {
            Some(s) => self.end_sprint(&s, self.now().as_second(), "stopped", actor),
            None => Ok(false),
        }
    }

    /// Note the end of a sprint whose time is up: in the server's background loop, and before
    /// another starts.
    pub fn end_due_sprint(&self) -> Result<bool> {
        let now = self.now().as_second();
        match self.last_sprint()? {
            Some(s) if s.ended_at.is_none() && s.ends_at <= now => {
                self.end_sprint(&s, s.ends_at, "time", "den-dash")
            }
            _ => Ok(false),
        }
    }

    /// A sprint that ran when the export was made is over: the clock moved on.
    pub fn end_restored_sprint(&self) -> Result<bool> {
        match self.last_sprint()? {
            Some(s) if s.ended_at.is_none() => {
                self.end_sprint(&s, self.now().as_second(), "restored", "den-dash")
            }
            _ => Ok(false),
        }
    }

    fn end_sprint(&self, s: &Sprint, at: i64, reason: &str, actor: &str) -> Result<bool> {
        let done = self.sprint_ticks(s)?.len();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let ended = tx.execute(
            "UPDATE sprints SET ended_at = ?2, end_reason = ?3 WHERE id = ?1 AND ended_at IS NULL",
            params![s.id, at, reason],
        )? == 1;
        if ended {
            log_event(
                &tx,
                actor,
                "sprint.ended",
                &s.id.to_string(),
                &json!({ "reason": reason, "done": done }),
            )?;
        }
        tx.commit()?;
        Ok(ended)
    }

    /// Mark a moment of sprint `id` (a bit) as done. Whether it wasn't yet: marked before the house
    /// does it, so nothing is said or switched twice.
    pub fn mark_sprint(&self, id: i64, bit: i64) -> Result<bool> {
        Ok(self.conn().execute(
            "UPDATE sprints SET marked = marked | ?2 WHERE id = ?1 AND marked & ?2 = 0",
            params![id, bit],
        )? == 1)
    }

    /// What the house does in a sprint, as chosen on Settings → Sprint. Nothing until then.
    pub fn sprint_house(&self) -> Result<House> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT value FROM meta WHERE key = 'sprint_house'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_default())
    }

    /// Choose what the house does in a sprint (checked by the caller). The log says how much, not
    /// which devices.
    pub fn set_sprint_house(&self, h: &House, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('sprint_house', ?1)",
            [serde_json::to_string(h)?],
        )?;
        log_event(
            &tx,
            actor,
            "settings.sprint",
            "",
            &json!({
                "speakers": h.speakers.len(),
                "music": h.player.is_some() && h.item.is_some(),
                "start_scene": h.start_scene.is_some(),
                "end_scene": h.end_scene.is_some(),
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// What was ticked off in sprint `s` and not undone, oldest first and each item once: the item,
    /// and who ticked it when they did so as themselves (D49).
    pub fn sprint_ticks(&self, s: &Sprint) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT json_extract(detail, '$.params.item'), json_extract(detail, '$.person') \
             FROM events e WHERE seq > ?1 AND action = 'intent.executed' \
             AND subject = 'tasks.complete_item' AND json_extract(detail, '$.sprint') = ?2 \
             AND NOT EXISTS (SELECT 1 FROM events u WHERE u.seq > e.seq \
                 AND u.action = 'intent.undone' AND json_extract(u.detail, '$.event') = e.seq) \
             ORDER BY seq",
        )?;
        let rows = q.query_map(params![s.after_event, s.id], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
            ))
        })?;
        let mut out: Vec<(String, Option<String>)> = Vec::new();
        for r in rows {
            if let (Some(item), who) = r?
                && !out.iter().any(|(i, _)| *i == item)
            {
                out.push((item, who));
            }
        }
        Ok(out)
    }
}
