# ADR 0004: A person's own PIN at the wall

- Status: proposed
- Date: 2026-12-20
- Builds on: D37 (safe mode and audiences), D44 (sensitive intents wait for an adult) and D48 (chores Den Dash keeps)
- Decision: D49

## Context

A display in safe mode has one PIN. Whoever types it acts **as the display**:
- with the grants of the roles its audience lets act there (`audience.act`);
- logged as `display:<id>`.

A chore ticked that way earns its coins for the day's assignee, whoever was at the screen. Den Dash can't tell who
did it, and so it can't do anything for one person at the wall. That covers paying the one who did the chore, or
letting a child ask for a reward as themselves (D50).

The ruling (2026-12-20) keeps safe mode and adds **per-person PINs**:
- an adult sets a person's PIN on **Settings → Household**;
- at a display, "Unlock as a person" takes that person's PIN;
- it acts with that person's grants intersected with the display's `audience.act`, for the same 5 minutes;
- it's logged as that person, and a chore ticked that way pays them.

The display's own PIN stays the adult key.

## Decision

### A person's PIN: stored as a display's is

- **The table:** a new `person_pins` table in the next schema version, with `person`, `pin_hash` and `set_at`.
  - `person` is the primary key, referencing `people (id)` with `ON DELETE CASCADE`.
  - `pin_hash` is an Argon2id PHC string with a random salt: the same `hash_pin` and `verify_pin` as a display's PIN.
- **The PIN:** 4 to 12 digits (`pin_ok`), as a display's.
- **Who can have one:** adults, children and guests. A service actor (an agent or a robot) can't: it has a token, not
  a hand.
- **Where it's set:** on **Settings → Household**, under each person: **Set PIN** or **Remove PIN**, by a signed-in
  adult only. It's the same same-origin form `POST` as other settings changes. The PIN is never shown again;
  Settings says only "PIN set".
- **A display's PIN and a person's PIN always differ, both ways.** Otherwise a child's own PIN, typed on the display
  pad, would be the adult key.
  - **Setting a person's PIN:** it is checked against each display's PIN (there are few) and refused with "That is a
    display's PIN; choose another."
  - **Setting or changing a display's PIN:** it is checked against each person's PIN and refused with "That is
    someone's own PIN; choose another." It doesn't say whose.
  - **What the refusal reveals:** only that the PIN is taken, and only to a signed-in adult, who can set every one of
    these PINs anyway.
- **What ends a person's unlocks on every screen:** changing or removing the PIN, removing the person, or changing
  their role.
  - The same transaction that changes the PIN or the person clears `unlocked_as` and `unlocked_until` on every device
    row unlocked as them (`WHERE unlocked_as = <person>`).
  - Nothing waits for a 5-minute unlock to run out.

### Unlocking as a person

On the screen, the padlock's pad gains a row above the digits: **Unlock as…**, with one button per person who has a
PIN and whose role is in the display's `audience.act`.
- A child is never offered on a display where only adults act.
- A guest is offered only where guests act.

The person is chosen first, then the PIN. The server checks that person's hash only, so two people may share a PIN
without making it ambiguous.

The row shows the names of the people who may act there to anyone standing at the locked screen. That's the same
reach as the household's names on the day board, and docs/displays.md will say so.

- **The request:** `POST /d/<id>/unlock` with `{"pin", "person"}` (`person` absent: the display's PIN, as today). It
  has the same checks as today: same-origin, a paired device token for this display. Then:
  - the person is known;
  - they have a PIN;
  - their role is in the display's `audience.act`.
- **The device row:** on success it records the unlock as today (`display_devices.unlocked_until`, 5 minutes), plus
  a new column `display_devices.unlocked_as`, the person's id. A display-PIN unlock sets it to null.
- **One unlock per screen at a time.** A new unlock (anyone's) replaces the last. The open padlock ends it.

### Wrong PINs: per display and per person

Each try is counted twice, before it is checked, as the limiter already does. Both counters must allow it, and a
wrong PIN counts on both.
- **`pin:<display>`:** the display's existing counter, shared with the display PIN and with confirming a proposal.
  A pad that takes person PINs gives no extra guesses at a display. Five wrong in 10 minutes lock the display's
  unlocking (anyone's) for 5 minutes, doubling to an hour, as today.
- **`pin:person:<id>`:** a new counter, with the same policy. Guessing one person's PIN across several displays is
  held to five tries per 10 minutes in all. It counts only for a known person who has a PIN and may act there; a
  request naming anyone else is refused before any PIN is counted or checked, and spends nothing but the display's
  counter.

The cost: a child mistyping five times locks the display's adult PIN for 5 minutes too. That is accepted. A split
counter would give an attacker the person tries on top of the display tries.

### What a person may do there: never more than the display

An action from a screen unlocked as a person goes through the existing checks with a new actor,
`Actor::AtDisplay { display, person }`.

**`AtDisplay` is the display first.** Every check that applies to `Actor::Display` applies to it unchanged:
- the safe-mode lock (the unlock is the screen's);
- the display's `audience.see` and each binding's audience;
- "doesn't act on this display";
- Undo, which finds the display's own recent adds;
- never confirming a sensitive intent.

The person only narrows the grants (below) and names the actor. In the build, every `match` on `Actor` names
`AtDisplay` explicitly. `intent.rs` has wildcard arms today, and a new variant must not fall through one of them into
a person's or an admin's path.
- **It's allowed only when both allow it:** `allowed(Person(person))` and `allowed(Display(display))`. The person's
  grants (their role's, plus their own) intersect with what the display's `audience.act` roles may do. A child's PIN
  never opens more than the display already allows, and on an adults-only display it isn't offered at all.
- **Reads are unchanged:** the screen still shows what the display's `audience.see` may see. An adult unlocking a
  family display doesn't make the family's screen show adults-only data.
- **Sensitive intents:** it never confirms one. It is proposed and waits for an adult, as from the display. The one
  exception stays the **display's** PIN (ruling 2026-12-07). An adult's own PIN doesn't confirm a proposal at the
  wall: the display PIN stays the adult key, and only one key confirms there.
- **Checked at each action:** a person removed, or whose role was changed, is refused at once. Their unlock is ended
  too, as above.

### Logged as that person

- **The log name:** `Actor::AtDisplay` is logged as `person:<id> (at display:<display>)`, on every `intent.executed`,
  `intent.denied` and `intent.proposed` it causes.
- **The event detail:** each of those events also carries `{"display": "<id>", "person": "<id>"}`. The coins rule and
  any later reader use that, never a parse of the log name.
- **New events:**
  - `person_pin.set` and `person_pin.removed`: actor `admin`, subject the person, no detail (never the PIN or its
    hash);
  - `display.unlocked` and `display.locked` (logged today, with no detail) gain `{"as": "<person>"}` when the
    unlock was a person's;
  - `display.unlock_refused`: today's event, detail `{"as": "<person>"}` when a person was chosen.

### Chores: whoever ticked it

A chore's **Done** from a screen unlocked as a person is credited to that person: the coins rule (`chores::Coins`)
reads the person from the executed event's structured `person` detail and proposes the coins for them, not for the day's assignee.
- **The streak** stays the assignee's day: the chore was done that day, whoever did it.
- **An adult still has the last word:** naming who did it on **Settings → Chores** (`chores.done_by`) overrides the credit, as
  today.
- **A child ticking a sibling's chore** gets the coins and is logged as having done it. The adult sees that and can
  change it.
- **Undo** from the same screen, as the same person, withdraws their proposal as today.

A tick from a screen unlocked with the display's PIN, or from a display not in safe mode with nobody unlocked, pays
the assignee, as today.

### On the screen while unlocked, and how it ends

- **What the bar shows:** the open padlock and **the person's name**, "Unlocked as <name>", with the minutes left. Each
  action's confirmation names them as well.
- **How it ends:**
  - after 5 minutes;
  - with a tap on the open padlock;
  - with a new unlock;
  - when the person's PIN changes;
  - when the scene changes to one the person's role may not act in (it still asks for the PIN again there).

  Den Dash doesn't keep the person after the unlock ends.
- **A display not in safe mode** offers **Unlock as…** too. There, it adds who is acting (for credit), and holds the
  screen to the intersection while it lasts.

### The assistant and voice

- **No unlock as a person by voice.** A spoken PIN is overheard by everyone in the room, and a voice satellite can't
  show who it is unlocking as. Voice keys (D46) and a voice ask stay the display's.
- **A typed ask on a screen unlocked as a person is still the display's**, in this decision. The assistant acts back
  as the display, as today. D50 (asking for a reward) is where the assistant first acts for a person, behind their
  PIN. It will use the hook below rather than this decision guessing its rules.

### The hook D50, D54 and D55 use

`display_web::unlocked_as(st, headers, display) -> Option<Person>` gives the person the requesting screen is unlocked
as right now. It has the same checks as `access`: a paired token for this display, not expired, the person still
known, and their role still in `audience.act`.
- **For the action path:** `Actor::AtDisplay { display, person }`.
- **The rule:** a later feature gated on "a person, at this screen" calls `unlocked_as` and acts as
  `Actor::AtDisplay`. Each such feature states in its own decision whether it also needs a fresh PIN (D50's reward ask
  may).

### Export and restore: left out

A person's PIN hash is **not exported**. That's the same as a display's PIN, which an export already leaves out
(`ops::left.pins`). A 4-to-12-digit PIN behind Argon2id is still a small space: anyone holding the export file could
try every one offline.
- **After a restore:** the person has no PIN. Restore's report lists the people whose PINs were left out, as it does
  for displays, and an adult sets them again.

## Out of scope, said so

- **Identifying people any other way:** a face, a badge or NFC. The PIN is the identity here.
- **A person's PIN anywhere but a paired display:** no sign-in for people on their own devices. The admin session
  stays the one way into Settings.
- **Changing what a display shows by who unlocked it:** reads stay the display's audience (`see`).
- **More than one person unlocked on one screen at once.**

## Alternatives considered

- **Drop safe mode and use only person PINs:** refused by the ruling. The display PIN stays the adult key.
- **One PIN field that finds the person by trying every hash:**
  - it's slow (one Argon2id check per person);
  - it's ambiguous when two people share a PIN;
  - it tells whoever types a PIN whose PIN it is.

  Choosing the person first avoids all three.
- **Person PINs on their own counter only:** each person's tries would add to the display's. Refused: shared
  counters keep a pad's guesses where they are today.
- **Crediting the day's assignee as today, and only logging the person:** refused by the ruling. Credit goes to the
  one who did it, and an adult can still change it.
- **Exporting the hashes so a restore keeps the PINs:** refused for the offline-guessing reason above.
- **Unlocking as a person by voice:** refused (overheard, and nothing shows who).

## Plan

1. **This PR:** the ADR only. It is reviewed, then the operator approves it.
2. **The server:**
   - `person_pins` and `display_devices.unlocked_as` (one schema version);
   - **Set PIN** and **Remove PIN** on **Settings → Household**, refusing a display's PIN;
   - the unlock with `person`, with both counters;
   - `unlocked_as` and `Actor::AtDisplay` (both checks; the log name);
   - the coins rule's person;
   - leaving PINs out of the export, and the restore report;
   - the events above.

   Tests cover:
   - each refusal: an unknown person, no PIN, a role not in `act`, a wrong PIN on each counter, a service actor
     given a PIN, a display's PIN as a person's PIN, and a person's PIN as a display's;
   - the intersection, both ways;
   - `AtDisplay` held to the display: an adult unlocked as themselves can't confirm a sensitive intent, can't act on
     a binding the display may not see, and is refused while the screen is locked;
   - a sensitive intent proposed, not confirmed;
   - credit to the one who ticked, and an adult's override;
   - every way an unlock ends;
   - PIN hashes absent from the export, and the event log never holding a PIN or a hash.
3. **The screen:** **Unlock as…** on the pad, the name in the bar, and docs/displays.md (safe mode) and
   docs/household.md.
