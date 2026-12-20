# ADR 0005: Rewards: spending coins

- Status: proposed
- Date: 2026-12-20
- Builds on: D16 (the ledger), D44 (sensitive intents wait for an adult), D48 (chores Den Dash keeps) and D49 (a
  person's own PIN at the wall, ADR 0004)
- Decision: D50

## Context

The ledger only earns today. Chores propose coins, an adult approves them, and the **Balances** card shows them.
Nothing spends them, so they mean nothing to the child who earned them.

The ruling (2026-12-20):
- **Rewards:** kept in Den Dash, each with a name, a unit and a price, and edited by adults on Settings.
- **Asking:** a person asks for a reward at the wall behind their own PIN. The ask holds the price at once:
  - never past the balance;
  - at most three requests waiting per person.
- **Deciding:**
  - an adult's yes spends the coins, and a no releases them;
  - an adult decides at the panel with the display's PIN, or on Settings;
  - phone approvals wait for D45, which is on hold.
- **Give or take:** a form on `/ledger` lets an adult give or take coins directly.

## Decision

### A reward

- **Where it lives:** a new `rewards` table, with `id`, `name`, `unit`, `price`, `created_at` and `removed_at`.
  - `name` is 1 to 80 characters, with no control characters.
  - `unit` is a unit a pack declares (`pack-id/unit-id`, as the ledger's units are).
  - `price` is a whole number from 1 to 1,000,000, the most one posting may move (`pack::ledger::MAX_AMOUNT`).
- **Where it's edited:** on **Settings → Rewards**, by a signed-in adult. **Add**, **Change** (the name and price),
  and **Remove** are all same-origin form `POST`s.
- **The unit is fixed:** it can't be changed once a reward is made. To change it, remove the reward and add another.
- **Removing it is soft:** it sets `removed_at`, so a request still names a reward that existed.

### A request holds the price: a reservation, not a posting

A request is a row in a new `reward_requests` table, with:
- `id`, `reward`, `person`;
- `unit` and `price`, both copied from the reward at the ask;
- `name`, the reward's name at the ask;
- `asked_at`, `display`, `state` and `decided_by`, `decided_at`;
- `posting`, the posting it became, if it did.

`state` is one of `waiting`, `spent`, `declined`, `withdrawn` or `released`.

**What the balance shows:**
- **The balance** is the sum of the person's postings in the unit, as today.
- **Held** is the sum of the prices of their `waiting` requests in the unit.
- **Available** is the balance minus held. The ledger, the card and the report show all three where they differ.

**Why a reservation, not a pending posting:**
- **Nothing moves until an adult says yes.** Postings stay append-only, and only real moves are postings. A pending
  posting that a no had to remove would break that. One that a no had to cancel with another posting would fill the
  ledger with pairs that never happened.
- **A held price is not a proposal of `ledger.post`.** It answers to different rules: it is never past the balance,
  at most three wait, and it expires (below). A proposal waits 15 minutes and knows nothing of balances.
- **The check and the hold need one transaction.** The ask runs in a single `BEGIN IMMEDIATE` transaction that:
  1. reads the balance and what is held;
  2. checks the price against the available balance and counts the waiting requests;
  3. inserts the request.

  Two asks racing from two screens can't both pass.

### Asking, at the wall

The ask is a new intent, `rewards.request`, with the param `reward`. It comes only from a paired screen, as
`Actor::AtDisplay { display, person }` (ADR 0004), and asks for the person's PIN **every time**:
- **The flow:** the **Ask** button opens the pad with the person already chosen when the screen is unlocked as them,
  or with **Ask as…** otherwise.
- **The PIN:** it is checked as an unlock is, on the same two counters (`pin:<display>` and `pin:person:<id>`).
- **Why a PIN on every ask:** an ask holds that person's coins. An unlock left open for its 5 minutes mustn't let a
  sibling ask in someone else's name.

It is refused, before anything is held, when:
- the reward is removed, or its unit is no longer declared;
- the person's role isn't in the display's `audience.act`, or the display may not act (safe mode is lifted by the PIN
  typed for the ask);
- the price is more than the available balance: "That needs 40 coins; you have 25 free (10 are held for a request).";
- the person already has three requests waiting, in any unit: "You have three requests waiting; an adult answers them
  first.".

Agents and Settings can't ask on a person's behalf. `rewards.request` is refused by the **kind of actor**, not by
grants: only `Actor::AtDisplay` may make it, so no grant (an agent's `*` included) opens it to anyone else. It's a
person's ask, at the wall.

A person can **withdraw** their own waiting request from the card, with their PIN (`rewards.withdraw`). That
releases the hold.

### An adult decides

The decision is `rewards.decide` with `request` and `yes` or `no`. It's **sensitive**, as ledger postings are (D44),
and it isn't agent-callable (`intent::agent_callable` leaves it out), so an agent can't even propose it.
- **On Settings:** an adult signed in decides under **Settings → Rewards → Waiting**, as on
  **Settings → Intents**.
- **At the panel:** each waiting request shows **Yes** and **No**, and each needs the **display's** PIN typed for it.
  That's the adult key at the wall, the same as confirming an assistant's proposal there (ruling 2026-12-07), and it
  uses the same per-display counter.
  - A person's own PIN, an adult's included, never decides (ADR 0004: the display PIN stays the adult key).
  - A screen merely unlocked doesn't decide either.

**Yes** runs in one transaction:
1. It checks that the request is still `waiting`.
2. It checks that the person's balance minus their **other** waiting requests in the unit still covers the price.
   This request's own hold counts as its own. A fine posted meanwhile could have taken the balance below. Checking
   against the other holds too means a yes never leaves the rest of the person's requests holding more than they
   have.
3. It posts `-price` of the unit for the person, with the memo "Reward: " and the request's name, approved by that
   adult (`admin`, or `display:<id>` for a PIN at the panel, as a confirmed proposal records today).
   - The posting is made **inside this transaction**. `Store::post` opens its own today, so the build splits it into
     a `post_in(tx, …)` that both use. The checks, the posting and the request's new state then commit together or
     not at all.
4. It marks the request `spent` with that posting's number.

If that no longer holds, the yes is refused. The request keeps waiting, and the screen says why in words: "<name> has
30 coins free now, less than 40: say no, or give coins first." The log gets only the fixed reason (below).

**No** marks it `declined` and posts nothing.

### When a reward changes or goes

- **A changed price** doesn't touch waiting requests. Each holds, and a yes spends, the price it was asked at, and
  shows the name it had. New asks use the new price.
- **A removed reward** releases its waiting requests at once (`released`, reason `reward_removed`), in the same
  transaction as the removal. Nothing is spent for a reward that no longer exists.
- **A person removed** releases their waiting requests, for the same reason.
- **A unit no longer declared** (its pack removed) leaves its requests waiting, as its balances stay. A yes still
  spends them, since the posting is in the unit's id. A new ask for a reward in that unit is refused, as above.

### An unanswered request expires

A request still `waiting` **7 days** after it was asked is released (`released`, reason `expired`). That's the same
week a rule's proposal waits. This window and the card's "last day" are counted on Den Dash's clock
(`Store::now()`, so `DEN_DASH_NOW` on a demo install), as the ledger's other windows are.
- It's checked when anything reads the requests (the card, Settings, an ask, a decision) and on the ledger's regular
  pass, so an expired request never holds coins.
- The card says so to the person for a day afterwards: "Your request for <name> ran out; ask again."

### On the card

A new card, `ledger/rewards`, in the Chore coins pack. Its data comes from the core, `rewards`, held to the display's
audience as the Balances card is.

- **The rewards:** each with its name and price, and an **Ask** button.
- **Unlocked as a person**, the card also shows:
  - their available balance, and their held coins when there are any;
  - each **Ask** greyed out, saying why, when it can't pass (too few coins free, three waiting);
  - their waiting requests, each with **Withdraw**.
- **Waiting requests from everyone:** the person, the reward and when it was asked, with **Yes** and **No** (behind
  the display PIN, as above). Anyone who can see the card sees them, as the Balances card shows everyone's coins. Put
  it on displays whose audience that suits.
- **The last day's answers:** "<name>: <reward>, yes" or "…, no", and expired ones, so a decision a child didn't
  see happen doesn't just vanish.

### Give or take, on `/ledger`

A form for a signed-in adult on `/ledger`, a same-origin `POST`, with:
- `person`: a person on the install, not a service actor;
- `unit`: a unit a pack declares;
- **Give** or **Take**;
- `amount`: a whole number from 1 to 1,000,000;
- `memo`: required, 1 to 200 characters, with no control characters.

It posts at once: the adult's act is the approval, as confirming on Settings is. The posting is `amount` or
`-amount`, approved by `admin`, with `rule` empty.
- **A take never takes held coins:** it is refused when it would leave the balance below what is held: "12 of <name>'s
  coins are held for requests; answer those first." Otherwise it may take the balance down to zero but not below.
  A fine below zero stays a rule's or `ledger.post`'s to make. A refusal is a message on the form only, and nothing
  is logged.
- **It is logged:**
  - the posting as `ledger.posted`, as every posting is (the person, the unit, the amount, the number; never the
    memo);
  - the form itself as `ledger.given` or `ledger.taken`, with the posting's number.

### Events

All are ids and numbers only, as the log keeps no free text: never a reward's name or a memo.
- **Rewards:** `reward.created`, `reward.changed` and `reward.removed`, with the reward, its unit, and its price (old
  and new on a change).
- **Requests:**
  - `reward.requested`: the request, the reward, the person, the display, the unit and the price;
  - `reward.withdrawn`;
  - `reward.declined`;
  - `reward.spent`, with the posting's number;
  - `reward.released`, with the reason: `expired`, `reward_removed` or `person_removed`.
- **Postings:** `ledger.posted` for each yes, as for every posting.
- **Refused asks and decisions:** `intent.denied`, as for any intent, with a **fixed reason code**, never words or
  names: `balance`, `three_waiting`, `reward_removed`, `unit_gone`, `role`, `not_waiting` or `actor_kind`.
  - The worded message ("you have 25 free…", "<name> has 30 coins free now…") goes only to the screen or the
    Settings page that asked, as the MCP server's refusals do today.
  - A wrong PIN is `display.unlock_refused`, as in ADR 0004.

**No rule may feed on rewards.** Today `ledger::scan_with` skips only events whose action or subject starts with
`ledger.`. The build extends the skip:
- to actions starting with `reward.`;
- to subjects starting with `rewards.`, which covers the `intent.executed`, `intent.denied` and `intent.proposed`
  events of `rewards.request`, `rewards.withdraw` and `rewards.decide`.

So no pack's rule can pay for asking, withdrawing or spending, and a test holds that with a rule whose `when` is
`true`.

### Export and restore

An export carries the `rewards` table and every request, as it carries every posting and proposal. Requests are
household history, and the waiting ones are holds on real balances.
- **After a restore:** a request waiting at export time is waiting again, with its original `asked_at`, so its 7 days
  still count from the ask. One that expired in between is released at the first read.

## If D49 changes

This decision uses only ADR 0004's hook: a person's PIN checked at a paired screen, and `Actor::AtDisplay`.
- **If D49's PIN rules change** (the counters, or what ends an unlock), the ask follows them, since it calls the same
  check.
- **If D49 isn't approved:** nobody can ask at the wall, because there is no person there. Rewards, holds, decisions
  and Give or take stand as written, and the ask waits for whatever identifies a person at the wall. Asking on
  Settings in someone's name is not a substitute: it would be an adult asking.

## Out of scope, said so

- **Phone approvals:** D45, on hold.
- **Rewards that cost several units,** or a price that changes by person.
- **Allowances or interest:** rules with real logic, components through `ledger::RuleSource` (docs/ledger.md).
- **Real money.** The ledger is a ledger only.

## Alternatives considered

- **Hold by posting `-price` at once and reverse it on a no:** every no and every expiry would leave two postings that
  never happened. Refused.
- **Hold as a proposal of `ledger.post` for `-price`:** no balance check, a 15-minute wait, and no limit of three.
  Refused: a request is its own thing, and only its yes is a posting.
- **Ask with the 5-minute unlock alone:** refused for the sibling case above.
- **Decide with an adult's own PIN at the wall:** refused by ADR 0004; the display PIN stays the one adult key.
- **Let Give or take go below zero:** refused for a form an adult fills in quickly. A fine that should take someone
  below zero is a rule's, or a `ledger.post` an adult confirms.

## Plan

1. **This PR:** the ADR only. It is reviewed, then the operator approves it, after ADR 0004.
2. **The server, after D49's server:**
   - `rewards` and `reward_requests` (one schema version);
   - **Settings → Rewards** and its **Waiting** list;
   - `rewards.request`, `rewards.withdraw` and `rewards.decide`, with the transaction above;
   - expiry, the releases, and the events;
   - Give or take on `/ledger`;
   - the export.

   Tests cover:
   - each refusal of an ask (the balance, three waiting, a removed reward, a lost unit, a role not in `act`, a wrong
     PIN, an agent);
   - two racing asks, through the server (the `BEGIN IMMEDIATE` transaction, not a lock in the handler);
   - a yes that no longer fits;
   - a price change and a removal with requests waiting;
   - expiry, and expiry after a restore;
   - a take refused for held coins;
   - an always-true pack rule matching none of the `reward.*` and `rewards.*` events;
   - `rewards.request` refused for every actor kind but `AtDisplay`;
   - the log never holding a name, a memo or a PIN, refusals included.
3. **The card:** `ledger/rewards`, and docs/ledger.md (rewards, Give or take).
