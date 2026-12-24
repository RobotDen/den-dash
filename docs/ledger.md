# The ledger (D16)

Den Dash keeps a household ledger: accounts per person, units such as coins, points or minutes, and rules that propose
postings when something happens, for an adult to approve. At 1.0 it is a ledger only: nothing here moves money.

The sample household shows it working. Its chores are [kept by Den Dash](capabilities.md#chores-den-dash-keeps), and
some have coins of their own ("Feed the cat" earns Pip 2): ticked off, a chore proposes its coins for whoever's day it
was, they land once an adult approves, and the **Balances** card shows everyone's coins. The built-in **Chore coins**
pack (`packs/ledger`) adds the unit and the card, and a rule for chores on a bound list (Home Assistant's, say):
ticked off, one of those earns its assignee a flat 5 coins.

## A chore's own coins

A chore [Den Dash keeps itself](capabilities.md#chores-den-dash-keeps) can have coins of its own: a whole amount from 1
to 1,000,000 of a unit (`ledger/coins` unless it says another). Ticked off, it proposes `ledger.post` for the day's
person (its assignee, or for a chore with turns whoever's turn the day was), for that amount of that unit, with the
memo "Chore: " and the chore's name. Like every posting it waits for an adult, and an undo on the display withdraws it
while it waits.

- **An unassigned chore earns nothing, until an adult names who did it.** A tick on a display doesn't say who ticked
  it. On **Settings → Chores** an adult marks today's chore done by a person (open or done already), and its coins are
  proposed for that person, whoever's day it was. The event log gets `chores.done_by` with the chore's id, the day,
  the task's id and the person's id, and the core's rule reads it. A tick of that day before it earns nothing more:
  its coins still waiting are withdrawn, as an undo does, and once an adult has approved them, naming someone else is
  refused (a correction is a posting). The pack's flat rule matches only ticks (`intent.executed`), so it doesn't pay
  for a naming either.
- **A chore without coins earns nothing.** The Chore coins pack's flat 5 is for chores on bound lists; on a Den Dash
  chore it gives way (its `when` ends `!has(task.repeats)`, and only Den Dash's chores have `repeats`), so nobody is
  paid twice.
- **It is a rule source in the core** (`den-dash/chore-coins`, through `ledger::RuleSource`), since the amount
  belongs to each chore rather than to one rule. The ledger reads it beside the packs' rules, and it too proposes at
  most once per event, and at most once per chore and day (below).
- The name is in the memo only. The event log keeps no free text: the proposal is logged by its id.

## How it works

1. **Something happens.** Every intent that is carried out is written to the event log with its parameters. A child
   ticking off a chore on a display, for example, logs `tasks.complete_item` with the list and the item.
2. **A rule matches.** Den Dash reads the event log every few seconds and checks each new event against the rules
   that packs bring. When a rule's `when` holds, it **proposes** the intent `ledger.post`: who, how much of which
   unit, and a memo. Each rule proposes at most once per event, and a chore at most once a day (below).
3. **An adult decides.** `ledger.post` is sensitive (D44: ledger postings and approvals), so a proposal waits for an
   adult. Proposals from rules wait a week; an agent's or a person's wait 15 minutes, like any intent.
   - An adult confirms or declines on **Settings → Intents**. Displays and an adult's own device will offer the same
     once the agent surface lands.
   - A child, a guest, a display or an agent can't confirm.
   - A chore ticked off and undone on the same display within its 10 seconds earns nothing: the undo logs
     `intent.undone`, the coins it proposed are declined if they still wait, and a rule never proposes for an undone
     completion, however late the ledger reads it ([displays](displays.md)).
   - **One proposal per chore, day and unit.** A chore ticked off again the same day (a second tap, an agent
     ticking it too, a provider that reopened it) proposes nothing while that day's coins wait for an adult or were
     approved, whichever rule proposed them: nobody is paid twice for one chore on one day. A reward in another unit
     (stars beside coins) is its own, so both pay, once each. A Den Dash chore's day is in its
     task's id; a bound list's item has none, so its day is the day of the tick in the household's time zone, and
     the next day it may earn again. An undo frees the day (the coins it withdrew aren't paid), and so does an
     adult's decline: the adult said no to those coins, and a later tick that day proposes again, for an adult to
     decide again. Coins left waiting past their week free it too. Naming who did one of Den Dash's chores withdraws
     what that day proposed so far, so the named person's coins are the day's one proposal.
4. **It lands.** A confirmed posting is recorded with the adult who approved it.
   - Postings are append-only: nothing changes or removes one. A correction is another posting with a negative
     amount, which is sensitive too.

**Accounts** are a person and a unit: a balance is the sum of that person's postings in it. An export carries the
ledger, with every posting and every proposal.

## Seeing it

- **The Balances card** (`ledger/balances`, data `ledger`) shows each person's total in each unit, what waits
  for an adult, and, for a day, coins an undo on the wall withdrew ("5 withdrawn (undone on the display)"), so coins
  a child saw waiting don't just vanish. The sample household's kitchen panel has a **Chores** scene with the chores beside the coins.
  Whoever can see the card sees everyone's balances, as on a fridge door. Put it on displays whose audience that
  suits.
- **The report**, `/ledger`, is for the signed-in admin. It has the balances, what waits (with a link to approve), the
  latest postings, what an undo withdrew in the last day (who, how much, the memo, which display and when), the
  rules that failed in the last day (below), and the rules in use. `/api/v0/ledger` is the same as JSON
  (`withdrawn`, and `withdrawn` on each balance; `failed`, each with `rule`, `name`, `event` and `at`). A proposal an
  adult declines isn't shown as withdrawn: that is a decision, not an undo.
- **The household's word for a unit.** The report's **Unit names** gives each unit the household's own name (1 to 60
  characters, one line): Coins can be Acorns, on the Balances card, the report, the chores page and `/api/v0/ledger`
  (`unit_name`). The unit's id (`ledger/coins`) stays as it is, so rules, postings and agents are unchanged. Empty, or
  the pack's own name, gives back the pack's. The name is in the database (an export carries it, and the readable
  export lists it in `ledger.md`); a rename is written to the event log (`ledger.unit_renamed`) with the unit's id,
  not the name.
- **"The last day"** is counted on Den Dash's clock: on an install with a fixed moment (`DEN_DASH_NOW`), from that
  moment, which is also when its undos and events are recorded.

## Rewards

Rewards give coins something to buy (D50, [ADR 0005](adr/0005-rewards-spending-coins.md)). A person asks for a
reward, the ask holds its price, and an adult says yes (the coins are spent) or no (they are free again).

- **Settings → Rewards** is for the signed-in admin. **Add** a reward with a name (1 to 80 characters, one line), a
  unit a pack declares and a price (a whole number from 1 to 1,000,000). **Change** its name and price; the unit is
  fixed, so to change it remove the reward and add another. **Remove** it: it is kept (requests still name it), and
  its waiting requests are released at once.
- **A request holds the price.** It is a reservation, not a posting: nothing moves until an adult's yes. Each person
  has a **balance** (the sum of their postings in a unit, as before), what is **held** (the prices of their waiting
  requests in it) and what is **available** (the balance less what is held). An ask is refused when the price is
  more than what is available, or when the person has three requests waiting already, in any unit. The check and
  the hold are one transaction, so two asks from two screens can't both pass. A request keeps the name and price it
  was asked at, whatever the reward becomes. A person asks at the wall (below), from the Rewards card.
- **Decide on Settings.** **Settings → Rewards → Waiting** lists every waiting request with **Yes** and **No**. A
  yes checks that the person's balance, less their other waiting requests in the unit, still covers the price (a
  fine could have taken it below), then posts the price taken away, with the memo "Reward: " and the reward's name,
  approved by the adult. A no posts nothing. A yes that no longer fits is refused and the request keeps waiting:
  the page says why ("Juniper has 30 coins free now, less than 40: say no, or give coins first.").
- **A request runs out.** One still waiting 7 days after it was asked is released, counted on Den Dash's clock
  (`DEN_DASH_NOW` on a demo install). It is checked whenever requests are read or changed, and on the ledger's
  regular pass, so it never holds coins past its week. A person removed from the household has their waiting
  requests released too.
- **Give or take.** The report's **Give or take** form lets the signed-in admin give or take coins directly: a
  person (not an agent or a robot), a unit, an amount (1 to 1,000,000) and a memo (required, 1 to 200 characters).
  It posts at once, approved by `admin`, with no rule. A take never takes held coins ("12 of Juniper's coins are
  held for requests; answer those first.") and doesn't go below zero; a fine below zero is a rule's, or a
  `ledger.post` an adult confirms. A refused take is a message on the form, and nothing is logged.
- **Seeing it.** The report and `/api/v0/ledger` show held and available beside the balance (`held` and
  `available` on each balance); the page shows them where something is held. An export carries the rewards and every
  request; restored, a waiting request waits again from when it was asked, and one whose week ran out meanwhile is
  released at the first read. The readable export lists them in `ledger.md`.
- **The log keeps ids and numbers only:** `reward.created`, `reward.changed` (old and new price) and
  `reward.removed`; `reward.requested`, `reward.withdrawn`, `reward.declined`, `reward.spent` (with the posting's
  number) and `reward.released` (with the reason: `expired`, `reward_removed` or `person_removed`); `ledger.given`
  and `ledger.taken` (with the posting's number), and `ledger.posted` as for every posting. A refused ask,
  withdrawal or decision is `intent.denied` of `rewards.request`, `rewards.withdraw` or `rewards.decide` with a fixed
  reason code (`balance`, `three_waiting`, `reward_removed`, `unit_gone`, `role`, `not_waiting` or `actor_kind`)
  and ids, never the words on the screen or the page. Never a reward's name or a memo.
- **The Rewards card** (`ledger/rewards` in the Chore coins pack, data `rewards`) is household-facing unless an adult
  says otherwise: on a display whose audience sees guests it shows "Not shown on a display guests see", and nothing
  of the rewards, the requests or anyone's coins is read for it, until **Show rewards here** is turned on for that
  display on **Settings → Displays** ([displays](displays.md)). The day board has a **Rewards** scene with it. Elsewhere it shows the rewards with their prices,
  everyone's requests waiting for an adult, and the last day's answers (yes, no, withdrawn or expired). On a screen
  unlocked as a person with their own PIN ([D49](displays.md#safe-mode)), it also shows that person's coins free and
  held, marks what they can ask for ("you can ask"), and says why not otherwise ("too few free", "three are
  waiting"); their own requests are marked as theirs. Another screen of the same display, or the same screen once
  locked, shows no one's coins. Whoever sees the card sees everyone's requests, as on the Balances card. It reads in
  a plain read, never the write lock an ask or a decision takes: a request past its week drops off the card at once,
  and the ledger's regular pass releases it.
  - **Its buttons** go to the wall's endpoints, each through its own PIN pad: **Ask** (on what the unlocked person
    can afford; with no one unlocked, on every reward, the person chosen on the pad) and **Withdraw** (on their own
    requests) take the person's own PIN; **Yes** and **No** (on every waiting request) take the display's. The pad
    says what happened in words and the card refreshes. Decisions can still be made on **Settings → Rewards →
    Waiting**.
- **No rule feeds on rewards.** The ledger skips `reward.*` events and the intent events of `rewards.*`, as it skips
  its own, so no pack's rule can pay for asking, withdrawing or spending.

### Asking at the wall

A person asks for a reward on a paired screen, with their own PIN **every time**: an unlock left open for its 5
minutes mustn't let a sibling ask in someone else's name. The display's JSON API has three calls, each from a paired
screen of that display and the same site:

- **`POST /api/v0/displays/{id}/rewards/ask`** with `{"person", "reward", "pin"}`. The PIN is checked as an unlock as a
  person is ([displays](displays.md)): on the display's count and then the person's, a wrong one logged as
  `display.unlock_refused` with ids only. Someone who can't ask here (nobody by that id, no PIN of their own, an agent
  or a robot, or a role the display's `audience.act` doesn't let act there) is refused before any PIN is checked
  (403), in the same words, counted at the display only, as an unlock is: a screen where they can't act learns
  nothing of their PIN and never counts against it. The ask is then `rewards.request`, made as that person at the
  display. It is refused (409, with the words for the screen) when the reward is removed or its unit no longer
  declared, the price is more than they have free, or they have three requests waiting. Safe mode is no bar: the PIN typed for the ask lifts it for that ask, and the screen
  stays locked. A right ask answers `{"status": "executed", "request", "state": "waiting"}`.
- **`POST /api/v0/displays/{id}/rewards/withdraw`** with `{"person", "request", "pin"}`: the same PIN check, then
  `rewards.withdraw`. Only the person's own waiting request; anyone else's is refused as not waiting (409).
- **`POST /api/v0/displays/{id}/rewards/requests/{request}/decide`** with `{"answer": "yes" | "no", "pin"}`: the
  **display's** PIN, checked as confirming a proposal there is, on the same count. A person's own PIN never decides,
  an adult's included, and a screen merely unlocked doesn't either. A wrong PIN is 403 (`display.confirm_refused`); a
  display with no PIN is 409 ("decide it in Settings"); a request that isn't waiting is 409 and one there isn't 404,
  both before a PIN counts. A yes spends the price as on Settings, approved by `display:<id>`; one that no longer
  fits is refused (409) and keeps waiting.

Nobody else can ask: `rewards.request` and `rewards.withdraw` are refused by the kind of actor (`actor_kind`) to
anyone but a person at a display with their PIN typed for it, whatever their grants. That covers agents and robots
(the MCP server doesn't offer them), Settings, a display acting as itself, and a tap on a screen unlocked as the
person. `rewards.decide` never comes through the intents at all. Children hold `rewards.request` and
`rewards.withdraw` by default; adults hold everything.

## A rule that fails

A rule that doesn't hold for an event, or whose `person` isn't a person's id, simply proposes nothing. A rule whose
evaluation itself fails is different, and Den Dash says so: its `when`, `person` or `memo` ran out of its time
budget, or met a value of the wrong type (adding a number to text, say), or read a field that isn't there (a tick
whose task the ledger couldn't read: an item removed from its list before the ledger read the tick).

- Den Dash logs a warning naming the rule and the event's number, and writes `ledger.rule_failed` to the event log
  with `rule` and `event` (ids and numbers only, like the rest of the log).
- `/ledger` lists it under **Rules that failed** for a day: "A rule couldn't be worked out for event 42; its posting
  wasn't proposed", with the rule and when.
- **It isn't tried again.** The ledger moves on past that event, as for any other, and the rule has had its turn at
  it: once per rule and event, whether it proposed or failed. Other rules, and later events, aren't held up. If the
  coins were owed, an adult can post them by hand (`ledger.post`), and fix the rule in its pack.
- The ledger's own events, `ledger.rule_failed` among them, never match a rule.

## A pack's ledger rules

A pack declares units and rules in its `den-pack.toml`:

```toml
[[ledger.units]]
id = "coins"
name = "Coins"

[[ledger.rules]]
id = "chore-done"
name = "A chore done"
# Not on a chore Den Dash keeps: it has its own coins (see "A chore's own coins").
when = 'event.action == "intent.executed" && event.subject == "tasks.complete_item" && task != null && has(task.assignee) && !has(task.repeats)'
person = "task.assignee"
unit = "coins"
amount = 5
memo = '"Chore: " + task.text'
```

- `per = "sprint"` (optional) pays for a chore done in a clean-up sprint ([displays](displays.md#a-clean-up-sprint)): only
  for a tick that carries `event.detail.sprint`, once per chore in each sprint, beside the chore's own coins. Without it a
  rule pays once per chore, day and unit. The Chore coins pack's `sprint-bonus` rule uses it, for 2 coins.
- `when`, `person` and `memo` are [CEL](templates.md#conditions-when) (D43), held to the same cost limit as a card's
  `when` and checked when the pack loads.
- They read two names:
  - `event`: the logged event, with `seq`, `at`, `actor`, `action`, `subject` and `detail`. The `detail` of a carried-out
    intent holds its `binding` and its id and number `params` (the log keeps no free text).
  - `task`: for a `tasks.*` intent, the task it named as its binding has it now (`id`, `text`, `due`, `assignee`,
    `list`), or, for one of [the chores Den Dash keeps](capabilities.md#chores-den-dash-keeps), as Den Dash has
    it, with what only those have (`repeats`, `by`, `turns`, `streak` and `coins`; a bound list's task never has
    them). Null otherwise.
- `person` must give the id of a person on the install, and `memo` some text (at most 200 characters). If `person`
  doesn't, the rule proposes nothing for that event; a `memo` that isn't text leaves the memo empty. If either can't
  be worked out at all, that is [a rule that fails](#a-rule-that-fails).
- `amount` is a whole number from 1 to 1,000,000, or negative to take away (a fine). A unit with cents counts cents.
- `unit` names a unit the same pack declares. Units and rules are known as `pack-id/unit-id` and `pack-id/rule-id`
  (`ledger/coins`, `ledger/chore-done`).
- The ledger's own events (`ledger.*`) never match, so a rule can't feed itself; nor do rewards' (`reward.*`, and
  the intent events of `rewards.*`).

**Rules with real logic**, such as interest or tiered payouts, don't belong in a table. They are components: a rule
source that turns an event into proposed postings through the same door (`ledger::RuleSource`), as a chore's own
coins are in the core. What it proposes still waits for an adult.

## The intent

`ledger.post` takes `person` (an id), `unit` (`pack-id/unit-id`), `amount` (a non-zero whole number) and `memo`. It is
sensitive by default. Keep it so on any install where a display lets adults act (`audience.act` includes `adult`): a
display acts with its act roles' grants, so with `ledger.post` everyday, whoever stands at it could post.

Adults hold it through their default grant (`*`). An admin can grant it to an agent (**Settings → Intents**), which
then proposes postings and never makes them. `intent::agent_callable` marks it as callable by agents, as capability
intents are.
