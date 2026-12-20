# Make it yours

Den Dash is meant to be changed with **data, not code**: a theme, a scene, a rule or a card is a file or a form, and
none of them runs anything. This page is a map: each recipe says what it's for and where it's documented in full.

## A look: a theme

A theme is a pack with colours, fonts and, optionally, art and sounds. It changes how every display looks, never what
it shows.
- The format: [packs](packs.md#themes), and [fonts, art, sounds and a night palette](packs.md#fonts-art-sounds-and-a-night-palette-format-1).
- Install one from a Git repository, pinned to a commit, then choose it:

  ```sh
  den-dash pack install https://example.com/den-packs/night --commit <40-character commit id>
  den-dash theme use night
  ```

  More: [installing from a Git URL](packs.md#installing-from-a-git-url).

## A screen: a display and its scenes

A display is one screen's people, scenes and cards. Start one from a template (a day board, a picture frame) on
**Settings → Displays**, then change its scenes there.
- [Starting a display](displays.md#starting-a-display), and [what a display may show](displays.md#what-a-display-may-show).
- A template of your own, to start displays from: [display templates](packs.md#display-templates).

## Changing scenes by themselves: scene rules

A rule moves a screen to another scene while a condition holds: the picture show when nobody is looking, a quiet
clock at night.

```toml
[[rules]]
when = "idle_seconds >= 300"   # CEL
show = "pictures"
back = "touch"
```

What a rule can read and how the rules run: [scene rules](displays.md#scene-rules).

## A card of your own

A card is a template over one capability (a calendar, the weather, the lights), drawn from widgets, with buttons that
ask for intents. No code.
- [Cards](packs.md#cards), [widgets](packs.md#widgets), [buttons](packs.md#buttons), and the
  [first-party cards](packs.md#the-first-party-cards) to start from.
- The template language: [lookups, formatters, `each` and `when`](templates.md).
- Which capabilities there are, and what each gives a card: [capabilities](capabilities.md#the-capabilities).

## Data from somewhere new: a JSON feed

Anything that serves JSON can feed a card through the JSON feed integration, with no component to write.
[JSON feeds](json-feed.md).

## Your household, from a file

People, places, lists and displays from one file of your own, instead of clicking through Settings:
[starting over from a household file](household.md#starting-over-from-a-household-file-of-your-own).

## Coins and points: a ledger rule

A rule turns a logged event into a proposed posting (coins for a chore, say), which an adult approves. Rules are
data in a pack; the example and what a rule can read are in [a pack's ledger rules](ledger.md#a-packs-ledger-rules).

## A floor plan

The house's rooms as shapes, for the floor-plan card, which shows each room's lights and motion from the area its
lights are in: [floor plans](packs.md#floor-plans).

## A pack: putting it together

A pack is a directory with a `den-pack.toml` that names its cards, themes, display templates, plans and ledger units
and rules. It's checked when it's installed, and nothing in it runs (a component is sandboxed and pinned by its hash).
[Packs](packs.md).

## When it has to be code

An integration with real logic (a protocol, a login) is a component: WebAssembly, sandboxed, talking only to the
address it is bound to. [Component integrations](capabilities.md#component-integrations). An agent or a robot uses
the agent surface, with grants an admin gives it: [MCP](mcp.md).
