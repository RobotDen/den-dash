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
   - the token is one for every conversation, so a call can't say which ask it serves: while several asks are being
     answered, every call is held to all of their displays at once, the strictest. Calls made when no ask is being
     answered (a voice assistant, a scheduled job) keep the service actor's own grants.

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
`assistant.asked`, then `assistant.replied` or `assistant.failed`, with the display, the binding, sizes and the number
of proposals, never the words. A failure is reported with a fixed message, never the assistant's address.

**Limits:**
- 30 seconds for the reply to start;
- 60 seconds between two pieces of it;
- 5 minutes and 256 KiB for the whole turn.

## Voice (D19)

Voice takes the same path, and Den Dash names no voice product. A house's voice assistant (one that turns speech into
text and back) either:
- talks to the assistant as any client of it would, while the assistant acts through Den Dash's MCP server with its token; or
- calls Den Dash's intents itself: as an MCP client with a token of its own, or through plain HTTP once people sign in.

In both cases the same grants apply, and sensitive actions wait for an adult.

## One more service actor

An assistant is a service actor (D17) like any agent or robot: it has grants, and it acts through the same intents.
That is why the assistant's own intent, `assistant.ask`, is not offered on the MCP server: an agent talks to it as a
screen would, not through Den Dash.
