# ADR 0001: Chores Den Dash keeps (repeats, turns, streaks, coins)

- **Status:** accepted (2026-12-15). The household approved it with all four recommendations (end of this page);
  it is built in the five steps under *How it is built*.
- **Decision number:** D48 (follows D47, media through Music Assistant).
- **Out of scope here, waiting on other decisions:** a PIN per person, spending coins, and a phone view per person
  (D17's people and roles, D45's approvals on a phone).

## Context

Today Den Dash shows chores from a bound to-do list, such as one in Home Assistant, on the tasks capability. A chore
is ticked off on a display (**Done**, with **Undo** for 10 seconds), and the **Chore coins** pack proposes coins for
an adult to approve ([the ledger](../ledger.md)).

A to-do list doesn't repeat. Once "Feed the cat" is ticked off it stays done, so someone refills the list by hand
every day or week. It also has no idea of turns ("whose week is the bins?"), no record of how often a chore was
done on time, and one fixed number of coins for every chore.

The household wants chores that come back on their own, turns that rotate, a streak worth keeping, and coins per
chore. Shopping lists are fine where they are, in Home Assistant.

## Decision

**Den Dash keeps chores itself, as a list on the tasks capability, the way it keeps timers.**

Den Dash timers (`den-dash/timers`) are the precedent: they always work, with or without a provider bound, and show
beside a bound provider's. Chores follow the same shape:

- A list called **Chores** (provider `den-dash/chores`) is always there on the tasks capability, beside any bound
  lists (Home Assistant's shopping list, say).
- **Everything that works with a list keeps working:**
  - the chores card and per-person cards;
  - **Done** and **Undo**, with the same checks: a display's audience, its grants, safe mode and the PIN;
  - `tasks.complete_item` and `tasks.reopen_item` on the agent surface;
  - the event log, and the ledger rules that read it.
- What Den Dash adds is what a to-do list can't do: **repeat rules, turns, streaks and coins per chore**.

### A chore

| Field | What it is |
|---|---|
| Name | "Feed the cat" (at most 200 characters, like any task's text). |
| Repeats | **Once**; **every day**; **on weekdays** (Monday to Friday); or **weekly on chosen days** ("Tuesday and Friday"). |
| By | An optional time of day it's due by ("by 18:00"); without one, by the end of the day. |
| Who | **One person**, or **turns** among two or more people in an order ("Kit, then Alex"). Or nobody: anyone may do it. |
| Coins | An optional amount of a ledger unit ("5 coins"), proposed when it's ticked off (see Coins for whom). |
| Paused | A chore can be paused (holidays) without losing its history. |

Days and times are in the household's time zone (**Settings → Time zone**), as every card works them out.

### Each day's chore

On a day a chore repeats, it shows as an open task, **today's "Feed the cat"**. Its task id names the chore and the
day (`chore-<id>-2026-12-14`), so a tick and an undo name exactly that day's chore.

- **Ticked off:**
  - it's done for that day, and tomorrow's appears when tomorrow comes;
  - the event log gets `tasks.complete_item`, as today;
  - a chore with coins proposes them (below).
- **Not done by its time:** it shows as late for the rest of the day, as an overdue task does now.
- **Not done at all:** when the next day's appears, the missed one is recorded as missed and leaves the board. Missed
  days don't pile up.

  > [!note] Decided: one open chore at a time, never a backlog
  > A child facing "Feed the cat" four times over after a weekend away learns to ignore the board. An adult who
  > wants the backlog can see the missed days on **Settings → Chores**.

### Turns

A chore with turns gives each day it repeats to the next person in its order: "bins, weekly on Tuesday: Kit, then
Alex" is Kit's on the first Tuesday, Alex's on the next, and so on.

- **The schedule decides the turn, not who last did it.** So "whose turn is it on Friday" always has one answer, a
  card can show it ahead, and a missed turn doesn't stick to the child who missed it.
- **Changing it:**
  - an adult can swap one day's turn ("Alex does it this week");
  - an adult can change the order, which takes effect from the next day.
- **Who did it:** whoever's turn it is is the assignee, so the existing rule holds: a display ticks off a chore
  assigned to a person only if that person's role may act there. If someone else does it, an adult ticks it off and
  names who did it on **Settings → Chores**, and the coins go to that person.

  > [!note] No "anyone grabs it" for turn chores
  > For chores anyone may do, leave **Who** empty. A tick on a display doesn't say which person ticked it (there is
  > no PIN per person yet), so an unassigned chore earns no coins until an adult names who did it on **Settings →
  > Chores**.

### Streaks

A streak is how many of a person's days for a chore in a row were done by the end of that day.
- For a chore with turns, only that person's own turns count.
- A missed day ends the streak. A paused chore's days don't count either way.

Cards show it beside the chore and the person ("Feed the cat · 6 in a row"), and the agent surface reads it.

Streaks are worked out from the history of each day's chore, not stored apart, so they are never out of step with
it. An undo within its 10 seconds counts as not done, as it does for coins.

> [!note] Decided: no grace day at first
> A rule like "one miss a week is forgiven" is easy to add later, as a setting per chore. Starting strict keeps the
> number honest and simple to explain.

### Coins

A chore's coins use the ledger exactly as today, and nothing new can move a balance by itself:

- When a chore with coins is ticked off, Den Dash proposes `ledger.post` for the chore's assignee (for a turn chore,
  whoever's turn it was), or for the person an adult names as having done it on **Settings → Chores**, in the
  chore's unit, for its amount, with the memo "Chore: Feed the cat". A tick on a display doesn't say which person
  ticked it, so an unassigned chore earns nothing until an adult names someone.
- The proposal waits for an adult, as every posting does (D44), and an undo withdraws it while it waits.
- This is a ledger rule source in the core (`ledger::RuleSource`, the door the ledger already has for rules with
  logic), because the amount belongs to each chore rather than to one rule.
- The **Chore coins** pack's flat 5-coin rule stays for chores on bound lists. On a Den Dash chore it gives way to the
  chore's own amount, so nobody is paid twice.

Spending coins, and bonuses for streaks, are not part of this; they can come later as ledger rules.

### Moving the chores Home Assistant holds now

**Settings → Chores → Bring in chores from a list**:
1. Pick a bound list (Home Assistant's chores list).
2. Den Dash copies its open items as chores that happen **once**:
   - the text is copied;
   - the due day and time are copied;
   - an assignee is matched by name to one of the household's people, and is left empty if it isn't one.
3. The adult then sets the repeats, turns and coins on each, on the same page.

Nothing in Home Assistant is changed or removed. Once the chores look right there, the adult takes that list off the
chores card (or unbinds it), and Home Assistant keeps the shopping lists. Bringing them in twice makes duplicates, so
the page says how many it will add and lists them first.

A household file (`--fixture`) can hold chores too, and an export carries every chore with its history, as it
carries the ledger.

### What the household's agents see (MCP)

- **Reading.** `read` of the tasks capability shows the **Chores** list with each open chore, as for any list. It also
  shows, on Den Dash's chores only:
  - `repeats` ("weekdays");
  - `by` ("18:00");
  - `turns` (the order, and whose turn the next few days are);
  - `streak` (the assignee's);
  - `coins` (amount and unit).

  An agent can answer "whose turn is the bins on Friday?" and "how long is Kit's streak?" from one read.
- **Ticking off and undoing:** `tasks.complete_item` and `tasks.reopen_item`, as now. They are granted as now, so an
  agent ticks a chore off for a child only where the household allows it.
- **Changing chores:**
  - new intents `chores.add`, `chores.change`, `chores.remove` and `chores.swap_turn`;
  - all are **sensitive**, because they change what a child owes and what earns coins, so an agent's request is a
    proposal an adult confirms (on Settings, or with the PIN on the display it asked from);
  - an adult on **Settings → Chores** changes chores directly.
- **The event log** gets `chores.added`, `chores.changed` and `chores.removed`, with ids and numbers only (no free
  text), like every event. A day missed is logged as `chores.missed`, so a ledger rule could one day react to it.

### Displays

- The chores card shows Den Dash's chores and any bound lists together, as now, plus:
  - the streak;
  - a small mark on a chore with coins;
  - for a turn chore, whose turn it is.
- A per-person card (`assignee` set) shows that person's chores of the day, turns included.
- Nothing else about displays changes: safe mode, PINs and audiences work as today.

## Alternatives considered

1. **Keep Home Assistant's lists and refill them with an automation.** An automation that re-adds "Feed the cat"
   every morning does give repeats. But turns, streaks and coins per chore would all be automations and helpers
   outside Den Dash, unseen by its cards and agents, and a tick couldn't tell one day's chore from another's.
   Rejected: it moves the problem into the household's Home Assistant rather than solving it.
2. **A new `chores` capability beside tasks.** This is cleaner in name, but it would duplicate the chores card,
   Done and Undo, their checks, the ledger's `tasks.complete_item` rules and the agent tools. Rejected: chores are
   tasks that come back; the tasks capability with Den Dash's own list, as with timers, reuses all of that.
3. **A component (a pack with logic) that keeps chores.** Components don't keep state between polls or run on a
   clock; chores need both, and the core already has both for timers. Rejected.

## Consequences

- **Database.** One schema version: chores, each day's chore (done, by whom, missed), and turn swaps. An export and
  a restore carry them.
- **The tasks capability's shape** gains optional fields on items (`repeats`, `by`, `turns`, `streak`, `coins`).
  Lists from other providers never have them.
- **Settings** gains a **Chores** page for adults.
- **The sample household** moves its chores into Den Dash chores (with repeats, a turn chore and coins), so the demo
  shows all of it and ticks persist instead of living in memory.
- **What it costs:** no new background service. A day's rollover happens whenever chores are read or acted on (a
  card's read, an agent's `read`, a tick), against today's date in the household's zone. It catches up the same way:
  after Den Dash was down across midnight, the first read records each day missed meanwhile, once.

## How it is built

Each step is its own PR, reviewed as usual:
1. Chores and each day's chore in the store: repeats, the day's rollover, missed days, an export. Shown on the tasks
   capability as **Chores**. Done and Undo work.
2. Turns and streaks, with the cards' small additions.
3. Coins per chore through a core rule source, and the Chore coins pack's rule giving way on Den Dash chores.
4. **Settings → Chores**, bringing chores in from a bound list, and the `chores.*` intents on the agent surface.
5. The sample household moved over, with docs.

## Decided by the household (2026-12-15)

1. **Missed days don't pile up:** one open chore at a time.
2. **Turns follow the schedule**, not who did it last; an adult can swap a day.
3. **Streaks are strict** at first, with no forgiven day.
4. **Agents may add chores only as proposals** an adult confirms (`chores.*` intents are sensitive).
