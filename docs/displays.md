# Displays

A display (D32) is a named screen: a place, a screen profile, an audience (who may see and act there) and a purpose.
It shows scenes (D33), full-screen layouts of cards. One Den Dash serves any number of displays, each at its own
address, `/d/{display}`.

## Starting a display

On **Settings → Displays**, under **New display**, give it a name and a place and choose a template (D36). A
template ships in a pack, like a theme or a card. Two are built in:

| Template | What it is |
|---|---|
| Day board | For a 1920x860 wall panel (it fills the screen with nothing to scroll): the time and date, the weather, the calendar, what's counted down to, what's for dinner, the groceries, the chores with who does each, everyone's coins, the timers, now playing and a picture; a **Music** scene to choose what plays; a **Home** scene with the lights (on and off, brightness, scenes) and who's home. After five idle minutes, a full-screen picture show until someone touches it; from 21:00 to 06:00, a quiet clock with the timers, drawn dark and dim. |
| Picture frame | Pictures all day. From 22:00 to 07:00 it shows a big clock. |
| Command center | For a lab's 1920x1080 wall screen, read-only: Kubernetes, Proxmox, the GPUs, the job queue, sensors, cameras and alerts; an incident scene with the runbook and the experiment log. From the [lab pack](lab.md). |

Their picture show uses the photo card from the first-party card pack. Until that pack is installed, the card says it
is not available. With no pictures to show (no photo source bound, or one without pictures), the
picture show shows the time and the date instead of an empty screen, and **Settings** says so under Photos.

**The night scene is dark.** From 21:00 to 06:00 the day board shows a low clock, what's next on the calendar and the
timers, in a fixed dark palette whatever the theme (a dim scene, `dim = true`): nothing bright, warm muted colours, and
small text still at least 4.5:1. The page is dark from the server's first draw. A display started from the template
before 0.1.0-beta.5 has its night scene as it was then: on **Settings → Displays**, under the display, **Draw dark and
dim** turns any scene dark (and back).

**Dinner and groceries.** A template's dinner card shows a calendar and its groceries card a tasks list, which only
an install knows. When starting a display, **New display** offers both: the default calendar binding's calendars and
the default tasks binding's lists, with one whose name says "dinner" or "groceries" (or "meal", "shopping") chosen to
start with. The calendar card then leaves the dinner calendar out, so dinners show once. Choose later, and the card
says to choose one.

**Pictures fill the space, whole.** A photo card and the picture show draw every picture whole, never cropped.
Where one would leave much of the card empty (a 4:3 photo on the wide 1920x860 panel covers less than half of it), the
next ones join it, side by side or one above another, up to four: as many as cover the space best. The show then moves on
past all of them. The card itself shows around the pictures, with no black bars and no blurred copy (heavy for a small
board's GPU). Each picture has its caption over the foot of it on a dark band. A card that would rather
fill its space and crop takes `fit = "cover"` in its settings. **New display** offers a **Picture album**: every
album to start with, or one, for the display's photo cards and its picture show. The sample household has five
invented pictures (a landscape, a portrait, a panorama, on this day a snowman, and in its Winter album a clip: a sled
crossing the hill, eight seconds over its still), so its picture show has something to show.

**Tap a picture to enlarge it.** Any picture (a photo, an album's cover) fills the screen when tapped. Pinch, double-tap
or **+** and **−** zoom, up to six times; drag to look around; swipe, or the arrows, for the next picture and the one
before; **Close**, or a swipe down, puts it away, as do two minutes without a touch. In the idle picture show a tap on a
picture enlarges it, and closing it brings the board back; a touch anywhere else brings the board back at once. Zoomed in,
a photo is loaded again in its source's full size when it has one ([Immich](immich.md)); one without stays at the size
the card shows, so far in, it is soft.

**On this day.** The day board's picture show is a *this-day* show (a photo card's `show = "this-day"`): when the
photo source has photos taken on today's date in earlier years (Immich's *on this day*), it shows those, large, each
with how long ago ("3 years ago") and its caption, and under them the day's first calendar event that hasn't ended,
as one line ("Today: Grandpa Teo visits", or "10:00 Market"). With no such photos it is the plain picture show.
With fewer than twelve, other photos follow them (other ones each hour), so one memory isn't the only picture all day.
- **The event:** it comes from the calendars the display shows (its **Calendars** choice on **Settings → Displays**,
  or the default calendar binding and all its calendars), and only when the display's audience may see that
  calendar; otherwise the line isn't there and nothing of the calendar is read for it.
- **An album picked for the show:** a show narrowed to one album (**Picture album** on **New display**) shows that
  album as before.
- **A board made before this:** **Update** on its Picture show scene (**Settings → Displays**) offers the this-day
  card in place of the old one.

**Clips.** A photo source's short clips (Immich's videos: at most three minutes, at most 1080p) play in the picture
show and the this-day show, where the display shows them:
- **Show clips here**, under the display on **Settings → Displays** (shown when it has a picture show), turns them on
  or off. It is off on a display made before, and on for the day board's picture show; **Update** on its Picture show
  scene offers it to a board made before. Off, a clip isn't in the show at all, its still included, and the display's
  screens can't stream one. A photo card on a board never plays clips.
- **How a clip plays:** muted, with no controls, over its still (the service's thumbnail) until it starts, one at a
  time (never beside other pictures), at most 30 seconds. The show moves on when the clip ends (a 9-second clip
  stays 9 seconds, not held on its last frame), or after 30 seconds, or after the show's own time if that is shorter.
  A show with nothing else to move to (a clip its only picture, or a show that stays put) plays the clip again.
  A clip that can't be played shows its still for the show's time.
- **Less motion:** a screen that asks for less motion shows the still only.
- **Nothing from elsewhere:** a clip streams from the portal (`/media/<binding>/<id>/clip`), never from the service,
  so the display's policy stays same-origin.
- **Checking playback on a small board:** when a clip stops, the screen says how many of its frames were dropped, and
  Den Dash writes it to its log ("display living-room: clip photos/… : 3 of 360 frames dropped in 12 s").

**The pictures move on.** The picture show goes on to the next picture every 30 seconds, and a photo card on a board
every 2 minutes, in order, starting again after the last. The next picture is loaded before it shows, so the screen is
never blank, and it fades in over the last one (at once on a screen set to reduce motion). New photos from the source
don't send it back to the first: it carries on from the picture showing, and a board that idles into its picture show
again carries on where it was. A card's `every_secs` setting changes the pace; `0` keeps one picture.

**An assistant on a display.** **New display**, and each display's row on **Settings → Displays**, has an
**Assistant** choice: no chat card, the default assistant, or one of the household's assistant bindings by name (a
Hermes profile for the house, another for the workshop, say).
- **The day board** gets a chat card in its photo's place on the board (3 by 4 cells); the picture show still shows
  the photos, and nothing else on the board moves. Choosing no chat card again puts the photo card back as it was.
- **The lab's Workshop** has a chat card of its own: the choice says which assistant it talks to.
- **In the card**, the box and **Send** stay at its bottom however long the conversation gets; the turns above them
  scroll, the newest at the bottom, followed as a reply arrives unless you've scrolled up to read. A reply is shown
  without the blank lines some assistants start or end it with.
- **A small chat card opens while in use:** a tap on it opens a day board's card over the right of the board, as tall
  as the screen, with the on-screen keys over its top while you type. It goes back to its cell a minute after its
  last use (a tap, a key, a reply arriving), or on **Done**, beside **Send**, where the keys never cover it. A card
  already that large (the Workshop's) stays as it is.
- **Spoken turns (D46).** When the display has a voice satellite as its ear, what it hears and the reply show on the
  chat card for that assistant, each marked with a small mic, and the card opens as for a typed turn. A proposal
  the spoken turn made shows under it, with the PIN pad on this display. On a scene with no chat card for it, the
  exchange shows over the board, bottom right, for ten seconds after its last word (or while a proposal it made
  waits for the PIN), and goes with a tap on **Close**. Spoken turns are kept and forgotten as typed ones are. While
  the satellite listens, thinks or speaks, the bar says so; idle or unavailable, it says nothing.
- **The command center** keeps no place for one and stays read-only; so does the **picture frame**, which acts for
  nobody.

A template says where a chat card goes with `assistant = { scene = "…", card = "…" }`: the card it takes the place of
([packs](packs.md#display-templates)). Asking (`assistant.ask`) never needs the PIN, in safe mode or not: anyone at the
screen may ask, when the display's `audience.act` roles are granted `assistant.ask`. On the day board, that's adults
and children: the adult role may do everything by default, so whoever stands at the day board, a child too, may ask. A
display for children alone may not (`assistant.ask` isn't a child's by default). **Settings** says, under each
assistant, which displays show a chat card for it, or that none does yet.

**What an ask can do is what the display's audience may do.** The assistant acts back through Den Dash with its own
service actor's token ([the assistant](assistant.md)). While it answers an ask on a display, what it may do there is
held to what both its own grants and the display's `audience.act` roles allow, and it reads only what the display's
audience may see. So at a display where only children act, it may do only what children may, whatever else its own
grants allow. Sensitive actions are only proposed, for an adult to confirm.

A template's own chat card (the Workshop's) can be given another assistant but not taken away; a chat card that took
another card's place can, and that card comes back.

**The display's own speaker and lights.** A display knows its place (the Kitchen, say), and its music and lights
cards use it, so a kitchen panel plays in the kitchen and shows the kitchen's lights first without anyone naming them:
- **Music** plays on the speaker its `player` setting names. With none named, on the first speaker whose name has the
  place's name in it as a whole word, in any case ("Kitchen speaker", "kitchen", "The Kitchen panel"; not
  "Kitchenette"), else the first one in the place's area (when the provider gives speakers an area; Music Assistant
  doesn't), else the first listed. "Play on" still lets someone at the screen pick another.
- **Lights** shows the lights in the place's area first (the area's name matching the place's name, in any case, or
  the place's id), then the others by area, and lights without an area last. The place's scenes come first too.
- **Templates** can read the place too: `display.place` is the place's name ([packs](packs.md#bindings)).

On **Settings → Displays**, under a display that has these cards, an adult can narrow them:
- **Speakers:** which speaker the Music card plays on (or "the speaker named for this display's place"), and which
  speakers it offers under "Play on" and Now playing shows (none ticked: every speaker). They are the card settings
  `player` and `players` (a list of player ids or names).
- **Lights:** which lights the Lights card shows, in the order listed (none ticked: every light, the place's first).
  It is the card setting `lights` (a list of light ids).
- **People:** which people Who's home shows (none ticked: everyone the presence binding lists). It is the card setting
  `people` (a list of person ids). On Home Assistant every login is a `person`, so an assistant's or a service's
  login shows as someone always "not known": leave it unticked.
- **Calendars:** which calendar connection (binding) the agenda, week and month cards read (none picked: the default
  calendar binding), and which of its calendars they show (none ticked: every one). They are the card settings
  `binding` and `calendars` (a list of calendar ids), set on all three kinds of card on the display. After picking
  another connection, save, then tick its calendars: ticks for the old one's calendars aren't kept. A card's
  `skip_calendar` / `skip_calendars` (the dinner and countdown calendars a template leaves out) still leave theirs
  out. The household's birthdays still show, where the display shows them (**Show birthdays here**, below).

**Show birthdays here** (D62) decides whether the display's calendar cards show the household's birthdays: *as its
audience says* (the default: not where guests see the display), *on* (the birthdays of the people its audience sees,
even with guests in its audience) or *off*. It is logged, and goes with an export ([household](household.md)).

**Show rewards here** (D50) does the same for the Rewards card: *as its audience says* (the default: not where guests
see the display, so a day board, which guests see, shows the card's reason instead), *on* (the rewards, who asked for
what, and the coins, even with guests in its audience) or *off*. It is logged as `display.show_rewards`, and goes with
an export. The day board's **Rewards** scene has the Rewards card beside the chores (a row each, with their ticks),
everyone's coins and the timers ([ledger](ledger.md#rewards)). **Add the template's new scenes** offers it to a board
made before, and says when its Rewards card would show nothing there, and why (guests see the display; no rewards
yet).

**Show notes here** (D53) does the same for the Notes card: *as its audience says* (the default: not where guests see the
display), *on* (the notes to the people its audience sees, even with guests in its audience) or *off*. It is logged as
`display.show_notes`, and goes with an export. The day board's **Notes** scene has a sketch pad, the notes and the
timers ([notes](notes.md)). The sketch pad shows on any display.

These narrow what the cards show, not what the display may do: its audience and grants stay as they are, and a
calendar the display may not see is never shown, whatever is ticked.

These settings narrow what the cards show, not what the display may control: a speaker or light left out isn't
shown, but what the display may do is still decided by the grants of the roles its audience lets act there
([safe mode](#safe-mode)).

The lists are what the cards' binding lists now; one that is saved but not listed now stays, marked "not there now".

**New events must show where they are added.** An event added from a display (its agenda's Add field, or the
assistant) goes to the calendar picked on **Settings → New calendar events**. If none of the display's agenda, week
and month cards shows that calendar, the Calendars form says so in plain words, and keeps saying so until it is
ticked here or another calendar is picked on Settings. It saves anyway, since the admin may be partway through a
change (moving the household to a new calendar, say). Right after an add, the display's cards show the new event:
the display waits (2 seconds at most) until the calendar it went to lists it, so the screen's next read has it.

**Countdowns.** The day board's countdown card says "14 days until the winter holidays" for each event in one
calendar: make a calendar for them in your calendar app ("Countdowns", say), put birthdays, trips and holidays there,
and choose it as **Countdown calendar** on **New display** (one whose name says "countdown" is chosen to start with).
The day before and on the day, it says **Tomorrow** and **Today**. The calendar card leaves that calendar out. A
calendar binding reads a number of days ahead (iCal: 30 unless its **days** setting says up to 366), so set it as far
as you count down. The sample household counts down to the winter holidays and a birthday.

![The day board at 1920x860, from the sample household](images/day-board-1920x860.png)

**Read from across the room.** A day board is read from about 3 m, at a glance, so the template sizes what matters
most for that: the time as large as its card allows (by height and by width; a 12-hour time has its AM/PM beside the
digits, smaller), and the next event (the calendar card's first) larger than the rest and free to wrap. **New display**
offers a **Clock** choice, 24-hour or 12-hour, for every clock on the display. CI draws the day board at 1920x860, by
day, at night, with a 12-hour clock at 12:45 and with nothing connected, and fails it if the time or the next event is
cut off, the time is under 100 px, the next event under 36 px, either under 7:1 contrast against its card (counting
opacity), or any text under 4.5:1 (a button that can't be pressed, such as **Done** on a locked screen, is faded on
purpose and measured apart, as WCAG exempts inactive controls). On a panel of about 0.19 mm per pixel that is digits about
14 mm tall and capitals about 5 mm, a little above what a 20/20 eye resolves at 3 m (4.4 mm). The night scene's
palette meets the same contrast while staying dark. If your panel is smaller per pixel or further away, check it
there and record what you find ([below](#record-your-result-on-a-real-panel)).

**What day it is.** The cards work out the day in the household's time zone (**Settings → Time zone**): the calendar
leaves out events that are over and marks today's and tomorrow's, the forecast starts at today, and a chore past its
due date is marked late.

**Night scenes are dim.** A scene with `dim = true` is drawn in a fixed dark palette, whatever the theme, so a screen
in a dark room doesn't light it up. The day board's night scene is one.

**Before anything is connected.** A card whose service nothing is bound to (no binding of its own and no default
binding) stays off a paired screen, so a new board never shows a row of "No … is connected" boxes. On an install with
nothing bound at all, the screen shows one card instead, in the largest space the missing cards left: **Nearly ready**,
and that an adult connects things on **Settings**. The admin's preview still shows every card, each one with nothing
connected marked "Only you see this", so you can see what to bind. A picture show is never left out: with nothing to
show, it shows the time. Nor is a Timers card: Den Dash keeps timers itself, so a timer set on the panel shows and
chimes with nothing bound ([timers Den Dash keeps](capabilities.md#timers-den-dash-keeps)). Nor is a chores card while
Den Dash keeps chores, as the sample household does; a card for another list (the groceries) still needs a binding.

**Ticking off a chore.** Each open chore has a **Done** button. On a locked display in safe mode it works where
everyday taps do (the day board), and otherwise asks for the PIN first ([safe mode](#safe-mode)). A display ticks off a chore assigned to one of the household's people only if that person's role may act there;
a chore with no assignee, or one assigned to a name that isn't one of the household's people, follows the display's
grants alone. Either way the audience's roles must be granted `tasks.complete_item` (children are by default; guests
aren't). A chore with coins, done, proposes them for an adult to approve ([the ledger](ledger.md)). The sample
household's chores are [kept by Den Dash](capabilities.md#chores-den-dash-keeps), so a tick on them is saved like any
other. A bound to-do list (Home Assistant's, for one) ticks off the same way, under the same rules.

**Undo.** For 10 seconds after a tick, the screen shows what was done with an **Undo** button. Undo reopens the chore
(`tasks.reopen_item`), through the same checks as the tick: the same paired screen, where a tap works now (unlocked, or
everyday taps while locked), with its audience's grants. If the tick proposed coins that still wait for an adult, the undo withdraws them (they show as
declined, by the display), and the ledger won't propose them later either. Coins an adult has already approved stay:
reversing them is an adult's job. After the 10 seconds, or from another screen, reopening a chore is an adult's job,
where the list lives.

An event a display adds to the family calendar (`calendar.add_event`) gets the same **Undo** for 10 seconds. Undo finds
that event on the calendar (by its calendar, title and start) and removes it at once (`calendar.remove_event`), with no
adult's confirmation: it is the display's own second thought, on the same paired screen, unlocked, with its audience
allowed to add events. It needs Home Assistant 2026.5 or later, which names each event by its uid; on an older one,
Undo says the event can't be removed and it stays. After the 10 seconds, or from another screen, removing an event is
a proposal an adult confirms, which shows the event's title and start.

**Chores per person.** When the chores card's list has two or more people's chores, it shows a row per person: their
name, how many of theirs are done today ("3 of 7 done"), and each open chore with a ✓ that ticks it off, "late" beside
one that is. Chores nobody is down for come last, as "Anyone". On a small card (`compact = true`, as the day board's
Chores card has), each person's open chores are one line of text ("Feed the cat (late) · Make the bed · …"), so two
children's seven chores each fit, where a list of them, a line each, stopped after the first few. A tap on a person's
line opens a sheet with their open chores, each with a ✓ (Undo shows after a tick, as for any); it closes after a
tick, after 30 seconds, or on **Close**. The day board's Chores card stays 3 columns by 2 rows: the board is four
columns of 3, and a wider card would push the Timers off the row. A list with one person's chores (or nobody's) stays a
list, a line each, with who does it, when it's due and the coins it earns. For one card per person, add a to-do card
with `list` and `assignee` set (and `title` to the person's name); it is always a list.

**A timer that is done chimes** once (one set on the panel by duration, which Den Dash keeps itself, or a bound
provider's), on the screen, with a short tone the page makes itself (there is no sound file).
On a real panel this needs the kiosk to allow sound without a tap ([kiosk](kiosk.md#3-sound)); see
[record your result](#record-your-result-on-a-real-panel) below.
Every scene of the day board shows the timers (the picture show as a strip), since a screen only hears the timers of
the scene it shows. Browsers only play sound after someone has touched the page, unless told otherwise: on a kiosk, start Chromium with
`--autoplay-policy=no-user-gesture-required`, and give the device a speaker or HDMI audio. Without sound, the timer
still shows "done". Writing a template of your own is covered in [packs](packs.md#display-templates).

**A template's new scenes, on a display you already have.** A template can gain scenes in a later version (the day
board's Music scene, say). On **Settings → Displays**, a display whose template has scenes it lacks offers **Add the
template's new scenes**. It adds just those scenes, where the template has them, with the template's scene rules for
them, and keeps everything else as it is: the display's id and its own scenes, their cards and card settings, dims,
its paired screens, voice keys, PIN, ear and assistant. Running it again adds nothing. Den Dash records the template a
display was started from; for one started before it did, it offers only the templates the display fits (the same
screen size, and every scene the display has is one of the template's), names the one when only one fits, and
records it from then on. The change is written to the event log (`display.template_scenes_added`).

**A template's newer version of a scene.** When a template changes a scene a display already has (the day board's
night scene gained what's next), **Settings → Displays** links that scene under **Update a scene from its template**.
The link opens a comparison: the scene now, the scene after the update (a small drawing of each grid, and its cards),
and what changes (cards added, moved, changed or taken away; the grid).

- **The template's new cards** are listed, each with a box to untick. A card whose data isn't there (nothing bound
  for its capability, or no coins given yet for the coins card) starts unticked, with a line saying why; tick it to
  add it anyway. Cards left out stay offered on the comparison.
- **A new dinner, countdown or groceries card** that doesn't get its calendar or list from one of the display's own
  cards asks for it, as New display does; the calendar cards then leave the dinner calendar out.
- **The layout stays the display's**: its cards stay where they are, and one moves to the template's place only when a
  new card needs the room (or it no longer fits the grid). **Show the result** draws the scene as chosen before
  anything changes.

**Update** then replaces just that scene with the result and keeps what the display set: the settings its cards were
given (a calendar, a list, the clock's 12 or 24 hours; settings a card already has stay as they are, and a new card
takes the display's choices from a card of the same kind), the Assistant's chat card, whether the scene is drawn dark
and dim, and everything outside the scene (paired screens, voice keys, PIN, ear). Dark and dim is the display's own choice: when the template draws the scene dark and the display
doesn't, the comparison says so, and **Draw dark and dim** changes it. It updates only the scene as it was shown: if it
changed meanwhile, look at it again. A scene already as its template has it has no link, and updating it changes nothing; neither does one with every new
card unticked.
The update is written to the event log (`display.scene_updated`).

### Moving between scenes

Tap a scene's button in the bar, or drag the board: to the left for the next scene, to the right for the one before. The
board follows the finger, and a short drag springs back. Sliders, text fields, the drawing pad and a conversation keep
their own drags. The board slides the way the buttons lie, and fades to or from a dim scene. On a screen set to
reduce motion (the browser's `prefers-reduced-motion`) scenes, rows, sheets and pictures change at once.

### Naming a scene

Each scene has the name its template gave it. **Settings → Displays** lists every scene of a display with its name: type
the household's own (1 to 60 characters, one line) and **Rename**. The name is the household's: the theme's word for
the scene doesn't replace it ([ADR 0002](adr/0002-theme-pack-format-1.md)), and **Update** keeps it. An empty name
gives back the template's name, and with it the theme's word; a display not started from a template has none to go
back to, so its scenes always need a name. The name is in the database, so an export carries it and a restore brings it
back. A rename is written to the event log (`display.scene_renamed`), with the display and scene ids, not the name.

## Pairing a screen

A display shows only to the screens paired with it, and to the signed-in admin (as a preview).

1. On the screen, open the display's address, for example `http://192.0.2.10:8080/d/kitchen-panel`. It shows
   **Pair this screen** and a code like `JN3ST-F454P`.
2. On a device signed in to Den Dash, open **Settings → Displays**, find the display, and enter the code. The page
   says **Code accepted: waiting for the screen to pick it up**, checks again every few seconds, and says when the
   screen is paired.
3. Within a few seconds the screen shows the display. It stays paired, in a cookie, as long as it is used at least
   once a year.

**Security notes:**
- A code works once, for 5 minutes; once the admin has entered it, the screen has 2 minutes to pick it up. Codes are
  stored hashed and compared in constant time. The Displays page lists the codes waiting and how long ago each was
  shown.
- A browser that signs in as the admin drops the code it was shown, if it opened a display first, and so does the
  admin opening a display with a browser that still holds one. A code is never left waiting for a screen that is
  really the admin's own browser.
- So a screen is paired from another device (a phone, a laptop) signed in as the admin. On a machine that is both
  the screen and the admin's only device, sign in from a second browser profile.
- Only a signed-in admin can enter a code. Ten wrong codes in 10 minutes for a display pause its pairing for a
  minute; the pause never grows.
- A display keeps at most five codes waiting. Past that, a new screen is asked to wait until one is used or
  expires: a waiting code is never pushed out by newer ones.
- A screen can be paired with one display at a time.
- **A screen that lost its pairing** (its cookie gone, after a restart that lost it, say) shows **Pair this screen**
  again. If the display has a paired screen of the same kind (the same few words from its browser, as below), the page
  adds one line: "This display had a paired screen like this one, last seen Sun 13 Dec. If this screen lost its
  pairing, an adult can remove the old one on Settings → Displays." (or "today", "yesterday"). That is all it says of the old screen: not its kind, nor
  anything else.
- **Telling screens apart.** Under each display, **Settings → Displays** lists its paired screens, one line each:
  what the screen is in a few fixed words from its browser (for example "Chromium on Linux (ARM)" or "Safari on
  iPhone"; never the browser's full user agent), when it was paired, and when it was last seen. A screen not seen
  for a week says **not seen since** the day, in the household's time zone, so a stale pairing stands out. The display's line also shows its id (the address a screen opens,
  `/d/<id>`) and whether its PIN is set, in safe mode or not.
- **Forget this screen** unpairs that one screen: its cookie stops working, and that browser shows a new code.
  **Forget its paired screens** unpairs every screen of a display.
- **A browser signed in to Settings can't be a screen.** It shows the display as a preview, and says so at the top:
  "This browser is signed in to Settings, so it shows a preview and can't be one of this display's screens. To use
  this device as a screen, open this page in a private window or another browser." A chat card there says the same
  and sends nothing. If such a browser was shown a code, the code is dropped (as above); entered on **Displays** in
  the next ten minutes, it is refused with that reason rather than "wrong, used or expired". A dropped code never
  pairs: the reason is all that is kept, and only for those ten minutes.
- **Clear waiting codes** drops a display's waiting codes, if screens nobody will pair have filled its five places.
  Paired screens stay paired, and a screen still showing a code asks for a new one. This also drops a code an
  admin has entered but whose screen hasn't picked it up yet, so that screen pairs again.
- **Voice keys.** Under each display, **Voice** makes a key a voice system uses to ask that display's assistant
  (D46): shown once, kept by hash, listed with when it was made and last used, and revoked with **Revoke**. A spoken
  question then shows on the display's screens, and a proposal it makes waits for that display's PIN
  ([voice](assistant.md#voice-d19)).

## Safe mode

A display in safe mode (D37) is locked until someone unlocks it with its PIN, and each display says what its locked
screens may still do (**While locked**, D59, below). Asking its assistant is not a tap that changes something: it
never needs the PIN (what the assistant may then do is held to the display's
audience; see **An assistant on a display** under [Starting a display](#starting-a-display)).

- **Setting the PIN.** The admin sets the PIN on **Settings → Displays**: 4 to 12 digits, stored as an Argon2id
  hash. Changing it ends every unlock.
- **While locked** (D59; the ruling of 2026-12-06: asking, reading and everyday taps need no PIN). Chosen per display
  on **Settings → Displays**, and logged (`display.while_locked`):
  - **Everyday taps work** (the day board's and the picture frame's default). A locked screen acts as the display, with
    its audience's grants, and is logged as `display:<id>`: a timer, a light, music, a new event, a chore's **Done**.
    A tap on something that needs an adult (a sensitive intent) becomes a proposal of this display's. The screen then
    shows what it would do, in Den Dash's own words, with **Confirm with the PIN**: the display's PIN runs it there
    (the same pad and count as unlocking; the screen stays locked), or an adult confirms it in **Settings**. At most
    10 wait for an adult per display; an 11th tap is refused until some are confirmed or declined. The bar says "Safe
    mode: the PIN is for changes that need an adult".
  - **What that means for who stands there.** A locked board with everyday taps acts as the display: it may do every
    non-sensitive thing any of its `audience.act` roles may do. On a family board (`act = ["adult", "child"]`) that is
    every everyday thing an adult may do, such as adding an event, so a child at a locked board can do more than they
    could unlocked as themselves ([unlocking as a person](#safe-mode) holds them to their own grants as well). Nothing
    sensitive happens without the PIN, and a chore ticked while locked pays its assignee, not whoever tapped. If that is
    unwanted on a display, choose **Nothing until the PIN** for it.
  - **Nothing until the PIN** (the default for any other display, and the lab's templates). A tap on a locked screen
    opens the PIN pad, and once the PIN is right the screen is unlocked and the tap runs; **Cancel** leaves it undone.
    The bar says "Safe mode: read-only".

  Either way, no button on a paired screen is greyed out for safe mode: it works, or it asks for the PIN.
- **Unlocking.** On the screen, tap the small closed padlock in the bar (its label says what the PIN is for, as above);
  the digit pad that opens says why, and takes the PIN, then **Unlock**. There is no PIN field, so no
  browser offers to save the PIN; a real keyboard's digits, Backspace, Enter and Escape work too. The unlock lasts 5
  minutes on that screen, or until the open padlock is tapped.
- **Wrong PINs.** A display checks one PIN at a time, and counts each try before checking it, so guesses sent in
  parallel are held to the same limit. Five wrong PINs in 10 minutes lock out the display's unlocking for 5
  minutes; each further lock-out lasts twice as long, up to an hour. The lock-out is per display: any one of its
  screens, or anyone holding one, can trigger it for all of them.
- **Unlocking as a person** (D49, [ADR 0004](adr/0004-a-persons-own-pin-at-the-wall.md)). Someone with a PIN of
  their own (set on **Settings → Household**) whose role the display lets act (`audience.act`) can unlock it as
  themselves: `POST /api/v0/displays/<id>/unlock` with `{"pin", "person"}`. The display's state lists who may
  (`unlock_as`, ids and names) and who it is unlocked as (`unlocked_as`, with the `seconds_left` of its unlock).
  - **On the screen:** the padlock's pad has an **Unlock as…** row above the digits, one button per person who may.
    Tap a name, then enter that person's own PIN; tap it again (or none) for the display's PIN. While it lasts, the
    bar says "Unlocked as <name> · 4 min left" beside the open padlock, which locks it again when tapped.
  - **On a display not in safe mode:** nothing is locked there, so the bar has a small person button, **Unlock as…**,
    instead of a padlock. It opens the same pad, where a person must be chosen (only their own PIN unlocks there).
    Unlocked, what's tapped is theirs (for credit) and held to their grants as well; a chore ticked then pays its
    coins to the one unlocked, not to its assignee. Tapping "Unlocked as <name>" ends it.
  - It lasts the same 5 minutes. The screen then acts as the display, held to that person's grants as well (both
    must allow an action), and every action is logged as them at the display.
  - A chore ticked that way pays its coins to whoever ticked it; naming who did it on **Settings → Chores** still
    has the last word.
  - It never confirms a sensitive intent, an adult's PIN included: the display's PIN stays the adult key.
  - Someone who can't unlock here (unknown, no PIN, a role that doesn't act here) is refused in the same words before
    any PIN is checked; that still counts at the display.
  - **Two counts.** Each try counts at the display (the same count as its own PIN) and for the person, so a pad that
    takes people's PINs gives no more guesses than before. A person's right PIN never clears the display's count. So a
    child's five misses lock the display's own PIN, the adult key, for 5 minutes too (accepted).
- **Acting while locked.** As **While locked** says: everyday taps, or nothing until the PIN. A refusal is written
  to the event log. Asking its assistant is not a tap, and never needs the PIN.
- **Acting while unlocked.** A display acts with the grants of the roles its audience lets act there
  (`audience.act`). A display with `act = []` can't act at all.
- **Sensitive intents.** A tap on a display never carries out a sensitive intent: it is proposed, and waits for an
  adult (D44). Such a proposal is the display's (ruling 2026-12-07, D59): whether its assistant made it while answering
  a question there or a tap on the screen did, it may be confirmed right there with the display's PIN, on an
  on-screen pad, in Den Dash's own words for it ([the assistant](assistant.md)), or by an adult in **Settings**. Wrong PINs there count with unlocking. A display whose audience is adults alone shows, under its bar, what an agent or robot has proposed and is
  waiting (the action, the agent and who it acts for; never the parameters), with "Confirm or decline in Settings".

## Voice: a display's ear

A display can have an ear (D46): a voice satellite that hears for it, such as a Home Assistant voice device in the same
room. The display then shows what the satellite is doing while someone speaks to it.

- **Choosing it.** Bind **Voice satellites** to a provider that has them (Home Assistant: its `assist_satellite`
  entities) on **Settings**. Then, on **Settings → Displays**, each display has a **Voice** choice listing every
  satellite those bindings report now, as "binding label: satellite name", and **None**. Save it; it's written to the
  event log. A satellite its provider doesn't list right now stays chosen, marked "not answering now", and can't be
  chosen afresh until it is listed.
- **What the display gets.** A scene's JSON carries `voice`, `{"satellite": "Kitchen voice", "state": "listening"}`,
  when the display has an ear, for the first draw. The state is `idle`, `listening`, `processing`, `responding`, or
  `unavailable` when the provider can't say (the satellite is off, or the link to the provider is down: a satellite
  never reads as listening on old data). The display's event stream (`GET /api/v0/displays/<id>/events`) sends
  `voice_state` with the same fields once when a screen connects, and again on each change, once each
  ([the assistant](assistant.md)).
- **What it is not.** Choosing an ear doesn't route what is said there through Den Dash; it shows the satellite's state.

## Hiding a photo

"Never show this picture again": a hidden photo is left out of every photo card and the picture show, on every
display, until an adult unhides it on **Settings → Photos** (which lists each one with its picture, when and by whom it
was hidden). Den Dash keeps the list; nothing changes in the photo service.

- **By asking.** Said to a display's assistant (typed or spoken), "this picture" is the one that display's screen
  showed when the question was asked (with several showing together, enlarge the one you mean first). Each screen tells Den Dash which photo it shows as it changes
  (`POST /api/v0/displays/<id>/showing` with `{binding, photo}`, or `{}` for none; a paired screen only, kept in memory).
  The assistant's service actor needs the grant `photos.hide` (on **Settings → Intents**).
- **By a tap**: tap the picture to enlarge it, then **Hide photo** (in the picture show too): the intent `photos.hide`, like any tap, so safe mode and the display's
  grants apply. The photo leaves the card at once, and the card moves on to the next one. Adults have it by default; give it to children on **Settings → Intents** if they should too.

## What a display may show

A display's `audience.see` is who may be standing in front of it. Every binding has an audience too: the roles that
may see its data. A card is sent to a display only when every role the display shows to may see the card's binding.
Otherwise the card says **Not shown on this display**, and none of the binding's data leaves the server.

By default:
- lab status (the `status` capability) is for adults and service actors;
- who's home and away (the `presence` capability) is for the household, adults and children, and service actors;
- everything else is for everyone.

So a guest-facing screen never shows lab detail, or who is away and since when. The day board shows to guests too, so
its **Who's home** card says **Not shown on this display** until an adult lets guests see the presence binding
(**Settings**, the binding's audience); a display for the household alone shows it.

**Lists are not audience-checked.** List cards show the install's own lists (from the setup fixture), which have no
audience. Don't put anything on a list that a display's audience shouldn't see.

**Pictures and media.** Anything else a display's page fetches for a binding, such as pictures, is held to the same
rule by `display_web::request_may_see`. The signed-in admin may fetch it, and so may a paired screen whose
display's audience may see the binding.

## Scene rules

Scene rules (D34) are data on a display: while a condition holds, show another scene, and come back on a touch or
when it stops holding.

```toml
[[rules]]
when = "idle_seconds >= 300"   # CEL (D43)
show = "pictures"              # one of the display's scenes
back = "touch"                 # or "clear": back once `when` no longer holds
```

**What `when` can read:**
- `idle_seconds`: seconds since the screen was last touched;
- `scene`: the scene showing;
- the household's local time (**Settings → Time zone**), whatever the screen's own clock is set to: `hour` (0 to 23),
  `minute`, and `weekday` (0 is Sunday). Also `sprint` and `sprint_seconds_left` ([a clean-up sprint](#a-clean-up-sprint)).

**How the rules run:**
- Every ten seconds the screen reports these values; the server evaluates the rules, within a time limit, and says
  which hold.
- The first rule that holds and would show another scene moves the screen there.
- An earlier rule wins over the scene a later one moved to: an idle board in the picture show (rule 2) goes to the
  night clock (rule 1) at 21:00, and comes back to the board, where it began, in the morning or on a touch. A later
  rule never moves a screen away from an earlier rule's scene.
- A touch brings a screen back from a rule's scene, `back = "touch"` or `"clear"`, and does nothing else: not even
  the click the same touch sends next, which would press what is under the finger on the scene it comes back to. A
  `"clear"` rule that still holds moves it there again once the screen has been unused for a minute: a touch on the
  night clock shows the board for a minute. A tap on a control of a `"clear"` scene (a timer's **Pause** on the night
  clock) is for that control: it acts at once, and the screen stays. A control that can't be pressed now (a timer's
  button on a locked screen) counts as anywhere else: the tap brings the board back.
- No rule moves a screen in use: whatever the scene, the rules wait until a minute after its last use (a tap, a key,
  or an assistant's reply still arriving). Someone typing to the assistant at 20:59 isn't cut off by the night clock
  at 21:00. So a rule acts at the earliest a minute after the screen was last used, even one whose `when` holds
  sooner.
- Choosing a scene by hand clears the rule, and that scene holds for five minutes after the screen's last use. Then
  the rules take over again, so the day board chosen at night goes back to the night clock, and an idle board still
  goes on to the picture show, five minutes being the picture show's own wait. After those five minutes it's like any
  other scene: a later use holds it for a minute. The minute and the five minutes are the same on every display.
- A chat card keeps its conversation and typed text when the scene changes: back on a scene with the same assistant,
  it is as it was, a reply still arriving included. The conversation and any text typed but never sent are
  forgotten after five quiet minutes (no turn and no typing; never while a reply is arriving), or when the page
  reloads, so the next person at a shared screen sees nothing of the last one's.
- A rule that can't be evaluated never holds.
- A display has at most 16 rules.

## Record your result on a real panel

CI draws the day board's scenes at 1920x860 in a headless browser. It can't hear the chime or wait for the evening,
so check these on a real panel and record them here. Name the screen by model and size, never the house.

| Date | Den Dash | Screen | Night scene from 21:00, back at 06:00 | Chime when a timer is done | Picture show when idle, back on a touch | Typing on the panel (PIN and assistant) | Notes |
|---|---|---|---|---|---|---|---|
| 2026-12-05 | 0.1.0-beta.7 | Raspberry Pi 5 kiosk, day board at 1920x860 | not checked yet | not checked yet | not checked yet | not checked yet | After the service restarted, the picture show kept the old Immich error until the kiosk's browser was restarted; a fix is in progress. 0.1.0-beta.6 made the night scene dark (#88). |

For the night scene, the household's time zone must be set (**Settings → Time zone**), or the machine's must be right.
For the chime, start a short timer and leave the screen alone. For typing, follow the three checks at the end of
[the kiosk recipe](kiosk.md#6-troubleshooting): the PIN with the digit pad, a question to the assistant with the
letters, and no system keyboard at any point.

## A clean-up sprint

Everyone at the chores at once, for a few minutes ([ADR 0007](adr/0007-a-clean-up-sprint.md)). The day board's **Sprint** scene starts one of
10, 15, 20 or 30 minutes, on the chores Den Dash keeps ([capabilities](capabilities.md#chores-den-dash-keeps)); a bound
to-do list isn't part of it. One runs at a time in the household.

While it runs, the scene shows the time left and a column a person: their open chores to tick off, and what they have done
in it. **Stop** ends it early. For a minute after the end it shows who did what. The screen chimes when the time is up.

Other screens with the scene go to it by themselves, once nobody has touched them for a minute, by the board's first scene
rule: `sprint` is true while one runs and for a minute after, and `sprint_seconds_left` is the seconds left. A rule of your
own can read both.

Adults and children may start and stop one by default, on a locked screen too where it allows everyday taps. With the
Chore coins pack, each chore done in a sprint also proposes a bonus ([ledger](ledger.md)).

### What the house does

On **Settings → Clean-up sprint** an adult picks what happens in the house, and until then nothing does:
- **Say it out loud:** the voice satellites (Home Assistant's, bound for Voice satellites) that say when a sprint starts, has
  five minutes left, has one minute left, and ends or is stopped. The words are Den Dash's own. A button on the page says
  a sentence on them, to try them.
- **Music:** something from the player's library (Music Assistant's, bound for Media player), or something its **Search**
  finds (an artist, an album, a track, a playlist or a station, from any of its music services), and the player it plays
  on, at the volume it has. A search shows what it found in the list beside the library, with what each one is; pick one
  and **Save**, and its URI and name are kept, so it plays although it isn't in the library. It takes the place of what
  plays there, and pauses at the end.
- **Lights:** a scene for the start and one for the end. Den Dash doesn't put the lights back by itself: pick a scene for the end
  that does.

Each is held to what whoever started the sprint may do at that moment. A child whose grants leave out lights starts a
sprint without the scene, and if an agent's token is revoked in the middle of its sprint, the house does nothing more.
What an admin made sensitive is left out rather than proposed, since an adult's yes would come too late. The log says what
was left out (`sprint.effect_skipped`) or went wrong (`sprint.effect_failed`), and nothing is tried twice. After a restart, a
moment that passed while Den Dash was down stays quiet.
