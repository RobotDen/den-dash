//! The household after setup: people, places and lists, edited one at a time from the settings
//! pages, or replaced all at once from a household file (`den-dash admin household replace`).
//!
//! Every change is one transaction and one event in the log. What refers to a person, a place or
//! a list is kept consistent: a place a display stands in can't be removed; a removed person's
//! own grants, waiting proposals and agent tokens go, and list items stop naming them; a removed
//! list's cards say so. At least one adult always remains, because only adults confirm sensitive
//! intents (D44).

use super::{Result, Store, StoreError, log_event};
use crate::fixture::{self, Fixture, ListItem, Role, ServiceKind};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::BTreeSet;

/// The longest name for a person, a place or a list, in characters.
pub const MAX_NAME: usize = 80;
/// The most items a list may hold when edited here.
pub const MAX_ITEMS: usize = 200;
/// The longest list item, in characters.
pub const MAX_ITEM: usize = 200;

/// A name a person types: trimmed, 1 to [`MAX_NAME`] characters, no control characters.
pub fn clean_name(what: &str, name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "{what}: give a name of 1 to {MAX_NAME} characters"
        )));
    }
    Ok(name.to_string())
}

/// An id from a name: lower-case letters, digits and dashes, unique within `table`.
fn new_id(conn: &Connection, table: &str, name: &str, fallback: &str) -> Result<String> {
    let mut base: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let base: String = base.trim_matches('-').chars().take(48).collect();
    let base = if base.is_empty() {
        fallback.to_string()
    } else {
        base
    };
    let taken = |id: &str| -> Result<bool> {
        // `table` is one of this module's constants, never input.
        Ok(conn
            .query_row(
                &format!("SELECT 1 FROM {table} WHERE id = ?1"),
                [id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    let mut id = base.clone();
    let mut n = 2;
    while taken(&id)? {
        id = format!("{base}-{n}");
        n += 1;
    }
    Ok(id)
}

fn adults(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM people WHERE role = 'adult'",
        [],
        |r| r.get(0),
    )?)
}

/// Which displays stand in a place, by name.
fn displays_in(conn: &Connection, place: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM displays WHERE place = ?1 ORDER BY rowid")?;
    let rows = stmt.query_map([place], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Drop a person from every list item that names them (the items stay).
fn unname_in_lists(conn: &Connection, person: &str) -> Result<()> {
    let mut stmt = conn.prepare("SELECT id, items FROM lists")?;
    let lists: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<std::result::Result<_, _>>()?;
    for (id, items) in lists {
        let mut items: Vec<ListItem> = serde_json::from_str(&items).unwrap_or_default();
        let mut changed = false;
        for item in &mut items {
            if item.person.as_deref() == Some(person) {
                item.person = None;
                changed = true;
            }
        }
        if changed {
            conn.execute(
                "UPDATE lists SET items = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&items)?],
            )?;
        }
    }
    Ok(())
}

/// End a person's proposals still waiting for an adult (D44): they expire now, as if their time
/// had run out, so nobody confirms a change asked for by someone no longer in the household. That
/// covers their own, an agent token of theirs (`person:<id> (token …)`) and a token acting for
/// them (`… for person:<id>)`), and a ledger posting proposed for them (`ledger.post` with their id as
/// `person`), whoever proposed it. Returns how many.
fn expire_proposals_by(conn: &Connection, person: &str) -> Result<usize> {
    let now = super::now_unix();
    let own = format!("person:{person}");
    // Compared as plain text, not LIKE: an id may hold `_`, which LIKE would take as a wildcard.
    let by_token = format!("{own} (");
    let for_them = format!(", for {own})");
    Ok(conn.execute(
        "UPDATE proposals SET expires_at = ?4 \
         WHERE status = 'proposed' AND expires_at > ?4 \
           AND (proposed_by = ?1 \
                OR substr(proposed_by, 1, length(?2)) = ?2 \
                OR (length(proposed_by) >= length(?3) AND substr(proposed_by, -length(?3)) = ?3) \
                OR (intent = 'ledger.post' AND json_valid(params) \
                    AND json_extract(params, '$.person') = ?5))",
        params![own, by_token, for_them, now, person],
    )?)
}

/// Which of a person's agent tokens to revoke.
#[derive(Clone, Copy)]
enum Tokens {
    /// Every token that belongs to them or acts for them: they are removed.
    All,
    /// The tokens that belong to them: they are no longer a service actor.
    Theirs,
    /// The tokens that act for them: they became a service actor, and a token acts only for a
    /// person who isn't one.
    ForThem,
}

/// Revoke a person's live agent tokens (D17, D18), each one logged. A token is checked against its
/// person when used, but ids come from names and a household file keeps its own, so someone added
/// later under the same id would bring it back, and a role changed back would too. Returns how
/// many.
fn revoke_tokens_of(
    conn: &Connection,
    person: &str,
    which: Tokens,
    because: &str,
    actor: &str,
) -> Result<usize> {
    let whose = match which {
        Tokens::All => "(person = ?1 OR for_person = ?1)",
        Tokens::Theirs => "person = ?1",
        Tokens::ForThem => "for_person = ?1",
    };
    let ids: Vec<String> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM agent_tokens WHERE {whose} AND revoked_at IS NULL ORDER BY id"
        ))?;
        let rows = stmt.query_map([person], |r| r.get(0))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    let now = super::now_unix();
    for id in &ids {
        conn.execute(
            "UPDATE agent_tokens SET revoked_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        log_event(
            conn,
            actor,
            "tokens.revoked",
            id,
            &serde_json::json!({ "because": because, "person": person }),
        )?;
    }
    Ok(ids.len())
}

/// When a person's role changes to or from `service`, revoke the tokens that no longer fit: theirs
/// when they stop being a service actor, the ones acting for them when they become one. Returns
/// how many.
fn tokens_for_role_change(
    conn: &Connection,
    person: &str,
    old: &str,
    new: Role,
    actor: &str,
) -> Result<usize> {
    let was = old == Role::Service.as_str();
    let is = new == Role::Service;
    match (was, is) {
        (true, false) => revoke_tokens_of(conn, person, Tokens::Theirs, "people.changed", actor),
        (false, true) => revoke_tokens_of(conn, person, Tokens::ForThem, "people.changed", actor),
        _ => Ok(0),
    }
}

/// A role and, for a service actor, its kind, checked together.
fn role_and_kind(role: Role, kind: Option<ServiceKind>) -> Result<(Role, Option<ServiceKind>)> {
    match (role, kind) {
        (Role::Service, None) => Err(StoreError::Invalid(
            "a service actor is an agent or a robot".into(),
        )),
        (Role::Service, k) => Ok((role, k)),
        (r, _) => Ok((r, None)),
    }
}

/// What replacing the household from a file would do, for a dry run and for the log.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct ReplacePlan {
    pub people: Change,
    pub places: Change,
    pub lists: Change,
    pub machines: Change,
    /// Personal grants (`person:<id>`) of people who aren't in the file; they go.
    pub grants_dropped: Vec<String>,
    /// Displays that stay, and the place each stands in.
    pub displays_kept: Vec<String>,
    /// Displays in the file, which are not applied (displays and their pairings stay as they are).
    pub file_displays_ignored: usize,
    /// List cards that name a list the file doesn't have: they'll say the list was removed.
    pub cards_without_list: Vec<String>,
    /// Why it can't be done, if it can't.
    pub blockers: Vec<String>,
}

/// Ids added, kept (and possibly renamed or changed) and removed, by kind.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Change {
    pub added: Vec<String>,
    pub kept: Vec<String>,
    pub removed: Vec<String>,
}

fn change(old: &BTreeSet<String>, new: &[String]) -> Change {
    let new_set: BTreeSet<String> = new.iter().cloned().collect();
    Change {
        added: new
            .iter()
            .filter(|id| !old.contains(*id))
            .cloned()
            .collect(),
        kept: new.iter().filter(|id| old.contains(*id)).cloned().collect(),
        removed: old.difference(&new_set).cloned().collect(),
    }
}

fn ids(conn: &Connection, table: &str) -> Result<BTreeSet<String>> {
    let mut stmt = conn.prepare(&format!("SELECT id FROM {table}"))?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

impl ReplacePlan {
    /// One line per point, for the command line.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        let mut line = |s: String| {
            out.push_str(&s);
            out.push('\n');
        };
        for (what, c) in [
            ("people", &self.people),
            ("places", &self.places),
            ("lists", &self.lists),
            ("machines", &self.machines),
        ] {
            line(format!(
                "{what}: {} added, {} kept (names and details from the file), {} removed",
                c.added.len(),
                c.kept.len(),
                c.removed.len()
            ));
            for id in &c.added {
                line(format!("  + {id}"));
            }
            for id in &c.removed {
                line(format!("  - {id}"));
            }
        }
        if !self.grants_dropped.is_empty() {
            line(format!(
                "personal grants dropped with their person: {}",
                self.grants_dropped.join(", ")
            ));
        }
        line(format!(
            "displays kept as they are, with their pairings and bindings: {}",
            if self.displays_kept.is_empty() {
                "none".to_string()
            } else {
                self.displays_kept.join(", ")
            }
        ));
        if self.file_displays_ignored > 0 {
            line(format!(
                "the file's {} display(s) are not applied: add displays on the settings page",
                self.file_displays_ignored
            ));
        }
        for c in &self.cards_without_list {
            line(format!(
                "card {c} names a list the file doesn't have: it will say the list was removed"
            ));
        }
        for b in &self.blockers {
            line(format!("cannot replace: {b}"));
        }
        out
    }
}

impl Store {
    pub fn lists(&self) -> Result<Vec<super::ListView>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, name, items FROM lists ORDER BY rowid")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, name, items) = row?;
            out.push(super::ListView {
                id,
                name,
                items: serde_json::from_str(&items).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    // --- people -----------------------------------------------------------------------------------

    pub fn add_person(
        &self,
        name: &str,
        role: Role,
        kind: Option<ServiceKind>,
        actor: &str,
    ) -> Result<String> {
        let name = clean_name("person", name)?;
        let (role, kind) = role_and_kind(role, kind)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id = new_id(&tx, "people", &name, "person")?;
        tx.execute(
            "INSERT INTO people (id, name, role, kind) VALUES (?1, ?2, ?3, ?4)",
            params![id, name, role.as_str(), kind.map(|k| k.as_str())],
        )?;
        log_event(
            &tx,
            actor,
            "people.added",
            &id,
            &serde_json::json!({ "role": role.as_str() }),
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Set or clear a person's birthday (D51): "MM-DD", a month and a day with no year. A service
    /// actor has none.
    pub fn set_birthday(&self, id: &str, birthday: Option<&str>, actor: &str) -> Result<()> {
        let birthday = match birthday.map(str::trim).filter(|b| !b.is_empty()) {
            Some(b) => Some(
                crate::fixture::birthday_ok(b)
                    .map_err(StoreError::Invalid)?
                    .to_string(),
            ),
            None => None,
        };
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let role: Option<String> = tx
            .query_row("SELECT role FROM people WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        match role.as_deref() {
            None => return Err(StoreError::Invalid(format!("there is no person {id}"))),
            Some("service") if birthday.is_some() => {
                return Err(StoreError::Invalid(
                    "a service actor has no birthday".into(),
                ));
            }
            _ => {}
        }
        let changed = tx.execute(
            "UPDATE people SET birthday = ?2 WHERE id = ?1 AND birthday IS NOT ?2",
            params![id, birthday],
        )?;
        if changed > 0 {
            // The event says a birthday changed, not what it is.
            log_event(
                &tx,
                actor,
                "people.birthday_changed",
                id,
                &serde_json::json!({ "set": birthday.is_some() }),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The household's birthdays, people only (no service actors), in the household's order.
    pub fn birthdays(&self) -> Result<Vec<super::Birthday>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, name, role, birthday FROM people \
             WHERE birthday IS NOT NULL AND role != 'service' ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(super::Birthday {
                id: r.get(0)?,
                name: r.get(1)?,
                role: r.get(2)?,
                birthday: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A person's birthday, "MM-DD", if set.
    pub fn birthday(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT birthday FROM people WHERE id = ?1", [id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()?
            .flatten())
    }

    /// Change a person's name and role. The last adult can't stop being one.
    pub fn update_person(
        &self,
        id: &str,
        name: &str,
        role: Role,
        kind: Option<ServiceKind>,
        actor: &str,
    ) -> Result<()> {
        let name = clean_name("person", name)?;
        let (role, kind) = role_and_kind(role, kind)?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old: Option<String> = tx
            .query_row("SELECT role FROM people WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let Some(old) = old else {
            return Err(StoreError::Invalid(format!("there is no person {id}")));
        };
        if old == "adult" && role != Role::Adult && adults(&tx)? <= 1 {
            return Err(StoreError::Invalid(
                "the last adult can't change role: only adults confirm sensitive changes".into(),
            ));
        }
        tx.execute(
            "UPDATE people SET name = ?2, role = ?3, kind = ?4 WHERE id = ?1",
            params![id, name, role.as_str(), kind.map(|k| k.as_str())],
        )?;
        let revoked = tokens_for_role_change(&tx, id, &old, role, actor)?;
        // A new role ends their unlocks on every screen (D49); one that may not have a PIN (an
        // agent or a robot) loses it.
        if old != role.as_str() {
            super::pins::end_unlocks_as(&tx, id)?;
            if role == Role::Service {
                tx.execute("DELETE FROM person_pins WHERE person = ?1", [id])?;
                // An agent or a robot asks for nothing: what they held is released, as for a
                // person removed (ADR 0005).
                super::rewards::release_person_in(&tx, id, actor, now)?;
                super::notes::forget_person(&tx, id)?;
                super::practice::forget_person(&tx, id)?;
            }
        }
        log_event(
            &tx,
            actor,
            "people.changed",
            id,
            &serde_json::json!({ "role": role.as_str(), "was": old, "tokens_revoked": revoked }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove a person: their own grants go, and list items no longer name them. Den Dash's chores
    /// do without them (`chores::unassign_missing`): theirs become anyone's, and they leave every
    /// chore's turns. Their waiting requests for rewards are released. The last adult can't be
    /// removed.
    pub fn remove_person(&self, id: &str, actor: &str) -> Result<()> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let role: Option<String> = tx
            .query_row("SELECT role FROM people WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let Some(role) = role else {
            return Err(StoreError::Invalid(format!("there is no person {id}")));
        };
        if role == "adult" && adults(&tx)? <= 1 {
            return Err(StoreError::Invalid(
                "the last adult can't be removed: only adults confirm sensitive changes".into(),
            ));
        }
        tx.execute(
            "DELETE FROM grants WHERE subject = ?1",
            [format!("person:{id}")],
        )?;
        unname_in_lists(&tx, id)?;
        let expired = expire_proposals_by(&tx, id)?;
        let revoked = revoke_tokens_of(&tx, id, Tokens::All, "people.removed", actor)?;
        // Their requests for rewards release what they held (ADR 0005).
        let released = super::rewards::release_person_in(&tx, id, actor, now)?;
        super::notes::forget_person(&tx, id)?;
        super::practice::forget_person(&tx, id)?;
        // Their screens lock at once (D49); their PIN goes with them (ON DELETE CASCADE).
        super::pins::end_unlocks_as(&tx, id)?;
        tx.execute("DELETE FROM people WHERE id = ?1", [id])?;
        super::chores::unassign_missing(&tx)?;
        log_event(
            &tx,
            actor,
            "people.removed",
            id,
            &serde_json::json!({
                "role": role,
                "proposals_expired": expired,
                "tokens_revoked": revoked,
                "requests_released": released,
            }),
        )?;
        tx.commit()?;
        Ok(())
    }

    // --- places -----------------------------------------------------------------------------------

    pub fn add_place(&self, name: &str, actor: &str) -> Result<String> {
        let name = clean_name("place", name)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id = new_id(&tx, "places", &name, "place")?;
        tx.execute(
            "INSERT INTO places (id, name) VALUES (?1, ?2)",
            params![id, name],
        )?;
        log_event(&tx, actor, "places.added", &id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_place(&self, id: &str, name: &str, actor: &str) -> Result<()> {
        let name = clean_name("place", name)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if tx.execute(
            "UPDATE places SET name = ?2 WHERE id = ?1",
            params![id, name],
        )? == 0
        {
            return Err(StoreError::Invalid(format!("there is no place {id}")));
        }
        log_event(&tx, actor, "places.changed", id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(())
    }

    /// Remove a place no display stands in.
    pub fn remove_place(&self, id: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let used = displays_in(&tx, id)?;
        if !used.is_empty() {
            return Err(StoreError::Invalid(format!(
                "{} stands here: move or remove that display first",
                used.join(", ")
            )));
        }
        if tx.execute("DELETE FROM places WHERE id = ?1", [id])? == 0 {
            return Err(StoreError::Invalid(format!("there is no place {id}")));
        }
        log_event(&tx, actor, "places.removed", id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(())
    }

    // --- lists ------------------------------------------------------------------------------------

    pub fn add_list(&self, name: &str, actor: &str) -> Result<String> {
        let name = clean_name("list", name)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let id = new_id(&tx, "lists", &name, "list")?;
        tx.execute(
            "INSERT INTO lists (id, name, items) VALUES (?1, ?2, '[]')",
            params![id, name],
        )?;
        log_event(&tx, actor, "lists.added", &id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(id)
    }

    /// Rename a list and set its items, one per line. An item whose text is unchanged keeps the
    /// person or machine it names.
    pub fn update_list(&self, id: &str, name: &str, items: &str, actor: &str) -> Result<()> {
        let name = clean_name("list", name)?;
        let lines: Vec<&str> = items
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.len() > MAX_ITEMS {
            return Err(StoreError::Invalid(format!(
                "a list holds at most {MAX_ITEMS} items"
            )));
        }
        if lines
            .iter()
            .any(|l| l.chars().count() > MAX_ITEM || l.contains(char::is_control))
        {
            return Err(StoreError::Invalid(format!(
                "each item is at most {MAX_ITEM} characters, on its own line"
            )));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old: Option<String> = tx
            .query_row("SELECT items FROM lists WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let Some(old) = old else {
            return Err(StoreError::Invalid(format!("there is no list {id}")));
        };
        let mut old: Vec<ListItem> = serde_json::from_str(&old).unwrap_or_default();
        let new: Vec<ListItem> = lines
            .iter()
            .map(|text| match old.iter().position(|o| o.text == *text) {
                // Each old item lends its person or machine to one new line at most.
                Some(i) => old.remove(i),
                None => ListItem {
                    text: text.to_string(),
                    person: None,
                    machine: None,
                },
            })
            .collect();
        tx.execute(
            "UPDATE lists SET name = ?2, items = ?3 WHERE id = ?1",
            params![id, name, serde_json::to_string(&new)?],
        )?;
        log_event(
            &tx,
            actor,
            "lists.changed",
            id,
            &serde_json::json!({ "items": new.len() }),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove a list. Cards that show it say it was removed.
    pub fn remove_list(&self, id: &str, actor: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if tx.execute("DELETE FROM lists WHERE id = ?1", [id])? == 0 {
            return Err(StoreError::Invalid(format!("there is no list {id}")));
        }
        log_event(&tx, actor, "lists.removed", id, &serde_json::json!({}))?;
        tx.commit()?;
        Ok(())
    }

    // --- replacing the household ------------------------------------------------------------------

    /// What [`Store::replace_household`] would do with `f`, without changing anything.
    pub fn plan_household(&self, f: &Fixture) -> Result<ReplacePlan> {
        plan(&self.conn(), f)
    }

    /// Replace the household (people, places, lists, machines and the install's name) with a
    /// household file's. Displays, their scenes, pairings and bindings stay as they are; the
    /// file's displays aren't applied. Refused, with nothing changed, when a display would lose
    /// its place or the file has no adult.
    pub fn replace_household(&self, f: &Fixture, actor: &str) -> Result<ReplacePlan> {
        f.validate().map_err(StoreError::Invalid)?;
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if !super::setup_done(&tx)? {
            return Err(StoreError::Invalid(
                "this install isn't set up yet: start it with --fixture instead".into(),
            ));
        }
        let p = plan(&tx, f)?;
        if !p.blockers.is_empty() {
            return Err(StoreError::Invalid(p.blockers.join("; ")));
        }
        for id in &p.people.removed {
            tx.execute(
                "DELETE FROM grants WHERE subject = ?1",
                [format!("person:{id}")],
            )?;
            expire_proposals_by(&tx, id)?;
            revoke_tokens_of(&tx, id, Tokens::All, "people.removed", actor)?;
            super::rewards::release_person_in(&tx, id, actor, now)?;
            super::notes::forget_person(&tx, id)?;
            super::practice::forget_person(&tx, id)?;
        }
        // People kept whose role changes to or from service lose the tokens that no longer fit.
        for person in &f.people {
            let old: Option<String> = tx
                .query_row("SELECT role FROM people WHERE id = ?1", [&person.id], |r| {
                    r.get(0)
                })
                .optional()?;
            if let Some(old) = old {
                tokens_for_role_change(&tx, &person.id, &old, person.role, actor)?;
                // Now an agent or a robot: what they held for rewards is released (ADR 0005).
                if person.role == Role::Service && old != Role::Service.as_str() {
                    super::rewards::release_person_in(&tx, &person.id, actor, now)?;
                    super::notes::forget_person(&tx, &person.id)?;
                    super::practice::forget_person(&tx, &person.id)?;
                }
            }
        }
        // People's own PINs (D49) go with the rows deleted here: kept for the people the file
        // keeps (unless they are now an agent or a robot). A screen unlocked as someone the file
        // removes, or whose role it changes, locks.
        let pins: Vec<(String, String, i64, String)> = {
            let mut q = tx.prepare(
                "SELECT p.person, p.pin_hash, p.set_at, people.role FROM person_pins p \
                 JOIN people ON people.id = p.person",
            )?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let unlocked_as: Vec<String> = {
            let mut q = tx.prepare(
                "SELECT DISTINCT unlocked_as FROM display_devices WHERE unlocked_as IS NOT NULL",
            )?;
            let rows = q.query_map([], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        for who in &unlocked_as {
            let same = f.people.iter().any(|p| {
                &p.id == who
                    && pins
                        .iter()
                        .any(|(id, _, _, role)| id == who && role == p.role.as_str())
            });
            if !same {
                super::pins::end_unlocks_as(&tx, who)?;
            }
        }
        tx.execute("DELETE FROM people", [])?;
        for person in &f.people {
            tx.execute(
                "INSERT INTO people (id, name, role, kind, birthday) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    person.id,
                    person.name,
                    person.role.as_str(),
                    person.kind.map(|k| k.as_str()),
                    person.birthday
                ],
            )?;
        }
        for (id, hash, at, _) in &pins {
            let kept = f
                .people
                .iter()
                .any(|p| &p.id == id && p.role != Role::Service);
            if kept {
                tx.execute(
                    "INSERT INTO person_pins (person, pin_hash, set_at) VALUES (?1, ?2, ?3)",
                    params![id, hash, at],
                )?;
            }
        }
        // Den Dash's chores stay as they are (a household file's chores are read on a new install
        // only); one whose person is gone may be done by anyone.
        super::chores::unassign_missing(&tx)?;
        // Places a display stands in are updated in place (the foreign key holds); the rest are
        // replaced.
        for place in &f.places {
            tx.execute(
                "INSERT INTO places (id, name) VALUES (?1, ?2) \
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name",
                params![place.id, place.name],
            )?;
        }
        for id in &p.places.removed {
            tx.execute("DELETE FROM places WHERE id = ?1", [id])?;
        }
        tx.execute("DELETE FROM lists", [])?;
        for l in &f.lists {
            tx.execute(
                "INSERT INTO lists (id, name, items) VALUES (?1, ?2, ?3)",
                params![l.id, l.name, serde_json::to_string(&l.items)?],
            )?;
        }
        tx.execute("DELETE FROM machines", [])?;
        for m in &f.machines {
            tx.execute(
                "INSERT INTO machines (id, hostname, address, role) VALUES (?1, ?2, ?3, ?4)",
                params![m.id, m.hostname, m.address, m.role],
            )?;
        }
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'install_name'",
            [&f.name],
        )?;
        log_event(
            &tx,
            actor,
            "household.replaced",
            &f.id,
            &serde_json::to_value(&p)?,
        )?;
        tx.commit()?;
        Ok(p)
    }
}

fn plan(conn: &Connection, f: &Fixture) -> Result<ReplacePlan> {
    let ids_of = |v: Vec<&String>| v.into_iter().cloned().collect::<Vec<_>>();
    let people = change(
        &ids(conn, "people")?,
        &ids_of(f.people.iter().map(|p| &p.id).collect()),
    );
    let places = change(
        &ids(conn, "places")?,
        &ids_of(f.places.iter().map(|p| &p.id).collect()),
    );
    let lists = change(
        &ids(conn, "lists")?,
        &ids_of(f.lists.iter().map(|l| &l.id).collect()),
    );
    let machines = change(
        &ids(conn, "machines")?,
        &ids_of(f.machines.iter().map(|m| &m.id).collect()),
    );
    let mut blockers = Vec::new();
    if !f.people.iter().any(|p| p.role == Role::Adult) {
        blockers.push(
            "the file has no adult: only adults confirm sensitive changes, so keep at least one"
                .to_string(),
        );
    }
    let mut displays_kept = Vec::new();
    let mut stmt = conn.prepare("SELECT id, name, place FROM displays ORDER BY rowid")?;
    let displays: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    for (_, name, place) in &displays {
        displays_kept.push(format!("{name} ({place})"));
        if places.removed.contains(place) {
            blockers.push(format!(
                "display {name} stands in place {place}, which the file doesn't have: add a place with id \"{place}\" to the file, or move the display first"
            ));
        }
    }
    let grants_dropped = {
        let mut stmt = conn.prepare("SELECT DISTINCT subject FROM grants ORDER BY subject")?;
        let subjects: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        subjects
            .into_iter()
            .filter(|s| {
                s.strip_prefix("person:")
                    .is_some_and(|id| people.removed.iter().any(|r| r == id))
            })
            .collect()
    };
    let new_lists: BTreeSet<&str> = f.lists.iter().map(|l| l.id.as_str()).collect();
    let mut cards_without_list = Vec::new();
    let mut stmt = conn.prepare("SELECT display, id, layout FROM scenes ORDER BY rowid")?;
    let scenes: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    for (display, scene, layout) in scenes {
        let Ok(layout) = serde_json::from_str::<super::Layout>(&layout) else {
            continue;
        };
        for card in layout.cards {
            if card.kind == "list"
                && let Some(list) = card.settings.get("list").and_then(|v| v.as_str())
                && !new_lists.contains(list)
            {
                cards_without_list.push(format!("{display}/{scene}/{} (list {list})", card.id));
            }
        }
    }
    Ok(ReplacePlan {
        people,
        places,
        lists,
        machines,
        grants_dropped,
        displays_kept,
        file_displays_ignored: f.displays.len(),
        cards_without_list,
        blockers,
    })
}

/// Read a household file for [`Store::replace_household`]: the setup fixture format
/// (`fixtures/README.md`), checked the same way.
pub fn read_file(text: &str) -> std::result::Result<Fixture, String> {
    fixture::parse(text)
}

#[cfg(test)]
mod tests;
