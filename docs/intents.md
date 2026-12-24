# Intents

Everything anyone does through Den Dash is an **intent**: a named action with a sensitivity flag (D44). That holds
whether it's a finger on a card, an agent, a robot or an automation. Each request is checked against the actor's
**grants**. A **sensitive** intent never runs on request: it becomes a **proposal** and waits for an adult. Everything
is written to the event log with the actor. Agents and robots reach the same intents through the
[MCP server](mcp.md).

## The intents

- Every capability action is an intent named `<capability>.<action>`: `lights.turn_on`, `tasks.remove_item`,
  `media_player.set_volume`, and so on (see [capabilities](capabilities.md)).
- The core's own changes are intents too: `settings.bind`, `settings.unbind`, `grants.change`,
  `intents.set_sensitivity`, `plugins.install`, `people.change`, `tokens.issue` and `tokens.revoke`. They are
  listed and flagged, but made only on the settings pages: a request for one through `POST /api/v0/intents` is
  refused, not proposed, and the MCP server doesn't offer them.
- The ledger's `ledger.post` (person, unit, amount, memo) is carried out by the core itself, through this same path
  ([ledger](ledger.md)). Agents can propose it through the [MCP server](mcp.md); it is sensitive, so an adult decides.
- So are the chores Den Dash keeps: `chores.add`, `chores.change`, `chores.remove` and `chores.swap_turn`
  ([capabilities](capabilities.md#chores-den-dash-keeps), [MCP](mcp.md#chores)). They are sensitive by default, since
  they change what a child owes and what earns coins. An adult on **Settings → Chores** changes chores directly.
- The rewards' ([ledger](ledger.md#asking-at-the-wall)): `rewards.request` (reward) and `rewards.withdraw` (request)
  are a person's ask at the wall and its withdrawal. They are everyday, since a request only holds coins, and they
  are refused by the **kind of actor** before any grant: only a person at a paired display, with their own PIN typed
  for that ask, may make them. Agents, the admin, a display acting as itself and a tap on an unlocked screen are all
  refused (`actor_kind`), and the MCP server doesn't offer them. `rewards.decide` (request, answer) is sensitive and
  never requested here at all: an adult decides on **Settings → Rewards** or at the panel with the display's PIN, and
  agents can't even propose it. An admin can't change these three's sensitivity. A refusal of any of them is logged
  with a fixed reason code, never the words the screen shows.
- Practice's ([practice](practice.md)): `practice.review` and `practice.undo`. They are everyday, and only for a person at a
  screen they unlocked with their own PIN: no grant opens them to an agent.
- The clean-up sprint's: `chores.start_sprint` (minutes, 5 to 60) and `chores.stop_sprint`
  ([displays](displays.md#a-clean-up-sprint)). They are everyday, unlike the other `chores.*`, as a sprint changes nothing
  lasting. An agent may start one when an adult granted it that.
- The notes' ([notes](notes.md)): `notes.sketch_stroke`, `notes.sketch_clear`, `notes.sketch_undo`, `notes.write`,
  `notes.dismiss` and `notes.undismiss`. They are everyday for a person at the wall. For an agent `notes.write` is always
  sensitive, so its note waits for an adult, and the rest are refused: only a paired display draws, clears or dismisses.
- Every intent that is carried out or fails is logged with its id and number parameters (ids cut to 100 characters),
  so ledger rules can tell which chore was done. Free text (an item's text, a timer's name, a memo) is not logged:
  the log is append-only and travels in exports.

`GET /api/v0/intents` lists them with their parameters and whether each is sensitive now, to any caller Den Dash knows
([who may read the API](api.md)).

## Sensitive by default (D44)

These are sensitive by default:
- deletions (`tasks.remove_item`);
- people, roles, grants, plugins and settings (every core intent but a reward's ask and its withdrawal);
- ledger postings and approvals (`ledger.post`);
- changes to the chores Den Dash keeps (`chores.*`, but not starting or stopping a sprint);
- deciding on a request for a reward (`rewards.decide`).

Locks, doors, garage, alarm, cameras, money and messages to anyone outside the house will be sensitive by default
when their capabilities arrive. Lights, scenes, media, timers and lists are everyday.

An admin can move any intent either way on the settings page (`/settings/intents`), or set it back to its default.

## Grants

A grant is an intent name, a group (`lights.*`), or `*`, given to a role or to one person. A request is allowed only if
a grant covers it. **Anything else is denied:** an unknown actor, an unknown intent, or no matching grant.

| Role | Default grants |
|---|---|
| adult | `*` |
| child | `lights.*`, `media_player.*`, `timers.*`, `tasks.add_item`, `tasks.complete_item`, `tasks.reopen_item`, `rewards.request`, `rewards.withdraw`, `notes.*`, `chores.start_sprint`, `chores.stop_sprint`, `practice.*` |
| guest | `lights.*`, `media_player.*`, `timers.*` |
| service (agents, robots) | none, until an admin grants them |

- Setting a role's grants replaces its defaults, and an empty set means nothing at all.
- A person's own grants add to their role's.
- Being granted a sensitive intent means you can *propose* it, not run it.

## Proposals

When a sensitive intent is requested:

1. Den Dash records a proposal with the intent, its parameters, the binding and who asked, and logs
   `intent.proposed`. Nothing runs.
2. An **adult** (an adult person, or the signed-in admin) who is also granted the intent confirms or declines it, in a
   separate request. The proposal is claimed atomically, so it is decided once. Children, guests, agents and unknown
   actors can't confirm, not even their own proposals.
3. The proposer's grant was checked when they proposed it and isn't checked again; the adult's confirmation is what
   lets it run. If the proposal's binding has gone, confirming is refused and the proposal keeps waiting.
   - **On adults-only displays**, a line under the bar says what an agent or robot proposed, by which agent and for
     whom (never the parameters), and to confirm or decline in Settings. It shows only on displays whose audience is
     adults alone, only for proposals on bindings that audience may see, and goes once an adult decides. A display has
     no button for it.
   - **On the display that asked** (ruling 2026-12-07): a proposal a display's assistant made while answering it may be
     confirmed there with the display's PIN, in Den Dash's own words for it ([the assistant](assistant.md)).
4. On confirmation it runs once and is logged (`intent.confirmed`, then `intent.executed` or `intent.failed`). A
   declined, already decided or expired proposal can't be confirmed later. Proposals expire after 15 minutes.

## Who can ask, for now

Agents and robots ask through the [MCP server](mcp.md), with a token an admin issues. People sign in on paired
displays and their own devices from milestone 1 step 10. Until then the only other actor reaching intents over HTTP is
the signed-in admin. `POST /api/v0/intents` takes `{"intent", "params", "binding"?}` and answers:

| Status | Meaning |
|---|---|
| 200 | executed |
| 202 | proposed, with the proposal's `id` |
| 403 | denied, with the reason |
| 502 | the provider failed |

The admin confirms proposals on `/settings/intents`. The admin's own changes on the settings pages are done there as an
adult on their own device: that act is the confirmation.

The integrations that carry intents out (Home Assistant, Music Assistant and the rest) arrive with later steps. Until
then the built-in sample provider serves data only and declines actions, so a request that may run is logged as
`intent.failed` with that reason. The one exception is `tasks.complete_item`: the sample's chores are ticked off in
memory, so the chores card's **Done** works on a sample install, until a restart.
