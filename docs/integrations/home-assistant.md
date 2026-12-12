# Connect Home Assistant

This walkthrough takes a new install, set up with the sample household, to cards that show your Home Assistant's
weather and timers. Everything happens on the settings pages: no file is edited by hand. The same steps bind lights
and scenes, sensors, presence, and tasks and lists.

What Home Assistant provides, and how Den Dash talks to it, is in [the Home Assistant reference](../home-assistant.md).

## Before you start

- Den Dash is installed and set up ([installing](../install.md)), and you can get an admin code on its machine.
- Home Assistant runs on your network, and the machine running Den Dash can reach it. Removing a calendar event
  from Den Dash (`calendar.remove_event`) needs **Home Assistant 2026.5 or later**, the first to give each event's
  id: on an older one, events show and can be added, and removing one is refused with that version named. Everything
  else works with older versions too.
- In Home Assistant, open your profile, then **Security**, and under **Long-lived access tokens** create one. Copy it:
  Home Assistant shows it only once. A Home Assistant user of its own for Den Dash makes it easy to see and revoke
  what Den Dash does.

## Steps

1. **Sign in to the settings pages.** Open `/admin` on your Den Dash (for example `http://den-dash.example:8080/admin`)
   and enter an admin code. On the machine Den Dash runs on, `sudo den-dash-admin code` prints one after the
   one-line installer, or `den-dash admin code` otherwise ([getting an admin code](../install.md#getting-an-admin-code)).
   You land on **Settings**.
2. **Choose Home Assistant for the weather.** Under **Weather**, choose **Home Assistant (home-assistant/hub)** in
   **Bind to**, and press **Next**.
3. **Fill in the form**, leaving **Id** and **Name** as they are:

   | Field | Enter |
   |---|---|
   | Home Assistant address | Where Home Assistant answers, with `http://` and the port. This walkthrough uses `http://homeassistant.example:8123`; yours may be an address like `http://192.0.2.10:8123`. |
   | Access token | The long-lived access token you created. |

   Keep **The default for Weather** ticked: the cards then use Home Assistant in place of the sample weather.
4. **Press Save.** Back on **Settings**, the new binding is listed under **Weather** with the **default** badge. Below
   it, it says *Waiting for the first answer*, then *Working* once Home Assistant has answered (reload the page).
5. **Do the same for Timers.** Under **Timers**, choose **Home Assistant (home-assistant/hub)** again, enter the same
   address and token, and save. Every Home Assistant binding with the same address and token shares one connection.
   Bind **Lights and scenes**, **Sensors**, **Presence** and **Tasks and lists** the same way if you want them.

**The token stays on this install.** Den Dash keeps it like a password: the form never shows it again (to change it,
type a new one; leave it empty to keep it), it isn't written to the log, the Home Assistant component never sees it,
and `den-dash export` leaves it out, so after a restore you enter it again.

## What you should now see

On **Settings**, both bindings say *Working*. On a display with a weather card and a timers card, such as the sample
kitchen panel's **Family** scene:

- The weather card is titled with your weather entity's name (here `Maple Street`), shows the temperature
  (`14°`), the condition (`Partly cloudy`) and the humidity (`62% humidity`), and the coming days with their
  highs and lows, with a rain badge on a wet day (`80% rain`).
- The timers card lists Home Assistant's timers: a running one (`Pasta`) with the time it ends.

Changes in Home Assistant appear within a second or two, without reloading.

![The kitchen panel after binding Home Assistant: the weather card shows Maple Street, 14°, partly cloudy, and the timers card shows a running pasta timer](img/home-assistant.png)

The screenshot is the sample household's kitchen panel (its **Family** scene), taken by the test that follows
this walkthrough against a fake Home Assistant with invented data.

## If it doesn't work

Look under the binding on **Settings**. When it isn't working, it says what happened and what to do, in the same
words as below; it never repeats the address or the token. Den Dash's log has the details.

- **Home Assistant turned down the access token.** The token is wrong or was deleted. Den Dash stops trying, since
  Home Assistant can block an address after a few failed sign-ins. In Home Assistant, open your profile, then
  **Security**, create a long-lived access token, open the binding with **Edit**, paste it and save.
- **Den Dash can't find Home Assistant's server.** The name in the address doesn't resolve on the machine Den Dash
  runs on. Check it for typos; if the name works only on some devices, use the IP address, like
  `http://192.0.2.10:8123`.
- **Nothing at that address accepted the connection.** Home Assistant isn't running there, or listens on another port
  (it's usually 8123).
- **Home Assistant didn't answer in time**, or **Den Dash can't reach Home Assistant**: it's off, or not reachable
  from the machine Den Dash runs on. Open the address in a browser there; `curl http://192.0.2.10:8123/api/` answers
  `401` when Home Assistant is there. A firewall or another network can block it.
- **Something answers at that address, but it isn't Home Assistant.** The host or port points to another program, or
  to a proxy's sign-in page. Use the address you open Home Assistant at.
- **Home Assistant's HTTPS certificate isn't trusted** by this machine: it's self-signed, expired, or made for another
  name. Use the `http://` address on your home network, or give Home Assistant a certificate from an authority the
  machine trusts. Den Dash never skips certificate checks.
- **The form says the address can't be used:** write the whole address, starting with `http://`, then the host and
  the port. A user name and password don't go in the address. Link-local, multicast and broadcast addresses are
  never contacted.
- The card still shows the sample weather: the Home Assistant binding isn't the default. Press **Make default** next
  to it on **Settings**.
