# ADR 0002: Theme packs, format 1: fonts, art, sounds, words and a night palette

- Status: proposed
- Date: 2026-12-12
- Builds on: D11 (a theme is data, never code) and D40 (base and semantic tokens)

## Context

A theme pack today is design tokens only (`den-dash/pack@0`, `[theme] tokens`). D11 always meant a theme to carry
fonts, art, sounds and words as well, and `docs/packs.md` says so ("they come in a later format version"). This ADR
is that version. Two rules don't change:

1. **Nothing loads from the network.** Every file a theme uses comes from the pack, is checked when the pack is
   installed, and is served by Den Dash from its own address. The display page's Content-Security-Policy keeps
   everything same-origin.
2. **Nothing in a pack runs.** No script, no style sheet of the pack's own, no markup that can reach out or run code.
   Den Dash writes all the CSS that uses a pack's files. The pack only names files and fills slots Den Dash defines.

Both apply to a pack installed from a Git URL exactly as to a built-in one: the checks below run on install, and on
every load.

## Decision

### The format

A pack that uses anything below says `format = "den-dash/pack@1"`. A `@0` pack keeps working unchanged. A Den Dash
older than this refuses a `@1` pack with a clear "unknown format", rather than installing it and ignoring half of it.
Everything new is optional, and a `@1` theme may use any subset:

```toml
format = "den-dash/pack@1"
id = "casita"
# ...
[theme]
tokens = "theme/tokens.toml"          # as in @0; may now also hold [night]
vocabulary = "theme/words.toml"       # optional

[[theme.fonts]]                        # optional, at most 4
family = "Fraunces"                    # the name tokens use in base.font
file = "fonts/fraunces.woff2"
weight = "100 900"                     # a weight or a range (a variable font)
style = "normal"                       # normal or italic
license = "OFL-1.1"                    # OFL-1.1 or Apache-2.0 only
license_file = "fonts/OFL.txt"         # must be in the pack

[theme.art]                            # optional; each slot is one SVG file
top-bar-edge = "art/roof-tiles.svg"
card-top = "art/arch.svg"
transition = "art/swallow.svg"
empty-state = "art/doorway.svg"
listening = "art/candle.svg"

[theme.sounds]                         # optional; each event is one Opus or WAV file
timer-done = "sounds/marimba.opus"
turn-start = "sounds/turn-start.wav"
turn-end = "sounds/turn-end.wav"
```

### Files that aren't text

Packs have only been text until now (the install reads every file as UTF-8). Format 1 adds three binary kinds, and
each is recognised **by the section that names it and by its content**, never by its extension alone:

| Kind | Accepted | Checked on install | Limit |
|---|---|---|---|
| Font | WOFF2 only | the `wOF2` signature, the header's length matching the file, at least one table | 512 KiB each, 4 per pack |
| Sound | Ogg Opus, or WAV (PCM, 8 or 16 bit, mono or stereo, at most 48 kHz) | Ogg: `OggS` pages and an `OpusHead`, its length from the last granule position; WAV: the RIFF chunks, `fmt ` as stated, length from `data` | 256 KiB and 3 seconds each |
| Art | SVG | sanitised, below | 64 KiB each |

The pack's existing limits stay: 1 MiB a file and 4 MiB a pack. A file a manifest doesn't name is never read. A pack
in the binary is built from the same files with `include_bytes!` and goes through the same checks in a test.

**Fonts** must carry their licence: `license` is `OFL-1.1` or `Apache-2.0`, and `license_file` must be in the pack.
Both licences allow a font to be bundled and served this way. Any other licence is refused, so no pack ships a font
it can't. Den Dash doesn't parse a font's tables beyond the header. The browser's own font sanitiser (OTS, in
Chromium and Firefox) checks every web font before it is used, which is the defence fonts already get on the web.

**Sounds** are short cues, not music. Three seconds is long enough for a chime and short enough that a theme can't
play a song. The length is what the file says of itself (the Ogg granule positions, the WAV data size), so the hard
bound is the size: 256 KiB. That is a cue at any honest bit rate, and could only be a longer low-rate clip if a pack
lied about it, from a pack an adult chose to install.

### SVG, sanitised on install

An SVG is parsed as XML (`quick-xml`, a new dependency, MIT) and refused unless it uses only:

- **Elements:** `svg g defs title desc path circle ellipse rect line polyline polygon linearGradient radialGradient
  stop clipPath mask symbol use`.
- **Attributes:** geometry and painting attributes from a fixed list, such as `d`, `x`, `y`, `width`, `height`,
  `viewBox`, `fill`, `stroke`, `opacity`, `transform`, `id` and gradient stops (the full list is in the code,
  with a test for each). Values are plain: no scheme (no `:`), no `;`, `\` or control characters.
- **References only inside the file:** `href` and `xlink:href` only as `#id`, and `url(#id)` only.

At most 2000 elements, of which at most 32 may be `use`, so a file of uses of uses can't slow a screen.

Refused outright, with the reason: `script`, `foreignObject`, `image`, `a`, `style` elements and `style` attributes,
any `on…` attribute, `animate`/`set` and other SMIL (motion is Den Dash's, below), a DOCTYPE or entity, and any
reference that leaves the file (`http:`, `data:`, `javascript:`, a path). The accepted tree is then written out
again by Den Dash: comments, processing instructions and whitespace are dropped, and every attribute is re-quoted. So
the bytes served are Den Dash's serialisation, never the pack's. We refuse rather than strip, because silently
changing art hides a mistake from the pack's author, and a refusal tells them what to fix.

On top of that, art is only ever drawn as an image (`<img>` or a CSS `background-image` that Den Dash writes),
which never runs script, and it is served with its own policy: `Content-Security-Policy: default-src 'none'`.

### Serving

Den Dash serves a theme's files at `/theme/<rev>/<kind>/<slot>`, for example `/theme/7/font/0` or
`/theme/7/art/card-top`. Here `<rev>` is `packs_rev`, so a new theme is a new address and screens pick it up the way
they pick up `/theme.css`. The content type is fixed by the kind (`font/woff2`, `audio/ogg`, `audio/wav`,
`image/svg+xml`), with `nosniff`. A pack's file name never appears in an address. `/theme.css` gains the
`@font-face` rules and the art's custom properties, all written by Den Dash from the manifest. The token grammar
still refuses `url()` in a pack's own values.

The display policy gains `media-src 'self'` for sounds. `font-src 'self'` and `img-src 'self'` are already there.

### The slots

Den Dash decides where each piece of art goes, how big it is and how it moves. A theme only provides the picture.

| Slot | Where | Drawn |
|---|---|---|
| `top-bar-edge` | along the bottom edge of the top bar | repeated across, 24 px high, `currentColor` takes `border` |
| `card-top` | above the clock card's top edge | centred, at most 30% of the card's width, 32 px high |
| `transition` | over a photo when the picture show changes photo | crosses the screen once, left to right, in 1.6 s; not at all with `prefers-reduced-motion` or on a dim scene |
| `empty-state` | in a card that has nothing to show, beside its empty line | at most 96 px, muted |
| `listening` | in the assistant's card while a turn listens | 48 px, in place of the microphone mark; a gentle flicker of 3% opacity unless reduced motion |

A slot the theme leaves empty draws nothing, as today. Art never covers text: each slot's box is outside the text it
decorates, or under it with the contrast check below still applying. A test checks this in the screenshots.

### Sounds

Events: `timer-done` (replaces the built-in two-tone chime), `turn-start` and `turn-end` (a voice turn begins
listening, and its answer is done). A theme without a sound for an event keeps today's behaviour: the built-in chime,
or silence for the turn events. Sounds play at the screen's volume, through `--autoplay-policy` on a kiosk; a screen
that can't play them shows what it shows today.

### Vocabulary

`vocabulary` is a TOML file of plain strings that rename **defaults only**:

```toml
[scenes]        # a template's scene names, by scene id
board = "The house"
night = "Candlelight"
[cards]         # a card kind's default title
"tasks" = "Chores of the house"
[empty]         # a card kind's empty-state line
"timers" = "No pots on the stove."
```

Anything a household has named itself (a scene renamed in Settings, a card's `title` setting) wins over the theme.
Strings are text, never markup, at most 60 characters (empty lines 120), and drawn escaped. An unknown key is refused
on install, so a typo doesn't silently do nothing. "Known" means a scene of a display template, or a card kind, in the
built-in packs or the pack itself.

### A night palette

Today a dim scene uses a fixed dark palette, whatever the theme. A theme may now give its own, in its tokens file:

```toml
[night]          # semantic colour tokens, pointing at base colours, as [semantic] does
background = "color.ember-dark"
surface = "color.hearth"
text = "color.candle-gold"
# muted, accent, on-accent, warning, border: all eight colours are required
```

These rules apply to every theme, checked on install and load, and a palette that breaks one is refused with the
pair or colour at fault:

- **Contrast**, as for day: text on background, surface and border, muted on background and surface, and on-accent on
  accent and warning, each at least 4.5:1. Links and errors aren't drawn on dim scenes.
- **Darkness**, so a screen in a dark room stays dark:
  - background and surface at most 0.015 relative luminance;
  - border, accent and warning at most 0.10;
  - text, muted and on-accent at most 0.45. The fixed palette's brightest colour is 0.43.

The same check moves into a test for the day tokens of every built-in theme (it landed with the casita tokens).

### Casita, once this exists

Casita becomes a `@1` pack: Fraunces (display) and Atkinson Hyperlegible (body), both OFL-1.1, the WOFF2 files and
the licence text in the pack. The art: a scalloped roof-tile top-bar edge, an arched clock-card top, a small swallow
crossing on photo change, and a lit candle as the listening mark. The sound: a warm, marimba-like timer
chime. All of the art is drawn for this pack from generic shapes. The chime is synthesised by a script kept beside it
(a few decaying partials), so its making is reproducible. Nothing is traced, sampled or copied from any film or
product.

**Night palette for casita.** The asked-for page `#1a120d` passes. The asked-for text `#e9c88f` is 11.6:1 on it, but
its luminance (0.61) is above the 0.45 ceiling: on a dim scene it would be brighter than anything the fixed palette
allows. Proposed instead: `#c9ab78` (0.43, 8.4:1 on the page), the same warm gold, a step down. The full night set:
page `#1a120d`, surface `#211812`, text `#c9ab78`, muted `#a88f68`, border `#3a2c22`, accent `#2c4644`, on-accent
`#c2ad86`, warning `#4e2a19`. Every pair is at least 4.65:1, and every colour is within the darkness rules.

## Consequences

- One new dependency (`quick-xml`), and a byte-level path through install and storage next to the text one.
- The display policy gains `media-src 'self'`.
- Themes stay safe to install from anyone: the new kinds are checked by content, art is re-serialised from an
  allowlist and only drawn as an image, and the CSS is all Den Dash's.
- Slots are fixed by Den Dash, which limits what a theme can do. That is the point: a theme decorates the board, and
  it can't rearrange it or hide what it says.

## Alternatives considered

- **Fonts from a font service:** breaks "nothing loads from the network". Refused.
- **A pack's own CSS:** it could restyle anything, hide text, or reach out through `url()` and `@import`. Den Dash
  would have to parse and police CSS. Refused, as in D11.
- **Strip unsafe SVG instead of refusing it:** quieter, but it changes the author's art without saying so. Refusing
  with a reason is clearer, and the re-serialisation still drops comments and the like.
- **Allow SVG animation (SMIL):** motion would escape reduced-motion settings and the dim-scene rule. Motion stays
  Den Dash's.
- **Any audio format, any length:** a theme could play music. Kept to short Opus and WAV cues.

## Plan

1. **This PR, the server:** this ADR; `@1` parsing; the binary kinds and their checks on install and on every load;
   the SVG sanitiser; serving, with the policy; `@font-face` and the art's custom properties in `/theme.css`; the
   art and sound addresses in a scene's JSON; and the night palette. Fonts and the night palette work from this PR on.
   A test pack uses each kind.
2. **The page:** four slots drawn (top-bar edge, card top, the picture show's transition, listening mark), all by
   rules Den Dash writes into `/theme.css` for the slots a theme fills, and the three sounds played.
3. **Words:** the vocabulary (each key checked against the card kinds and scenes there are) and the empty-state art,
   which both need the empty line to be its own kind of text in the view tree.
4. **Casita's files:** its fonts, art and sound, as a `@1` pack, with screenshots.

Two placements changed while building step 2. The top-bar edge sits inside the bar's foot (10 px) rather than below
it, so it changes no layout. The listening art goes in the bar's listening mark, which every display with an ear has,
rather than in a chat card, which not every scene has.

**Added later: a painted board** (0.1.0-beta.30). A theme had four small ornaments on cards that all looked alike. It may
now also give colours for the top bar and for five groups of cards, a border for title bands, and an ornament for each
group (`docs/packs.md`). The rules above hold: a theme still only names colours and drawings, Den Dash writes the CSS,
and art stays clear of words. For that last one the page measures each card once it is drawn, and an ornament only goes
in the height left over. Both are optional, so format 1 themes made before draw as they did.
