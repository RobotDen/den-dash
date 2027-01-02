# Music Assistant

The built-in `music-assistant` pack shows what each player of a Music Assistant server on the house network is doing:
playing, paused, idle or off, with the title, artist, album and volume. Changes appear as they happen. Cards can play,
pause, skip to the next or previous track, and set the volume, per player: the **Now playing** card has one row of
buttons (◀◀ back, ▶ play or ❚❚ pause, ▶▶ next, and − and + for the volume a step of 10 either way, with the volume
between them), for the player it shows. A display in safe
mode shows them, and they work once it is unlocked.

**Step by step:** [Connect Music Assistant](integrations/music-assistant.md) goes from a new install to cards showing your data.

## Binding Music Assistant

On `/settings`, choose **Music Assistant** for the media player capability and fill in:

| Setting | |
|---|---|
| Music Assistant address | Where Music Assistant answers on your network, like `http://192.0.2.20:8095` (port 8095 by default). Den Dash connects to exactly this scheme, host and port and nothing else on your network. |
| Access token | A long-lived access token (in Music Assistant: **Settings**, then **Profile**, **Long-lived access tokens**). Music Assistant 2.7 and later need it. Kept secret: never shown again, never in exports. |

## What it reads and sends

Den Dash keeps one WebSocket open to the server's `/ws`. When it connects, Den Dash first signs in: it sends
`{"message_id": "auth", "command": "auth", "args": {"token": …}}` with the token, as Music Assistant 2.7 and later
(API schema 28 on) require before anything else. The token goes from the host straight onto the connection and never
reaches the component. If the server turns it down (error 20, 21 or 23), the binding says Music Assistant needs a
token and the connection stops, so a wrong token isn't tried again; saving the binding starts it afresh. An older
server, from before sign-in, says so by its API schema and answers the sign-in as an unknown command; any error on
the sign-in that isn't a refusal is taken that way, and the players are asked for (once per connection). A server
that takes the connection and then answers nothing leaves the binding saying so after 30 seconds, rather than
waiting for good. Once signed in, the component asks for every player
(`players/all`), and from then on it follows `player_added`, `player_updated` and `player_removed` events. A player the
server marks unavailable or powered off shows as off. While the connection is down, cards keep the last players,
shown as off, and Den Dash reconnects on its own.

**The library** (what a music card and the clean-up sprint offer to play) is asked for with the players, on every new
connection: up to 200 each of playlists, albums, artists and stations (`music/<kind>s/library_items`), newest first
(`order_by = timestamp_added_desc`), so a playlist added last is among them however many there are. A server that
refuses that order is asked again in its own (by name). At most 200 are shown in all, favourites first; a search finds
the rest. It stays current while connected: Music Assistant's `media_item_added`, `media_item_updated` and
`media_item_deleted` events have that kind asked for again, and the whole library is asked for again every hour, in
case one was missed.

Each media intent becomes one command for one player the server has listed:

| Intent | Command |
|---|---|
| `media_player.play`, `pause`, `next`, `previous` | `players/cmd/play`, `pause`, `next`, `previous` |
| `media_player.set_volume` (0 to 100) | `players/cmd/volume_set` |
| `media_player.search` (`query`, optional `kind`) | `music/search` (no player) |
| `media_player.join` (`player`, `leader`), `media_player.leave` (`player`) | `players/cmd/group` (the player joins the leader's group), `players/cmd/ungroup` |

**Search** (D47) asks Music Assistant to search every provider it has (Spotify through its Spotify provider, local
files, radio) and waits up to 10 seconds for the answer. It returns up to ten items, of every kind in turn (an artist,
an album, a track, a playlist, a station, then the next of each), or only the `kind` asked for (`artist`, `album`,
`track`, `playlist` or `radio`):

```json
{ "items": [
  { "id": "spotify://artist/…", "name": "The Sample Quartet", "kind": "artist" },
  { "id": "spotify://album/…", "name": "Indoor Weather", "kind": "album", "by": "The Sample Quartet" }
] }
```

Each `id` is Music Assistant's own address for the item, which `media_player.play_item` plays. Den Dash checks the
answer's shape before passing it on, and offers only ids `play_item` takes (`<catalog>://<kind>/<id>`, at most 500
characters, never a web or file address): anything else the server found is left out. A search changes nothing, so it isn't sensitive; anyone who may use the media
intents may search.

Everything the server sends is treated as untrusted: names and titles are cut to 200 characters and cleaned of
control characters, at most 64 players are kept, and anything the component doesn't recognise is ignored.

## Which speaker a panel plays on

Music Assistant lists every player it has: speakers, TVs, laptops, groups. A display's **Music** card plays on the
one its `player` setting names; with none named, on the speaker named for the display's place (a player whose name
has the place's name in it as a whole word, in any case: "Kitchen speaker" for a display in the Kitchen), else the
first listed. Music Assistant's players carry no area, so the name is what matches; name the panel's speaker after
its room in Music Assistant, or pick it on **Settings → Displays** under the display (**Speakers**). There, an adult
can also limit which players the display offers under "Play on" (the card setting `players`, a list of player ids
or names; none: every player). That narrows what the card shows, not what the display may control: the display's
grants still decide what it may do ([displays](displays.md#safe-mode)). See [displays](displays.md#starting-a-display).

**A speaker on the panel itself** (squeezelite on the kiosk Pi, say): run squeezelite with a fixed MAC address, `-m`
followed by one of your choosing, such as the locally administered `-m 02:00:00:00:00:01` (a different one per
player). Music Assistant names a squeezelite player by that address. Without `-m`, squeezelite can come up after a
reboot as `00:00:00:00:00:00` or another new address, so it's a new player to Music Assistant, and a display whose
**Speakers** choice names the old one shows it as unavailable.

## Album art

A playing player's art is the picture the server names for its current track (`current_media.image_url`). Den Dash
serves it at `/media/<binding>/<id>`, fetched from the server's own image proxy (`/imageproxy` at the bound address)
only when a display asks, and only to whoever may see the binding. Only PNG, JPEG, GIF or WebP pictures of at most
2 MiB are passed on. Art the server names somewhere else, such as an image on the internet, is not shown: Den Dash
reaches nothing but the bound address.

## Not yet

- The protocol follows Music Assistant's documented WebSocket API and is tested against a fake server with invented
  players (`tests/music_assistant.rs`), not yet against a real server.
