# Practice

Things to learn by heart, a few a day at the wall: times tables, capitals, a poem, words in another language. Den Dash
keeps the decks itself, so there is nothing to connect. The design is [ADR 0008](adr/0008-a-practice-deck.md).

A new day board has a **Practice** scene. A board made before gets it with **Add the template's new scenes** on
**Settings → Displays**. The **Practice** card can go on any scene ([displays](displays.md)).

## Setting it up

1. Give each person who practises a PIN of their own (**Settings → Household**).
2. On **Settings → Practice**, add a ready-made deck, or write one.

A deck has one item a line:

```text
7 x 8 = 56
The capital of Peru = Lima | South America
Many hands make light work
```

What is before ` = ` is asked, and what is after it is the answer. A line without it is a text to learn. What follows ` | `
is where it is from, shown small. A deck holds up to 2,000 items, and Den Dash 32 decks.

For each deck, choose who practises it, how many items a day, and how many of those may be new.

## At the wall

Unlock the screen with your own PIN. The card asks today's first item. Say the answer, tap to see it, then **Knew it** or
**Again**. The screen offers to undo that for 10 seconds.

- **Knew it** brings the item back later each time: after 1, 2, 4, 8 and then every 16 days. **Again** brings it back
  tomorrow, and it starts over.
- **Each day** has the items that are due, the least known first, then new ones, up to the deck's numbers. Days away don't
  pile up.
- **To anyone else** the card says only to unlock: no deck's name, no words and no counts. The display's PIN isn't enough.

With `deck` set to a deck's number (on Settings → Practice), a card has that deck only.

## Changing a deck

**Change it** on Settings → Practice. An item keeps what everyone knows of it while its question or its text stays the same.
A removed one takes its progress with it. **Start over** makes every item new again for one person.

## What is kept, and who reads it

- The decks, where each person is in them, and their reviews for 400 days. Exports carry them all.
- The event log has numbers only, never a deck's name or words.
- Agents can't read decks or progress, or answer for anyone.
- Someone who leaves the household takes their progress with them.

## In a pack

A pack offers a deck under `[[decks]]` (`id`, `name`, and `deck`, its file). The file has `items`, each with `text` and
optionally `prompt` and `source`, and optionally `per_day` and `new_per_day`. Adding the deck copies it, so a later version of
the pack doesn't change it. Keep a pack's decks generic: what is personal belongs in a deck of your own.
