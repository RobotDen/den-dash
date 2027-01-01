# Packs

A pack is the lightest kind of Den Dash plugin: a directory of data files with a manifest. Nothing in a pack you install runs.
Den Dash reads the files and checks each one before using it. A pack can carry a theme, card templates, or both.
Logic that a pack can't express belongs in a component (sandboxed WebAssembly) or a connector (a program outside Den
Dash that pushes data in). The built-in packs already use both: six integrations are components, and the `push`
pack's webhook is a connector ([integrations](capabilities.md#an-integration)). A pack you install can't bring its
own component or connector yet; only its `static` integrations are accepted.

The packs inside the binary, such as [`packs/basic-cards`](../packs/basic-cards) and the two themes
[`packs/sample-theme`](../packs/sample-theme) and [`packs/casita-theme`](../packs/casita-theme) (id `casita`), use
exactly this format and go through the same checks. They are the best examples to copy. Casita uses format 1 (fonts,
art, a sound and a night palette, below).

## The manifest: `den-pack.toml`

The manifest sits at the root of the pack's repository.

```toml
format = "den-dash/pack@0"
id = "night"                 # 1 to 64 of a-z, 0-9 and -; unique on an install
name = "Night"
version = "1.0.0"
description = "A dark theme for the hallway at night."
license = "Apache-2.0"

[theme]                      # optional: a theme
tokens = "theme/tokens.toml"

[[cards]]                    # optional, repeatable: a card
id = "greeting"
name = "Greeting"
data = "time"                # what Den Dash hands the template: "time", "list", "ledger" or a capability
template = "cards/greeting.toml"

[[integrations]]             # optional, repeatable: an integration (see docs/capabilities.md)
id = "household"
name = "Sample household"
provides = ["weather", "calendar"]
source = "static"            # data from a file in the pack ("component" and "connector": built-in packs only, for now)
data = "data/household.toml"

[[ledger.units]]             # optional: ledger units and rules (see docs/ledger.md)
id = "coins"
name = "Coins"

[[plans]]                    # optional, repeatable: a floor plan (see "Floor plans" below)
id = "house"
name = "The house"
plan = "plans/house.toml"

[[decks]]                    # optional, repeatable: a practice deck to copy (see docs/practice.md)
id = "capitals"
name = "Capitals"
deck = "decks/capitals.toml"
```

- A pack provides a theme, cards, integrations, display templates, ledger units and rules, floor plans, practice decks, or a mix.
- File paths are relative and made of plain names, and they end in `.toml`.
- Unknown fields are refused. So is a `[permissions]` table, because packs have no permissions to ask for.
- Format `den-dash/pack@0` is a draft. It will change while the project is in milestone 0.

## Themes

A theme is design tokens in two layers: **base** tokens hold raw values, and **semantic** tokens say what each value
is for. The page and every card are styled through the semantic tokens only. That means a theme can restyle
everything without touching a card, and a card works in every theme.

```toml
[base.color]                 # hex colours: #rgb, #rgba, #rrggbb or #rrggbbaa
paper = "#f4f1ea"
ink = "#1f2430"
[base.font]                  # font family names; generic families (system-ui, serif, ...) as is
body = ["Atkinson Hyperlegible", "system-ui", "sans-serif"]
[base.spacing]                 # lengths: px, rem or em (or 0)
s = "0.5rem"
[base.radius]
card = "0.6rem"
[base.motion]                # optional; durations: ms or s
quick = "150ms"

[semantic]
background = "color.paper"
text = "color.ink"
# ... and the rest of the list below
```

| Semantic token | Points at | Required |
|---|---|---|
| `background`, `surface`, `text`, `muted`, `accent`, `on-accent`, `warning`, `border` | a colour | yes |
| `font-body`, `font-display` | a font | yes |
| `gap`, `padding` | a spacing | yes |
| `radius` | a radius | yes |
| `motion` | a motion | no |
| `bar`, `hue-time`, `hue-people`, `hue-kitchen`, `hue-play`, `hue-home` | a colour | no |

The last row **paints the board**, and any of them turns it on. `bar` fills the top bar. Each `hue-` is the colour of a
group of cards: the band behind its title, its buttons and its badges. Time is the clock, weather, calendar, countdown,
week and month cards; people is chores, coins, rewards, practice, presence, the sprint and notes; kitchen is dinner,
groceries, timers and plain lists; play is music, photos and the assistant; home is the lights, the floor plan and
status. A group without one keeps the accent. `on-accent` is written on all of them, so each must reach 4.5:1 against it,
or the theme is refused. A dim scene is never painted.

Each token becomes a CSS custom property: `--dd-base-color-paper` for a base token, `--dd-background` for a semantic one.
Values must match the grammar shown in the comments above, so a theme can't load anything (no `url()` or
`@import`), and it can't break out of the style sheet.

### Fonts, art, sounds and a night palette (format 1)

A theme may carry more than tokens when its manifest says `format = "den-dash/pack@1"`
([ADR 0002](adr/0002-theme-pack-format-1.md) has the reasons). A `@0` pack keeps working as it is.

```toml
format = "den-dash/pack@1"
# id, name, ... as above
[theme]
tokens = "theme/tokens.toml"

[[theme.fonts]]                  # at most 4
family = "Sample Serif"          # the name base.font uses
file = "fonts/sample.woff2"      # WOFF2 only, at most 512 KiB
weight = "100 900"               # a weight, or a range for a variable font
style = "normal"                 # or italic
license = "OFL-1.1"              # OFL-1.1 or Apache-2.0 only
license_file = "fonts/OFL.txt"   # the licence's text, in the pack

[theme.art]                      # SVG, at most 64 KiB each
card-top = "art/arch.svg"        # also: the slots in the table below

[theme.sounds]                   # Ogg Opus or PCM WAV, at most 3 seconds and 256 KiB
timer-done = "sounds/chime.wav"  # also: turn-start, turn-end
```

Every file is checked by what it contains, not by its name, when the pack is installed and each time it loads:

- **A font** must be WOFF2.
- **A sound** must be Ogg Opus or PCM WAV (8 or 16 bit, mono or stereo, at most 48 kHz), no longer than 3 seconds.
- **Art** is SVG drawn with shapes, paths and gradients only. A file with a script, `foreignObject`, an image, a link,
  styles, event attributes, animation, entities, or a reference to anything outside itself (`href` and `url()` only
  as `#id`) is refused, and the reason says which. Den Dash writes the accepted drawing out again, without
  comments, so what it serves is never the file as given.

Den Dash serves the files from its own address. `/theme.css` gets an `@font-face` rule for each font and a
`--dd-art-<slot>` property for each piece of art; the pack writes no CSS of its own. A display page may load fonts,
pictures and sounds only from Den Dash.

**A night palette** (in the tokens file) gives a dim scene the theme's own dark colours, in place of the fixed ones.
All eight colours are required, each pointing at a base colour, as `[semantic]` does:

```toml
[night]
background = "color.ember"       # these two at most 0.015 relative luminance
surface = "color.hearth"
border = "color.seam-dark"       # these three at most 0.10
accent = "color.door-dark"
warning = "color.tile-dark"
text = "color.gold"              # these three at most 0.45
muted = "color.dusk"
on-accent = "color.wick"
```

The text pairs must also reach 4.5:1: text on background, surface and border; muted on background and surface; and
on-accent on accent and warning. A palette that breaks a rule is refused, with the colour or pair at fault. The
limits keep a screen in a dark room dark: the fixed palette's brightest colour is 0.43.

**Where the art goes** is Den Dash's choice, not the theme's:

| Slot | Drawn |
|---|---|
| `top-bar-edge` | along the foot of the top bar, repeated across, 10 px high, behind the bar's buttons; on a painted board (`bar`), 18 px high, hanging just under it; not on a dim scene |
| `card-top` | above the time on the clock card, centred, 32 px high and at most 30% of the card's width; not on a dim scene |
| `title-edge` | on a painted board, along the top of a card that has a title, repeated across, 8 px high |
| `foot-time`, `foot-people`, `foot-kitchen`, `foot-play`, `foot-home` | on a painted board, in the bottom right of that group's cards, at most 20rem by 9.5rem, only where the screen has measured at least 56 px left under what the card says: never over or under words |
| `transition` | crossing a new photo once, left to right, in 1.6 s, when the picture show changes photo; never on a dim scene or with reduced motion |
| `listening` | in the bar's listening mark, before its word |
| `empty-state` | above a card's empty line ("No timers."), at most 96 px wide and 64 px high, faint |

**Sounds:** `timer-done` takes the place of the built-in two-tone chime. `turn-start` plays when the display's ear
starts listening, and `turn-end` when its answer is done. A theme without one keeps the chime, or silence for the
turns.

**Words.** A theme may rename what Den Dash calls things by default, with a vocabulary file:

```toml
[theme]
tokens = "theme/tokens.toml"
vocabulary = "theme/words.toml"
```

```toml
[scenes]          # a template's scene names, by scene id
night = "Candlelight"
[cards]           # a card kind's title (a card from another pack: "ledger/balances")
timers = "Pots on the stove"
[empty]           # a card kind's empty line
timers = "Nothing on the stove."
```

Only defaults change. A scene keeps a name an adult gave it on Settings; the theme's word only replaces the name its
template gave it. A card with a `title` setting keeps that title. Each word is plain text, at most 60 characters (an
empty line 120), and is never read as markup. A key that names no scene of a display template, or no card kind, is
refused when the pack is installed, so a typo doesn't quietly do nothing.

Keep text readable. Every built-in theme is tested for a contrast of 4.5:1 or better on each pair the page draws
text with: `text` on `background`, `surface` and `border`; `muted`, `accent` (links) and `warning` (errors) on
`background` and `surface`; and `on-accent` on `accent` and `warning`. Check your own theme's pairs the same way.

### Seasonal themes: theme rules

A theme can be used for part of the year only. On **Settings → Theme**, an admin adds **theme rules**, each a condition on
the household's date and the theme to use while it holds:

| When | Theme |
|---|---|
| `month == 12` | a winter theme |
| `month == 10 && day >= 20` | an autumn one |

- **What a condition reads:** `month` (1 to 12), `day` (1 to 31) and `weekday` (0 is Sunday), on the household's date
  (**Settings → Time zone**). It's [CEL](templates.md#conditions-when), like a scene rule's `when`.
- **Which theme is used:** the first rule that holds picks it. When none holds, displays use the theme chosen with
  `den-dash theme use` (or the default). A rule naming a theme that is no longer installed is passed over, and
  **Settings** marks it.
- **When it applies:** at once when a rule is added or removed, and within a minute when the date moves a rule on.
  A screen that is showing loads the new theme's style sheet, fonts and art without a reload.
- **Limits:** at most 16 rules, each condition 1 to 200 characters. A condition that reads anything else, or doesn't
  parse, is refused when it is added. One that can't be evaluated never holds.
- **Who may change them:** a signed-in adult, on Settings. A change is logged (`theme.rules_changed`), and an export
  carries the rules.

## Cards

A card's template describes its face as a **view tree** built from Den Dash's own widgets. Den Dash renders the tree
in the active theme. The same tree is served as JSON at `/api/v0/displays/<display>/scenes/<scene>`, so a client can
draw it itself.

```toml
[view]
type = "stack"
children = [
  { type = "text", style = "display", text = "{{ now | time settings.hour_cycle }}" },
  { type = "text", style = "caption", when = "settings.show_date", text = "{{ now | date }}" },
]
```

### Widgets

Any widget can take a `when` condition, and it is left out when the condition is false.

| Widget | Fields |
|---|---|
| `stack` | `children`; `direction`: `column` (default) or `row`. A card whose whole view is a stack with nothing in it (everything left out by `when`) isn't drawn on a screen, and grid rows only it used go to the cards around it. With `sheet = true`, the first child shows, as one large target, and a tap on it opens the other children in a sheet over the screen, which closes after a tap in it that worked, after 30 seconds, or on **Close** (the chores card's line per person, D64); the server-drawn first paint shows the first child alone |
| `text` | `text`; `style`: `display`, `title`, `body` (default) or `caption` |
| `icon` | `name`: a small drawing of Den Dash's own, for the weather: `clear`, `partly_cloudy`, `cloudy`, `fog`, `rain`, `showers`, `thunderstorm`, `snow`, `sleet` or `wind`. Any other name leaves it out, so keep words beside it |
| `badge` | `text`; `tone`: `neutral` (default), `accent` or `warning` |
| `list` | `each` (a path to a list); `item` (a widget, where `item` names the current entry); optional `sort` (a path starting with `item`), `limit` (a number or a path), `empty` (text shown when there is nothing to list), `plain` (`true`: a column without bullets, and no "+N more" when it doesn't fit; for picking items out, or a list nested in a list) and `rotate` (seconds, usually a binding such as `"{{ settings.every_secs | default 30 }}"`: the items one at a time, in order, the next every that many seconds, from 5 seconds to a day; 0 stays on the first; a screen loads the next picture before it shows it) |
| `chat` | `name` (who the screen talks to) and `binding` (the assistant binding, usually `{{ source.binding }}`): a box to type in and the reply as it streams, from [the assistant](assistant.md). Only the browser renderer draws it; the server-drawn page shows the name |
| `button` | `text`; `intent` (a capability's intent by name, written as it is: a device or a list, never a setting); optional `params` (that intent's parameters, each text with bindings; a parameter the intent takes as a number, such as a volume, is sent as one when its text reads as a number) and `binding` (the binding it acts on, usually `{{ source.binding }}`; the capability's default otherwise, also when it renders empty, as on a card with nothing bound). A tap asks for the intent as the display. See [buttons](#buttons) |
| `countdown` | `until` (a binding that gives a moment, RFC 3339, such as a timer's `ends_at`), optional `now` (the server's time, `{{ now }}`, which the server puts at the top of a card's data: the screen then counts from how long was left by it, whatever its own clock says) and optional `chime` (a chime key): the time left, counted down second by second, then "done"; at zero the screen plays the chime, on time, if it saw the countdown running, once per end (a timer run again chimes again), and doesn't play it again when the next refresh brings the same key. A `until` that isn't a moment leaves the widget out |
| `slider` | `label` (what it sets, for a screen reader), `value` (a binding: where it stands now, 0 to 100), `intent` and `param` (a capability's intent and its 0-100 parameter, such as `lights.set_brightness` and `brightness`), optional `params` (the intent's other parameters), `binding` and `step` (1 to 50, 5 if unset). Letting go asks for the intent with the value, as a button's tap does: the same safe mode and grants, and it isn't drawn where a button for that intent wouldn't be. A `value` that isn't a number leaves it out |
| `entry` | `label` (names the field for a screen reader), `intent` and `param` (a capability's intent and its text parameter, such as `tasks.add_item` and `text`), optional `placeholder`, `button` ("Add" if unset), `params` (the intent's other parameters) and `binding`: a text field and a button that asks for the intent with what was typed, as a button's tap does (safe mode, grants; left out where a button for that intent would be). A touch screen types with the page's own keyboard |
| `choose` | `name` (a-z, 0-9, _), `value`, `text` and `initial` (a binding: the choice before anyone picks, the same for every option of one name): one option of a card's on-screen choice, pressed while it is the choice. A button's or an entry's `choose` (`{ player = "speaker" }`) takes the choice as that parameter once it is made. The choice lasts on that screen until the scene changes; nothing is asked of the server |
| `plan` | `plan` (a path to a floor plan, `plan` on the `floor-plan` card) and `binding` (the lights binding, usually `{{ source.binding }}`): the plan's rooms drawn to scale, each filled while a light in it is on, a dot where there is motion, the display's own room outlined. A room with lights is a button: a tap asks for `lights.turn_off` for each lit light, or `lights.turn_on` for each light when none is lit, as the display (as a button's tap: safe mode, grants; where the display's roles may not ask for it, the room is drawn without the tap). The server-drawn page lists the rooms |
| `image` | `src`: a binding that gives a picture on this portal's media route, `/media/<binding>/<id>` with at most `?size=<size>`; optional `alt` (text) and `fit`: `cover` (default) or `contain`; optional `video`: that picture's clip on the portal (`/media/<binding>/<id>/clip`, anything else is dropped), played muted over it where the screen lets things move (D52) |

An image comes only from the portal's own `/media/` route, which checks on every request that the display may see
the binding the picture comes from. When `src` gives anything else (another site, another path on the portal, a
`data:` URL, a dot segment such as `..` or `%2e`, any other query), the widget is left out. Den Dash checks this where it renders the tree and again where it draws it.

### Buttons

A button asks for an intent when it is tapped, as the display it is on (D13, D32). A template can't widen what a
display may do:
- the template is refused unless `intent` is a capability's intent, or a reward's (`rewards.request`,
  `rewards.withdraw`, `rewards.decide`: the screen asks for the PIN they need and sends them to the rewards endpoints,
  [ledger](ledger.md#asking-at-the-wall); a plain tap of one is refused), and `params` are its own;
- Den Dash leaves the button out on a display whose audience's roles may not ask for the intent;
- a tap is checked like any request from a screen: on a display locked in safe mode, as its **While locked** says
  (everyday taps, or nothing until the PIN; D37, D59), for a binding its audience may not see, and for what its roles
  aren't granted. A sensitive intent waits for an adult, and may be confirmed on that screen with the display's PIN;
- the server-drawn page never shows buttons. In the browser, a locked screen's button is never greyed out: it works,
  or its tap opens the PIN pad and runs once the screen is unlocked. It can't be pressed in the admin's preview (only a
  paired screen acts as the display).

The to-do card's **Done** is one: `tasks.complete_item` on the item's list. Its own rule: a chore assigned to one
of the household's people is ticked off only where that person's role may act, so a guests' screen can't tick off a
child's chore. A chore with no assignee, or an assignee who isn't one of the household's people, follows the
display's grants alone.

Charts arrive with the integrations that need them.

A layout names a card by its kind. A bare name (`clock`, `weather`, …) means that card from `basic-cards`, and
`pack-id/card-id` means a card from another pack. An installed pack's cards are loaded, checked and rendered, but
**placing one on a display waits for the layout editor (D12)**, which arrives with sign-in and write access. Until
then, layouts come from fixtures and display templates. Fixture format v0 names only the `basic-cards` kinds,
`ledger/balances` and the [lab pack's](lab.md) cards.

### The first-party cards

`basic-cards` has these cards. Each card bound to a capability says so when nothing is connected, and shows a
"not updated since" badge over its last data when its binding's last update failed. Every capability card also
takes an optional `binding` setting to pick a binding other than the default one.

| Kind | Data | Settings | Shows |
|---|---|---|---|
| `clock` | time | `hour_cycle`, `show_date` | the time |
| `date` | time | none | the weekday and the date, large |
| `list` | list | `list`, `max_items` | a list from the install's own lists |
| `status` | status | `group`, `title`, `max_items` | machines, hardware, agents and jobs, each with its state |
| `agenda` | calendar | `max_items`, `skip_calendar` (a calendar to leave out, such as dinner's, or `den-dash/birthdays`), `skip_calendars` (a list of them, such as the countdowns'), `add` (`true`: an Add field, a title for today or tomorrow, all day, into the calendar picked for new events) | the next events, with their day and time |
| `week` | calendar | `title`, `max_items` (events a day), `skip_calendar`, `skip_calendars` (as on the agenda), `hour_cycle` | today and the six days after it side by side, each with its events: all-day ones first, then by time, one over several days on each |
| `month` | calendar | `max_items` (events a day), `skip_calendar`, `skip_calendars` | this month in weeks from Monday: each day's number, today's marked, and the first of its events. A calendar connection reads only so far ahead (Home Assistant 14 days, iCal 30 unless set), so later days show none |
| `weather` | weather | `days` (3 if unset) | now, and the days ahead |
| `tasks` | tasks | `list` (every list if unset), `title`, `max_items` | open to-dos; done ones are left out |
| `groceries` | tasks | `list` (required), `max_items`, `add` (`false` leaves out the Add field) | what's left to buy on one tasks list, with an Add field above it and **Got it** on each item (`tasks.complete_item`; the screen offers Undo for 10 seconds after) |
| `dinner` | calendar | `calendar` (required), `max_items` | the next dinners on one calendar, tonight's and tomorrow's marked |
| `countdown` | calendar | `calendar` (without one, only the birthdays), `max_items`, `birthdays` (`false` leaves them out) | "14 days until …" for each next event on one calendar and each of the household's birthdays, today's and tomorrow's by name |
| `timers` | timers | `hide_empty` (`true`: nothing at all while there are no timers, and the screen gives the card's rows to the cards around it), `presets` (`true`: buttons that start a 5, 10, 15 or 30 minute timer; for a card with room for them, not a strip; never with `hide_empty`), `actions` (`true`: Pause, Resume and Cancel on each timer; for a card with room, not a strip) | running timers counting down to the second, chiming on time at zero; paused ones with how long is left; with `actions = true`, each with Pause or Resume and Cancel (Clear once done), for a card with room for them |
| `lights` | lights | `area` (one area's lights and scenes), `title` | the lights, by area, each a button that turns it on or off, a brightness slider for one that dims, and the scenes as buttons |
| `presence` | presence | `title` | who's home: each person home or away (or not known) and since when (the time alone for today, else the day too, in the household's zone); never where |
| `now-playing` | media_player | `player` (the first playing or paused one if unset) | the track, the artist and the album art |
| `music` | media_player | `player` (the speaker it plays on to start with; the first one listed if unset), `group` (`true`: Speakers together) | the library (playlists, albums, artists, stations) as tiles; a tap plays that item on the speaker; with more than one speaker, **Play on** picks another on the screen; with `group = true`, **Speakers together**: Join plays a speaker along with the card's, Leave stops it |
| `photo` | photos | `album`, `caption` (`false` hides it), `every_secs` (30 in a slideshow, else 120; 0 stays on one picture), `show = "slideshow"` (with `hour_cycle`) | the pictures the portal serves, as many together as fill the card best, each whole, the next every `every_secs` seconds; a tap enlarges one, with its **Hide photo** button (`photos.hide`); a slideshow with nothing to show shows the time and date |
| `floor-plan` | lights | `plan` (`pack-id/plan-id`; the first plan any pack provides if unset), `title` (the plan's name if unset) | the house's [floor plan](#floor-plans): each room lit or not, where there is motion now (never who: it reads motion and occupancy sensors only, and only those the display may see), the display's own room outlined; a tap on a room turns its lights on, or its lit ones off. Under it, the whole house's scenes (those with no area) as buttons |
| `chat` | assistant | none | the assistant's name and greeting, and a conversation with it ([the assistant](assistant.md)) |

The built-in `lab` pack has a lab's cards (Kubernetes, Proxmox, GPUs, jobs, alerts, sensors, cameras, runbooks and an
experiment log) and the command center template: see [the lab pack](lab.md).

Groceries, dinner and countdown have no capability of their own: each is a tasks list or a calendar the admin picks. Pictures
(`photo`, and album art on `now-playing`) come only through `/media/`; until a provider serves album art there,
`now-playing` shows a note symbol in its place.

### Bindings

Text can contain `{{ path | formatter argument ... }}`. [The template language](templates.md) describes
lookups, formatters, `each` and conditions in full.

A path starts with one of these names:

| Name | What it holds |
|---|---|
| `card` | `card.id` |
| `display` | on a display: `display.place`, the name of the place it stands in (Kitchen, say) |
| `settings` | the card's settings from its layout |
| `now` | for `data = "time"`: the time now (RFC 3339); `time` and `date` show it in the household's time zone |
| `list` | for `data = "list"`: the list named by `settings.list`, with `name` and `items` |
| `ledger` | for `data = "ledger"`: the household's ledger ([ledger](ledger.md)). `balances` (each with `person`, `name`, `unit`, `unit_name`, `balance` and `pending`), `pending` (how many postings wait for an adult), `recent` and `units` |
| a capability's id (`calendar`, `weather`, …) | for `data = "<capability>"`: the data of the card's binding, in that capability's shape, or null when nothing is bound ([capabilities](capabilities.md)) |
| `calendar.week`, `calendar.month` | for the `week` and `month` cards only, worked out by the server in the household's time zone, with the card's `skip_calendar(s)` left out and in place of `calendar.events`: `week`, today and the six days after it, and `month`, `day` (its first) and `days`, this month as whole weeks from Monday. Each day has `day` (`2026-12-05`), `today`, `tomorrow`, `past`, and `events`: at most `max_items` (12 if unset), all-day ones first, then by start, each with `id`, `title`, `start`, `all_day`, `calendar`, `start_time` (a timed one's start, on its first day) and `continues` (on the days after its first). For a template with no condition per day, a week's day has `today_label` ("Today"), `tomorrow_label` ("Tomorrow") and `other_day` (its date), and a month's `style` (`today`, `quiet` or `plain`), `in_month`, and its number in one of `today_number`, `plain_number` and `quiet_number`; the rest are empty |
| `plan` | for the `floor-plan` card only, worked out by the server: `name`, `width`, `height` and `rooms`, each with `id`, `name`, `rect` or `points`, `lights` (the ids of the lights in its area), `lit` (those on), `motion` (`true` while a motion or occupancy sensor in its area says so, and the display may see the sensors) and `here` (the display's own place). Empty (`{}`) when no pack provides a plan |
| `source` | for a capability card: `connected`, and the binding's `label`, `binding` id and `provider` |
| `item` | inside a `list` widget's `item` only: the current entry |

A missing value renders as empty text, never as an error. The formatters are `time`, `date`, `duration`, `number`,
`plural`, `truncate`, `default` and `count` ([details](templates.md#formatters)).

### Conditions

A `when` condition is a [CEL](https://github.com/google/cel-spec) expression over the same names, such as
`settings.show_date` or `settings.hour_cycle == "12h"`. It is held to a cost limit, and a missing value, an error or
running out of budget counts as false. To test for a missing value, use `!has(settings.x)`. See
[conditions](templates.md#conditions-when) and [limits](templates.md#limits).

## Floor plans

A floor plan (D58) is a house's rooms as shapes, for the `floor-plan` card. A pack lists it under `[[plans]]` and
keeps it in its own file:

```toml
width = 160                   # the plan's size, in any unit (0 to 10000)
height = 90
rooms = [                     # 1 to 64
  { id = "kitchen", name = "Kitchen", place = "kitchen", area = "kitchen", rect = [0, 0, 60, 45] },
  { id = "living-room", name = "Living room", place = "living-room", area = "living-room",
    points = [[90, 0], [160, 0], [160, 90], [120, 90], [120, 50], [90, 50]] },
]
```

- A room has an `id` (unique in the plan), a `name` (1 to 80 characters) and either `rect` (`[x, y, width,
  height]`) or `points` (3 to 32 corners of a polygon), inside the plan.
- `area` is the area its lights and sensors give (Home Assistant's area): the room's lights are those in it, and so
  is its motion. `place` is the household's place it is, so a display standing there outlines it.
- A plan says where rooms are, never who is in them: the card reads lights and motion, not presence.

The sample household has one (`sample-data/house`), of an invented house.

## Display templates

A pack can ship a whole display to start from (D36). The manifest names each template:

```toml
[[displays]]
id = "day-board"
name = "Day board"
description = "The time, the calendar and a picture; a picture show when nobody is looking."
template = "displays/day-board.toml"
```

The template file is a display without the parts only an install knows (its id, name and place):

```toml
purpose = "The family's day: the time, the calendar and pictures."
home_scene = "board"
safe_mode = true
while_locked = "everyday"       # optional (D59): locked, everyday taps work; "pin" (the default): nothing until the PIN
profile = { width = 1920, height = 860, orientation = "landscape", input = "touch" }
audience = { see = ["adult", "child", "guest"], act = ["adult", "child"] }

[[scenes]]
id = "board"
name = "Day board"
grid = { columns = 12, rows = 6 }
cards = [{ id = "clock", kind = "clock", x = 0, y = 0, w = 4, h = 3 }]
# dim = true                    # optional: a dark, dim palette whatever the theme (a night scene)
# assistant = { scene = "board", card = "clock" }   # optional, at the top level: the card a chat card
#                               # takes the place of when the Assistant is chosen (displays.md)

[[rules]]                       # optional scene rules (see displays.md)
when = "idle_seconds >= 300"
show = "pictures"
```

A template's cards may be any pack's (`card-id` for the basic cards, or `pack-id/card-id`). A card whose pack isn't
installed shows as not available. List cards can't be in a template, since lists belong to an install. Templates
are checked like any display: scenes, cards inside their grid without overlapping, and rules that parse. See
[displays](displays.md).

## Installing from a Git URL

```sh
den-dash pack install https://example.com/den-packs/night --commit 0123456789abcdef0123456789abcdef01234567
```

Den Dash shows what the pack is, what it provides and which files it will store, and asks once before installing.
Pass `--yes` to skip the question, for example in a script. An install never changes silently. To move an installed
pack to another commit, run the install again with `--replace`. `den-dash pack list` shows what is installed, and
`den-dash theme use <id>` chooses the theme (on the one-line install, `sudo den-dash-admin theme use <id>`, and
`sudo den-dash-admin pack list`). A running server picks the change up on the next page it serves.

A pasted link is untrusted input, so an install is deliberately narrow:

- **Only `https://` URLs, without credentials.** Plain HTTP, SSH, `git://`, local paths and URLs with a user name
  or token are refused. Redirects are not followed.
- **One exact commit.** You give the full 40-character commit id; branch and tag names are refused, because what
  they point to can change after you approved them. Den Dash fetches that one commit with nothing else, and checks
  that it got exactly that commit. Every object received is checked against its id as the pack is indexed (SHA-1
  with collision detection).
- **Git built in, locked down.** Den Dash fetches with its own Git implementation (gitoxide); no `git` program is
  needed or used. The fetch uses a fresh bare repository that reads no user, system or environment configuration,
  sends no credentials, ignores proxy settings, asks for one commit at depth one, and has a time limit. Nothing is
  checked out, so no hooks, filters, submodules or symbolic links are involved.
- **A download cap.** The fetch stops once it has downloaded more than 32 MiB (`--max-download-mb` or
  `DEN_DASH_PACK_MAX_DOWNLOAD_MB` changes it) and stores nothing, as well as at its time limit.
- **Public hosts only.** Den Dash resolves the host name itself and refuses it if any address it resolves to is not
  public: loopback, private, link-local, carrier-grade NAT, unique-local and other special ranges, including an
  address given directly in the URL. The connection goes to an address from that same answer, not to a fresh lookup.
- **Only what the manifest names.** Den Dash reads the manifest and the files it names as plain blobs. Each must be
  a regular file: a symbolic link or a submodule is refused. Each may be at most 1 MiB, and together at most 4 MiB.
  Every file is checked (manifest, tokens, templates) before anything is stored.
- **Stored privately.** The files go to `<data dir>/packs/<id>/<commit>/`, readable by Den Dash's user only. The
  install is recorded in the database and the event log. An installed pack can't reuse the id of a built-in one.
- **Nothing runs.** Not at install, and not later.

Not yet covered:

- installing from the browser, which waits for sign-in.

Because no `git` program is involved, `den-dash pack install` works the same inside the container image, for example
`docker exec den-dash den-dash pack install <url> --commit <id> --yes`.
