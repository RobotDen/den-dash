# The agent surface (MCP)

Agents and robots reach Den Dash through its Model Context Protocol (MCP) server. They
read what the household's displays read and ask for what a finger on a card can ask for, through the same door:
the same [intents](intents.md), grants, sensitivity rule and event log (D18, D44). Nothing here is specific to one
agent: a chat assistant, a voice assistant and a robot are each one more **service actor** in the household (D17,
D22), with grants an admin gives them.

## Set it up

1. **A service actor.** On **Settings → Household**, add the agent or robot as a person with role **service**
   (kind *agent* or *robot*). The sample household has one, `house-helper`.
2. **Its grants.** On **Settings → Intents**, give that person the intents it may ask for (`lights.*`,
   `tasks.add_item`, ...). A service actor has no grants until an admin gives some.
3. **A token.** On **Settings → Agents and robots**, issue a token for it. Optionally the token **acts for** a person
   (an agent on someone's phone, say): it may then do only what both the agent and that person may do, and it sees
   only what both may see. The token is shown once; Den Dash keeps only its hash. Revoke it there and it stops
   working at once.
4. **Connect.** Point the agent's MCP client at `http://<your den dash>/mcp` (streamable HTTP) with the header
   `Authorization: Bearer dd_agent_...`.

Issuing and revoking tokens are the core intents `tokens.issue` and `tokens.revoke`: sensitive, done only by an adult
on the settings pages. An export leaves the tokens out ([operations](operations.md)); issue them again after a
restore.

**Fixed sentences without the assistant.** Home Assistant's sentence triggers can call this surface directly, as a
service actor granted only a few everyday intents: see [Home Assistant](home-assistant.md#fixed-sentences-when-the-assistant-is-down).

## The transport

- `POST /mcp` takes one JSON-RPC 2.0 message and answers with one JSON response (`application/json`). Batches are
  refused. Notifications (`notifications/initialized`) are answered `202 Accepted` with no body.
- There is no server-sent stream and no session: `GET /mcp` answers 405.
- Protocol versions `2025-11-25`, `2025-06-18` and `2025-03-26`; `initialize` answers with the version the client
  asked for when it is one of these, else the newest.
- Methods: `initialize`, `ping`, `tools/list`, `tools/call`.
- No token, an unknown one or a revoked one: `401` with `WWW-Authenticate: Bearer`. A request carrying an `Origin`
  header from another site: `403` (a web page can't use a browser to reach it).

## The tools

`tools/list` returns what this token may call: three lookups, then one tool per intent it is granted. An intent it
isn't granted is not listed, and calling it anyway is refused and logged.

| Tool | What it does |
|---|---|
| `discover` | Call it first. Who you are (and who you act for), where you are, the current state of every capability you may see, the intent tools you may call (each marked sensitive or not), and your proposals still waiting. One call (D39). |
| `read` | One capability's current state (`{"capability": "lights"}`, optionally `"binding"`). |
| `proposal` | What became of a proposal you made: `proposed`, `confirmed`, `declined` or `expired`. |
| `lights_turn_on`, `tasks_add_item`, ... | One intent each (not the assistant's own `assistant.ask`: see [the assistant](assistant.md)): its name with `_` for `.`. Parameters as in [intents](intents.md), plus an optional `binding`. |

**While an assistant answers on a display.** A service actor named as a display assistant's **Service actor**
([the assistant](assistant.md)) is held, while it answers an ask on a display, to what that display's audience may do
and see: `tools/list` and `discover` list only the intents the display's `audience.act` roles may also do, other
intents are `denied` with the reason, and a binding the display's audience may not see is not shown. The hold lasts
until the assistant's answer has ended (read to its end even if the screen has gone), and a while after: a few seconds
after a normal end, and after an error or a timeout until five minutes from the question and at least a minute more
(about six minutes after a timeout). Outside an ask, nothing changes.

**Where you are.** `discover`'s `context.place` comes from the presence capability: the place it gives for the agent
itself (a robot a provider tracks), else for the person the token acts for. When neither is placed, it says so.

### Dates and times

Read "today" and "now" from Den Dash, never from a time in UTC or from the agent's own clock: in the evening, west of
UTC, UTC's date is already tomorrow.

- `discover`, and `read` of `calendar` or `timers`, carry `time`: the household's time zone (the one chosen on
  **Settings → Time zone**, else the machine's, else UTC), the local date and time in it, and its offset:

  ```json
  "time": { "zone": "America/Denver", "now": "2026-12-05T19:30:00-07:00", "date": "2026-12-05",
            "weekday": "Saturday", "utc_offset": "-07:00" }
  ```

- `utc_offset` is the household's offset **at this moment**, nothing more. Across a daylight-saving change it is
  different: in America/Denver it is `-07:00` in December and `-06:00` in July. To turn any other time into the
  household's local time, convert with `zone` (an IANA name your date library knows), never by adding `utc_offset`.
- **A timed event** (`"all_day": false`) has `start` and `end` as RFC 3339 times with their own offset, as its
  calendar gives them: `Z` (UTC) or another offset is common. Convert to the household's zone, with `zone`, before
  saying which day or hour it is.
- **An all-day event** (`"all_day": true`) has `start` and `end` as dates (`YYYY-MM-DD`), meant in the household's
  zone, and `end` is the day *after* its last day: an event on the 5th alone is `"start": "2026-12-05",
  "end": "2026-12-06"`.
- **A timer**'s `ends_at` is an RFC 3339 time; `remaining_seconds` needs no zone.
- **Setting a timer** (`timers_start` with `name` and `seconds`) always works, with no binding: Den Dash keeps it
  itself (or, when the bound provider already has a timer by that name, starts that one there), and `read` of `timers` lists it beside any bound provider's ([timers Den Dash keeps](capabilities.md#timers-den-dash-keeps)).
- The assistant's first message says the same date, time and zone in a sentence ([the assistant](assistant.md)).

Known separately: an iCal binding writes its timed events in its own `time_zone` setting, UTC unless set, not in the
household's zone. The times are still right (each carries its offset); only their offset differs.

**Task lists.** The tasks tools (`tasks_add_item`, `tasks_complete_item`, `tasks_reopen_item`, `tasks_remove_item`)
take `list` as the list's name as `read` shows it, in any case (`"reminders"` for "Reminders"), or as its id
(`todo.reminders`). When the household has only one list, `list` may be left out. A name that matches nothing, or a
missing `list` with several lists, is `denied` with the lists there are, as `Name (id)`, so one more try can get it
right.

**Media players.** The media tools (`media_player_play`, `media_player_pause`, `media_player_next`,
`media_player_previous`, `media_player_set_volume`) take `player` as the player's id from `read`, or its name as
`read` shows it, in any case (`"kitchen speaker"` for "Kitchen speaker"); the provider always gets the id. A player
that reports no hardware address can have an id of zeros: it is still its id. A name that matches no player is
`denied` with the players there are, and a name two players share is `denied` with those two, each as `Name (id)`.
`media_player_play_item` also takes `item`: an item's id from `read`'s `library` (or from a search), as it is, or its
name as `read` shows it, in any case (`"sunday morning"` for "Sunday morning"). **A name the library doesn't have is
searched for** (`media_player.search`, as the same agent, so it needs that grant too) and the best match is played, in
the one call, in three tiers: (1) an item called exactly that (any case), an artist before an album, a playlist, a
track, then a radio station; else (2) one called that and then a version (`"Sample Song - Remastered 2015"`, `"(Live)"`,
`"[Deluxe]"`, as catalogs name them), a track before an album, a playlist, an artist; else (3) the search's own first
result. Within a tier and a kind, the search's own order. The answer's `played`
says what it was (`kind`, `name`, `id`, and `by` when the search gives it), so the assistant can say it ("playing
Sample Band, the artist"); an item named from the library comes back the same way. A name the search finds nothing for is
`denied` with the library's choices (at most 20 listed); so is a name the library has twice, and, without the search's
grant, any name the library doesn't have. The item replaces what the player was playing.
An item id is `<catalog>://<kind>/<id>`: a catalog such as `library`, `spotify` or `spotify--a1b2`, a kind of track,
album, artist, playlist or radio, and the item's own id (`library://playlist/12`). **An address is never an item:**
`http://…`, `https://…`, `file://…` and the like are refused, from any caller, so nobody (and no assistant talked into
it) can make the media server fetch an address on the house network or the internet.

**Hiding a photo.** `photos_hide` takes `photo`, a photo's id as `read` shows it, and hides it: no card shows it again.
While the agent answers a question on a display, it may leave `photo` out: then it is the photo that display's screen
was showing when the question was asked ("never show this picture again"), as the screen reported it, even if the
picture show has moved on since. With no such photo, the call is `denied`. Nothing changes in the photo service, and
an adult can show the photo again on **Settings → Photos**.

**Reminders.** `tasks_add_item` takes an optional `due`: a day (`2026-12-08`), or a time. A time with no offset
(`2026-12-07T21:30`) is the household's, as `discover`'s `time` gives it, so "remind me in an hour" is `time.now`
plus an hour, written without the offset. A time with an offset (RFC 3339) is taken as it says. Den Dash passes it on
with the household's offset (Home Assistant's `due_date` or `due_datetime`), and the Tasks card shows it with the
time.

**Calendar events.** `calendar_add_event` takes `title`, `start` and an optional `end`. A day (`2026-12-07`) is an
all-day event that ends the next day unless `end` says otherwise; a time is read as `due` is (the household's when it
has no offset) and ends an hour later. `start` and `end` are both days or both times, and the end comes after the
start. The event goes to the calendar an adult picked on **Settings → New calendar events**, and naming another binding
is `denied`, as is a call that leaves the calendar out while none is picked. An optional `calendar` may name that
picked calendar, or, only while the assistant is answering a question on a display (a chat card or its voice), the
calendar that display's dinner card shows: "dinner tonight is soup" goes on the dinner card, through the binding that
card reads. Any other calendar is `denied`, and so is a dinner calendar named by an agent that isn't answering on a
display. A proposal for it (when a household holds new events for an adult) names the calendar, and is confirmed only
while it is still that display's dinner calendar ([the dinner recipe](assistant.md#recipe-whats-for-dinner)). The
result carries a `note`: Den Dash doesn't undo it by itself, and a wrong one is taken back with
`calendar_remove_event`. That tool takes `event`, an event's id from `read` (`calendar.family/<uid>`), on the same
calendar only. It is sensitive, so the answer is a proposal an adult confirms. An event with no uid (a repeating one,
or one from a Home Assistant before 2026.5) can't be removed this way, and the call is `denied`, saying so.

**What each intent tool says (D39).** Its description names the related tools of the same capability and the read
tool, says when not to call it, and says whether it is sensitive. `_meta` carries `den-dash/intent` (the intent's
name) and `den-dash/sensitive`.

**Results.** Every result has `structuredContent` and the same JSON as text:

| `status` | `isError` | Meaning |
|---|---|---|
| `executed` | false | Carried out; `result` is the provider's answer. |
| `proposed` | false | Sensitive: **proposed, awaiting confirmation**. Nothing has happened. `proposal` is its id; check it with the `proposal` tool. The same proposal asked for again while it waits (same intent, arguments and display) isn't made twice: the answer is that one's id, with `already_waiting` true. |
| `denied` | true | Not granted, a bad parameter or an unknown binding; `reason` says which. |
| `failed` | true | Allowed, but the provider failed. |

## Sensitive intents wait for an adult

A sensitive intent (deletions now; locks, doors, garage, alarm, cameras, money, messages outside the house as those
capabilities arrive) is never carried out through an agent. It becomes a proposal, and an adult confirms or declines
it on **Settings → Intents**, the same list every proposal goes to. One made by a display's assistant while it answered
that display's question may also be confirmed there with the display's PIN ([the assistant](assistant.md)). Proposals expire
after 15 minutes.

The core's own changes (settings, grants, people, plugins, tokens) are not on this surface at all: they are made only
on the settings pages, by an adult. The ledger's `ledger.post` is, as `ledger_post` (no binding; `amount` a whole,
non-zero number): it is sensitive by default (D44), so an agent only proposes a posting, for an adult to confirm; keep it so ([ledger](ledger.md)).
Rewards are not on it either: asking for one is a person's own, at the wall with their PIN, so `rewards_request` and
`rewards_withdraw` are refused to any agent whatever it is granted, and an adult decides `rewards.decide` on
Settings or at the panel ([ledger](ledger.md#asking-at-the-wall)).

An agent may only propose a note ([notes](notes.md)), with `notes_write`: an adult confirms it first, and it then shows as
from that agent. It can't read notes, draw or dismiss. Nor can it read practice decks or anyone's
progress, or answer for them ([practice](practice.md)).

### Chores

The chores Den Dash keeps ([capabilities](capabilities.md#chores-den-dash-keeps)) are read with `read` of `tasks`, and
ticked off with `tasks_complete_item`. Changing them is four tools, all **sensitive**: each only proposes the change,
for an adult to confirm on **Settings → Intents** (or with the PIN on the display it was asked from), and its tool
description says so. Grant them with `chores.*`.

| Tool | Parameters |
|---|---|
| `chores_add` | `name`, `repeats` (`once`, `daily`, `weekdays`, `weekly`, `monthly`); optional `days` (`"tue, fri"`, for weekly), `day_of_month` (for monthly: a whole number from 1 to 31, or `"last"`; a day past a month's end falls on its last day, so 31 is the 30th in April and the 28th or 29th in February), `by` (`HH:MM`), `person` (an id) or `turns` (ids in order, `"juniper, pip"`), `coins` and `unit` (a declared unit; the usual one if left out), `day` (its first day, today or later; today if left out) |
| `chores_change` | `chore` (its id: the `<id>` in a task id `chore-<id>-<day>`); any of `add`'s (`day_of_month` alone makes it monthly; `repeats` `monthly` alone keeps the day a monthly chore has), plus `paused` (`yes` or `no`) and `clear` (`by`, `coins`, `person`) |
| `chores_remove` | `chore` |
| `chores_swap_turn` | `chore`, `day`, `person`: that day only |

A request that doesn't hold (no such chore or person, a unit the ledger doesn't declare, a weekly chore without days, a
monthly chore without its day or with a day that isn't 1 to 31 or `last`) is `denied` at once, in fixed words that never
repeat what was sent; the store checks again when an adult confirms.

## The log

Every request, through any tool, goes to the event log with the actor written as
`person:<service actor> (token <id>)`, or `person:<service actor> (token <id>, for person:<id>)`: `intent.executed`,
`intent.failed`, `intent.proposed`, `intent.denied`, and `intent.confirmed` when an adult answers. A revoked token
that is tried again is logged as `agent.refused`; issuing and revoking as `tokens.issued` and `tokens.revoked`.

## An example

```sh
# DEN_DASH_TOKEN holds the token from Settings → Agents and robots.
curl -s http://den.example:8080/mcp \
  -H "Authorization: Bearer $DEN_DASH_TOKEN" -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"lights_turn_on","arguments":{"light":"kitchen"}}}'
```

## Robots

A robot is the same: a service actor of kind *robot*, with grants and a token, acting through the same intents a finger
on a card uses (D22). When a presence provider places it, `discover` says where it is.
