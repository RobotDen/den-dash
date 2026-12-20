//! Rewards that spend coins (D50, ADR 0005): what a reward costs, and the requests that hold its
//! price until an adult says yes or no.
//!
//! - **A reward** has a name, a unit and a price. Adults add, change (the name and the price) and
//!   remove them; a removal is soft, and releases the reward's waiting requests.
//! - **A request holds the price.** It is a reservation, not a posting: nothing moves until an
//!   adult's yes, which posts `-price` and marks it spent in one transaction. A no posts nothing.
//! - **Held** is the sum of a person's waiting requests in a unit, and **available** their balance
//!   minus that. An ask never passes the available balance, and at most three wait per person.
//! - **A request waiting 7 days is released**, counted on the store's clock. That is checked
//!   whenever requests are read or changed, and on the ledger's regular pass.
//!
//! Every change is logged with ids and numbers only: never a reward's name or a memo. A refusal is
//! [`StoreError::Refused`]: a fixed code for the log, and words for whoever asked.

use super::ledger::{NewPosting, post_in};
use super::{Result, Store, StoreError, log_event};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;

/// The longest reward name, in characters.
pub const MAX_NAME: usize = 80;
/// The most requests one person may have waiting, in any unit.
pub const MAX_WAITING: i64 = 3;
/// How long a request waits for an adult before it is released: a week.
pub const REQUEST_TTL_SECS: i64 = 7 * 24 * 60 * 60;
/// The longest memo of a Give or take, in characters.
pub const MAX_MEMO: usize = 200;
/// Who releases a request that ran out, as the event log names actors.
pub const CLOCK: &str = "den-dash";

/// Why something was refused, as the log has it: a fixed code, never words or names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The price is more than the available balance.
    Balance,
    /// The person has three requests waiting already.
    ThreeWaiting,
    /// The reward is removed.
    RewardRemoved,
    /// The reward's unit is no longer declared.
    UnitGone,
    /// The person's role may not ask here (the wall's check).
    Role,
    /// The request isn't waiting any more.
    NotWaiting,
    /// This kind of actor may not do it (the wall's check).
    ActorKind,
}

impl Refusal {
    /// The fixed code the log records.
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Balance => "balance",
            Refusal::ThreeWaiting => "three_waiting",
            Refusal::RewardRemoved => "reward_removed",
            Refusal::UnitGone => "unit_gone",
            Refusal::Role => "role",
            Refusal::NotWaiting => "not_waiting",
            Refusal::ActorKind => "actor_kind",
        }
    }
}

/// A refusal: its fixed code, and the words for the screen or page that asked (which may name a
/// person and numbers, so they never go to the log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub reason: Refusal,
    pub message: String,
}

fn refused(reason: Refusal, message: impl Into<String>) -> StoreError {
    StoreError::Refused(Refused {
        reason,
        message: message.into(),
    })
}

/// A reward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reward {
    pub id: i64,
    pub name: String,
    /// `pack-id/unit-id`.
    pub unit: String,
    pub price: i64,
    pub created_at: i64,
    /// When it was removed; a removed reward is kept, since requests name it.
    pub removed_at: Option<i64>,
}

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    Waiting,
    Spent,
    Declined,
    Withdrawn,
    Released,
}

impl RequestState {
    pub fn as_str(self) -> &'static str {
        match self {
            RequestState::Waiting => "waiting",
            RequestState::Spent => "spent",
            RequestState::Declined => "declined",
            RequestState::Withdrawn => "withdrawn",
            RequestState::Released => "released",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "spent" => RequestState::Spent,
            "declined" => RequestState::Declined,
            "withdrawn" => RequestState::Withdrawn,
            "released" => RequestState::Released,
            _ => RequestState::Waiting,
        }
    }
}

/// Why a request was released without an adult's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Release {
    /// It waited 7 days.
    Expired,
    /// Its reward was removed.
    RewardRemoved,
    /// Its person was removed.
    PersonRemoved,
}

impl Release {
    pub fn as_str(self) -> &'static str {
        match self {
            Release::Expired => "expired",
            Release::RewardRemoved => "reward_removed",
            Release::PersonRemoved => "person_removed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "expired" => Some(Release::Expired),
            "reward_removed" => Some(Release::RewardRemoved),
            "person_removed" => Some(Release::PersonRemoved),
            _ => None,
        }
    }
}

/// A request for a reward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RewardRequest {
    pub id: i64,
    pub reward: i64,
    pub person: String,
    /// The unit and price at the ask: what it holds, and what a yes spends.
    pub unit: String,
    pub price: i64,
    /// The reward's name at the ask.
    pub name: String,
    pub asked_at: i64,
    /// The display it was asked at, if any.
    pub display: Option<String>,
    pub state: RequestState,
    /// Who answered it (or withdrew or released it), as the event log names actors.
    pub decided_by: Option<String>,
    pub decided_at: Option<i64>,
    /// The posting a yes made.
    pub posting: Option<i64>,
    /// Why it was released, when it was.
    pub reason: Option<Release>,
}

/// What a person holds in one unit: the sum of their waiting requests' prices, and how many.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Held {
    pub person: String,
    pub unit: String,
    pub held: i64,
    pub waiting: i64,
}

/// A person's account in a unit, with what is held: `available` is `balance - held`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Account {
    pub balance: i64,
    pub held: i64,
    pub available: i64,
}

/// What the rewards card shows (ADR 0005): [`Store::rewards_board`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RewardsBoard {
    pub rewards: Vec<BoardReward>,
    /// Everyone's waiting requests, oldest first.
    pub waiting: Vec<BoardRequest>,
    /// The answers since the board's `since`, newest first.
    pub answered: Vec<BoardAnswer>,
    /// The person the screen is unlocked as, with their accounts; absent otherwise.
    #[serde(rename = "unlocked", skip_serializing_if = "Option::is_none")]
    pub me: Option<BoardPerson>,
}

/// A reward on the card: with, for the person unlocked, whether an ask can pass and why not
/// (`balance`: too few coins free; `three_waiting`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardReward {
    pub id: i64,
    pub name: String,
    pub unit: String,
    pub unit_name: String,
    pub price: i64,
    pub can_ask: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why_not: Option<String>,
}

/// A waiting request on the card; `mine` when it is the unlocked person's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardRequest {
    pub id: i64,
    pub person: String,
    pub person_name: String,
    pub name: String,
    pub price: i64,
    pub unit_name: String,
    pub asked_at: i64,
    pub mine: bool,
}

/// An answer on the card: `yes`, `no`, `withdrawn`, `expired` or `released`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardAnswer {
    pub person_name: String,
    pub name: String,
    pub answer: String,
    pub at: i64,
}

/// The unlocked person's own panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardPerson {
    pub person: String,
    pub name: String,
    pub accounts: Vec<BoardAccount>,
    /// How many requests of theirs wait, in all units.
    pub waiting: i64,
}

/// A unit of the unlocked person's: balance, held and available.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardAccount {
    pub unit: String,
    pub unit_name: String,
    pub balance: i64,
    pub held: i64,
    pub available: i64,
}

const REQUEST_COLUMNS: &str = "id, reward, person, unit, price, name, asked_at, display, state, \
     decided_by, decided_at, posting, reason";

fn request_row(r: &rusqlite::Row) -> rusqlite::Result<RewardRequest> {
    Ok(RewardRequest {
        id: r.get(0)?,
        reward: r.get(1)?,
        person: r.get(2)?,
        unit: r.get(3)?,
        price: r.get(4)?,
        name: r.get(5)?,
        asked_at: r.get(6)?,
        display: r.get(7)?,
        state: RequestState::parse(&r.get::<_, String>(8)?),
        decided_by: r.get(9)?,
        decided_at: r.get(10)?,
        posting: r.get(11)?,
        reason: r
            .get::<_, Option<String>>(12)?
            .as_deref()
            .and_then(Release::parse),
    })
}

fn reward_row(r: &rusqlite::Row) -> rusqlite::Result<Reward> {
    Ok(Reward {
        id: r.get(0)?,
        name: r.get(1)?,
        unit: r.get(2)?,
        price: r.get(3)?,
        created_at: r.get(4)?,
        removed_at: r.get(5)?,
    })
}

/// Check a reward's name: 1 to [`MAX_NAME`] characters, no control characters.
pub fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.contains(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "a reward's name is 1 to {MAX_NAME} characters, on one line"
        )));
    }
    Ok(name.to_string())
}

/// Check a price: a whole number from 1 to the most one posting may move.
pub fn check_price(price: i64) -> Result<i64> {
    if !(1..=crate::pack::ledger::MAX_AMOUNT).contains(&price) {
        return Err(StoreError::Invalid(format!(
            "a reward's price is a whole number from 1 to {}",
            crate::pack::ledger::MAX_AMOUNT
        )));
    }
    Ok(price)
}

/// Check a Give or take's memo: 1 to [`MAX_MEMO`] characters, no control characters.
pub fn check_memo(memo: &str) -> Result<String> {
    let memo = memo.trim();
    if memo.is_empty() || memo.chars().count() > MAX_MEMO || memo.contains(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "a memo is 1 to {MAX_MEMO} characters, on one line"
        )));
    }
    Ok(memo.to_string())
}

fn reward_in(conn: &Connection, id: i64) -> Result<Option<Reward>> {
    Ok(conn
        .query_row(
            "SELECT id, name, unit, price, created_at, removed_at FROM rewards WHERE id = ?1",
            [id],
            reward_row,
        )
        .optional()?)
}

fn request_in(conn: &Connection, id: i64) -> Result<Option<RewardRequest>> {
    Ok(conn
        .query_row(
            &format!("SELECT {REQUEST_COLUMNS} FROM reward_requests WHERE id = ?1"),
            [id],
            request_row,
        )
        .optional()?)
}

/// A person's balance in a unit: the sum of their postings.
fn balance_in(conn: &Connection, person: &str, unit: &str) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(amount), 0) FROM ledger_entries WHERE person = ?1 AND unit = ?2",
        params![person, unit],
        |r| r.get(0),
    )?)
}

/// What a person's waiting requests in a unit hold, and how many there are, leaving out request
/// `except` (a yes counts its own hold as its own).
fn held_in(conn: &Connection, person: &str, unit: &str, except: Option<i64>) -> Result<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(price), 0), COUNT(*) FROM reward_requests \
         WHERE state = 'waiting' AND person = ?1 AND unit = ?2 AND id IS NOT ?3",
        params![person, unit, except],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// The word for a unit in a refusal: the household's name for it, else the unit id's own part
/// (`ledger/coins`: "coins").
fn unit_word(conn: &Connection, unit: &str) -> Result<String> {
    let own: Option<String> = conn
        .query_row("SELECT name FROM unit_names WHERE unit = ?1", [unit], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(own.unwrap_or_else(|| unit.rsplit('/').next().unwrap_or(unit).to_string()))
}

fn person_name(conn: &Connection, id: &str) -> Result<String> {
    let name: Option<String> = conn
        .query_row("SELECT name FROM people WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    Ok(name.unwrap_or_else(|| id.to_string()))
}

/// Release request `r` (in `conn`, part of the caller's transaction) for `reason`, logged as
/// `reward.released`.
fn release(
    conn: &Connection,
    r: &RewardRequest,
    reason: Release,
    actor: &str,
    now: i64,
) -> Result<()> {
    conn.execute(
        "UPDATE reward_requests SET state = 'released', reason = ?2, decided_by = ?3, \
         decided_at = ?4 WHERE id = ?1 AND state = 'waiting'",
        params![r.id, reason.as_str(), actor, now],
    )?;
    log_event(
        conn,
        actor,
        "reward.released",
        &r.person,
        &serde_json::json!({
            "request": r.id, "reward": r.reward, "unit": r.unit, "price": r.price,
            "reason": reason.as_str(),
        }),
    )
}

fn waiting_where(
    conn: &Connection,
    clause: &str,
    p: impl rusqlite::Params,
) -> Result<Vec<RewardRequest>> {
    let mut q = conn.prepare(&format!(
        "SELECT {REQUEST_COLUMNS} FROM reward_requests WHERE state = 'waiting' AND {clause} ORDER BY id"
    ))?;
    let rows = q
        .query_map(p, request_row)?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

/// Release every request that has waited [`REQUEST_TTL_SECS`] by `now` (in `conn`, part of the
/// caller's transaction). How many.
pub(crate) fn expire_in(conn: &Connection, now: i64) -> Result<usize> {
    let gone = waiting_where(conn, "asked_at <= ?1", [now - REQUEST_TTL_SECS])?;
    for r in &gone {
        release(conn, r, Release::Expired, CLOCK, now)?;
    }
    Ok(gone.len())
}

/// Release person `person`'s waiting requests, as they are removed (in `conn`, part of the
/// transaction that removes them). How many.
pub(crate) fn release_person_in(
    conn: &Connection,
    person: &str,
    actor: &str,
    now: i64,
) -> Result<usize> {
    let theirs = waiting_where(conn, "person = ?1", [person])?;
    for r in &theirs {
        release(conn, r, Release::PersonRemoved, actor, now)?;
    }
    Ok(theirs.len())
}

/// What an ask needs.
#[derive(Debug, Clone, Copy)]
pub struct Ask<'a> {
    pub reward: i64,
    pub person: &'a str,
    /// The display it is asked at.
    pub display: Option<&'a str>,
    /// The units the packs declare now (`pack-id/unit-id`).
    pub units: &'a [String],
}

impl Store {
    /// Run `f` in one `BEGIN IMMEDIATE` transaction, after releasing the requests that ran out,
    /// with now on the store's clock. A check and the write it allows can't be crossed by another
    /// connection's.
    fn rewards_tx<T>(&self, f: impl FnOnce(&Connection, i64) -> Result<T>) -> Result<T> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire_in(&tx, now)?;
        let out = f(&tx, now)?;
        tx.commit()?;
        Ok(out)
    }

    /// Run a read `f` with now on the store's clock: on the connection as it is, with no write
    /// lock, unless a request has run out and is still waiting, when it runs in [`Self::rewards_tx`]
    /// so that request is released first. A read never shows an expired request as held, and the
    /// card's reads (every render) don't take the database's write lock.
    fn rewards_read<T>(&self, f: impl FnOnce(&Connection, i64) -> Result<T>) -> Result<T> {
        let now = self.now().as_second();
        let stale: bool = {
            let conn = self.conn();
            conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM reward_requests \
                 WHERE state = 'waiting' AND asked_at <= ?1)",
                [now - REQUEST_TTL_SECS],
                |r| r.get(0),
            )?
        };
        if stale {
            return self.rewards_tx(f);
        }
        let conn = self.conn();
        f(&conn, now)
    }

    // --- rewards ----------------------------------------------------------------------------------

    /// Add a reward in `unit`, one of `units` (those the packs declare). Logged as
    /// `reward.created`.
    pub fn add_reward(
        &self,
        name: &str,
        unit: &str,
        price: i64,
        units: &[String],
        actor: &str,
    ) -> Result<Reward> {
        let name = check_name(name)?;
        let price = check_price(price)?;
        if !units.iter().any(|u| u == unit) {
            return Err(StoreError::Invalid(format!("no ledger unit {unit}")));
        }
        self.rewards_tx(|tx, now| {
            tx.execute(
                "INSERT INTO rewards (name, unit, price, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![name, unit, price, now],
            )?;
            let id = tx.last_insert_rowid();
            log_event(
                tx,
                actor,
                "reward.created",
                &id.to_string(),
                &serde_json::json!({ "reward": id, "unit": unit, "price": price }),
            )?;
            Ok(Reward {
                id,
                name,
                unit: unit.to_string(),
                price,
                created_at: now,
                removed_at: None,
            })
        })
    }

    /// Change a reward's name and price; its unit is fixed. Requests already waiting keep the
    /// name and price they were asked at. Logged as `reward.changed` with the old and new price
    /// (and whether the name changed, never the name), unless nothing changed.
    pub fn change_reward(&self, id: i64, name: &str, price: i64, actor: &str) -> Result<Reward> {
        let name = check_name(name)?;
        let price = check_price(price)?;
        self.rewards_tx(|tx, _| {
            let Some(old) = reward_in(tx, id)?.filter(|r| r.removed_at.is_none()) else {
                return Err(StoreError::Invalid("no such reward".into()));
            };
            if old.name == name && old.price == price {
                return Ok(old);
            }
            tx.execute(
                "UPDATE rewards SET name = ?2, price = ?3 WHERE id = ?1",
                params![id, name, price],
            )?;
            log_event(
                tx,
                actor,
                "reward.changed",
                &id.to_string(),
                &serde_json::json!({
                    "reward": id, "unit": old.unit, "price": price, "old_price": old.price,
                    "renamed": old.name != name,
                }),
            )?;
            Ok(Reward { name, price, ..old })
        })
    }

    /// Remove a reward (softly: it is kept, since requests name it), and release its waiting
    /// requests in the same transaction (`reward_removed`). Logged as `reward.removed`. How many
    /// requests were released.
    pub fn remove_reward(&self, id: i64, actor: &str) -> Result<usize> {
        self.rewards_tx(|tx, now| {
            let Some(r) = reward_in(tx, id)?.filter(|r| r.removed_at.is_none()) else {
                return Err(StoreError::Invalid("no such reward".into()));
            };
            tx.execute(
                "UPDATE rewards SET removed_at = ?2 WHERE id = ?1",
                params![id, now],
            )?;
            log_event(
                tx,
                actor,
                "reward.removed",
                &id.to_string(),
                &serde_json::json!({ "reward": id, "unit": r.unit, "price": r.price }),
            )?;
            let waiting = waiting_where(tx, "reward = ?1", [id])?;
            for q in &waiting {
                release(tx, q, Release::RewardRemoved, actor, now)?;
            }
            Ok(waiting.len())
        })
    }

    /// The rewards there are (not removed), oldest first.
    pub fn rewards(&self) -> Result<Vec<Reward>> {
        let conn = self.conn();
        let mut q = conn.prepare(
            "SELECT id, name, unit, price, created_at, removed_at FROM rewards \
             WHERE removed_at IS NULL ORDER BY id",
        )?;
        let rows = q
            .query_map([], reward_row)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(rows)
    }

    /// A reward, removed or not.
    pub fn reward(&self, id: i64) -> Result<Option<Reward>> {
        reward_in(&self.conn(), id)
    }

    // --- requests ---------------------------------------------------------------------------------

    /// A person asks for a reward, as `actor` (as the event log names actors). One `BEGIN
    /// IMMEDIATE` transaction reads the balance and what is held, checks, and inserts the request,
    /// so two racing asks can't both pass. Refused ([`StoreError::Refused`]) when the reward is
    /// removed, its unit is no longer declared, the person has [`MAX_WAITING`] requests waiting,
    /// or the price is more than their available balance. Logged as `reward.requested`.
    pub fn ask_reward(&self, a: &Ask<'_>, actor: &str) -> Result<RewardRequest> {
        self.rewards_tx(|tx, now| {
            let role: Option<String> = tx
                .query_row("SELECT role FROM people WHERE id = ?1", [a.person], |r| {
                    r.get(0)
                })
                .optional()?;
            if role.is_none_or(|r| r == "service") {
                return Err(StoreError::Invalid(format!("no person {}", a.person)));
            }
            let Some(reward) = reward_in(tx, a.reward)? else {
                return Err(StoreError::Invalid("no such reward".into()));
            };
            if reward.removed_at.is_some() {
                return Err(refused(
                    Refusal::RewardRemoved,
                    "That reward isn't offered any more.",
                ));
            }
            if !a.units.contains(&reward.unit) {
                return Err(refused(
                    Refusal::UnitGone,
                    "That reward's unit is gone, so it can't be asked for now.",
                ));
            }
            let waiting: i64 = tx.query_row(
                "SELECT COUNT(*) FROM reward_requests WHERE state = 'waiting' AND person = ?1",
                [a.person],
                |r| r.get(0),
            )?;
            if waiting >= MAX_WAITING {
                return Err(refused(
                    Refusal::ThreeWaiting,
                    "You have three requests waiting; an adult answers them first.",
                ));
            }
            let balance = balance_in(tx, a.person, &reward.unit)?;
            let (held, held_n) = held_in(tx, a.person, &reward.unit, None)?;
            let free = balance - held;
            if reward.price > free {
                let word = unit_word(tx, &reward.unit)?;
                let mut msg = format!(
                    "That needs {} {word}; you have {free} free",
                    reward.price
                );
                if held > 0 {
                    msg.push_str(&format!(
                        " ({held} {} held for {})",
                        if held == 1 { "is" } else { "are" },
                        if held_n == 1 { "a request" } else { "requests" }
                    ));
                }
                msg.push('.');
                return Err(refused(Refusal::Balance, msg));
            }
            tx.execute(
                "INSERT INTO reward_requests (reward, person, unit, price, name, asked_at, display) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    reward.id,
                    a.person,
                    reward.unit,
                    reward.price,
                    reward.name,
                    now,
                    a.display
                ],
            )?;
            let id = tx.last_insert_rowid();
            log_event(
                tx,
                actor,
                "reward.requested",
                a.person,
                &serde_json::json!({
                    "request": id, "reward": reward.id, "person": a.person, "display": a.display,
                    "unit": reward.unit, "price": reward.price,
                }),
            )?;
            request_in(tx, id)?.ok_or_else(|| StoreError::Invalid("the request went".into()))
        })
    }

    /// A person withdraws their own waiting request, as `actor`: the hold is released. Refused
    /// (`not_waiting`) when it no longer waits. Logged as `reward.withdrawn`.
    pub fn withdraw_request(&self, id: i64, person: &str, actor: &str) -> Result<RewardRequest> {
        self.rewards_tx(|tx, now| {
            let Some(r) = request_in(tx, id)?.filter(|r| r.person == person) else {
                return Err(StoreError::Invalid("no such request of theirs".into()));
            };
            if r.state != RequestState::Waiting {
                return Err(refused(
                    Refusal::NotWaiting,
                    "That request isn't waiting any more.",
                ));
            }
            tx.execute(
                "UPDATE reward_requests SET state = 'withdrawn', decided_by = ?2, decided_at = ?3 \
                 WHERE id = ?1",
                params![id, actor, now],
            )?;
            log_event(
                tx,
                actor,
                "reward.withdrawn",
                &r.person,
                &serde_json::json!({
                    "request": id, "reward": r.reward, "unit": r.unit, "price": r.price,
                }),
            )?;
            request_in(tx, id)?.ok_or_else(|| StoreError::Invalid("the request went".into()))
        })
    }

    /// An adult answers a waiting request, as `by` (`admin`, or `display:<id>` for the display's
    /// PIN at the panel). In one transaction:
    ///
    /// - **Yes** checks it still waits and that the person's balance, less their other waiting
    ///   requests in the unit, covers its price; posts `-price` with the memo "Reward: " and its
    ///   name, approved by `by`; and marks it spent with that posting. Logged as `reward.spent`
    ///   (and `ledger.posted`, as every posting).
    /// - **No** marks it declined and posts nothing. Logged as `reward.declined`.
    ///
    /// Refused (`not_waiting`, or `balance` for a yes that no longer fits) with nothing changed:
    /// the request keeps waiting.
    pub fn decide_request(&self, id: i64, yes: bool, by: &str) -> Result<RewardRequest> {
        self.rewards_tx(|tx, now| {
            let Some(r) = request_in(tx, id)? else {
                return Err(StoreError::Invalid("no such request".into()));
            };
            if r.state != RequestState::Waiting {
                return Err(refused(
                    Refusal::NotWaiting,
                    "That request isn't waiting any more.",
                ));
            }
            if !yes {
                tx.execute(
                    "UPDATE reward_requests SET state = 'declined', decided_by = ?2, \
                     decided_at = ?3 WHERE id = ?1",
                    params![id, by, now],
                )?;
                log_event(
                    tx,
                    by,
                    "reward.declined",
                    &r.person,
                    &serde_json::json!({
                        "request": id, "reward": r.reward, "unit": r.unit, "price": r.price,
                    }),
                )?;
                return request_in(tx, id)?
                    .ok_or_else(|| StoreError::Invalid("the request went".into()));
            }
            let balance = balance_in(tx, &r.person, &r.unit)?;
            let (others, _) = held_in(tx, &r.person, &r.unit, Some(id))?;
            let free = balance - others;
            if free < r.price {
                let word = unit_word(tx, &r.unit)?;
                return Err(refused(
                    Refusal::Balance,
                    format!(
                        "{} has {free} {word} free now, less than {}: say no, or give {word} first.",
                        person_name(tx, &r.person)?,
                        r.price
                    ),
                ));
            }
            let memo = format!("Reward: {}", r.name);
            let memo: String = memo.chars().take(crate::ledger::MAX_MEMO).collect();
            let posting = post_in(
                tx,
                &NewPosting {
                    person: &r.person,
                    unit: &r.unit,
                    amount: -r.price,
                    memo: &memo,
                    rule: None,
                    event: None,
                    proposal: None,
                },
                by,
            )?;
            tx.execute(
                "UPDATE reward_requests SET state = 'spent', decided_by = ?2, decided_at = ?3, \
                 posting = ?4 WHERE id = ?1",
                params![id, by, now, posting],
            )?;
            log_event(
                tx,
                by,
                "reward.spent",
                &r.person,
                &serde_json::json!({
                    "request": id, "reward": r.reward, "unit": r.unit, "price": r.price,
                    "posting": posting,
                }),
            )?;
            request_in(tx, id)?.ok_or_else(|| StoreError::Invalid("the request went".into()))
        })
    }

    /// A request, in whatever state (after releasing those that ran out).
    pub fn reward_request(&self, id: i64) -> Result<Option<RewardRequest>> {
        self.rewards_read(|tx, _| request_in(tx, id))
    }

    /// Every waiting request, oldest first (after releasing those that ran out).
    pub fn waiting_requests(&self) -> Result<Vec<RewardRequest>> {
        self.rewards_read(|tx, _| waiting_where(tx, "1", []))
    }

    /// The requests answered, withdrawn or released since `since` (unix seconds, on the store's
    /// clock), newest first, at most `limit`.
    pub fn answered_requests(&self, since: i64, limit: u32) -> Result<Vec<RewardRequest>> {
        self.rewards_read(|tx, _| {
            let mut q = tx.prepare(&format!(
                "SELECT {REQUEST_COLUMNS} FROM reward_requests WHERE state != 'waiting' \
                 AND decided_at >= ?1 ORDER BY decided_at DESC, id DESC LIMIT ?2"
            ))?;
            let rows = q
                .query_map(params![since, limit], request_row)?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// What each person holds in each unit they have requests waiting in, by person then unit.
    pub fn held(&self) -> Result<Vec<Held>> {
        self.rewards_read(|tx, _| {
            let mut q = tx.prepare(
                "SELECT person, unit, SUM(price), COUNT(*) FROM reward_requests \
                 WHERE state = 'waiting' GROUP BY person, unit ORDER BY person, unit",
            )?;
            let rows = q
                .query_map([], |r| {
                    Ok(Held {
                        person: r.get(0)?,
                        unit: r.get(1)?,
                        held: r.get(2)?,
                        waiting: r.get(3)?,
                    })
                })?
                .collect::<std::result::Result<_, _>>()?;
            Ok(rows)
        })
    }

    /// A person's balance in a unit, what is held of it, and what is available.
    pub fn account(&self, person: &str, unit: &str) -> Result<Account> {
        self.rewards_read(|tx, _| {
            let balance = balance_in(tx, person, unit)?;
            let (held, _) = held_in(tx, person, unit, None)?;
            Ok(Account {
                balance,
                held,
                available: balance - held,
            })
        })
    }

    /// Release the requests that waited [`REQUEST_TTL_SECS`] (the ledger's regular pass does
    /// this, as every read of requests does). How many.
    pub fn expire_requests(&self) -> Result<usize> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let n = expire_in(&tx, now)?;
        tx.commit()?;
        Ok(n)
    }

    /// What the rewards card shows (ADR 0005), read in one plain read transaction, never the
    /// `BEGIN IMMEDIATE` write lock [`Store::rewards_tx`] takes: the card is drawn on every screen's
    /// refresh. A request past its 7 days is treated as gone here (the ledger's regular pass
    /// releases it within seconds). `viewer` is the person the requesting screen is unlocked as, for
    /// their own panel; `since` bounds the answers shown (unix seconds, on the store's clock).
    pub fn rewards_board(&self, viewer: Option<&str>, since: i64) -> Result<RewardsBoard> {
        let now = self.now().as_second();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let rewards: Vec<Reward> = {
            let mut q = tx.prepare(
                "SELECT id, name, unit, price, created_at, removed_at FROM rewards \
                 WHERE removed_at IS NULL ORDER BY id",
            )?;
            q.query_map([], reward_row)?
                .collect::<std::result::Result<_, _>>()?
        };
        let live = now - REQUEST_TTL_SECS;
        let waiting = waiting_where(&tx, "asked_at > ?1", [live])?;
        let answered: Vec<RewardRequest> = {
            let mut q = tx.prepare(&format!(
                "SELECT {REQUEST_COLUMNS} FROM reward_requests WHERE state != 'waiting' \
                 AND decided_at >= ?1 ORDER BY decided_at DESC, id DESC LIMIT 20"
            ))?;
            q.query_map([since], request_row)?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut names = std::collections::HashMap::new();
        let mut name_of = |id: &str| -> Result<String> {
            if let Some(n) = names.get(id) {
                return Ok(std::string::String::clone(n));
            }
            let n = person_name(&tx, id)?;
            names.insert(id.to_string(), n.clone());
            Ok(n)
        };
        let mut units = std::collections::BTreeMap::new();
        for u in rewards
            .iter()
            .map(|r| r.unit.clone())
            .chain(waiting.iter().map(|r| r.unit.clone()))
            .chain(answered.iter().map(|r| r.unit.clone()))
        {
            if let std::collections::btree_map::Entry::Vacant(e) = units.entry(u) {
                let w = unit_word(&tx, e.key())?;
                e.insert(w);
            }
        }
        let mut waiting_out = Vec::new();
        for r in &waiting {
            waiting_out.push(BoardRequest {
                id: r.id,
                person_name: name_of(&r.person)?,
                mine: viewer == Some(r.person.as_str()),
                person: r.person.clone(),
                name: r.name.clone(),
                price: r.price,
                unit_name: units.get(&r.unit).cloned().unwrap_or_default(),
                asked_at: r.asked_at,
            });
        }
        let mut answered_out = Vec::new();
        for r in &answered {
            answered_out.push(BoardAnswer {
                person_name: name_of(&r.person)?,
                name: r.name.clone(),
                answer: match (r.state, r.reason) {
                    (RequestState::Spent, _) => "yes",
                    (RequestState::Declined, _) => "no",
                    (RequestState::Withdrawn, _) => "withdrawn",
                    (_, Some(Release::Expired)) => "expired",
                    _ => "released",
                }
                .into(),
                at: r.decided_at.unwrap_or(r.asked_at),
            });
        }
        let me = match viewer {
            None => None,
            Some(p) => {
                let mut accounts = Vec::new();
                let mut waiting_n = 0;
                for (unit, word) in &units {
                    let balance = balance_in(&tx, p, unit)?;
                    let (held, n) = {
                        let (held, n): (i64, i64) = tx.query_row(
                            "SELECT COALESCE(SUM(price), 0), COUNT(*) FROM reward_requests \
                             WHERE state = 'waiting' AND person = ?1 AND unit = ?2 AND asked_at > ?3",
                            params![p, unit, live],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )?;
                        (held, n)
                    };
                    waiting_n += n;
                    accounts.push(BoardAccount {
                        unit: unit.clone(),
                        unit_name: word.clone(),
                        balance,
                        held,
                        available: balance - held,
                    });
                }
                Some(BoardPerson {
                    person: p.to_string(),
                    name: name_of(p)?,
                    accounts,
                    waiting: waiting_n,
                })
            }
        };
        let rewards_out = rewards
            .iter()
            .map(|r| {
                let why_not = me.as_ref().and_then(|m| {
                    if m.waiting >= MAX_WAITING {
                        return Some("three_waiting".to_string());
                    }
                    let free = m
                        .accounts
                        .iter()
                        .find(|a| a.unit == r.unit)
                        .map_or(0, |a| a.available);
                    (r.price > free).then(|| "balance".to_string())
                });
                BoardReward {
                    id: r.id,
                    name: r.name.clone(),
                    unit: r.unit.clone(),
                    unit_name: units.get(&r.unit).cloned().unwrap_or_default(),
                    price: r.price,
                    can_ask: me.is_some() && why_not.is_none(),
                    why_not,
                }
            })
            .collect();
        drop(name_of);
        tx.commit()?;
        Ok(RewardsBoard {
            rewards: rewards_out,
            waiting: waiting_out,
            answered: answered_out,
            me,
        })
    }

    // --- Give or take -----------------------------------------------------------------------------

    /// An adult gives (`amount` > 0) or takes (`amount` < 0) coins directly, as `actor`: posted at
    /// once, approved by `actor`, with no rule. A take never takes held coins: refused (`balance`)
    /// when it would leave the balance below what is held, or below zero. The caller checks the
    /// unit is declared. Logged as `ledger.given` or `ledger.taken` with the posting's number
    /// (and `ledger.posted`, as every posting). Returns the posting's number.
    pub fn give_or_take(
        &self,
        person: &str,
        unit: &str,
        amount: i64,
        memo: &str,
        actor: &str,
    ) -> Result<i64> {
        if !crate::pack::ledger::amount_ok(amount) {
            return Err(StoreError::Invalid(format!(
                "the amount is a whole number from 1 to {}",
                crate::pack::ledger::MAX_AMOUNT
            )));
        }
        let memo = check_memo(memo)?;
        self.rewards_tx(|tx, _| {
            let role: Option<String> = tx
                .query_row("SELECT role FROM people WHERE id = ?1", [person], |r| {
                    r.get(0)
                })
                .optional()?;
            if role.is_none_or(|r| r == "service") {
                return Err(StoreError::Invalid(format!("no person {person}")));
            }
            if amount < 0 {
                let balance = balance_in(tx, person, unit)?;
                let (held, _) = held_in(tx, person, unit, None)?;
                let after = balance + amount;
                if held > 0 && after < held {
                    return Err(refused(
                        Refusal::Balance,
                        format!(
                            "{held} of {}'s {} {} held for requests; answer those first.",
                            person_name(tx, person)?,
                            unit_word(tx, unit)?,
                            if held == 1 { "is" } else { "are" }
                        ),
                    ));
                }
                if after < 0 {
                    return Err(refused(
                        Refusal::Balance,
                        format!(
                            "{} has {balance} {}; a take can't go below zero.",
                            person_name(tx, person)?,
                            unit_word(tx, unit)?
                        ),
                    ));
                }
            }
            let posting = post_in(
                tx,
                &NewPosting {
                    person,
                    unit,
                    amount,
                    memo: &memo,
                    rule: None,
                    event: None,
                    proposal: None,
                },
                actor,
            )?;
            log_event(
                tx,
                actor,
                if amount > 0 {
                    "ledger.given"
                } else {
                    "ledger.taken"
                },
                person,
                &serde_json::json!({ "posting": posting, "unit": unit, "amount": amount }),
            )?;
            Ok(posting)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_prices_and_memos_are_held_to_their_limits() {
        assert_eq!(check_name("  Kite ").unwrap(), "Kite");
        assert!(check_name(&"k".repeat(MAX_NAME)).is_ok());
        for bad in ["", "   ", "a\nb", "a\u{7}b"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"k".repeat(MAX_NAME + 1)).is_err());
        for (p, ok) in [
            (0, false),
            (1, true),
            (1_000_000, true),
            (1_000_001, false),
            (-5, false),
        ] {
            assert_eq!(check_price(p).is_ok(), ok, "{p}");
        }
        assert!(check_memo(&"m".repeat(MAX_MEMO)).is_ok());
        assert!(check_memo(&"m".repeat(MAX_MEMO + 1)).is_err());
        assert!(check_memo("\t").is_err());
    }

    #[test]
    fn each_refusal_has_its_fixed_code() {
        let all = [
            (Refusal::Balance, "balance"),
            (Refusal::ThreeWaiting, "three_waiting"),
            (Refusal::RewardRemoved, "reward_removed"),
            (Refusal::UnitGone, "unit_gone"),
            (Refusal::Role, "role"),
            (Refusal::NotWaiting, "not_waiting"),
            (Refusal::ActorKind, "actor_kind"),
        ];
        for (r, code) in all {
            assert_eq!(r.code(), code);
            assert_eq!(serde_json::to_value(r).unwrap(), code);
        }
    }
}
