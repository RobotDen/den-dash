# Immich photos

The built-in `immich` pack shows photos from an Immich server on the home network: the albums
you choose, and **on this day** (photos taken on today's date in earlier years). A picture-frame card cycles through
them.

**Step by step:** [Connect Immich photos](integrations/immich.md) goes from a new install to cards showing your data.

## Binding it

On `/settings`, choose **Immich** for the photos capability and fill in:

| Setting | |
|---|---|
| Immich address | Where Immich runs, like `http://photos.example:2283` (a `local_url`). |
| API key | From Immich: Account settings, API keys. Kept secret: never shown again, and never handed to the component. |
| Albums | The albums to show, by name, separated by commas. Empty: all of them, up to 10. |
| Most photos | 1 to 500 (100 if empty). |
| Time zone | Empty: the household's (**Settings → Time zone**), so "on this day" is today where you are. Or a zone like `Europe/Berlin`. |

## What Den Dash reaches, and what it doesn't

- **Only the address you bound.** Den Dash connects to exactly that scheme, host and port, even though it is a
  private address, follows no redirect off it, and checks the address again before every connection. Every other
  outbound request stays public-only (see the `local_url` setting kind in [capabilities](capabilities.md)).
- **The API key stays with the host.** Den Dash sends it as the `x-api-key` header on its own requests. The Immich
  component sees Immich's answers, never the key or the network.
- **Displays never load anything from Immich.** A photo's address is on the portal itself,
  `/media/<binding>/<photo>`. When a display asks for one, Den Dash fetches the picture from Immich's thumbnail
  endpoint (`?size=preview` by default, or `?size=thumbnail`) and passes it on only if its bytes are a PNG, JPEG,
  GIF or WebP image of at most 2 MiB. SVG and everything else are refused, so a picture can't carry script. A
  display's Content-Security-Policy stays `img-src 'self'`.
- **Only listed photos, only to who may see them.** `/media` serves the photos the binding currently lists and
  nothing else, so it can't be used to read other assets from Immich. And it serves them only to the signed-in admin
  or a paired screen whose display's audience may see photos; anyone else gets a 404 and nothing is fetched.
- **Gentle on Immich.** Pictures are kept in memory for 15 minutes and fetched at most 4 at a time, so many screens
  showing the same album ask Immich once.

## How it reads

Every 15 minutes (a service on the house network may be polled every 15 seconds at most often, a public one every
minute):

1. `GET /api/albums`. The component picks the albums.
2. Each album's assets (`/api/albums/<id>?withoutAssets=false`) and today's memories
   (`/api/memories?for=<YYYY-MM-DD>&type=on_this_day`). Immich 3.2 and later take `for` as a plain date. An
   Immich that answers 400 to that (older versions wanted a date and time) is asked once more with
   `for=<YYYY-MM-DD>T00:00:00.000Z`, and one too old for `/api/memories` (404) is asked for its memory lane
   (`/api/assets/memory-lane`) instead.

Memories never stop the albums. When they can't be read (an error, a 400 both ways, or an API key without Immich's
`memory.read` permission), the albums' photos show as usual, there's no "On this day", and **Settings** says the
binding is working, with a note that *on this day* isn't available.

Photos are images only (no videos), not trashed or archived, each listed once. On this day comes first, as the
album "On this day". Each photo has its size (turned for EXIF orientations 5 to 8), the time it was taken, and the
EXIF description as its caption.

If Immich can't be reached or refuses the key, cards keep the last photos, marked stale, and the log says why
("Immich refused the API key (listing albums)"), never the address or the key.

## The component

Its source is `components/immich` in this repository. It is built by `components/build.sh immich`, shipped prebuilt
as `packs/immich/immich.wasm` and pinned in `packs/immich/den-pack.toml` by its SHA-256. CI rebuilds it and checks it
matches.
