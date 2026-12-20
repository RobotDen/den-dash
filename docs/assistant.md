# The assistant

A household's assistant on its displays (D18, D19): someone at a screen types a message, the reply appears as it is
written, and anything the assistant wants to do in the home goes through the same door as a finger on a card. Den Dash
runs no model itself. It passes the conversation to an assistant on the house network and shows its answer.

## Put it on a display

1. **The chat card.** On **Settings → Displays**, choose the **Assistant** for a display: on **New display**, or on
   an existing display's row. The day board takes a chat card in its photo's place; the lab's Workshop has one of its
   own ([an assistant on a display](displays.md)). A display's own template can also place the `chat` card (data
   `assistant`) in a scene. An install started from a sample binds the sample assistant, which answers with a fixed
   reply, so the card works before anything is connected. Under the assistant, **Settings** says which displays show
   it.
2. **Connect Hermes**, or any server with an OpenAI-compatible chat API. Under **Assistant** on **Settings**, choose
   **Hermes (hermes/assistant)** and fill in:

   | Field | Enter |
   |---|---|
   | Hermes address | Where its API server answers, with `http://` and the port, like `http://hermes.example:8642`. Den Dash posts to `/v1/chat/completions` under it and reaches nothing else. |
   | API key | The key its API server expects, if any. Kept like a password. |
   | Model | The model name to send (`default` if empty). |
   | Name, Greeting | What the card shows, and what the household calls the assistant. |
   | Persona | Added to what Den Dash tells the assistant at the start of each turn. |
   | Service actor | The id of the service actor whose token the assistant uses on Den Dash's [MCP server](mcp.md), like `house-helper`. |
3. **Let it act.** Give the service actor its grants on **Settings → Intents**, issue it a token on **Settings →
   Agents and robots**, and give Hermes's MCP client Den Dash's `/mcp` address and that token ([the agent
   surface](mcp.md)). Its grants are the most it may ever do. While it answers on a display, it may do only what both
   its grants and that display's audience allow (see step 4 below). The **Service actor** field is required: without
   it, a display's question is refused, since what the assistant does couldn't be held to the display's audience.

## What happens in a turn

1. The screen sends the message, with the conversation's recent turns, to
   `POST /api/v0/displays/<display>/assistant`. The request gets the same checks as any of the display's actions:
   - it must come from one of the display's paired screens, from this site;
   - it needs no PIN, in safe mode or not: asking is not a tap that changes something;
   - the display's act roles must be granted the intent `assistant.ask` (adults have it through `*`; give it to
     `role:child` on the intents page if children's screens should chat too);
   - the display's audience must be allowed to see the assistant's binding.

   Asking is everyday and can't be made sensitive: a conversation can't wait for an adult.
2. Den Dash sends the turn to the assistant over the OpenAI-compatible chat completions API, streamed. The request
   carries (and this is all the assistant learns about the house from Den Dash):
   - a first message saying who the assistant is talking with (the display and its place, and who may be standing
     there) and the household's date, time and time zone (so "today" is the household's day, not UTC's;
     [dates and times](mcp.md#dates-and-times)), followed by the persona;
   - at most 20 earlier turns, each up to 2000 characters;
   - the message, up to 500 characters on one line.

   Den Dash gives it no tools.
3. The reply streams back to the screen as server-sent events (`delta`, then `done`, or `error`).
4. **Actions.** The assistant reaches Den Dash's MCP server with its own token while it answers. While the turn runs,
   what that token may do and read is held to the asking display's audience:
   - **an intent** must be allowed by the service actor's grants *and* by the display's `audience.act` roles; any other
     is refused (`denied`, with the display's name, and logged as `intent.denied`), and `tools/list` and `discover`
     list only those;
   - **a binding** must be one the display's audience may see as well as the service actor;
   - **for as long as the answer lasts, and a while after:** Den Dash reads the assistant's answer to its end even if
     the screen goes away, and keeps the hold 5 seconds after a normal end, or, after an error or a timeout, until 5
     minutes from the question (at least a minute): the assistant may still be acting;
   - **only on the service actor named in the binding:** Hermes must use that actor's own token. **Settings** says when
     the binding names none, or when that actor has no active token;
   - **one question at a time per display:** while one is being answered, another from the same display is refused
     (`429`, "still answering") rather than starting a second model turn;
   - **one display at a time per assistant:** while the assistant's service actor answers one display, a question
     from another display that uses the same service actor is refused too (`429`, "the assistant is answering on
     Kitchen panel: ask again in a moment"). The token is one for every conversation, so a call can't say which ask it
     serves; answering one display at a time means a proposal made meanwhile belongs to that display, and its PIN pad
     shows there. To let displays talk at the same time, see **Displays in parallel** below;
   - while asks overlap anyway (a new question while an earlier one's hold still lingers), every call is held to all
     of their displays at once, the strictest, and a proposal made then is confirmed in **Settings**. Calls made when
     no ask is being answered (a voice assistant, a scheduled job) keep the service actor's own grants. One residue of
     going by time: a call that arrives more than 5 seconds after an answer ended normally, while the same assistant
     already answers another display, counts as that display's. Hermes makes its tool calls before it finishes its
     answer, so this needs a call that lags its own answer.

   **Displays in parallel.** One service actor answers one display at a time. For two displays that should talk to
   the assistant at the same moment (the kitchen and a bedroom, say), give the second its own assistant:
   1. On **Settings → Household**, add a second person with role **service** (for example *Bedroom helper*), give it
      the grants it needs, and on **Settings → Agents and robots** issue it a token ([agents](mcp.md)).
   2. Run a second Hermes profile (or a second Hermes) whose MCP client uses that token.
   3. Add a second **Assistant** binding pointing at it, with that service actor as its **Service actor**, and choose
      it as the second display's **Assistant** on **Settings → Displays**. Its voice key then uses it too.

   Each assistant then answers its own displays, and each one's proposals still have one home.

   Anything sensitive (deletions; later locks, doors, money, messages outside the house) is only *proposed*. The
   card shows each `proposed` event in **Den Dash's own words**, made from the intent and the parameters as stored
   (`Remove item (tasks): item "g1", list "groceries", on Sample tasks and lists`), never from what the assistant
   said about it: a calendar entry or a web page could talk an assistant into proposing one thing and describing
   another.
   - **Confirm it on the display that asked, with its PIN** (ruling 2026-12-07). A proposal the assistant made while
     it answered this display's question, on a display with a PIN, shows **Confirm with the PIN**: an on-screen digit
     pad, no keyboard needed. The right PIN confirms and carries out that one proposal, as the display's confirmation
     (logged as `display:<id>`). The PIN is checked against the proposal exactly as shown (its id, intent, binding,
     parameters and expiry), so a changed, expired, already decided or other display's proposal can't be confirmed
     with it. Wrong PINs count with the display's unlocking (5 in 10 minutes, then a pause). The intent must also be
     one the display's audience may act with. **Cancel**, or letting it be, leaves it waiting on **Settings →
     Intents** for its 15 minutes.
   - **A display with no PIN** shows the proposal, with no pad, and says how to fix that: "This screen has no PIN, so
     confirm it in Settings, or set a PIN for *its name* on Settings → Displays".
   - **On the card,** each proposal sits under the reply it came with, however many turns follow. Once confirmed
     there, its badge says **done**, or **didn't work** with the reason in the provider's own words (one line, at
     most 300 characters), and the PIN button goes. It is forgotten with the conversation.
   - **To try again after "didn't work",** ask the assistant again: the screen doesn't retry a confirmation, and the
     proposal that didn't work isn't confirmed a second time. The new request makes a new proposal, with its own PIN
     pad.
   - **Several displays asking at once:** a proposal made then can't be told apart, so it waits for Settings only.
     With one display asking, any proposal the same service actor makes meanwhile (from another of its conversations,
     a voice one say) counts as that display's: its words show there, and the display's PIN may confirm it. The words
     say exactly what would run, and the display's audience must be allowed it.
   - **The words show the action's arguments** (the item, the list), as the proposal stores them, with any character
     that could hide or reorder text shown as an escape (`\u{202e}`).
   - Core changes (grants, tokens, plugins, people, settings) are never on this path: they stay on the settings pages.
   - **Which proposals:** those the service actor named in the binding made while this turn ran. The assistant uses one
     token for every conversation, so this can include another conversation's.
   - **Only what the display's audience may see** (D37): a proposal on a binding the audience can't see is left out.
     One without a binding (a ledger posting) shows only on a display whose audience is adults alone.
   - **Nothing** if the binding's service actor isn't a person with role `service`.

**Nothing of the conversation is kept by Den Dash.** The screen holds it, and forgets it, with any text typed but never
sent, after five quiet minutes (no turn and no typing), since many people use a shared screen. The event log records
`assistant.asked`, then `assistant.replied` or `assistant.failed`, with the display, the binding, sizes, the number
of proposals and two timings, never the words. The timings are in milliseconds from the question: `first_ms` to the
first piece of the reply (`null` when none came) and `total_ms` to its end, so a slow assistant, or the extra hop of a
voice turn, shows in the log. A failure is reported with a fixed message, never the assistant's address.

**Limits:**
- 30 seconds for the reply to start;
- 60 seconds between two pieces of it;
- 5 minutes and 256 KiB for the whole turn.

## Voice (D19)

Voice takes the same path as the chat card, and Den Dash names no voice product. The recommended way (D46) is to let
the house's voice system ask **a display's** assistant: a voice satellite in the kitchen asks the kitchen panel, and
the panel shows the conversation and any PIN pad. Den Dash answers voice systems at `POST /v1/chat/completions`, in
the OpenAI chat-completions shape most of them can already speak to.

**Set it up:**
1. On **Settings → Displays**, under the display, **Make a voice key**. The key (`dd_voice_…`) is shown that once;
   Den Dash keeps only its hash. Each key names its display; Settings lists them with when each was made and last used,
   and **Revoke** stops one at once.
2. In the voice system, choose an OpenAI-compatible conversation agent with the base URL `https://dash.example.com/v1`
   (behind your [HTTPS proxy](reverse-proxy.md)) and the voice key as its API key. The model name is not used; it comes
   back in the answer as sent. A client that lists models first (`GET /v1/models`, with the same key) sees one,
   `den-dash`.

**Home Assistant's llama.cpp integration.** It speaks this shape. Add the integration (or a new conversation entry in
it) with:
- **Base URL:** `https://dash.example.com/v1` (or `http://<den-dash address>:8080/v1` on the home network);
- **API key:** the display's voice key;
- **Model:** `den-dash`;
- **Control Home Assistant:** off. Den Dash drops the tools a voice system sends; the display's assistant acts through
  Den Dash instead.

Then choose that conversation agent for the voice assistant whose satellite is the display's ear. When Home Assistant
checks the connection it lists the models, and when it checks the model it asks two short questions ("What is the
capital of France?", once streamed and once not). Both run as real turns on the display: they show on its screens and
are logged like any other.

**What Den Dash does with a voice turn.** It runs exactly as a question asked on the display's chat card:
- the chat card's assistant binding (or the default one), as the display: `assistant.ask` must be granted to the
  display's act roles, the assistant acts with the display's audience, and the limits above apply;
- one question at a time per display, and one display at a time per assistant: while the display's assistant, or
  the same assistant on another display, is answering, another spoken question is answered with a sentence to say
  ("Sorry, I'm answering on the Kitchen panel screen right now. Ask me again in a moment.");
- the assistant is told the display's name and that this is a spoken turn: one or two short sentences, with no lists
  and no markdown.

**What the voice system sends is untrusted.** Only its `user` and `assistant` messages count, and only as
conversation: the last must be the user's words (at most 500 characters, control characters removed), and up to 20
turns before it are kept as history. Its `system`, `developer` and `tool` messages and any `tools` are dropped, so
nothing it sends becomes an instruction to the assistant. Den Dash's own instructions are the only system message.

**The answer.** With `"stream": true`, the reply comes as `chat.completion.chunk` events, ending with
`data: [DONE]`; without it, as one `chat.completion`. When the assistant fails, the voice system hears a short
sentence ("Sorry, the assistant can't answer right now."), not an error to read out, and so does a question while the
assistant is busy (above). Errors before a turn starts come in the OpenAI error shape: `401` (`invalid_api_key`)
for no key, an unknown one or a revoked one, `400` for a request that isn't a turn, `403` when the display may not
ask.

**A sensitive proposal** made during a voice turn belongs to the key's display, as one made from its chat card: its
PIN pad shows on that display's screens, and the spoken reply ends "To do it, confirm it on the Kitchen panel screen
with its PIN." (or, for a display with no PIN, that an adult can confirm it in Den Dash's settings).

**On the display's screens.** A paired screen (or the admin previewing the display) listens to
`GET /api/v0/displays/<id>/events`, a server-sent-events stream. A voice turn shows there as it goes:
- `voice_started` `{id, heard, binding}`: the words as heard, and the assistant binding it runs through;
- `voice_delta` `{id, text}`: a piece of the reply;
- `voice_done` `{id, reply}`, or `voice_error` `{id, message}`;
- `proposed`: the same fields as the chat card's, with `turn`, the voice turn's `id`.

What the display's ear is doing comes on the same stream ([a display's ear](displays.md#voice-a-displays-ear)):
- `voice_state` `{satellite, state}`: once when a screen connects, if the display has an ear, and on each change;
  never the same state twice in a row on one stream.
  `state` is `idle`, `listening`, `processing`, `responding` or `unavailable`; when the ear is removed, `satellite` is
  null and `state` is `unavailable`.

Apart from that first `voice_state`, nothing is replayed: a screen that connects later hears only what happens from
then on. A comment line every 15
seconds keeps a quiet stream open through proxies. Who opened the stream is checked again before every event and
every comment line: a screen forgotten or unpaired on Settings, or an admin who has signed out, stops hearing at once,
and the stream ends. A display may have at most 16 streams open; one more gets `429`.

**The log** records `voice_key.made` and `voice_key.revoked`, `voice.refused` for a revoked key, and the turn's
`assistant.asked` (with `"voice": true`) and `assistant.replied` as the display's, with sizes, never the words.

**Other ways.** A voice system can also:
- talk to the assistant directly, as any client of it would, while the assistant acts through Den Dash's MCP server
  with its token; or
- call Den Dash's intents itself, as an MCP client with a token of its own.

In every case the same grants apply, and sensitive actions wait for an adult.

## Recipe: what's for dinner

Dinner stays a calendar: the day board's dinner card shows the calendar chosen for it (**Dinner calendar** on New
display), and the calendar cards leave that calendar out. So telling the assistant what's for dinner is adding an
all-day event to that calendar.

1. **Give the assistant's service actor** `calendar.add_event` on **Settings → Intents** (`calendar.*` covers it).
2. **On the display**, at its chat card or by voice: "dinner tonight is soup". The assistant calls
   `calendar_add_event` with `title` "Soup", `start` today's date (`2026-12-05`, all day) and `calendar`, the id
   of the calendar this display's dinner card shows (`read` lists the calendars under `calendar.calendars`;
   "Dinners", say). Den Dash checks that this display's dinner card shows that calendar, and adds it there through
   the binding the card reads. The dinner card shows "Soup" for tonight at its next refresh.
3. **Tomorrow's** is the same with tomorrow's date. A wrong one is taken back in the calendar itself, or with
   `calendar_remove_event` if the dinner calendar is also the one picked for new events.

Only the asking display's dinner calendar is allowed: an agent asked anywhere else (no display), or a display without
a dinner card, can name only the calendar picked for new events ([agents](mcp.md)). If the household holds new
events for an adult, the proposal names the dinner calendar, and is confirmed only while that display's dinner card
still shows it.

## One more service actor

An assistant is a service actor (D17) like any agent or robot: it has grants, and it acts through the same intents.
That is why the assistant's own intent, `assistant.ask`, is not offered on the MCP server: an agent talks to it as a
screen would, not through Den Dash.
