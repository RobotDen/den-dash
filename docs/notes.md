# Notes

A sketch pad to draw on with a finger, and short notes to one person. Den Dash keeps both itself, so there is nothing to
connect. The design is [ADR 0006](adr/0006-notes-a-sketch-and-typed-notes.md).

A new day board has a **Notes** scene with both. A board made before gets it with **Add the template's new scenes** on
**Settings → Displays**. Both cards, **Sketch** and **Notes**, can go on any scene ([displays](displays.md)).

## The sketch pad

Six colours, three widths and **Clear**, which the screen offers to undo for 10 seconds. Each sketch card on each display
keeps its own drawing until it is cleared; taking the card or the display away takes its drawing too.

Drawing and clearing are everyday taps, for adults and children by default. On a locked screen they work where the display
allows everyday taps while locked.

One pad holds 300 strokes, or 128 KB. When it is full the screen says so: clear it to draw again. An install holds 64 pads.

## Notes to a person

**Write a note** on the card: who it is for, whether it is private, and up to 280 characters. On a locked screen it asks
for a PIN first. With your own PIN the note is from you; with the display's PIN it is from the display. An adult can also
write one on **Settings → Notes**.

- **Where a note shows:** on displays whose audience includes the role of the person it is for, and not where guests see
  the display. **Show notes here** on the display's page changes that for one display.
- **A private note** shows only "A note for" and the name, until that person unlocks the screen with their own PIN. On
  Settings its words stay hidden too. It is not encrypted: it is in the database and in exports.
- **Dismiss** is for the person it is for, whoever wrote it, and an adult. The screen offers to undo it for 10 seconds.
- **After 14 days** an open note is dismissed by itself. A dismissed note is deleted a day later.
- At most 100 notes are open at once.

## Agents

An agent can only propose a note, and an adult confirms it ([MCP](mcp.md)). It can't read notes.

## The log and exports

The event log says that a note was written, dismissed or expired, with its number and who it was for and from, and that a
sketch was cleared. It never holds a note's words or a drawing.

An [export](operations.md) carries the drawings and the open notes. A restore checks each one as if it were new, leaves
out any that fails, and says how many.
