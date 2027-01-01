# Capabilities and bindings

A card asks for **a capability**, such as "a calendar", never for one vendor's calendar. An **integration** says which
capabilities it provides. An admin joins the two with a **binding** on the settings page. Bindings are data in the
install's database, not code, so changing where a household's calendar comes from never touches a card.

The same seam is how later providers arrive with no change to the core or the cards: a robot's sensors, a fleet, a
new service. Each is one more provider of the same typed capabilities, bound the same way.

## The capabilities

Interface version 0. The shapes are defined in `src/capability/model.rs`, and every provider's data is checked against
them before a card sees it: unknown fields, duplicate ids, bad times and out-of-range values are refused.

| Id | What a card gets | Actions |
|---|---|---|
| `weather` | `location`, `unit` (`c`/`f`), `current` (condition, temperature, feels like, humidity), `forecast` days | none |
| `lights` | `lights` (on, brightness 0 to 100, area) and `scenes` | `turn_on`, `turn_off`, `set_brightness`, `activate_scene` |
| `sensors` | `sensors` (kind, value, unit, area, updated) | none |
| `presence` | `people` (home, away or unknown, since) | none |
| `tasks` | `lists`, each with `items` (done, due: a day or a time, assignee; on Den Dash's own chores also repeats, by, turns and streak): the bound provider's, and Den Dash's own **Chores** ([chores](#chores-den-dash-keeps)) | `add_item` (with an optional `due`: a reminder), `complete_item`, `reopen_item` (open a done item again), `remove_item` (sensitive) |
| `timers` | `timers` (running, paused or done, ends at, remaining): Den Dash's own and the bound provider's ([timers](#timers-den-dash-keeps)) | `start` (`name`, `seconds`), `pause`, `resume`, `cancel` |
| `calendar` | `calendars` and `events` (start and end: a time, or a date when all day) | `add_event` (`title`, `start`, an optional `end`: on the calendar picked for new events on **Settings**, and only there; a day is all day and ends the next day, a time ends an hour later), `remove_event` (`event`, its id as read shows it: on that same calendar only, not a repeating event; sensitive; with Home Assistant, 2026.5 or later) |
| `photos` | `albums` and `photos` (caption, taken at, size, a portal address; a clip's length and its stream's portal address, D52), without the photos the household hid | `hide` (`photo`, optional: never show that photo again; Den Dash keeps the list, the photo service is unchanged) |
| `media_player` | `players` (state, title, artist, album, art, volume, and `joined_to` and `joined_to_name` for one playing along with another), and `library`: what can be played (playlists, albums, artists, radio stations; `id`, `name`, `kind`, `by`), favourites first, at most 200 | `play`, `pause`, `next`, `previous`, `set_volume`, `search` (returns up to ten items to play), `play_item` (`player`, `item`: play a library item or a search result on a player, in place of what it was playing; `item` is a catalog id, `<catalog>://<kind>/<id>`, never a web or file address), `join` (`player`, `leader`: play along with another player), `leave` (`player`) |
| `assistant` | `name` and an optional `greeting`. The conversation streams on its own route ([the assistant](assistant.md)) | `ask` (`message`) |
| `voice` | `satellites`, each with what it is doing: `idle`, `listening`, `processing`, `responding`, or `unavailable` (its provider can't say). A display's ear is one of them ([a display's ear](displays.md#voice-a-displays-ear)) | none anyone can ask for; Den Dash itself announces a clean-up sprint's fixed phrases on them ([displays](displays.md#what-the-house-does)) |
| `status` | `groups` (a cluster, the hardware, the agents, the running jobs) and `items`, each in a group with a state (`ok`, `warning`, `failing`, `running`, `idle`, `offline` or `unknown`), a one-line detail, since when, and progress 0 to 100 | none (read-only) |

- Times are RFC 3339 with an offset; dates are `YYYY-MM-DD`.
- Images are addresses on the portal itself (`/…`). A capability never makes the page load something from elsewhere.
- Actions become named intents in milestone 1 step 2. Each carries the D44 sensitivity default: here only deletions
  are sensitive. Locks, doors, alarms and cameras are not sensors: they will be capabilities of their own, sensitive
  by default.

`GET /api/v0/capabilities` lists the capabilities, their actions and every installed provider, with the settings each
provider asks for. Like every API read, it answers only a caller Den Dash knows ([who may read the API](api.md)).

## Timers Den Dash keeps

"Set a timer for ten minutes" needs no service. `timers.start` with a `name` and `seconds` starts a timer Den Dash
keeps itself, whatever is bound for timers, and with nothing bound at all, unless the bound provider already has a
timer by that name (see the last point):

- **Where it shows.** The `timers` capability is the bound provider's timers (Home Assistant's timer helpers, say)
  followed by Den Dash's, so a Timers card shows both, and counts as connected even with nothing bound. A card or an
  agent reading timers needs no binding for Den Dash's.
- **Who sees them.** Everyone: Den Dash's own timers have no binding, so no audience. They show on every display's
  Timers card and to every agent that may read timers, names included. Name a timer with that in mind.
- **Where it's kept.** In the install's database, with the moment it ends, so it ends on time across a restart.
- **Done and the chime.** A timer is done once its time has passed. A Timers card then shows it as done and gives the
  chime its key, so a screen with sound chimes at its next refresh. A done timer stays for 15 minutes, then goes.
- **Pause, resume and cancel.** `timers.pause` keeps what a running timer has left, and `timers.resume` runs it on
  from there. `timers.cancel` removes one, done or not. All three act on Den Dash's timer when the `timer` id is one of its own (it
  starts with `den-dash-timer-`), and go to the bound provider otherwise (refused when nothing is bound).
- **Sensitive.** Timers aren't, by default. An admin who makes `timers.start` sensitive gets a proposal an adult
  confirms as usual, with nothing bound too.
- **Limits.** 1 second to 24 hours (seconds are rounded up), and at most 20 running or paused at once.
- **A provider's own timer.** When the bound provider that acts (Home Assistant) already has a timer with that name,
  in any case, or that id, `timers.start` starts that one there, as before. Any other name is a Den Dash timer, since
  a provider can only start a timer it already has.

## Chores Den Dash keeps

A to-do list doesn't repeat. Den Dash keeps chores itself ([ADR 0001](adr/0001-chores-den-dash-keeps.md)), as a list
called **Chores** (`chores`, provider `den-dash/chores`) on the `tasks` capability, the way it keeps timers. It gives:

- **Repeats.** A chore happens **once**, **daily**, on **weekdays** (Monday to Friday), **weekly** on chosen days, or
  **monthly** on a day of the month (1 to 31) or on each month's **last day**, optionally **by** a time of day, for one
  person, in **turns** or for anyone. Days are in the household's time zone.
  - **A day past the month's end falls on its last day.** A chore on the 31st is due on the 30th in April, June,
    September and November, and on the 28th in February (the 29th in a leap year). A chore on the 29th or 30th is due
    on February's last day too: the 28th, or the 29th in a leap year. So a monthly chore is due once every month.
  - Missed days, turns and streaks count a monthly chore's due days as they do any chore's: its days in between are
    not its days.
- **Each day's chore.** On a day it repeats, the chore shows as an open task with the id `chore-<id>-<YYYY-MM-DD>`, due
  that day (or at its time). Ticked off, it shows as done for the rest of the day. A once chore stays open until it is
  done: it shows as late after its day, and is never missed.
- **Missed days.** When a newer day of a chore comes, an earlier one left open is recorded as missed and leaves the
  board, so there is only ever one open chore of each. If Den Dash was off over several midnights, each day the chore
  was due meanwhile is recorded missed, once (at most a year back). A paused chore shows nothing, and its days are not
  recorded either way.
- **Where it shows.** After the bound provider's lists, or on its own with nothing bound, once the household keeps a
  chore. The chores card and per-person cards show it like any list. Like Den Dash's timers, it has no binding and so
  no audience: every display and agent that may read tasks sees it.
- **Done and Undo.** `tasks.complete_item` and `tasks.reopen_item` on one of these tasks are carried out by Den Dash,
  with nothing bound, through the same checks as any list's: grants, a display's audience and the rule that a display
  ticks off a chore only for a person whose role acts there, safe mode and the PIN. The event log records them as for
  any list (list `chores`, the task's id), so the ledger's rules find the task and its assignee. Only today's chore
  can be opened again, so a tick just before midnight can't be undone just after it (the chore was done; an adult can
  still sort it out). Nor can today's when a later day is on record already, as after the household's time zone
  moved back over midnight: only a chore's latest day is ever open.
- **Turns.** A chore with turns has two or more people in an order instead of one person. The schedule decides whose
  day it is, not who did it last: the chore's first due day is the first person's, its next due day the next
  person's, and so on round the order (a weekly or monthly chore's days count, the days in between don't; a paused
  chore's days don't take a turn). So whose turn the bins are on Friday is known ahead, and a missed turn doesn't stick
  to whoever missed it. Each day records its person when it comes, and that person is the task's `assignee`, so the rule that a
  display ticks off a chore only for a person whose role acts there follows the day's turn.
  - An adult can **swap** one day's turn to another of the household's people (today's while it's open, or a day
    ahead); that day only, and the order goes on as before.
  - An adult can **change the order**. It takes effect from the next day, starting with the new order's first person;
    today and the days gone by keep who they had.
  - A person **removed** from the household leaves every chore's turns, and the order goes on without them from
    where it was, so nobody gets two days in a row. A chore left with one person becomes that person's alone (with
    nobody, anyone's), their swaps go, and their day still open goes to whoever's day it is now.
- **Streaks.** A person's streak on a chore is how many of their days of it in a row were done, counting back from the
  latest day that is over. Today counts once it's done, and today still open doesn't end it; a missed day does (an
  undo makes the day not done). For a chore with turns only the person's own days count, and a paused chore's days
  count neither way. It is worked out from the days on record (at most a year back), never stored apart.
- **Coins.** A chore can have coins: a whole amount from 1 to 1,000,000 of a ledger unit (`ledger/coins`, the Chore
  coins pack's, unless it says another). Ticked off, it proposes `ledger.post` for the day's person (its assignee,
  or whoever's turn the day was) with the memo "Chore: " and its name, and the posting waits for an adult like every
  posting; an undo on the display withdraws it while it waits. Ticked off again that day, it proposes nothing more
  while those coins wait or were approved ([one proposal per chore and day](ledger.md#how-it-works)). An unassigned
  chore earns nothing, since a tick doesn't say who did it, and a chore without coins earns nothing either: the Chore
  coins pack's flat 5 coins are for chores on bound lists and give way on Den Dash's
  ([the ledger](ledger.md#a-chores-own-coins)).
- **What only Den Dash's chores show.** Each of its tasks also has `repeats` (`once`, `daily`, `weekdays`,
  `weekly: tue, fri`, or `monthly: 15` and `monthly: last`), `by` (`HH:MM`, when it has a time), `turns` for a chore with turns (`order`, the people, and
  `next`, the next 7 due days from today as `{day, person}`), `streak` (the assignee's) and `coins` (`{amount,
  unit}`, when it has some). An agent's `read` shows them, so "whose turn are the bins on Friday?" and "how long is
  Kit's streak?" take one read. A bound provider's items don't have them: Den Dash takes them off. The chores card and per-person cards show the streak beside a chore once it is 2 or more
  ("6 in a row").
- **Settings → Chores.** The signed-in admin sees every chore there: how it repeats, its time, who does it (one
  person, turns in order, or anyone), its coins, whether it is paused, today's state and the day's person's streak,
  and the days missed in the last two weeks. On the same page an adult:
  - **adds** a chore (its first day today or later: a day gone by is refused, as it is for `chores.add`), and
    **changes** one: its name, repeats and days (or its day of the month, shown as "monthly: 15th" or "monthly: last
    day"), time, person or turns (a new order applies from
    tomorrow; one person, or anyone, applies to today's chore too), and coins, in a unit the household's ledger
    declares (the Chore coins pack's `ledger/coins`, say: the page offers only those);
  - **pauses** and **resumes** it, and **removes** it after a confirm step (its days and swaps go with it);
  - **swaps** one day's turn of a chore with turns (that day only, today's or one ahead);
  - **names who did it**: today's chore (or a once chore's day), open or done, is marked done by the person named,
    and its coins are proposed for that person rather than the assignee, so an unassigned chore earns too. A tick
    of that day before it earns nothing more (its coins still waiting are withdrawn); once an adult has approved a
    day's coins, naming someone else is refused (correct it on the ledger).

  Each change is the admin's, written to the event log with ids, numbers and dates only, never a chore's or a
  person's name: `chores.added`, `chores.changed` (what changed; a new name is noted, not written),
  `chores.removed`, `chores.turn_swapped`, `chores.done_by` and `chores.brought_in`.
- **Bringing chores in from a list.** **Settings → Chores → Bring in chores from a list** picks a bound tasks list
  (Home Assistant's chores list, say) and first shows what it will add: how many, and each open item with its day,
  time and person, marking any whose name a chore already has. Bringing it in copies each open item as a chore that
  happens **once**: the text becomes its name, the due day its day and the due time its time (in the household's
  zone), and the assignee its person when it is one of the household's people (by id, or by name in any case), else
  nobody. Nothing in the list changes, and bringing the same list in twice makes duplicates. Then set the repeats,
  turns and coins on each. A list that can't be read just now says so, and nothing is brought in.
- **Agents.** `chores.add`, `chores.change`, `chores.remove` and `chores.swap_turn` are intents the core carries out
  (no binding). They are **sensitive**: an agent's request is a proposal an adult confirms on **Settings → Intents**,
  or with the PIN on the display it was asked from ([MCP](mcp.md#chores)). Adults hold them through `*`; an agent
  needs a grant (`chores.*`).
- **A household file.** A household file's `[[chores]]` sets them on a new install
  ([fixtures](../fixtures/README.md)), coins included; replacing the household keeps the chores as they are. The
  sample household keeps its chores this way (repeats, a turn chore and coins), so on the sample the list is always
  there and its ticks are saved. An export carries every chore, its coins, its days and its
  swaps.

## A card on a capability

In a card pack's manifest, set the card's `data` to the capability's id:

```toml
[[cards]]
id = "agenda"
name = "Agenda"
data = "calendar"
template = "cards/agenda.toml"
```

The template reads the data under the capability's id (`{{ calendar.events }}`), and where it came from under `source`
(`connected`, `label`, `binding`, `provider`). When nothing is bound, or the provider can't answer, the data is null
and `source.connected` is false, so the card can show an empty state rather than an error. `basic-cards/agenda` is
an example.

A card uses the capability's **default** binding, or the binding its settings name: `settings = { binding =
"school-calendar" }`. A named binding of another capability counts as no binding.

## An integration

An integration is declared in a pack's manifest:

```toml
[[integrations]]
id = "hub"
name = "Weather hub"
provides = ["weather"]
source = "static"
data = "data/weather.toml"

[[integrations.settings]]
key = "address"
label = "Address"
kind = "url"          # text, url, local_url, number, secret or choice (with choices = [...])
required = true

[[integrations.settings]]
key = "token"
label = "Access token"
kind = "secret"
```

| `source` | Where the data comes from | Status |
|---|---|---|
| `static` | A TOML file in the pack with one table per capability it provides, exactly those, each in its shape. Nothing runs. With `dates_from = "YYYY-MM-DD"`, every date and time in it moves by whole days so that day is today in the household's time zone (the built-in samples use it, so they never go stale). | Works now. Installable from a Git URL like any pack. |
| `component` | A WebAssembly component (`component = "….wasm"`, pinned by `component_sha256`) run in the sandbox. The host fetches for it (see [component integrations](#component-integrations)). | Runs for the built-in packs (`ical`, `home-assistant`, `immich`, `json-feed`, `music-assistant`, `mqtt-status`). Components in installed packs come with the installer's permission screen (D6); until then an installed pack's integrations must be `static`. |
| `connector` | A program outside the portal that pushes data in, proving it knows the binding's `push_secret` (a declared secret setting, at least 32 characters). | Works now: `POST /api/v0/push/<binding>` ([pushing data in](push.md)). The built-in `push` pack's `webhook` connector takes any capability. |

A provider's id is `pack-id/integration-id`. The built-in `sample-data` pack's `household` integration provides every
capability but `status` with the invented sample household's data, and its `lab` integration provides `status`,
`sensors`, `tasks` and `photos` with the invented sample lab's machines, jobs, sensors, runbook, experiment log and
cameras. An install started from a sample is bound to them from the start: the sample lab to the `lab` integration for
those four, the sample household to it for `status` only.
The built-in `ical` pack's `feeds` integration provides calendars from iCal addresses ([iCal](ical.md)), and the `immich`
pack's `photos` integration provides photos from an Immich server on the home network ([Immich](immich.md)).
The built-in `json-feed` pack's `public` and `local` integrations provide any capability from an internet address or an
address on the house network that answers with its data as JSON ([JSON feeds](json-feed.md)).

## Component integrations

A component integration runs in the WebAssembly sandbox with no network, files or secrets (D29). **The host does the
fetching for it**, so what it may reach is decided by the admin's binding, not by the component:

```toml
[[integrations]]
id = "feeds"
name = "iCal feeds"
provides = ["calendar"]
source = "component"
component = "ical.wasm"
component_sha256 = "…"                              # D5: the host refuses other bytes
poll = { settings = ["feeds"], every_secs = 900 }    # what the host fetches, and how often (at least 60 s)
expose_secrets = []                                  # secrets the component may see (none by default)
auth = { setting = "token", header = "Authorization", prefix = "Bearer " }   # optional: added by the host
```

- **Fetching.** Each setting `poll` names holds one or more `https://` addresses with host names, separated by spaces
  (at most 10). Every fetch goes through the egress layer: https only, **that address's own host and nothing else**
  (a redirect off it is refused), public addresses only (every resolved address is checked, in every spelling), at
  most 8 MiB, within 20 seconds. An `auth` header goes only to the host the request started at. **An `auth` setting
  may be optional:** when the admin leaves it empty, the host sends no header at all (not an empty one), so one
  integration can serve addresses with and without a token.
- **Addresses can be secrets.** A calendar's private address works like a password, so a polled setting can be
  `kind = "secret"`. Addresses are never logged, shown or passed to the component's error messages: a failure says
  which setting and position failed ("feed 2: HTTP 404"), and why, in fixed words.
- **The call.** The host calls the component's `render(input: string) -> string` with JSON:
  `{ "op": "fetched", "now", "settings", "state", "responses": [{ "setting", "index", "status", "body" } | { "setting", "index", "error" }] }`.
  `settings` leaves out every secret unless `expose_secrets` names it. The component answers
  `{ "data": { "<capability>": … }, "state": …, "error": … }`, each part optional; `state` (up to 256 KiB) comes back
  on the next call.
- **Checked, then cached.** `data` is checked against the capability's shape, like a static pack's, and cached per
  binding. Cards read the cache and never wait on the sandbox. A poll that fails keeps the last good data; the card
  then sees `source.stale = true` and `source.updated` (when the data was fetched). Before the first poll, a card
  shows its empty state.
- **A few at a time.** Due bindings are polled at most 4 at once, longest waiting first, each on its own: a slow
  service delays only its own binding, and a binding still being polled isn't started again.
- **Limits per call:** 5 seconds, 256 MiB of memory, 4 MiB of answer, and the component host's other limits (D30). The
  component is compiled once, in a separate process, and cached under its hash (D28).
- **Prebuilt (D5).** First-party components are built from `components/` in this repository by
  `components/build.sh`, with the compiler version pinned and paths remapped, and CI checks that each committed `.wasm`
  is byte for byte what its source builds to and what its manifest pins.

- **A service on the house network.** A polled setting of kind `local_url` is one admin-bound address: the host
  fetches `poll.paths` under it (`poll = { settings = ["address"], paths = ["/api/albums"], every_secs = 900 }`)
  through the local-endpoint rules (exactly that scheme, host and port; no redirect off it; checked before every
  connection), and such a poll may run as often as every 15 seconds.
- **Asking for more.** A component may answer `"fetch": [{ "setting", "path" }]` for paths it only knows once it has
  read the first answers (an album's id, today's date). The host fetches them under that `local_url` setting's
  address (only there) and calls it again with `round` 2, then 3 and 4 at most, each with at most 32 fetches. Responses
  carry the `path` they answer. Each goes out with the integration's `auth` header, to whatever path under that
  address the component names, so asked fetches are on the list below for installed components.
- **Pictures** (`media = { setting, path, sizes }`). The host serves the pictures a component lists at
  `/media/<binding>/<id>` (and fills in each photo's `url`): when a display asks, it fetches `path` with `{id}` and
  `{size}` filled in under the `local_url` address, with the `auth` header, and passes on only PNG, JPEG, GIF or WebP
  images, recognised by their bytes, of at most 2 MiB. Only ids the binding currently lists are fetched, and only for
  whoever may see the binding (the signed-in admin, or a paired screen whose audience may). Pictures fetched are kept
  in memory for 15 minutes (16 MiB at most, least recently used dropped first), at most 4 are fetched at once, and a
  request that can't get a turn within 10 seconds gets `503` with `Retry-After`, so a wall of displays can't
  stampede the service. An optional `large` names the size an enlarged picture is loaded in once a person zooms into it
  (`?size=large`): at most 12 MiB, not kept in memory, and a picture the service has no such size of stays as it is.
  An optional `clip` (D52) names the path a photo's clip streams from (`{id}` once), served at
  `/media/<binding>/<id>/clip` for an id the component lists with `clip = { seconds }`: to the same people, under the
  same address and `auth` (a paired screen only where its display shows clips from that binding), with a screen's
  single byte range passed on, the answer passed back as it comes (no redirect followed, only MP4, WebM or QuickTime
  video, at most 512 MiB, at most 3 at once for one display and 8 for the install).
- **Pictures over a connection** (`media = { setting, path }` with a `connection`). Here `path` is a plain, named prefix
  (no `{id}`, sizes, `?` or dots), and `setting` is the connection's address. The component answers with `media`: for
  each item (a player's id), the picture's path or address. The host keeps only those on the connection's own scheme,
  host and port whose path is the prefix or plain levels under it (any query after), gives each an id of its own, and
  fills in the item's `art_url` (`/media/<binding>/<id>`) for each binding. The route serves only those ids, as above.

### Holding a connection

Some services push changes as they happen instead of being polled (Home Assistant). A component can't hold a socket:
every call is a fresh instance with no network. So **the host holds the connection** and offers it to any component
the same way (D1: a first-party integration gets nothing a third-party one couldn't):

```toml
connection = { kind = "websocket", setting = "address", path = "/api/websocket",
               auth = { setting = "token", first_message = '{"type":"auth","access_token":"{secret}"}' } }
```

- **Where it connects.** `setting` names a `local_url` setting, so the address is the one the admin bound, with all of
  its rules (below). The host adds `path` and dials `ws://` or `wss://` to exactly that scheme, host and port,
  resolving and checking the name again before every connection.
- **Signing in.** With `auth`, the host writes `first_message` right after the handshake, with `{secret}` replaced by
  the secret setting's value (escaped as JSON string text, so a token can't change the frame's shape). The component
  never sees the token, and is told of the connection only after it.
- **The calls.** The component is called once per event: `{ "op": "open" }`, `{ "op": "message", "text" }` for a
  frame that arrives, `{ "op": "messages", "texts": [...] }` for frames that arrived together while the last call
  ran (up to 256, in order: a busy service costs one call per batch), and `{ "op": "closed", "reason" }`. Each call
  also carries `now`, `settings` (without secrets) and `state`, as for polling; a connection's `state` may be up to
  4 MiB. It answers `{ "data", "state", "send": [frame, …], "error", "stop" }`, each part optional; the host writes
  the `send` frames (at most 256, each up to 64 KiB). Inbound frames over 16 MiB close the connection.
- **Stopping.** `"stop": true` ends the connection and it is not dialled again until the binding's settings change.
  A component says it when the service refuses the sign-in: retrying a wrong token is a failed login each time, and
  a service may ban the address.
- **One connection per service.** `data` may hold every capability the integration provides. Bindings of the same
  integration with the same settings share one connection (lights and weather from one Home Assistant are one
  socket), and each reads its own capability from it.
- **Staying up.** After a drop, the host dials again with jittered backoff (1 s doubling to 60 s). A ping every 30 s,
  and no traffic for 75 s, counts as a dead link. While the connection is down, cards keep the last data, marked
  stale, and the reason (a refused token, say) is shown in fixed words.
- **Actions.** A card's intent on such a binding calls the component with `{ "op": "act", "intent", "params" }`; it
  answers with the frames to send, or an `error`, which the request returns. While the connection is down, actions
  fail rather than wait.
- **Actions that wait for the service's answer** (a search). When one of an intent's `on_act` patterns names a field
  `{reply}` (`message_id = "{reply}"`), the action waits for the service's reply and returns it:
  - the host gives the action a fresh key, `{ "op": "act", …, "reply": "<key>" }`, and the frame the component sends
    must carry that key in the `{reply}` field (any other value is refused, and nothing is sent);
  - when the service answers, the component reports it on that `message` call:
    `"replies": [{ "to": "<key>", "result": … }]`, or `{ "to": "<key>", "error": "…" }`;
  - the action then returns `{ "sent": n, "result": … }`, or the error in plain words.

  Only a reply to a key the host gave out and still waits on counts, once, and only on a call for something the service
  sent. The wait is bounded: 10 seconds ("the service didn't answer within 10 seconds"), a result of at most 64 KiB,
  and a dropped connection ends it at once. `{reply}` is for action patterns only.
- An integration either polls or holds a connection, not both.
- **What it may send on events.** The connection's `on_events` lists the frames a component may send when it hears
  from the service (`open`, `message`, `closed`). Each entry is a pattern of exact string fields:

  ```toml
  on_events = [
    { type = "get_states" },
    { type = "call_service", domain = "todo", service = "get_items" },
  ]
  ```

  - **Matching.** A frame passes only if it is a JSON object whose fields equal every field of one pattern. Anything
    else is refused: not sent, logged by its `type`, and reported on the binding's cards for as long as the
    connection lasts.
  - **Limits.** With no `on_events`, nothing may be sent on an event. At most 32 patterns of up to 8 fields each.
  - **What goes out** is the frame as checked, written out again (one value per key), not the component's own text.
  - **Actions have their own list.** Frames that carry out an action (op `act`) are held to `on_act`: the patterns
    each intent may send, by intent name. An action whose frames don't all match is refused, nothing is sent, and
    the refusal is logged and shown on the cards. An intent with no entry can't send anything. Actions only run
    after the intent passed its grants, and a sensitive one only after an adult confirmed it (D44). So a component
    can't turn a granted intent into another kind of call.
  - **The target is pinned too.** A pattern's key may be a dotted path into the frame (`target.entity_id`), and in
    `on_act` its value may be `{params.<name>}`: the frame's field must then equal that parameter of the intent, as
    the intent's checks passed it. So a granted `lights.activate_scene` for one scene can't be answered with
    another scene:

    ```toml
    "lights.activate_scene" = [{ type = "call_service", domain = "scene", service = "turn_on", "target.entity_id" = "{params.scene}" }]
    ```

    Only `on_act` patterns may name parameters, and only ones the intent declares.
  - **Action patterns are closed.** Every field an action's frame carries, apart from a top-level `id`, must be one
    its pattern names, so a second target (`target.area_id` next to a pinned `target.entity_id`) or an extra change
    can't ride along. A field whose value the action can't fix in advance is named with `{any}` (any text or
    number). Home Assistant's `timers.start` looks its timer up by name, so the timer is `{any}` and its duration is
    pinned. Numbers match by their text: `{params.brightness}` matches `30`. An action's frame may have no key with a
    dot in it, so a literal `"target.entity_id"` key can't pass for the pinned path. Event patterns stay open.

    ```toml
    [integrations.connection.on_act]
    "lights.turn_on" = [{ type = "call_service", domain = "light", service = "turn_on" }]
    ```
- **Built-in packs only, for now (a hard gate).** Only built-in packs may run connection components. Nothing may let
  an installed pack's connection component load (an installer permission screen, D6, or anything else) without all
  three of the checks above:
  - `on_events`;
  - `on_act`;
  - action targets pinned to the intent's parameters wherever the target matters.

#### An MQTT broker (read-only)

A connection of `kind = "mqtt"` subscribes to topics on a broker on the house network (a lab's status feed, say).
It only reads: Den Dash never publishes.

```toml
connection = { kind = "mqtt", setting = "broker", topics = "topics",
               login = { username = "user", password = "password" } }
```

- **Where it connects.** `setting` names a `local_url` setting holding `mqtt://` or `mqtts://` (ports 1883 and 8883
  by default), with every rule of a bound address. The host resolves and checks the name before every connection;
  for `mqtts` it verifies the broker's certificate, with no way to turn that off. A broker address is refused for
  any other setting, and a web address for this one, when the admin binds.
- **Which topics.** `topics` names a text setting where the admin lists the topic filters, separated by spaces or
  commas: at most 16, each up to 128 bytes, `+` only as a whole level, `#` only as the last level, at least one named
  level (`lab/+/temp` and `lab/#`, never `#`, `+/#` or `+`, which are the whole broker in disguise), and nothing
  starting with `$`. Every message's topic is checked against them again,
  whatever the broker sends.
- **Signing in.** With `login`, the host signs in with the text user name and secret password settings it names; the
  component never sees the password. Give both or neither.
- **The calls.** The component hears `open`, `message` with `text` set to `{"topic", "payload"}` (the payload as
  text), and `closed`, as above. A message over 64 KiB ends the connection (it is dialled again with backoff).
  Subscriptions are at QoS 0; a QoS 1 message is acknowledged.
- **Nothing goes out.** An mqtt connection takes no `path`, `auth`, `on_events` or `on_act`. Frames a component
  answers with are refused and shown on its cards, and actions on such a binding fail.

  A manifest an installer accepts must declare them, and any change that loosens this must keep all three, and say
  so.
- **Before installed packs run any component (polled ones too).** The paths a component asks the host to fetch
  (`fetch`, above) need a declared limit first, such as path patterns in the manifest: each goes out with the host's
  `auth` header to any path under the bound address.

The built-in `home-assistant` pack's `hub` integration uses this ([Home Assistant](home-assistant.md)), as does the
`music-assistant` pack's `server` integration ([Music Assistant](music-assistant.md)). The `mqtt-status` pack's
`broker` integration holds an MQTT connection ([MQTT status](mqtt-status.md)).

## Binding, on the settings page

1. On the machine running Den Dash, run `den-dash admin code`. It prints a one-time code, valid for 15 minutes.
2. Open `/admin` and enter it. That starts an admin session for 12 hours, kept in an `HttpOnly`, `SameSite=Strict`
   cookie and stored only as a hash. Behind a proxy that serves Den Dash over https and says so (`X-Forwarded-Proto:
   https` or `Forwarded: proto=https`), the cookie is also `Secure`.
3. `/settings` lists every capability with its bindings. Choose a provider for a capability, fill in the settings it
   asks for, and save. The first binding of a capability becomes its default.

- Settings are checked against what the provider declares: required ones, kinds, and choices.
- **A secret is stored, and never shown again**, not on the page, not in the API and not in the event log. Leaving a
  secret empty when editing keeps the stored one, unless the edit changes the binding's address (a `url` or
  `local_url` setting): then every secret must be typed again, so a saved token is never sent to a new address. Den
  Dash remembers which settings were saved as secrets, so one stays hidden even if a later version of the provider's
  manifest stops declaring it secret.
- **A `local_url` setting is the one way to reach the house network.** Integrations otherwise reach only public
  addresses over https. A service at home (a music server, a home-automation hub, a photo library) usually has a
  private address, so its integration declares its address as `kind = "local_url"`, and the admin fills it in. Den
  Dash then connects to exactly that scheme (`http`, `https`, `ws` or `wss`, or `mqtt` or `mqtts` for an MQTT broker,
  which takes no path), host and port, and nothing else
  private:
  - a redirect elsewhere is refused;
  - the name is resolved and checked again before every connection;
  - unspecified, multicast, broadcast and link-local addresses (where cloud metadata services live) are never
    contacted, even when bound;
  - a user name or password in the address is refused (use a `secret` setting for the token, which the host adds to
    each request);
  - loopback is allowed, for a service on the same machine; it can reach anything else listening there, Den Dash
    included, so bind only a service you mean to;
  - with `https` or `wss`, the service's certificate must be trusted by the machine running Den Dash; a service with
    a self-signed certificate needs plain `http` or `ws` for now;
  - error messages name only the scheme, host and port, never a path or query.

  Den Dash may poll a `local_url` service every 15 seconds, more often than the once a minute allowed for public
  addresses.
- **Who may see a binding's data** is set on its edit form, under **Who may see it**: the capability's default, or only
  the roles you tick (adults, children, guests, and agents and robots).
  - **The defaults:** lab status goes to adults and service actors, and who's home and away to the household and
    service actors. Everything else goes to anyone a display shows to.
  - **Where it applies:**
    - a display shows the binding's data only if everyone it shows to may see it;
    - an agent reads the data only if its roles may.
  - **Where it shows:** Settings shows a set audience under the binding.
  - **Logged:** a change is logged as `binding.audience_set`.
  - **New bindings:** a new binding starts on the default.
- Every change is a same-origin form `POST` and is written to the event log with the provider's name, never the
  settings.
- `GET /api/v0/bindings` lists the bindings, with secrets redacted, to a signed-in admin only (`401` for nobody,
  `403` for an agent or a screen).

This interim admin access is replaced by people, roles and grants when intents arrive (milestone 1 step 2), and by
pairing and PINs for displays (step 10).
