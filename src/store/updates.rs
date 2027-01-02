//! What the web app keeps for automatic updates (D66, ADR 0009): the notify target picked on
//! Settings -> Updates, and the banner of lines from the updater waiting for an admin to dismiss
//! them. The updater's own files are outside the database (see `crate::updates`); so is the number
//! of the last line forwarded, so an export or a restore never moves it back.

use super::{Result, Store, log_event};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The most lines the banner keeps: the newest.
pub const MAX_BANNER: usize = 5;

/// Where the one line to the operator goes: a notify service of a Home Assistant binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyTarget {
    pub binding: String,
    /// `notify.<name>`.
    pub service: String,
}

/// A line from the updater shown at the top of Settings until an admin dismisses it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BannerLine {
    pub n: u64,
    pub at: i64,
    pub kind: String,
    pub text: String,
}

impl Store {
    fn meta_json<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Result<Option<T>> {
        let raw: Option<String> = self
            .conn()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?;
        Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
    }

    /// The notify target picked on Settings -> Updates, if one is.
    pub fn update_notify_target(&self) -> Result<Option<NotifyTarget>> {
        self.meta_json("update_notify")
    }

    /// Pick the notify target (checked by the caller), or none with `None`. Logged.
    pub fn set_update_notify_target(&self, to: Option<&NotifyTarget>, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        match to {
            Some(t) => tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES ('update_notify', ?1)",
                [serde_json::to_string(t)?],
            )?,
            None => tx.execute("DELETE FROM meta WHERE key = 'update_notify'", [])?,
        };
        log_event(
            &tx,
            actor,
            "update.notify_target",
            to.map(|t| t.binding.as_str()).unwrap_or(""),
            &json!({ "service": to.map(|t| t.service.as_str()) }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The lines waiting on the banner, oldest first.
    pub fn update_banner(&self) -> Result<Vec<BannerLine>> {
        Ok(self.meta_json("update_banner")?.unwrap_or_default())
    }

    /// Put a line on the banner (at most [`MAX_BANNER`], the newest kept).
    pub fn push_update_banner(&self, line: BannerLine) -> Result<()> {
        let mut lines = self.update_banner()?;
        if lines.iter().any(|l| l.n == line.n) {
            return Ok(());
        }
        lines.push(line);
        let extra = lines.len().saturating_sub(MAX_BANNER);
        lines.drain(..extra);
        self.conn().execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('update_banner', ?1)",
            [serde_json::to_string(&lines)?],
        )?;
        Ok(())
    }

    /// The events logged as `action`, oldest first: each one's subject and detail. For the tests of
    /// what the updater's lines become.
    #[doc(hidden)]
    pub fn events_of(&self, action: &str) -> Result<Vec<(String, serde_json::Value)>> {
        let conn = self.conn();
        let mut st =
            conn.prepare("SELECT subject, detail FROM events WHERE action = ?1 ORDER BY seq")?;
        let rows = st.query_map([action], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (subject, detail) = r?;
            out.push((subject, serde_json::from_str(&detail).unwrap_or_default()));
        }
        Ok(out)
    }

    /// An admin dismissed the banner: its lines go (the event log keeps them). Logged.
    pub fn dismiss_update_banner(&self, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let gone = tx.execute("DELETE FROM meta WHERE key = 'update_banner'", [])?;
        if gone > 0 {
            log_event(&tx, actor, "update.banner_dismissed", "", &json!({}))?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: u64) -> BannerLine {
        BannerLine {
            n,
            at: 1_767_312_000,
            kind: "installed".into(),
            text: format!("line {n}"),
        }
    }

    #[test]
    fn the_banner_keeps_the_newest_lines_once_each_until_dismissed() {
        let s = Store::open_in_memory().unwrap();
        assert!(s.update_banner().unwrap().is_empty());
        for n in 1..=7 {
            s.push_update_banner(line(n)).unwrap();
        }
        s.push_update_banner(line(7)).unwrap();
        let ns: Vec<u64> = s.update_banner().unwrap().iter().map(|l| l.n).collect();
        assert_eq!(ns, [3, 4, 5, 6, 7]);
        s.dismiss_update_banner("admin").unwrap();
        assert!(s.update_banner().unwrap().is_empty());
    }

    #[test]
    fn the_notify_target_is_kept_and_cleared() {
        let s = Store::open_in_memory().unwrap();
        assert_eq!(s.update_notify_target().unwrap(), None);
        let t = NotifyTarget {
            binding: "ha-voice".into(),
            service: "notify.mobile_app_pixel".into(),
        };
        s.set_update_notify_target(Some(&t), "admin").unwrap();
        assert_eq!(s.update_notify_target().unwrap(), Some(t));
        s.set_update_notify_target(None, "admin").unwrap();
        assert_eq!(s.update_notify_target().unwrap(), None);
    }
}
