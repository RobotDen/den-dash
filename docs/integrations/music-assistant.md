# Connect Music Assistant

This walkthrough takes a new install, set up with the sample household, to a now-playing card that shows what your
Music Assistant players are playing. Everything happens on the settings pages.

How Den Dash talks to Music Assistant is in [the Music Assistant reference](../music-assistant.md).

## Before you start

- Den Dash is installed and set up ([installing](../install.md)), and you can get an admin code on its machine.
- Music Assistant runs on your network, and the machine running Den Dash can reach it (its web interface's address,
  port 8095 by default).
- A **long-lived access token** from Music Assistant: Music Assistant 2.7 and later answer nothing without one. In
  Music Assistant, open **Settings**, then **Profile**, and create one under **Long-lived access tokens**. Copy it
  when it is shown: you paste it into Den Dash in step 3. (An older server, from before sign-in, takes any token.)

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
   | Access token | The long-lived access token you created in Music Assistant. It's kept secret: Den Dash uses it to sign in, never shows it again, and leaves it out of exports. |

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


## The library, and Spotify

Den Dash also lists Music Assistant's library: its playlists, albums, artists and radio stations,
favourites first, at most 200, each by Music Assistant's own address for it (`library://playlist/…`,
`spotify://playlist/…`). An agent reads it in `media_player`'s `library`. It's read once each time Den Dash connects,
so something added in Music Assistant shows after the next reconnect.

To play one, an agent (or a voice turn, through a display's assistant) calls `media_player.play_item` with the
player and the item, each by its id or its name: the item replaces what that player was playing. A name the library
doesn't have is searched for in Music Assistant and the best match played ("play Sample Band": the artist), in the same
call; the answer says what was played. On a panel, the
**Music** card shows the library as tiles, and a tap plays one on the speaker the card names (its `player` setting,
picked on **Settings → Displays**; until one is named, the speaker named for the display's place, such as "Kitchen
speaker" in the Kitchen, else the first listed). The day board has it on its **Music** scene, beside Now playing.

Den Dash stores no Spotify login. Add Music Assistant's Spotify provider in Music Assistant (it needs
Spotify Premium) and add the playlists you want to its library: they then show in Den Dash's library with the rest.

## If it doesn't work

Look under the binding on **Settings**. When it isn't working, it says what happened and what to do, in the same
words as below; it never repeats the address. Den Dash's log has the details: each connection attempt that fails
is logged as `integration socket music-assistant/server: could not connect: …`, a binding that has shown nothing
for a minute gets one warning line with its id and the stage it is stuck at, and the binding's first answer is logged
as `integration music-assistant/server: binding <id> is working`.

- **The form says "write the whole address, starting with http:// (or https://)…"**: an address like
  `192.0.2.20:8095` needs `http://` in front.
- **Den Dash can't find Music Assistant's server.** The name in the address doesn't resolve on the machine Den Dash
  runs on. Check it for typos, or use the IP address.
- **Nothing at that address accepted the connection.** Music Assistant isn't running there, or listens on another port
  (it's usually 8095).
- **Music Assistant didn't answer in time**, or **Den Dash can't reach Music Assistant**: it's off, or not reachable
  from the machine Den Dash runs on. `curl http://192.0.2.20:8095/` answers with Music Assistant's page there when it
  is.
- **Something answers at that address, but it isn't Music Assistant.** Use the address you open Music Assistant at.
- **That player isn't on the Music Assistant server now** (on the card, after a button): the speaker is off or was
  removed. Check it's on and shows in Music Assistant, then try again.
- **Music Assistant took the connection but hasn't answered Den Dash's sign-in** (after 30 seconds with nothing
  shown): something answers at the address but doesn't reply. Check the address is Music Assistant itself (its web
  interface, port 8095 by default) and that it runs normally; restarting it often helps. The binding keeps its
  connection, so an answer that comes later still counts.
- **Den Dash can't finish connecting to Music Assistant: there has been no answer at all** (after a minute with
  nothing shown): the connection was never completed. Check the address is Music Assistant itself, with its port (8095
  by default), and that it opens in a browser on the same network as Den Dash. When Music Assistant runs as a Home
  Assistant add-on, check that port 8095 is exposed under the add-on's **Network** settings: Home Assistant's own
  address and port don't reach it.
- **Den Dash hasn't been able to ask Music Assistant for anything yet** (after a minute with nothing shown): restart
  Den Dash. If it lasts, the log has one warning line naming the binding and where it is stuck.
- **Music Assistant needs a token.** The binding has none, or Music Assistant turned the one in it down: it's wrong, or
  it expired or was deleted. In Music Assistant, open **Settings**, then **Profile**, create a long-lived access
  token, and paste it into this binding's **Access token** (Edit). Den Dash doesn't try a refused token again until
  you save the binding.
