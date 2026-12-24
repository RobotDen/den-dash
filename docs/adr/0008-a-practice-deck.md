# ADR 0008: A practice deck

- Status: accepted, 2026-12-24, with the changes in "As built"
- Date: 2026-12-20
- Builds on: D37 (audiences), D44 (sensitive intents), D48 (chores Den Dash keeps: its day, its Undo, its export) and
  D49 (a person's own PIN at the wall, ADR 0004)
- Decision: D55

## Context

A household wants to learn things by heart a little each day at the wall: times tables, capitals, a poem, words in
another language. That calls for spaced repetition: each item comes back after a while, sooner when it was hard and
later once it is known.

The ruling (2026-12-20):
- **A generic spaced-repetition pack:** shared items, each with a text and an optional source line, and each person's
  own review state.
- **A card with today's item for the person at the screen.** That needs D49: the person has unlocked the screen with
  their own PIN.
- **The household's own content stays in its private household file.** Nothing religious or household-specific ships
  in the repo. The sample deck is generic: a few multiplication facts and capitals.

This decision settles:
- the scheduling rule;
- what the card shows when nobody is unlocked;
- how a review is recorded and undone;
- where items come from;
- the export;
- what agents may read.

## Decision

### A deck and its items

A **deck** has an `id`, a `name` and its `items`. Optionally it also has `people` (who practises it), `intervals`,
`per_day` and `new_per_day` (below). Each **item** has:

| Field | What it is |
|---|---|
| `id` | Unique in the deck (1 to 64 of a-z, 0-9 and -). Review state follows it, so editing an item's text keeps its progress. |
| `text` | What is learned: 1 to 500 characters, no control characters. Shown as text, never markup. |
| `source` | Optional: one line on where it's from, up to 120 characters ("Times tables", "Europe"). Shown small under the text. |
| `prompt` | Optional: what is shown first, up to 200 characters ("7 × 8", "The capital of Peru"). With a prompt, the text stays hidden until **Show**. |

- **Limits:** a deck has at most 2,000 items, and an install at most 32 decks.
- **`prompt` is an addition to the ruling's "text, optional source line".** Without it, recall practice means
  reading the answer before trying to remember it. A deck that doesn't use it works exactly as the ruling describes:
  the text and its source line, shown together.
- **`people`:** the people who practise the deck, by id. Empty means everyone in the household except service
  actors.

### Where items come from: a pack or the household file

**A pack's deck: generic content, shipped in the repo.**
- A pack lists it under `[[decks]]` in `den-pack.toml`, as `id`, `name` and `deck = "decks/<file>.toml"`. The file
  holds `items`, with the same checks as a pack's other data files.
- Its id is `<pack-id>/<deck-id>`, as a pack's card is named.
- Pack decks are read-only on the install. An adult picks their `people` on **Settings → Practice**.
- **The sample household's pack** carries one invented deck, a few multiplication facts and some capitals. Nothing
  household-specific ships.

**A household deck: the household's own content, never in the repo.**
- The household file (`den-dash admin household replace`) gains `[[decks]]`, with `id`, `name`, optional
  `people`, `intervals`, `per_day` and `new_per_day`, and the `items` inline.
- **Its id** is `household/<deck-id>`.
- **Where it lives:** replacing the household stores the file's decks in the database. A household deck lives there
  from then on, so an export carries it.
- **What a replace does:** it replaces the household decks with the file's, as it replaces the lists. Review state is
  kept for every item whose deck id and item id are still there, for people who are still there. The dry run says how
  many items each deck gains and loses, and how many people's progress on removed items goes with them.
- **Keep the file private:** docs/household.md's warning (`chmod 600`, never in a repository) covers it.
- **The rule for content:** whatever is personal, religious or specific to the household is a household deck. Only
  generic content is ever a pack deck.

**Editing on Settings** (add, change or remove an item) is out of scope here. The household file is the editor for a
household's own decks.

### The schedule: fixed boxes (Leitner), not SM-2

Each person has a **box** (1 to 5) and a **due day** for each item they have seen.
- **"Knew it"** moves the item up one box.
- **"Again"** puts it back in box 1.
- **Due day:** the review's day plus the new box's interval. By default the intervals are **1, 2, 4, 8 and 16 days**.
- **Box 5:** "Knew it" there keeps the item in box 5, due again in 16 days. An item is never retired.
- **A deck may set its own `intervals`:** five whole numbers of days, rising, from 1 to 365.
- **Days** are the household's, in its time zone (**Settings → Time zone**), as every card's are.

**Why boxes, not SM-2:**
- **Two buttons a child can answer.** SM-2 asks for a grade from 0 to 5 and keeps an "ease factor" per item. A child
  at a wall can't grade honestly on six steps, and an adult can't explain why an item came back on the 23rd.
- **A rule anyone can read:** box 3 comes back in 4 days.
- **No hidden drift:** boxes have no per-item state beyond the box, so a mis-tap is undone exactly.
- **Easy to tune:** a deck changes its intervals, and no schedule's numbers need migrating.

### Today's items

For the person at the screen, on the card's deck, **today's items** come in this order:
1. **Due items:** due today or before. Lowest box first, then the earliest due day, then the deck's order.
2. **New items**, in the deck's order: at most `new_per_day` a day (1 if unset, at most 20). A 2,000-item deck
   doesn't flood a child on the first day.

At most `per_day` reviews a day (5 if unset, at most 50). The card shows one item at a time, and after a review the
next. When none are left: **"Done for today"**, and the next day something is due.

**Both caps are the deck's, not a card's.** They cap a person's day on that deck wherever they practise it, so two
practice cards on the same deck (the kitchen's and the hall's) always agree, and an adult tunes a deck once: in the
household file for a household deck, and on **Settings → Practice** for a pack deck (stored on the install; the pack's
own values are the default).

**In steady state** the caps limit themselves. At 5 a day, items in box 5 alone come back every 16 days, so about 80
of them fill a day. Past that, due items wait and no new item is introduced, since due items come first. "Lowest box
first" means a long backlog of box-5 items waits behind harder ones. That is the intended trade for a child, and an
adult who wants more raises `per_day`.

- **Days away don't pile up,** as with chores: due items wait, and `per_day` still caps the day. Coming back after a
  week shows the most urgent five, not fifty.
- **A new item** goes into box 1 when it is first reviewed, not when it is first shown.

### On the screen

The **practice** card (`kind = "practice"`, setting `deck`) shows, for whoever the screen is unlocked as (D49,
`display_web::unlocked_as`):
- **With a `prompt`:** the prompt and **Show**. After Show, the text and its source line, then **Knew it** and
  **Again**. Show is a tap on the screen only: it asks nothing of the server.
- **Without a prompt:** the text and its source line, with **Knew it** and **Again**.
- **"3 of 5 today"** in a small line.

**Nobody unlocked as a person** (locked, or unlocked with the display's PIN): the card shows "Practice" (or its
`title` setting) and "Unlock as yourself to practise". It shows **no deck name, no item text and no counts**, whose
or how many. A household deck's name is the household's own words, items can be personal, and a count per person
tells a passer-by who is behind. The deck's name shows once someone in it has unlocked.

**Unlocked as someone not in the deck's `people`:** "This deck isn't yours."

**The server-drawn page** (a screen without JavaScript, the admin's preview) shows only the not-unlocked line. Today's
item is worked out for each request from the screen's own unlock, so one screen never sees another's person.

**The display's audience still applies:** the card shows on a display only where its audience may see the practice
data, and a person can only unlock where their role acts (D49).

### Recording a review, and its Undo

`practice.review` takes `deck`, `item` and `result` (`knew` or `again`).
- **Accepted only from a screen unlocked as a person:** `Actor::AtDisplay { display, person }`. The person is that
  actor, never a parameter.
- **Refused** otherwise, and for an item that isn't today's for that person, or that was already reviewed today.
- **Granted** by default to adults and children (`practice.*` in their default grants), not to guests. An adult can
  change that on **Settings → Intents**. It is not sensitive.

**Each review is stored:**
- in `practice_reviews`: person, deck, item, day, result, the box and due day before, and the box and due day after;
- and it moves `practice_state (person, deck, item, box, due)`.

**Undo:**
- **`practice.undo`**, for 10 seconds on that screen and as the same person, puts the box and due day back, deletes
  that review, and shows the item again. It works like a chore's Undo.
- **After those 10 seconds** the review stands. A mis-tap costs at most a few days, which is the forgiving part of
  boxes.

**Logged** as `practice.reviewed` and `practice.undone`, with the person, the deck id, the item id and the result.
Never the text or the prompt.
- **Item ids should be neutral,** `item-12` rather than words from the text. docs/household.md will say so, because
  the event log and the readable export's CSV carry the ids.

**Kept for:**
- **Reviews:** 400 days, for a year's view on Settings, then deleted.
- **State:** as long as the item, the deck and the person exist.

### What agents may read, and what they may do

**Read:** the `practice` capability gives an agent:
- each deck's id, its item count and who practises it;
- **a pack deck's name**, which is generic. **A household deck's name is never read by an agent:** it is the
  household's own words, like its items. An agent sees `household/<deck-id>` and the counts;
- **only when acting for a person** (`for_person`), that person's progress: due today, reviewed today, and how many
  items are in each box.

**Never read by an agent:**
- **No household deck name, and no item text, prompt or source,** for any deck, even for a person. A household
  deck is the household's private content and does not leave for a model provider. docs/household.md will also advise
  neutral deck and item ids, since an agent sees those.
- **No other person's progress.**

**Do:** nothing. `practice.review` and `practice.undo` accept only `AtDisplay`. Practice is a person at the wall,
and an agent "reviewing" for a child would defeat it.

A later decision can open a "quiz me" path through the assistant behind the person's PIN, as D50 does for rewards.

### Settings → Practice

For adults:
- **Decks:** each deck with its source (a pack, or the household file), its item count, who practises it, and its
  `per_day` and `new_per_day`. For a pack deck the people and the caps are set here; for a household deck they come
  from the file.
- **Each person's progress on each deck:** items in each box, due today, and the last 30 days' reviews as a count
  per day.
- **Reset** for a person on a deck: drops their state, so every item is new again. Logged as `practice.reset`.

### Export and restore

- **The export** carries the household decks with their items, `practice_state` and `practice_reviews`, as it
  carries chores and their days. Pack decks come with their packs.
- **A restore** applies the same checks as a write: an item's fields and lengths, a known deck, item and person, a box
  from 1 to 5, and a due day that is a real date. A row that fails is left out and counted in the restore's report.
  **A pack deck whose pack isn't installed** fails "a known deck": the report names it ("progress on
  `<pack>/<deck>` left out: its pack isn't installed"), so a household that installs the pack again knows why that
  progress starts over.
- **The readable export:**
  - each household deck as Markdown, with its items;
  - each person's progress as counts per box and due today;
  - the reviews as CSV, with ids only.

## Out of scope, said so

- **Editing items on Settings:** the household file is the editor for now.
- **Typed answers checked by the server:** the person judges "Knew it" honestly. It is practice, not a test.
- **Audio, pictures or rich text in items:** text only.
- **Streaks, coins or rewards for practice:** a later ledger rule can read `practice.reviewed`, as chores' coins read
  their events.
- **Practice through the assistant or by voice:** a later decision, behind the person's PIN.
- **Sharing progress between people:** each person's state is their own.

## Alternatives considered

- **SM-2 (ease factors, grades 0 to 5):** more efficient for adults doing flashcards for a long time, but it needs a
  grade a child can't give honestly, and it can't be explained at a glance. Refused, for boxes.
- **Fixed boxes with daily "again" repeats in the same session:** an "Again" item would come back a few cards later
  the same day. It's useful, but it makes the day's count open-ended at a wall. Refused for now: "Again" is box 1,
  tomorrow.
- **Household decks as a pack the household installs privately:** a private pack in a private Git repository works
  too. But it asks a household to run a repository for a list of sentences, and a pack's files aren't in the export.
  Refused: the household file is already the private place for household content.
- **Showing today's item to anyone at the screen, unlocked or not:** refused. It would show personal items to
  visitors, and a review wouldn't know whose it was.
- **Letting agents read item text when acting for a person:** refused for now. The content stays on the install;
  counts answer "how is the practice going?".

## Plan

1. **This PR:** the ADR only. It is reviewed, then the operator approves it.
2. **The server:**
   - the `[[decks]]` pack format and the household file's `[[decks]]`, with their checks;
   - `practice_decks`, `practice_items`, `practice_state` and `practice_reviews` (one schema version);
   - the `practice` capability, kept by Den Dash with no provider;
   - `practice.review` and `practice.undo`, `AtDisplay` only;
   - today's items and the schedule;
   - **Settings → Practice**;
   - the events, retention, the export, the restore checks and the readable export.

   Tests cover:
   - the schedule (each box, the cap at box 5, a deck's own intervals, days in the household's zone);
   - today's order, and the deck's `per_day` and `new_per_day` caps, the same from two cards;
   - days away not piling up;
   - a review refused without a person, for someone not in the deck, twice in a day, and from an agent;
   - Undo within its 10 seconds and not after;
   - a replace keeping progress for surviving ids;
   - an agent's read with no item text and no household deck name, and only for its person;
   - the log never holding a text;
   - the export and restore round trip, with bad rows refused.
3. **The screen:** the practice card (prompt, Show, Knew it, Again, Undo, done for today, and the not-unlocked line
   with no deck name),
   with the sample pack's generic deck, UI tests and CI screenshots (light and dim).

## As built (2026-12-24)

The boxes, the day's order and caps, who sees what, the Undo and the log are as decided above. What differs, and why:
- **Decks are written on Settings → Practice,** one item a line, not in the household file. Adding one question would have
  meant replacing the whole household. An item keeps its number, and everyone's progress, while its line, its question or
  its text stays the same.
- **A pack offers decks to copy.** Adding one makes it the household's own: who practises it and its caps are set as for
  any other, it is in the export, and no progress hangs on a pack staying installed. There is one kind of deck.
- **A deck and an item are numbers,** given by Den Dash, so nothing an adult types can reach the log.
- **The intervals are fixed** at 1, 2, 4, 8 and 16 days for every deck.
- **Without a `deck` setting the card takes all of the person's decks,** one after another.
- **Agents read nothing** about practice yet, not even counts.
- **A review is logged as any intent is** (`intent.executed`, with the deck, the item, the answer and the person), with no
  event of its own.
- **The readable export** has one file, `practice.md`, with the decks, where everyone is and the reviews.
