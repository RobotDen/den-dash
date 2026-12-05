# iCal calendars

The built-in `ical` pack shows calendars from iCal feed addresses. Google Calendar, Nextcloud, Outlook and most
calendar apps publish one for each calendar, often as a private address.

**Step by step:** [Connect a calendar](integrations/ical.md) goes from a new install to cards showing your data.

## Binding a calendar

On `/settings`, choose **iCal feeds** for the calendar capability and fill in:

| Setting | |
|---|---|
| Feed addresses | One or more `https://` addresses, separated by spaces (at most 10). Each becomes a calendar of its own. |
| Time zone | The zone this calendar's times are read in when the feed names none (after its `X-WR-TIMEZONE`). Empty: the household's (**Settings → Time zone**). Cards always show times in the household's zone. |
| Days ahead | How many days of events to show, from the start of today: 1 to 366. 30 if empty. |

**The addresses are kept as a secret.** A private iCal address (Google's "secret address in iCal format", for example)
gives anyone who has it the calendar, so Den Dash stores it like a password: it is never shown again, never logged
and never sent to the component. To change the addresses, enter them all again.

`webcal://` addresses are `https://` addresses with another name: write `https://` instead.

## What it reads

Every 15 minutes Den Dash fetches each address (https only, that address's own host, public addresses only, at most
8 MiB each) and the iCal component turns the feeds into the calendar capability's data:

- **Events** with a start, an end (from `DTEND` or `DURATION`), a title and a place. All-day events keep their dates.
- **Repeating events** (`RRULE`), with exceptions (`EXDATE`), extra dates (`RDATE`), moved or changed instances
  (`RECURRENCE-ID`) and cancelled ones (`STATUS:CANCELLED`). Rules repeat in the event's own wall time, so a 09:00
  weekly event stays at 09:00 across a daylight-saving change.
- **Time zones** by IANA name (`Europe/Berlin`), by the Windows names Outlook and Exchange use (`W. Europe Standard
  Time`), by vendor-prefixed names (`/vendor.example/…/Europe/Berlin`), or from the feed's own `VTIMEZONE` definition.
  Times without a zone use the calendar's `X-WR-TIMEZONE`, else the binding's time zone, else the household's. A time that falls in a
  daylight-saving gap is read with the offset before the gap (02:30 becomes 03:30), as RFC 5545 says.
- The calendar's name comes from `X-WR-CALNAME`, else "Calendar 1", "Calendar 2"…

If any feed can't be read, the card keeps showing the last events it had, marked as stale (`source.stale`), and
Den Dash's log says why, by feed number ("feed 2: HTTP 404"). It never names the address.

## Limits

A feed is untrusted input, so the component holds it to limits. Anything past them is refused or cut, and never
stalls or crashes Den Dash:

| Limit | Value |
|---|---|
| One feed | 8 MiB |
| One unfolded line | 64 KiB |
| Nesting of `BEGIN` blocks | 6 |
| Components in one feed | 50 000 |
| Properties in one component, and in one feed | 300, and 200 000 |
| `EXDATE` and `RDATE` values per event, and per feed | 1000, and 100 000 |
| A rule's text | 500 bytes |
| Rules more frequent than daily (`HOURLY`, `MINUTELY`, `SECONDLY`), or with parts this reader doesn't know | refused: the event shows once |
| Times of day one rule makes per day (`BYHOUR` × `BYMINUTE` × `BYSECOND`) | 100 |
| Work per poll, all feeds together (each period, day scanned and candidate is a step) | 2 000 000 steps, shared equally by the feeds |
| Work one rule may do | its fair share of what is left of its feed's steps (at least 5000, at most 200 000) |
| Instances of one event in the window | 500 |
| Events in one answer, all feeds together | the 1000 soonest |
| Titles and places | 200 characters |

A rule without `COUNT` starts at the window, however long ago it began; one with `COUNT` is counted from its start,
so a daily `COUNT` rule that began decades ago can reach its limit. **When a limit cuts a rule short, the card still
shows what was read, marked as stale, and the log names the feed** ("feed 2: some repeating events were too complex
to show in full"), rather than show a calendar that silently lacks events.

Two readings of RFC 5545 worth knowing: `DTSTART` is always the first instance and counts toward `COUNT`, even when
the rule doesn't match it (as RFC 5545 3.8.5.3 says, and as Google Calendar and libical do); and `BYWEEKNO` uses ISO
weeks, whatever `WKST` says.

The component also runs under the sandbox's limits for each call: 5 seconds and 256 MiB.

## The component

Its source is `components/ical` in this repository. Recurrence rules are expanded by its own bounded reader of RFC 5545 (`FREQ` daily to yearly, `INTERVAL`, `COUNT`, `UNTIL`, `BYMONTH`, `BYWEEKNO`, `BYYEARDAY`, `BYMONTHDAY`, `BYDAY` with ordinals, `BYHOUR`, `BYMINUTE`, `BYSECOND`, `BYSETPOS`, `WKST`), and time zones come from the IANA database bundled with [jiff](https://crates.io/crates/jiff). It is built by `components/build.sh ical`, shipped prebuilt as
`packs/ical/ical.wasm` and pinned in `packs/ical/den-pack.toml` by its SHA-256. CI rebuilds it and checks it matches.
