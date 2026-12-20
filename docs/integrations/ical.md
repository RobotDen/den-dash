# Connect a calendar (iCal)

This walkthrough takes a new install, set up with the sample household, to an agenda card that shows your own
calendar. Google Calendar, Nextcloud, Outlook and most calendar apps publish each calendar as an iCal address.
Everything happens on the settings pages.

How Den Dash reads the feeds, and its limits, are in [the iCal reference](../ical.md).

## Before you start

- Den Dash is installed and set up ([installing](../install.md)), and you can get an admin code on its machine.
- Each calendar's iCal address. In Google Calendar: the calendar's **Settings and sharing**, then **Secret address
  in iCal format**. In Nextcloud: the calendar's menu, **Share**, **Copy subscription link**. In Outlook on the web:
  **Settings**, **Calendar**, **Shared calendars**, **Publish a calendar**, the ICS link.
- Den Dash must be able to reach the address over the internet: `https://` only, and a host name, not an IP address.

## Steps

1. **Sign in to the settings pages.** Open `/admin` on your Den Dash (for example `http://den-dash.example:8080/admin`)
   and enter an admin code. On the machine Den Dash runs on, `sudo den-dash-admin code` prints one after the
   one-line installer, or `den-dash admin code` otherwise ([getting an admin code](../install.md#getting-an-admin-code)).
   You land on **Settings**.
2. **Choose iCal for the calendar.** Under **Calendar**, choose **iCal feeds (ical/feeds)** in **Bind to**, and press
   **Next**.
3. **Fill in the form**, leaving **Id** and **Name** as they are (or name it, like *Family*):

   | Field | Enter |
   |---|---|
   | Feed addresses | Your calendar's secret iCal address, starting with `https://`. Several calendars: all their addresses, separated by spaces. |
   | Time zone | Your household's time zone. This walkthrough uses `Europe/Berlin`. |
   | Days ahead | How far ahead to show events. This walkthrough uses `14`; empty means 30. |

   Keep **The default for Calendar** ticked: the cards then use your calendar in place of the sample one.
4. **Press Save.** Back on **Settings**, the binding is listed under **Calendar** with the **default** badge. It says
   *Waiting for the first answer*, then *Working* once the feeds have been read (reload the page).

**The addresses stay on this install.** A secret iCal address gives the calendar to anyone who has it, so Den Dash
keeps it like a password: the form never shows it again (to change the feeds, enter them all again; leave it empty to
keep them), the log names a feed only by its number, the iCal component never sees it, and `den-dash export` leaves
it out, so after a restore you enter it again.

Den Dash reads the feeds every 15 minutes, so an event you add shows up within a quarter of an hour.

## What you should now see

On **Settings**, the binding says *Working*. On a display with an agenda card, such as the sample kitchen panel's
**Family** scene, the agenda shows your events from today on, soonest first, with their dates and times in the
household's time zone: here `Swim gala` tomorrow and `Library books due` the day after. The agenda is titled
**Calendar** (or the card's `title` setting, when it has one), whatever the binding is named.

The sample panel's dinner card reads the calendar named in its own settings (`family` in the sample household), so
it says there are no dinners until a calendar of that name is bound.

![The kitchen panel after binding an iCal feed: the agenda card lists Swim gala and Library books due](img/ical.png)

The screenshot is the sample household's kitchen panel (its **Family** scene), taken by the test that follows
this walkthrough against a fake calendar feed with invented data.

## If it doesn't work

Look under the binding on **Settings**. When it isn't working, it says what happened and what to do, in the same
words as below; it never repeats a calendar's address. With several feeds, it names the one by its place in the list
(*Calendar address 2: ...*). Den Dash's log has the details.

- **The form says "write https:// in place of webcal://".** Some apps hand out `webcal://` addresses. They are
  `https://` addresses with another name: change the start and save again.
- **The form says to give https:// addresses with host names.** Each address must start with `https://` and name a
  host; separate several with spaces, at most 10.
- **That address answers, but not with a calendar.** It's a web page (the calendar as you see it, or a sign-in page),
  not the calendar's iCal address. In Google Calendar, the iCal address is in the calendar's settings, under
  **Integrate calendar**, *Secret address in iCal format*.
- **The calendar isn't at that address any more.** It was unshared or moved. Copy its iCal address again and paste it
  into the binding (**Edit**).
- **The calendar's server turned the address down.** The private address may have been reset. Copy the secret iCal
  address again and paste it into the binding.
- **Den Dash can't find the calendar's server.** The name in the address doesn't exist: check it for typos, or copy
  the address again.
- **A calendar feed is read from the public internet**, and the address points into a private network. Den Dash
  fetches iCal feeds from the internet only; a calendar server on your home network isn't reachable this way.
- **The calendar is larger or more deeply nested than Den Dash reads.** Use one with fewer events, or split it.
- The events are an hour or more off: set **Time zone** on the binding, like `Europe/Berlin`.
