# Home Assistant

The built-in `home-assistant` pack shows what a Home Assistant on the house network knows: weather, lights and
scenes, sensors, who is home, to-do lists and timers. Changes appear as they happen. Cards can turn lights on and
off, activate scenes, add and complete to-do items, and start, pause or cancel timers.

**Step by step:** [Connect Home Assistant](integrations/home-assistant.md) goes from a new install to cards showing your data.

## Binding Home Assistant

On `/settings`, choose **Home Assistant** for any of the six capabilities and fill in:

| Setting | |
|---|---|
| Home Assistant address | Where Home Assistant answers on your network, like `http://192.0.2.10:8123` (port 8123 by default). Den Dash connects to exactly this scheme, host and port and nothing else on your network. |
| Access token | A long-lived access token. In Home Assistant, open your profile, then **Security**, and create one. |

**The token is kept as a secret.** Den Dash stores it like a password: it is never shown again, never logged and
never given to the component. The host signs in with it on the component's behalf. Consider a Home Assistant user
of its own for Den Dash, so you can see and revoke what it does.

Bind each capability you want with the same address and token: they share one connection.

You don't need to type the address and token again. When you bind another capability, choose **Use the connection of**
and pick a Home Assistant binding you already have; the settings you leave empty are copied from it.
- **The copy happens inside Den Dash:** the token is never sent to your browser.
- **It's a copy:** changing or removing either binding later leaves the other as it is.
- **Settings shows where a copied token came from,** until you give the binding a token of its own.

With an `https` address, Home Assistant's certificate must be trusted by the machine running Den Dash. A self-signed
certificate needs the `http` address for now.

## What it reads

Den Dash keeps one WebSocket open to Home Assistant's `/api/websocket`. After signing in, the component asks for the
current states, areas, devices and entities, then subscribes to state changes. To-do items, weather forecasts and
calendar events are asked for again whenever their entity changes. On Home Assistant 2026.5 and later, a calendar's
events are subscribed to instead (`calendar/event/subscribe`, for the next 14 days from now, started again each day),
so a change arrives as it happens and each event comes with its uid; an older Home Assistant doesn't know the command,
and Den Dash reads its calendars with `calendar.get_events`, again after an event is added.

| Capability | From |
|---|---|
| Weather | `weather.*` entities: the current condition, temperature and humidity, and the daily forecast. Home Assistant's conditions map to the capability's (`partlycloudy` to `partly_cloudy`, `rainy` and `pouring` to `rain`, and so on). |
| Lights | `light.*` entities (on or off, brightness as a percentage: Home Assistant's 0 to 255, so a light that is on is at least 1%) and `scene.*` entities. Unavailable lights are left out, and so are lights and scenes the entity registry files as `config` or `diagnostic` (a camera's status LED or infrared light: settings of a device, not lights of the house). |
| Sensors | `sensor.*` entities with a known device class: temperature, humidity, power, energy, battery, carbon dioxide and illuminance. `binary_sensor.*` for motion, occupancy or presence, and doors, windows, openings and garage doors (as contacts). |
| Presence | `person.*` entities: home, away (with the zone's name when in one other than home) or unknown. Every Home Assistant login is a person, so a login that isn't one (an assistant's) shows as always unknown: leave it out with **People** on **Settings → Displays** ([displays](displays.md)). |
| Tasks | `todo.*` lists and their items, with due dates; completed items are done. |
| Calendar | `calendar.*` entities and their events for the next 14 days, at most 100 each; an event with a day and no time is all day. An event's id is `<calendar>/<uid>` when Home Assistant gives its uid (2026.5 and later) and it doesn't repeat; otherwise it is named by its place in the list, which can change. |
| Timers | `timer.*` entities: running (with when it ends), paused (with the time left), or done when idle. |
| Voice satellites | `assist_satellite.*` entities: idle, listening, processing or responding, as Home Assistant says; anything else (unavailable, unknown) is unavailable. Changes arrive as they happen, over the same connection. |

Each item carries its area when Home Assistant knows it, from the entity or its device. The areas, the entity
registry (with each entity's category) and the device registry are read once per connection, with the states; a
change to them shows after the next reconnect. A Lights card on a display shows the lights in the area named like the
display's place first, and an adult can pick which lights it shows (the card setting `lights`,
[displays](displays.md#starting-a-display)). That narrows what the card shows, not what the display may control: the
display's grants still decide what it may do ([displays](displays.md#safe-mode)).

## What it does

| Intent | Home Assistant service |
|---|---|
| `lights.turn_on`, `lights.turn_off` | `light.turn_on`, `light.turn_off` |
| `lights.set_brightness` | `light.turn_on` with `brightness_pct` |
| `lights.activate_scene` | `scene.turn_on` |
| none: only a [clean-up sprint](displays.md#what-the-house-does) does this | `assist_satellite.announce` with a fixed phrase, on the satellites picked for it |
| none: only Den Dash's [updater lines](operations.md#settings--updates) do this (`update.notify`) | `notify.<name>`, the one service picked on **Settings → Updates**, with the line as `message` and `Den Dash` as `title` |
| `tasks.add_item`, `tasks.complete_item`, `tasks.reopen_item` | `todo.add_item` (with `due_date` for a due day, or `due_datetime` for a due time), `todo.update_item` (status completed, or needs_action to reopen) |
| `tasks.remove_item` (sensitive) | `todo.remove_item` |
| `calendar.add_event`, on the calendar picked on **Settings → New calendar events** | `calendar.create_event` with `summary`, and `start_date` and `end_date` (all day) or `start_date_time` and `end_date_time` |
| `calendar.remove_event` (sensitive), on that same calendar | `calendar/event/delete` with the event's uid (Home Assistant 2026.5 and later) |
| `timers.start` naming a Home Assistant timer (by name, in any case, or id) | `timer.start` with a duration |
| `timers.pause`, `timers.resume`, `timers.cancel` (on a Home Assistant timer) | `timer.pause`, `timer.start` (no duration: it runs on with what it had left; refused for a timer that isn't paused, which `timer.start` would start afresh), `timer.cancel` |

`timers.start` with any other name starts a timer Den Dash keeps itself: Home Assistant can only start a timer helper
made there beforehand, and "ten minutes" needs none ([timers Den Dash keeps](capabilities.md#timers-den-dash-keeps)).
Home Assistant's timers still show beside Den Dash's on a Timers card.

New events go only to the calendar an adult picks on **Settings → New calendar events** (a calendar of a Home
Assistant binding for Calendar); until one is picked, adding an event is refused in plain words. An event on that
calendar is removed with `calendar.remove_event`, which an adult confirms, like any deletion: the proposal shows the
event's title and start, as Den Dash reads them from the calendar (the event must be there). A display that added an
event can take it back with its **Undo** for 10 seconds ([displays](displays.md)). Only an event with a uid
can be removed, and not a repeating one (removing it would take the whole series): on a Home Assistant before
2026.5, or for a repeating event, the removal is refused, saying so, and the event is removed in Home Assistant's
calendar. If an adult picks another calendar while a removal or an addition waits to be confirmed, confirming it is
refused.

A display's agenda, week and month cards read the default calendar binding unless its **Calendars** form on
**Settings → Displays** picks another: when new events go to a Home Assistant calendar but the default is an iCal
feed, pick the Home Assistant binding there (and tick its calendars), or the form warns that an event added on that
display won't show on it ([displays](displays.md)).

An intent for an entity Home Assistant hasn't reported is refused. While the connection is down, intents fail rather
than wait.

## Fixed sentences when the assistant is down

A few things are said often enough that they should work even when the assistant (D18) isn't answering: add to the
shopping list, set a timer, put something on today's calendar. Home Assistant's **sentence triggers** can call Den
Dash's agent surface (`/mcp`) directly for these, with no assistant in between. Use a service actor that may do
**only** these three things, so a mistaken or overheard sentence can't do more.

**In Den Dash:**
1. On **Settings → Household**, add a person with role **service**, kind *agent* (say `ha-sentences`, "Home Assistant
   sentences").
2. On **Settings → Intents**, give it exactly `calendar.add_event`, `timers.start` and `tasks.add_item`, and nothing
   else (no `*`, no `tasks.*`). Anything else it asks for is refused (`not granted`) and logged.
3. On **Settings → Agents and robots**, issue a token for it. It's shown once.

Like any agent, it can still read what agents may see (`discover`, `read`); the grants above limit what it can *do*.

**In Home Assistant's configuration** (`configuration.yaml`, and the token in `secrets.yaml` as
`den_dash_bearer: "Bearer dd_agent_…"`):

```yaml
rest_command:
  den_dash_call:
    url: "http://den.example:8080/mcp"   # where Den Dash answers, as Home Assistant reaches it
    method: post
    headers:
      Authorization: !secret den_dash_bearer
    content_type: "application/json"
    payload: >-
      {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
       "params": {"name": "{{ tool }}", "arguments": {{ arguments | to_json }}}}

automation:
  - alias: "Den Dash: add to the shopping list"
    triggers:
      - trigger: conversation
        command: "add {item} to the shopping list"
    actions:
      - action: rest_command.den_dash_call
        data:
          tool: tasks_add_item
          arguments: { list: "Groceries", text: "{{ trigger.slots.item }}" }
        response_variable: dd
      - set_conversation_response: >-
          {{ "Added " ~ trigger.slots.item if dd.status == 200 and
             dd.content.result.structuredContent.status == "executed" else "Den Dash couldn't add that" }}

  - alias: "Den Dash: a timer"
    triggers:
      - trigger: conversation
        command: "set a timer for {minutes} minutes"
    actions:
      - action: rest_command.den_dash_call
        data:
          tool: timers_start
          arguments: { name: "Timer", seconds: "{{ (trigger.slots.minutes | int) * 60 }}" }
        response_variable: dd
      - set_conversation_response: >-
          {{ "Timer set" if dd.status == 200 and
             dd.content.result.structuredContent.status == "executed" else "Den Dash couldn't set that timer" }}

  - alias: "Den Dash: on today's calendar"
    triggers:
      - trigger: conversation
        command: "put {title} on the calendar for today"
    actions:
      - action: rest_command.den_dash_call
        data:
          tool: calendar_add_event
          arguments: { title: "{{ trigger.slots.title }}", start: "{{ now().date().isoformat() }}" }
        response_variable: dd
      - set_conversation_response: >-
          {{ "On the calendar" if dd.status == 200 and
             dd.content.result.structuredContent.status == "executed" else "Den Dash couldn't add that" }}
```

- **The tools** are the intents with `_` for `.`, and their arguments are as in [the agent surface](mcp.md): `list` is a
  list's name as `read` shows it (or its id), a timer is `name` and `seconds`, and an event's `start` is a day
  (all day) or a time.
- **The timer** works with nothing bound: Den Dash keeps it itself, and it shows and chimes on the Timers cards.
- **The event** goes to the calendar picked on **Settings → New calendar events**, as every new event does. `now()` is
  Home Assistant's own clock: keep its time zone the household's (**Settings → Time zone**), or the day may be wrong
  near midnight.
- **What a refusal looks like:** a tool outside the three answers `isError: true` with `status: "denied"` and
  `reason: "not granted"`, and nothing is done. A test holds this (`tests/mcp.rs`,
  `a_sentence_trigger_actor_may_add_an_event_set_a_timer_and_add_an_item_and_nothing_else`).
- **Keep the token secret,** as any agent token: anyone holding it can add items, timers and events. Revoke it on
  **Settings → Agents and robots** and issue a new one if it leaks.

## When it goes wrong

- **The connection drops.** Cards keep the last data, marked stale, and Den Dash reconnects with backoff (1 second,
  doubling to a minute).
- **The token is refused.** Cards say "Home Assistant refused the access token", and Den Dash stops trying: each try
  would be a failed login, and Home Assistant can ban an address after a few. Create a new token and bind again;
  that starts a new connection.
- **The certificate isn't trusted.** With an `https` address and a self-signed certificate, cards say "the service's
  certificate is not trusted". Use the `http` address on your home network, or give Home Assistant a certificate the
  machine running Den Dash trusts.
- **The address is refused.** Link-local, multicast, broadcast and unspecified addresses are never contacted (see
  [the local address rules](capabilities.md#binding-on-the-settings-page)).

The component is built from `components/home-assistant` in this repository and runs in the sandbox like any other
([component integrations](capabilities.md#component-integrations)).
