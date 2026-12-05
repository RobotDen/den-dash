# Connect Music Assistant

This walkthrough takes a new install, set up with the sample household, to a now-playing card that shows what your
Music Assistant players are playing. Everything happens on the settings pages.

How Den Dash talks to Music Assistant is in [the Music Assistant reference](../music-assistant.md).

## Before you start

- Den Dash is installed and set up ([installing](../install.md)), and you can get an admin code on its machine.
- Music Assistant runs on your network, and the machine running Den Dash can reach it (its web interface's address,
  port 8095 by default).
- Music Assistant's local API needs no token, so there is no secret to create. A server that requires sign-in isn't
  supported yet.

## Steps

1. **Sign in to the settings pages.** Open `/admin` on your Den Dash (for example `http://den-dash.example:8080/admin`)
   and enter an admin code. On the machine Den Dash runs on, `sudo den-dash-admin code` prints one after the
   one-line installer, or `den-dash admin code` otherwise ([getting an admin code](../install.md#getting-an-admin-code)).
   You land on **Settings**.
2. **Choose Music Assistant for the media player.** Under **Media player**, choose
   **Music Assistant (music-assistant/server)** in **Bind to**, and press **Next**.
3. **Fill in the form**, leaving **Id** and **Name** as they are:

   | Field | Enter |
   |---|---|
   | Music Assistant address | Where Music Assistant answers, with `http://` and the port. This walkthrough uses `http://music.example:8095`; yours may be an address like `http://192.0.2.20:8095`. |

   Keep **The default for Media player** ticked: the cards then use Music Assistant in place of the sample player.
4. **Press Save.** Back on **Settings**, the binding is listed under **Media player** with the **default** badge. It
   says *Waiting for the first answer*, then *Working* once Music Assistant has listed its players (reload the
   page).

## What you should now see

On **Settings**, the binding says *Working*. On a display with a now-playing card, such as the sample kitchen panel's
**Family** scene, the card shows the player that is playing (`Kitchen speaker`), with the title
(`Morning Toast Shuffle`) and artist (`The Invented Trio`). Changes in Music Assistant appear within a second or
two, without reloading.

![The kitchen panel after binding Music Assistant: the now-playing card shows Morning Toast Shuffle by The Invented Trio on the kitchen speaker](img/music-assistant.png)

The screenshot is the sample household's kitchen panel (its **Family** scene), taken by the test that follows
this walkthrough against a fake Music Assistant with invented data.

## If it doesn't work

Look under the binding on **Settings**:

- **The form says "write the whole address, starting with http:// (or https://)…"**: an address like
  `192.0.2.20:8095` needs `http://` in front.
- **Not working: could not connect**, or it stays on *Waiting for the first answer*: check the address and port from
  the machine Den Dash runs on (`curl http://192.0.2.20:8095/` answers with Music Assistant's page).
- No players are listed: the server may require sign-in, which isn't supported yet.
