//! Each person's own PIN at the wall (D49, ADR 0004): kept as a display's PIN is, as an Argon2id
//! PHC string (hashed by the caller, `display_web::hash_pin`), never shown again and never
//! logged. A person's PIN unlocks a paired screen as them; whatever changes the PIN or the person
//! ends those unlocks at once.

use super::{Result, Store, StoreError, log_event, now_unix};
use rusqlite::{OptionalExtension, params};

impl Store {
    /// Set (`Some`, already hashed) or remove (`None`) person `person`'s own PIN. A service actor
    /// (an agent or a robot) can't have one. Every screen unlocked as them locks at once. Whether
    /// the person exists.
    pub fn set_person_pin(&self, person: &str, phc: Option<&str>, actor: &str) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let role: Option<String> = tx
            .query_row("SELECT role FROM people WHERE id = ?1", [person], |r| {
                r.get(0)
            })
            .optional()?;
        let Some(role) = role else {
            return Ok(false);
        };
        if role == "service" {
            return Err(StoreError::Invalid(
                "an agent or a robot has a token, not a PIN".into(),
            ));
        }
        match phc {
            Some(phc) => {
                tx.execute(
                    "INSERT INTO person_pins (person, pin_hash, set_at) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (person) DO UPDATE SET pin_hash = excluded.pin_hash, \
                     set_at = excluded.set_at",
                    params![person, phc, now_unix()],
                )?;
            }
            None => {
                tx.execute("DELETE FROM person_pins WHERE person = ?1", [person])?;
            }
        }
        end_unlocks_as(&tx, person)?;
        log_event(
            &tx,
            actor,
            if phc.is_some() {
                "person_pin.set"
            } else {
                "person_pin.removed"
            },
            person,
            &serde_json::json!({}),
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Person `person`'s PIN hash, if they have one.
    pub fn person_pin(&self, person: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT pin_hash FROM person_pins WHERE person = ?1",
                [person],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Every person's PIN hash, by person (for telling a new PIN apart from them all).
    pub fn person_pins(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut q = conn.prepare("SELECT person, pin_hash FROM person_pins ORDER BY person")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Every display's PIN hash, by display (for telling a person's new PIN apart from them).
    pub fn display_pins(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn();
        let mut q =
            conn.prepare("SELECT id, pin FROM displays WHERE pin IS NOT NULL ORDER BY id")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

/// Lock every screen unlocked as `person` (their PIN changed, they were removed, or their role
/// changed): in the caller's transaction, so nothing waits for the 5 minutes to run out.
pub(crate) fn end_unlocks_as(tx: &rusqlite::Transaction, person: &str) -> Result<usize> {
    Ok(tx.execute(
        "UPDATE display_devices SET unlocked_until = 0, unlocked_as = NULL WHERE unlocked_as = ?1",
        [person],
    )?)
}
