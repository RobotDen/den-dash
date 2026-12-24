# ADR 0007: A clean-up sprint

- Status: accepted, 2026-12-24, with the changes in "As built"
- Date: 2026-12-20
- Builds on: D34 (scene rules), D16 (the ledger), D44 (sensitive intents wait for an adult), D48 (chores Den Dash
  keeps, ADR 0001), D49 (a person's own PIN at the wall, ADR 0004) and D59 (everyday taps while locked)
- Decision: D54

## Context

A household's chores are done one at a time, when someone gets to them. A **clean-up sprint** is everyone at once,
for a few minutes against a clock: the displays switch to a sprint scene showing each person's open items and the
time left, the house helps (a spoken start, music, lights), and items done in the sprint can earn a bonus.

The ruling (2026-12-20):
- **`chores.start_sprint`** (a list or chores, and minutes) starts a Den Dash timer and sets a sprint value that scene
  rules read, so displays switch to a sprint scene (each person's open items, the time left).
- **A ledger rule** can pay a bonus for items done in the sprint.
- **House effects** go through Home Assistant actions a pack declares: a spoken start, a minutes-left and an end
  announcement on the display's speaker, music on, and lights.
- **No locking of TVs or computers.** That would need a ruling of its own.

## Decision

### Starting and stopping

- **`chores.start_sprint`** takes:
  - `minutes`, a whole number from 5 to 60;
  - optionally `list`, a list's id: Den Dash's own **Chores** (the default) or a bound list (a grocery list makes a
    tidy-the-pantry sprint possible);
  - optionally `chores`, ids of Den Dash's chores, to narrow the sprint to those. With both, `chores` wins and `list` is
    the Chores list.
- **`chores.stop_sprint`** takes nothing and ends the running sprint early.
- **Not sensitive.** Unlike the other `chores.*` intents, which change chores and wait for an adult, these two change
  nothing lasting: a timer, a scene, and the house effects the sprint's pack allows. A sprint's bonus is still a
  `ledger.post` proposal, which an adult approves (below). An admin can still make either sensitive on
  **Settings → Intents**, as any intent.
- **Who may:**
  - adults through `*`;
  - children by default: `chores.start_sprint` and `chores.stop_sprint` are added to the child role's defaults;
  - guests may not;
  - agents only when granted on **Settings → Intents**.
- **On a display:** a display acts with its audience's grants (D32), so a family board can start one. With D59's
  everyday taps it can do that while locked, which is the point: a parent taps **Start a 15-minute sprint** on the
  board.
- **Who started it** is the actor, logged as usual: `display:<id>`, `person:<id> (at display:<id>)`, an adult, or an
  agent.

### One sprint at a time

There is **one sprint per household at a time**:
- the house effects (music, lights, the announcement) are the household's;
- two sprints would fight over the same speakers and the same scene.

Starting one while another runs is refused in plain words ("a sprint is running until 18:40: stop it first"). Nothing
is queued.

### The sprint's state

- **A new `sprints` table** in the next schema version:
  - `id`, `started_at`, `ends_at` and `ended_at` (null while running);
  - `end_reason`: `time`, `stopped` or `restored`;
  - **who started it,** as structured fields, never a log name read back (ADR 0004): `started_kind` (`display`,
    `person_at_display`, `person`, `admin` or `service`), `started_display`, `started_person`, and for an agent or a
    robot `started_token` (its token's id). The actor is rebuilt from these fields whenever an effect runs;
  - `started_by`: the actor's log name, for showing only;
  - `scope`: JSON, the list and, if given, the chore ids, fixed at the start;
  - `timer`: the id of its Den Dash timer.
- **The countdown is a Den Dash timer** named "Clean-up sprint" (`crate::timers`). The timers card, its chime and its
  countdown work as for any timer. Ending the sprint early cancels the timer. Cancelling the timer some other way (a
  Timers card's **Cancel**, `timers.cancel`) ends the sprint as `stopped`, and is refused, saying "this timer is the
  sprint's: stop the sprint", unless the actor may `chores.stop_sprint` (a guest has `timers.*` but may not stop a
  sprint).
- **The end:** a Den Dash timer is simply done once its time has passed. The sprint's end is checked in the server's
  five-second background loop, beside the ledger's scan. At `ends_at` the sprint ends as `time`, and its end
  effects run once.
- **A restart** keeps a running sprint (it's in the database). A sprint found more than a minute past its `ends_at`
  when the server starts (it was down when the time ran out) ends as `time` **without its end effects**: nothing
  announces "sprint done" hours late. Its `sprint.ended` says `late: true`. A **restore** ends any running sprint as `restored`:
  the clock moved on, and the house shouldn't announce a sprint nobody started.

### What scene rules read

Two new names for a rule's `when` (D34), beside `idle_seconds`, `scene`, `hour`, `minute` and `weekday`:
- **`sprint`:** true while a sprint runs, and for 60 seconds after it ends, so the screens can show the result.
- **`sprint_seconds_left`:** whole seconds until it ends; 0 when none runs.

The day board template gains a **Sprint** scene and a first rule `{ when = "sprint", show = "sprint", back = "clear" }`.
"Back on clear" brings each screen back once the 60 seconds after the end have passed.

The rule waits as every rule does: it doesn't move a screen used in the last minute. **The display that started the
sprint** goes there at once, because the answer to its tap names the scene (`show: "sprint"`), as a scene button
does. The others follow within the rules' usual ten seconds, unless they are in use.

### What the sprint scene shows

A new **`sprint`** card in the first-party card pack, on the tasks capability:
- **The time left,** large, counting to the second (the countdown widget on the sprint timer's `ends_at`).
- **Each person's open items in the sprint's scope,** one column per person who has some, by assignee. A chore with
  turns is the turn-holder's that day. Items with no assignee are under **Anyone**.
- **Done in this sprint:** an item ticked during it stays in its column, ticked and marked, so progress shows. Items
  done before the sprint aren't shown.
- **Each open item has Done.** It's the same `tasks.complete_item` as everywhere, with its Undo, the same rules
  (D37's assignee rule, D59's while locked) and the same credit (D49: the person the screen is unlocked as, else
  the assignee).
- **Stop the sprint** (`chores.stop_sprint`).
- **After the end, for 60 seconds:** "Sprint done" or "Sprint stopped", with how many items each person did. Then the
  rule lets the screen go back.

The card reads the sprint itself from a `sprint` value that Den Dash puts **only in the sprint card's data**, while one
runs or has just ended: `id`, `ends_at`, `ended` and `end_reason`, and per person the ids of the items done in it.
The sprint card reads the tasks capability, so the display's audience check on the list's binding applies to it as to
any tasks card. A display whose audience may not see that list shows no sprint card, and no other card's data carries
the sprint. No capability changes.

### "Done in the sprint": recorded on the tick, for the bonus rule

- **The record:** a `tasks.complete_item` carried out while a sprint runs, on an item in its scope, carries the sprint
  in its event's structured detail: `sprint: <id>`. It's an id, like the rest of the log's detail. Nothing is
  recorded for an item outside the scope, or after `ends_at`, even in the 60 seconds the result shows.
- **A ledger rule pays the bonus,** reading it as any rule reads the event. The first-party ledger pack gains a rule
  for the sprint, `ledger/sprint-bonus`:

  ```toml
  [[ledger.rules]]
  id = "sprint-bonus"
  name = "Done in a clean-up sprint"
  when = 'event.action == "intent.executed" && event.subject == "tasks.complete_item" && has(event.detail.sprint) && task != null && has(task.assignee)'
  person = 'has(event.detail.person) ? event.detail.person : task.assignee'
  unit = "coins"
  amount = 2
  per = "sprint"
  memo = '"Sprint: " + task.text'
  ```

  An install that doesn't want it leaves the rule out of its packs.
- **It's a proposal,** as all postings are (D16, D44): it waits for an adult. A bonus isn't paid by a timer.
- **Its own key: once per item per sprint.** Today the ledger keys every rule's posting for a tick on the chore and day
  (`ledger::chore_day_key` with the unit, `posting_key`), across all rules. A bonus in coins on a chore that earns its
  own coins would get the same key and be refused (`key_claimed`). So:
  - **The rule format gains `per = "sprint"`** (optional; the default stays per chore and day). A rule with it proposes
    only for an event that carries `detail.sprint`, and its posting is keyed `[sprint id, list, item, unit]`
    instead of the chore-day key.
  - **The ledger pack's `sprint-bonus` rule says `per = "sprint"`.**
  - **The chore's own coins** (the core's `chores::Coins`, and the Chore coins pack's flat rule) keep the chore-day
    key, so they are still once per chore and day.
  - **So a chore with its own coins, ticked in a sprint, proposes both:** its coins and the bonus. A tick, an undo and
    a tick again in one sprint pays one bonus, and one set of coins that day.
- **Undo** withdraws the bonus while it waits, as it withdraws the chore's coins: the undo declines every `ledger.post`
  still waiting that names the tick's event (`Store::undo_completion`), whichever rule proposed it. An adult's later **Settings → Chores** naming of who
  did it moves the chore's coins as today. A bonus already proposed stays with whoever it was proposed for, and the
  adult can decline it.

### House effects: actions a pack declares, from a closed list

A pack may declare **sprint effects**: what the house does when a sprint starts, has some minutes left, and ends.

```toml
[[sprint.effects]]
id = "music"
name = "Music on"
on = "start"                        # "start", "minutes_left", or "end"
intent = "media_player.play_item"
params = { player = "{setting.player}", item = "{setting.playlist}" }

[[sprint.effects]]
id = "five-minutes"
name = "Five minutes left"
on = "minutes_left"
minutes = 5
intent = "voice.announce"
params = { message = "five_minutes_left" }

[[sprint.settings]]                 # what the admin picks on Settings → Sprint, per install
key = "player"
label = "Play music on"
kind = "media_player"
```

- **Only existing everyday intents, plus one new one.** An effect's `intent` must be one of:
  - `lights.turn_on`, `lights.turn_off`, `lights.set_brightness` or `lights.activate_scene`;
  - `media_player.play_item`, `media_player.pause` or `media_player.set_volume`;
  - `voice.announce` (below).

  The pack is refused when it loads with any other. Nothing locks a TV or a computer, and there's no way to name a
  service call directly: each intent goes out through its integration's pinned `on_act` patterns (the Home Assistant
  and Music Assistant packs'), as a tap's would.
- **Parameters are the pack's literals or the admin's settings,** never the starter's input. An entity (a light, a
  player, a scene) is install-specific, so the pack asks for it as a setting, and the admin picks it on
  **Settings → Sprint**. An effect whose setting is empty is skipped.
- **Run as whoever started the sprint,** rebuilt from the sprint's stored fields and **checked against their grants
  at each effect's run**, not only at the start. A person removed, a role changed or a token revoked during a 60-minute
  sprint stops its later effects, as D49 checks at each action. A family board's sprint turns on the lights only if the
  board's audience may: a locked family board (D59) starts it with the board's grants, the union of its act roles, so
  its effects run with those. An effect refused that way is skipped and logged (`sprint.effect_skipped`, with the effect's id
  and the reason in fixed words), and the sprint goes on. An effect that fails at its provider is logged
  (`sprint.effect_failed`) and isn't retried.
- **`voice.announce`** is the new intent for the spoken start, minutes-left and end.
  - **What it calls:** Home Assistant's `assist_satellite.announce` on the satellite that is the display's ear (D46),
    for each display in the sprint, pinned in the Home Assistant pack's `on_act` like its other actions. A display
    with no ear gets no announcement; its screen still shows the sprint.
  - **What it says:** its `message` is one of Den Dash's fixed phrases, by key: `sprint_started` ("A 15-minute clean-up
    sprint starts now"), `five_minutes_left`, `one_minute_left`, `sprint_done` and `sprint_stopped`. Only minutes are
    filled in, never free text.
  - **Who may call it:** nobody directly. It is **not an intent anyone can ask for**: not callable by agents
    (`intent::agent_callable` false), not in any grant, refused from a screen or the agent surface. Only the sprint
    engine sends it.
  - **Who gets announcements:** every sprint whose starter may still `chores.start_sprint` when the announcement is
    due, whoever that is: an adult, a family board, a child unlocked as themselves, or an agent granted sprints. The
    phrases are fixed, so this reaches no further than starting the sprint does.
- **One sprint pack, chosen by the admin.** Effects come from the packs installed. The first-party **Clean-up sprint**
  pack (`packs/sprint`) declares the start, five-minutes-left, one-minute-left and end announcements, music on at the
  start and paused at the end, and a lights scene at the start. With two packs declaring effects, **Settings → Sprint**
  lists each effect with a checkbox, and all start unticked except the first-party pack's.

### The events

All with ids, numbers and fixed words, like the rest of the log:
- **`sprint.started`:** subject the sprint's id; detail `minutes`, `list`, `chores` (ids) and `items` (how many open
  items were in scope).
- **`sprint.ended`:** subject the sprint's id; detail `reason` (`time`, `stopped` or `restored`), `done` (how many),
  `by_person` (person id to count), and `late: true` when it ended without its end effects after a restart.
- **`sprint.effect_skipped` and `sprint.effect_failed`:** subject the effect's id (`pack-id/effect-id`); detail the
  sprint's id and a fixed reason.
- **On each tick:** `intent.executed` for `tasks.complete_item` with `sprint` in its detail (above).
- **The intents themselves:** `chores.start_sprint` and `chores.stop_sprint` log `intent.executed` or
  `intent.denied` as any intent.

### Export and restore

**Sprints are exported** (the history of who did what) and restored. A sprint running when the export was made is ended
as `restored` on restore. **Settings → Sprint** choices are exported. They name entities, as bindings do, and are left
out of the readable export (D56), like bindings.

## Out of scope, said so

- **Locking TVs, computers or game consoles** during a sprint. That needs its own ruling: it reaches devices that
  aren't the household's displays.
- **Sprints per list or per room at the same time.** One household sprint at a time.
- **A schedule** ("every Saturday at 10"). A sprint is started by someone. An agent with the grant can start one when
  asked.
- **Pausing a sprint.** Stop and start a new one.
- **Free-text announcements.** Only Den Dash's fixed phrases.

## Alternatives considered

- **Make `chores.start_sprint` sensitive, like the other `chores.*` intents:** refused. It would need an adult for every
  sprint, and nothing it does lasts. The bonus, which is what's worth guarding, is already a proposal.
- **One sprint per list at a time:** refused for now. The house effects and the scene are shared, so two sprints
  would compete for them. Narrowing by `chores` covers "the kids' rooms only".
- **The pack names Home Assistant services directly:** refused. That's a second way to call services, beside the
  integrations' pinned `on_act`, and a pack could reach any service. Effects reuse everyday intents through the
  same pins, held to the starter's grants.
- **Effects run as Den Dash itself (a system actor):** refused. A board's sprint could then turn on lights its own
  audience may not.
- **Record "done in the sprint" by time alone, in the rule** (the event's `at` time between the sprint's start and end): refused.
  A rule can't read the sprint's scope, and an item outside it would earn the bonus. The tick records the sprint it
  counted for, once.
- **A new capability for the sprint:** refused. It's Den Dash's own state, put in card data as `now` is.

## Plan

1. **This PR:** the ADR only. It's reviewed, then the operator approves it.
2. **The server:**
   - the `sprints` table;
   - the two intents and the child's grants;
   - the end check;
   - the `sprint` and `sprint_seconds_left` rule names;
   - the `sprint` value in card data;
   - `sprint` on a tick's detail.

   Tests cover:
   - one at a time;
   - the scope;
   - the end by time, and a late end after a restart with no end effects;
   - stop, and cancelling the timer (refused for a guest);
   - a restore ending one;
   - the starter's fields rebuilt into the actor.
3. **The card, the scene and the bonus:**
   - the `sprint` card and the day board's Sprint scene and rule;
   - `per = "sprint"` in the rule format and the `ledger/sprint-bonus` rule;
   - tests: a chore with its own coins, ticked in a sprint, proposes both its coins and the bonus; one bonus per item
     per sprint; undo withdraws both.
4. **The house effects:**
   - `[[sprint.effects]]` and `[[sprint.settings]]` in the pack format, refused outside the allowed intents;
   - `voice.announce` and its `on_act` pin in the Home Assistant pack;
   - **Settings → Sprint**;
   - the first-party `packs/sprint`;
   - tests that:
     - an effect runs as the starter;
     - it is skipped when the starter no longer holds the grant at that moment;
     - `voice.announce` can't be asked for directly;
     - nothing outside the list can be named.
5. **Docs:** a sprint section in docs/displays.md, docs/ledger.md and docs/packs.md, and the CHANGELOG.

## As built (2026-12-24)

Built: starting and stopping, the rule names, the card, the day board's scene and rule, the bonus, and the house effects. Where the code
differs from the decision above, and why:
- **The house effects are Den Dash's own, not a pack's.** **Settings → Clean-up sprint** picks the satellites, the music and its
  player, and a scene for the start and the end; what is said and when is fixed. So there is no `[[sprint.effects]]`,
  no `[[sprint.settings]]` and no `packs/sprint`: one household's choices needed no format, and a closed list in the
  code can't name anything else. A pack format can come later on top of it.
- **Announced where an adult picks,** not on each display's ear: a household may want it in a room with no screen.
- **`voice.announce` isn't in the list of intents at all,** so no grant, screen or agent can name it.
- **Each moment has a window** (a minute for the start and the end, half a minute for the time left) and is marked before it is
  carried out: nothing is said twice, or late after a restart.
- **A sensitive intent is skipped,** not proposed.
- **On Den Dash's own chores only,** all of today's. `chores.start_sprint` takes `minutes` alone, no `list` or `chores`.
- **No Den Dash timer.** The sprint card counts down and chimes by itself, so there is no timer whose Pause or Cancel would
  have to end the sprint as well.
- **The table holds who started a sprint as one JSON field,** and which moments are marked.
- **`sprint.ended` has the reason and how many were done,** not a count by person: each tick's event says who.
- **The first scene rule that holds decides.** If its scene shows already, because someone chose it by hand, the screen
  stays. Before, a later rule (the idle picture show) could take it away.
