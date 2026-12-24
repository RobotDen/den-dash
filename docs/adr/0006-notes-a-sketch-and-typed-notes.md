# ADR 0006: Notes: a sketch card, and short typed notes to a person

- Status: accepted, 2026-12-24, with the changes in "As built"
- Date: 2026-12-20
- Builds on: D37 (audiences), D44 (sensitive intents), D48 (things Den Dash keeps itself) and D49 (a person's own PIN
  at the wall, ADR 0004)
- Decision: D53

## Context

A wall panel is where a household leaves each other notes: a doodle, "back at six", "Pip: feed the cat". Den Dash has
nothing for it today.

The ruling (2026-12-20):
- **A notes capability Den Dash keeps itself,** like its timers and chores, with no provider to bind.
- **A sketch card:** finger strokes, kept as small vector data, with **Clear** and a 10-second Undo, and a size cap.
- **Short typed notes to one person,** shown only on displays whose audience includes that person's role.
- **Both go in the export,** and in the readable export when it lands.

## Decision

### A capability Den Dash keeps: `notes`

`notes` is a core capability, like Den Dash's own timers and chores: nothing to bind, and its data comes from the
database.
- `sketches`: by sketch id, each with its strokes.
- `notes`: the typed notes a display may show (below).

Its intents go through the normal path: grants, safe mode, the display's audience, `Actor::AtDisplay`, and the event
log.

### A sketch

**Where it lives.** A sketch card draws one sketch, named by the card: the display and the card's id, so each sketch
card on each display has its own. A `sketches` table holds `id`, `display`, `card`, `strokes` (JSON), `updated_at`,
and `cleared` (the strokes kept for the Undo).

**The stroke format.** It's small, simple to check, and never code or markup:
- **A stroke** is `{ "c": <colour index>, "w": <width index>, "p": [x0, y0, x1, y1, …] }`.
- **Points** are whole numbers from 0 to 1000 on the card's box, at most 400 per stroke (`p` holds up to 800
  numbers). The screen thins the points as the finger moves, keeping one every few pixels, so a scribble stays within
  the limit.
- **Colours and widths** are indexes into a fixed palette of 6 colours, which follows the theme and dark-and-dim, and
  3 widths. There's no free colour, so no stray value ever reaches a style.

**The caps.**
- **Per sketch:** at most 300 strokes, and at most 128 KB of stored JSON. A stroke that would pass either is refused,
  and the screen says "This sketch is full: clear it to draw again."
- **In total:** at most 64 sketches on the install, one per sketch card. A sketch card placed past that says why and
  draws nothing.
- **Why these numbers:** a page of handwriting is about 100 strokes of 50 to 150 points, about 90 KB at 100 points a
  stroke. 300 strokes and 128 KB hold a full board, and the thinning keeps most well under it. 64 sketches at the cap
  are 8 MB at most.
- **A sketch goes with its card:**
  - removing a display removes its sketches (`ON DELETE CASCADE`);
  - a scene change (an edit, an update from the template, Settings) that drops a sketch card removes that card's
    sketch in the same transaction.

  So no orphan holds a place in the 64.

**Drawing.** `notes.sketch_stroke` with `sketch` and the stroke is checked as above and appended.
- **Who:** a paired screen of that display (as the display, or `AtDisplay`). An agent can't, and neither can an admin
  on Settings, which has no drawing.
- **The grant:** children and adults by default (`notes.*` in their default grants), guests not; an admin can change
  that on **Settings → Intents**.
- **Safe mode applies:** a locked screen draws nothing.

**Clearing.** `notes.sketch_clear` moves the strokes aside into `cleared`.
- **Who may clear:** anyone who may draw there (the display's `audience.act` grants). No person's PIN is needed: a
  sketch belongs to the display, not to one person, and the Undo is the guard. On a display in safe mode, clearing
  needs the screen unlocked, as drawing does.
- **The Undo:** for 10 seconds on that screen, `notes.sketch_undo` puts the strokes back, as a ticked chore's Undo
  does. After that, `cleared` is dropped.

**Logged.** `intent.executed` for a clear and an undo, with the sketch id. Strokes are not logged one by one: the log
would fill with them and they say nothing. A sketch's `updated_at` records when it last changed.

### A typed note

**What it is.** A `notes` row: `id`, `to` (a person), `from` (who wrote it, as the log names actors), `text`,
`written_at`, `private` (yes or no) and `dismissed_at`.
- `text` is 1 to 280 characters, with no control characters. It's shown as text, never markup.
- A note goes to one person, never to a service actor.

**Who writes one:**
- **At the wall,** a screen unlocked as a person (D49, `AtDisplay`) writes `notes.write` with `to`, `text` and
  `private`. `from` is that person. A screen unlocked with the display's PIN may write too, and `from` is then the
  display. Default grants: adults and children.
- **On Settings,** a signed-in adult writes one under **Settings → Notes**. `from` is `admin`.
- **An agent** (through `/mcp`) may only propose a note: `notes.write` is sensitive for a service actor. That's a
  new per-actor default, so a person at the wall writes at once while an agent's note waits for an adult. The reason
  is that an agent writing straight to a child's wall is not something to allow quietly. An agent acting for a person
  (`for_person`) is held to that person's grants as well, as today.

**Who sees it.**
- **Household-facing only:** notes, private or not, never show on a display whose `audience.see` includes `guest`.
  Elsewhere a note shows on a display whose `audience.see` includes the recipient's role, and anyone standing at
  such a display can read it, as the Balances card is read.
- **This narrows the ruling,** which said only "displays whose audience includes that person's role". A family board
  that also shows to guests would have put "Pip: the dentist moved to 4pm" in front of visitors. Who's home and
  birthdays already keep to household-facing displays, and notes are as personal, so they follow the same rule.
- **Private:** a note written `private = yes` shows there only as "A note for <name>" until a screen is unlocked as
  that person (D49). Then the note's text shows on that screen.
- **Agents:** an agent reads a note only when it acts for its recipient (`for_person`). Otherwise an agent sees no
  notes at all.

**Dismissed.**
- **Who:** the recipient (unlocked as themselves), the writer (as the same actor), or an adult (the display's PIN,
  or Settings). `notes.dismiss` with `note`.
- **The Undo:** for 10 seconds on that screen, `notes.undismiss`.

**Kept for:**
- **An open note:** 14 days, then dismissed by itself.
- **A dismissed note:** deleted a day after it was dismissed.

  So notes don't pile up, and the export holds only what's current.

**Logged.** `note.written`, `note.dismissed` and `note.expired`, each with the note's id, `to` and `from`. Never the
text.

### On the screen

- **The sketch card:** it draws its strokes and takes new ones by finger or mouse, held to the caps, on the next
  frame. It has three buttons: the colour, the width and **Clear**. A Clear shows an **Undo** for 10 seconds, as a
  chore's Done does.
- **The notes card:** it lists the notes the display may show, newest first. Each note shows who it's for, its text
  (or "A note for <name>" if private), who wrote it and when. **Dismiss** shows only to someone allowed to dismiss
  it.
- **Writing at the wall:** while the screen is unlocked as a person, the notes card offers **Write a note**: the
  recipient (the household's people, not service actors), the text on the on-screen keyboard, and **private**.

### Export

- **The export** carries `sketches`, without the `cleared` strokes, and every open note, as household content.
  Dismissed notes waiting to be deleted are left out.
- **A restore applies the same checks as a live write:**
  - the stroke format and every cap;
  - a note's text (length, no control characters) and its recipient (a known person, not a service actor);
  - a sketch for a display or card that isn't there.

  A row that fails is left out and counted in the restore's report, never written as it came.
- **The readable export, when it lands:** each sketch as an SVG drawn from its strokes, and each note as its text with
  who it's for and from.

## Out of scope, said so

- **Photos or images on a sketch, or text in it:** strokes only.
- **A sketch shared across displays:** each card has its own. A later decision can let a card name another sketch.
- **Replies and threads on notes,** or notes to a group: one recipient per note.
- **Phone notifications:** D45, on hold.

## Alternatives considered

- **Strokes as an image (PNG):** larger, opaque to the caps, and unable to Undo or render the theme's colours.
  Refused.
- **Free colours:** a value from the screen reaching a style is avoidable. Refused in favour of a fixed palette.
- **Clearing needs a person's PIN:** a sketch is the display's, and the 10-second Undo covers a mistaken clear.
  Refused.
- **Agents write notes directly:** refused, as above.
- **Notes shown everywhere their recipient might stand:** refused by the ruling. They show only where the display's
  audience includes the recipient's role.
- **Notes on guest-facing displays, as the ruling's words allow:** narrowed, as above. Private notes alone wouldn't
  be enough, since a note that isn't private would still be read by visitors.

## Plan

1. **This PR:** the ADR only. It's reviewed, then the operator approves it.
2. **The server:**
   - `sketches` and `notes` (one schema version);
   - the `notes` capability and intents with their checks, the caps, the Undo, retention, and the events;
   - **Settings → Notes**;
   - the per-actor default sensitivity for `notes.write`;
   - the export.

   Tests cover:
   - each cap and refusal;
   - safe mode;
   - who may clear and who may dismiss;
   - a private note before and after an unlock;
   - no note on a display whose `see` includes guests;
   - an agent's note proposed, not written;
   - retention;
   - a removed card or display taking its sketch along;
   - the log never holding a note's text or a stroke.

   The export drill gains one sketch and one note, and checks a restore that carries a bad stroke and a bad note.
3. **The screen:** the sketch card (drawing, thinning, the palette, Clear and Undo) and the notes card, with UI tests
   and CI screenshots (light and dim).

## As built (2026-12-24)

Where the code differs from the decision above, and why:
- **Drawing and clearing are everyday taps.** On a display in safe mode that allows everyday taps while locked, they work
  without a PIN, as a light does: a doodle that needs a PIN isn't left. A display that allows nothing until the PIN draws
  nothing either. Writing and dismissing a note always need the screen unlocked, in safe mode.
- **Show notes here**, a setting on each display (as its audience says, on, off), as birthdays and rewards have. As its
  audience says is the rule above: not where guests see the display. A kitchen board's audience often includes guests, and
  an adult can decide that its notes show there all the same.
- **A sketch has no id of its own.** Its key is the display and the card's id, and its row is made at the first stroke.
- **At most 100 open notes** on the install, so an agent or a child can't fill the database.
- **An agent reads no notes for now**, not even its recipient's: it can only propose one.
- **On Settings → Notes a private note's text stays hidden** from the signed-in adult, who can still dismiss it.
