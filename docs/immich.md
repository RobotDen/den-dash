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
| Without albums | With no album named: your **favourites** in Immich (the default), or the **whole library**. |
| Leave out screenshots | **yes** (the default) or **no**. See [Screenshots](#screenshots). |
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
- **Never an original.** A photo someone zooms into is asked for once more as `?size=fullsize` (at most 12 MiB). Immich
  keeps such a copy of photos it has to convert (HEIC, raw), when **Administration → Settings → Image Settings →
  Full-size image** is on. For the others it points to the original file, which can carry where it was taken: Den Dash
  doesn't follow that, and the photo stays at its preview size.
- **Only listed photos, only to who may see them.** `/media` serves the photos the binding currently lists and
  nothing else, so it can't be used to read other assets from Immich. And it serves them only to the signed-in admin
  or a paired screen whose display's audience may see photos; anyone else gets a 404 and nothing is fetched.
- **Gentle on Immich.** Pictures are kept in memory for 15 minutes and fetched at most 4 at a time, so many screens
  showing the same album ask Immich once.

## How it reads

Every 15 minutes (a service on the house network may be polled every 15 seconds at most often, a public one every
minute):

1. `GET /api/albums`. The component picks the albums named in the binding's **Albums** (at most 10). With none
   named, it reads your **favourites** in Immich instead (`isFavorite=true` on the timeline), or the whole library if
   **Without albums** says so. The whole library can show anything in it, photos of documents too; screenshots are
   left out unless **Leave out screenshots** says no.
2. Each album's months (`/api/timeline/buckets?albumId=<id>&visibility=timeline`: a month and a count each, a
   short list whatever the album's size) and today's memories (`/api/memories?for=<YYYY-MM-DD>&type=on_this_day`).
   Immich 3.2 and later take `for` as a plain date. An Immich that answers 400 to that (older versions wanted a date
   and time) is asked once more with `for=<YYYY-MM-DD>T00:00:00.000Z`, and one too old for `/api/memories` (404) is
   asked for its memory lane (`/api/assets/memory-lane`) instead.
3. Up to 6 of those months, chosen at random (a month with more photos is likelier), afresh at each refresh:
   `/api/timeline/bucket?albumId=<id>&timeBucket=<month>&visibility=timeline&withCoordinates=true`, one month in
   compact columns, with each asset's place for the screenshot rule (an Immich that predates `withCoordinates`
   ignores it and still gives the city and country). The
   photos are shared across them, at random. An Immich older than the compact timeline (1.133), which answers the
   months list with 400 or 404, is asked for its albums with their assets
   (`/api/albums/<id>?withoutAssets=false`), as those still carry them.

**A large library costs the same.** A refresh is at most 1 + 10 + 1 + 6 + 1 requests, whether an album holds a hundred
photos or a hundred thousand, and each answer is about a month of one album: a 75,000-photo library is read in nine
requests of well under a megabyte together. Immich 3 no longer lists an album's assets with the album, and a large
album's full list would be tens of megabytes; neither is asked for. A month of more than 20,000 assets is passed over.

Memories never stop the albums. When they can't be read (an error, a 400 both ways, or an API key without Immich's
`memory.read` permission), the albums' photos show as usual, there's no "On this day", and **Settings** says the
binding is working, with a note that *on this day* isn't available.

Photos are images, and short clips (below), not trashed or archived, each listed once. On this day comes first, as the
album "On this day". Each photo has the time it was taken and its shape (from the timeline's aspect ratio, at a
nominal size). An album's or the favourites' photo is captioned with where it's from and the day ("Garden · 2 August
2026"), as the timeline has no description; a memory's photos keep their EXIF description and exact size.

### Screenshots

A picture show is for photos, so by default screenshots are left out: from albums, the favourites, the whole library
and on this day. **Leave out screenshots: no** shows them. Screen recordings are clips, left out the same way (below).

The rule uses only what Immich already sends, with no extra request per photo. The timeline's columns have no camera,
file name or file type, so there a screenshot is a picture with **no place** (no GPS, city or country) **and a
screen's shape**: taller than 9:16 (a phone's screen is 18:9 to 9:20) or wider than 16:9. The line sits a little past
9:16 (a width over height of 0.55, and about 1.82 on its side), as Immich rounds the shape to three places, so camera
photos (3:4, 2:3, 1:1, 9:16, 16:9) stay, with or without a place. On this day's photos come with their details, so there a
picture is also left out when its file is named `Screenshot…`, or is a PNG with no camera make.

What it can miss, both ways: a tall or wide panorama with no place is left out, and a screenshot of a usual shape (a
tablet's or a computer's), or one that carries a place, still shows. A photo cropped taller than 9:16 with no place is
left out too. Remove those in Immich (archive them, or keep them out of the album).

### Clips

Short videos are listed as clips (D52) for a picture show that plays them (**Show clips here**, on **Settings →
Displays**; see [displays](displays.md#starting-a-display)): at most three minutes long and at most 1080p (1920 by
1080, either way up). Longer or larger ones are left out, and so are screen recordings while screenshots are (named
`Screen Recording…`, `RPReplay…` and the like, or screen-shaped with neither a camera nor a place).
- **Their size:** the timeline gives a clip's length but not its size. So when a month gave clips, one more round of
  the poll asks for up to 8 of them (`/api/assets/{id}`) and keeps those of at most 1080p; any more wait for a later
  poll. A memory's clips come with their details already.
- **Their still:** Immich's thumbnail, served as any photo is.
- **Playing them:** from Immich's playback stream (`/api/assets/{id}/video/playback`), never the original, through
  Den Dash at `/media/<binding>/<id>/clip`, with the API key added there as for pictures. The screen never reaches
  Immich.
  - Only ids listed as clips are served, only to whoever may see the binding (a screen: only where its display shows
    clips from this binding), and only as MP4, WebM or QuickTime video.
  - A screen's seek (one byte range) is passed on.
  - The answer is passed back as it comes, never held whole, at most 512 MiB.
  - At most 3 streams at once for one display (a browser often asks twice for one clip: its start, then its end)
    and 8 for the whole install; past that, a screen waits up to 10 seconds, then shows the still.
  - A redirect elsewhere isn't followed.

With no album named and no favourites, there's nothing to show: the binding still works, **Settings** says what to do
(name albums, mark favourites in Immich, or choose the whole library), and a photo card or picture show says calmly
"Pick an album or mark favourites in Immich".

If Immich can't be reached or refuses the key, cards keep the last photos, marked stale, and the log says why
("Immich refused the API key (listing albums)"), never the address or the key.

A single picture Immich doesn't give when a screen asks for it (not found, an error, an empty answer, no answer in
time) doesn't break the card. The screen hides it and reads its scene again at once (and tries it again after 10
seconds if the scene still lists it, so a passing failure doesn't hide it for good), and the portal leaves that
picture out of the binding's photos for 5 minutes, so the card and the picture show move on to the next one. The
portal doesn't ask Immich for it again until that wait is over, and the wait doubles each time it misses again, up to
an hour. The log says so once per picture ("picture <id>: the service did not return it; showing the next one").

## The component

Its source is `components/immich` in this repository. It is built by `components/build.sh immich`, shipped prebuilt
as `packs/immich/immich.wasm` and pinned in `packs/immich/den-pack.toml` by its SHA-256. CI rebuilds it and checks it
matches.
