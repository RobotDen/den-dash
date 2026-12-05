# Music Assistant

The built-in `music-assistant` pack shows what each player of a Music Assistant server on the house network is doing:
playing, paused, idle or off, with the title, artist, album and volume. Changes appear as they happen. Cards can play,
pause, skip to the next or previous track, and set the volume, per player.

**Step by step:** [Connect Music Assistant](integrations/music-assistant.md) goes from a new install to cards showing your data.

## Binding Music Assistant

On `/settings`, choose **Music Assistant** for the media player capability and fill in:

| Setting | |
|---|---|
| Music Assistant address | Where Music Assistant answers on your network, like `http://192.0.2.20:8095` (port 8095 by default). Den Dash connects to exactly this scheme, host and port and nothing else on your network. |

## What it reads and sends

Den Dash keeps one WebSocket open to the server's `/ws`. When it connects, the component asks for every player
(`players/all`), and from then on it follows `player_added`, `player_updated` and `player_removed` events. A player the
server marks unavailable or powered off shows as off. While the connection is down, cards keep the last players,
shown as off, and Den Dash reconnects on its own.

Each media intent becomes one command for one player the server has listed:

| Intent | Command |
|---|---|
| `media_player.play`, `pause`, `next`, `previous` | `players/cmd/play`, `pause`, `next`, `previous` |
| `media_player.set_volume` (0 to 100) | `players/cmd/volume_set` |

Everything the server sends is treated as untrusted: names and titles are cut to 200 characters and cleaned of
control characters, at most 64 players are kept, and anything the component doesn't recognise is ignored.

## Album art

A playing player's art is the picture the server names for its current track (`current_media.image_url`). Den Dash
serves it at `/media/<binding>/<id>`, fetched from the server's own image proxy (`/imageproxy` at the bound address)
only when a display asks, and only to whoever may see the binding. Only PNG, JPEG, GIF or WebP pictures of at most
2 MiB are passed on. Art the server names somewhere else, such as an image on the internet, is not shown: Den Dash
reaches nothing but the bound address.

## Not yet

- **Sign-in.** Music Assistant's local API has traditionally needed no token, and this pack sends none. A server
  that requires one won't list any players yet.
- The protocol follows Music Assistant's documented WebSocket API and is tested against a fake server with invented
  players (`tests/music_assistant.rs`), not yet against a real server.
