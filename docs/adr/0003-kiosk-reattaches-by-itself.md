# ADR 0003: A kiosk re-attaches to its display by itself

- Status: proposed
- Date: 2026-12-19
- Builds on: D32 (pairing a screen) and D46 (voice keys)

## Context

A paired screen's only proof that it belongs to a display is the browser's `dd_display` cookie. When the browser
loses it, the screen shows a pairing code and waits for an adult. A browser loses it when:
- its profile is reset;
- its cookie key isn't available at a start (the keyring or desktop-portal case that #197 addressed);
- Chromium changes how it keeps keys.

`--password-store=basic` and the portal flags make that rare on the kiosk, but a lost cookie still needs a person.
For a wall panel in a kitchen, that person is often not at home.

The requirement is that a kiosk on the Den Dash machine comes back to its display after a reboot or a lost cookie,
with no admin step, from a credential that is:
- kept on disk outside the browser, readable only by the kiosk's user;
- scoped to one display;
- usable from this machine only (loopback);
- revocable on **Settings → Displays**, like a voice key, and listed with its last use.

`--password-store=basic` and the portal flags stay: they are the first line, and this is the second.

## Decision

### A kiosk key

A **kiosk key** names one display, as a voice key does:
- It is a random 256-bit secret, shown once when it is made and kept by Den Dash only as its hash.
- It is stored in a new `kiosk_keys` table (`id`, `display`, `key_hash`, `created_at`, `last_used`, `revoked_at`), the same shape as `voice_keys`, in the next schema version.
- A display has at most one live kiosk key: making a new one revokes the one before.
- The key does one thing: it attaches a browser on this machine to its display. It isn't a session, it opens nothing in Settings, and the agent surface (`/mcp`, `/v1`) refuses it.

### Made on the machine, by root

`kiosk-setup.sh` gets the key with `sudo den-dash-admin kiosk-key <display>` (one sudo prompt, as it already asks for
the browser policy file). That runs `den-dash admin kiosk-key create --display <display>` as the service's user, like
the other admin commands.
- It prints the key once.
- It refuses a display that doesn't exist.
- It logs `kiosk_key.created` (never the key).

Being root on the Den Dash machine is the admin authentication: whoever has it can already read the database.

The script writes the key to `~/.local/share/den-dash-kiosk/key`:
- the directory is 0700 and the file 0600, owned by the desktop user;
- the file is created new each time (O_EXCL on a temporary name, then renamed over the old one), never through a link;
- it is outside the browser's profile, so a profile reset doesn't lose it.

Running the script again for the same display makes a new key, revoking the old one. That is the rotation. The
script prints that it did.

### How the browser is attached: a one-time ticket, never the key

The key never reaches the browser. The launcher (`kiosk browser`, which already starts Chromium) does this before each
browser start, including restarts after a crash:

1. **Trade the key for a ticket.** `POST http://127.0.0.1:<port>/d/<display>/kiosk-ticket` with
   `Authorization: Bearer <key>`, using `curl` (Raspberry Pi OS and Debian have it).
   - Den Dash checks that the request is local (below), that the key is live and that it names this display.
   - It answers with a **ticket**: 128 random bits, kept in memory only (a hash, the display, the key's id), for
     **30 seconds**, usable **once**.
   - It records the key's `last_used`.
   - Den Dash may not be up yet at boot, so the launcher tries for up to 60 seconds. Without a ticket, it starts the
     browser on the plain display page, as today.
2. **Start Chromium on the ticket's address:** `http://127.0.0.1:<port>/d/<display>/attach?ticket=<ticket>`.
3. **Exchange the ticket for the display cookie.** `GET /d/<display>/attach` checks that the request is local, then
   takes the ticket (gone after this).
   - It gives the browser the normal `dd_display` cookie for a new device token. The `display_devices` row records
     the kiosk key's id and `kind = kiosk`.
   - It answers `303` to `/d/<display>`, with `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.
   - A missing, used or expired ticket also redirects to `/d/<display>`. That page works if the browser still has
     its cookie, and shows the pairing code otherwise.
   - The kiosk key's device replaces its own earlier row (one row per key), so attaching at every start doesn't pile
     up screens on **Settings → Displays**.

So the key stays in a file only the kiosk user reads, in the launcher's memory, and in one HTTP header over loopback.
The ticket appears in Chromium's command line and its history, but it is spent within seconds and is useless after.
Den Dash never logs the ticket or the key: it keeps no access log of requests, and the two routes log only the
display and the outcome.

### "Local" means this machine, and a proxy can't fake it

Den Dash today never uses the client's address (docs/reverse-proxy.md). These two routes are the exception, and they
accept a request only when all three of these hold:

1. **The TCP peer is a loopback address** (127.0.0.0/8 or ::1), read from the connection itself (axum's
   `ConnectInfo`), never from a header.
2. **It names a loopback host:** `Host` is `127.0.0.1`, `localhost` or `[::1]`, with Den Dash's port.
   docs/reverse-proxy.md already requires a proxy to pass the browser's own `Host` on, so a request that came
   through a proxy on the same machine (whose TCP peer is loopback too) names the public host and is refused.
3. **It carries no forwarding headers:** none of `Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`,
   `X-Forwarded-Proto`, `X-Real-IP` or `Via`. A proxy that adds any of them can't pass.

`X-Forwarded-For` can't make a remote request local, because it is never read as an address: its presence alone
refuses. A request from another machine fails (1) whatever it says. A misconfigured proxy on the same machine that
rewrites `Host` to `127.0.0.1` and strips every forwarding header would get through (2) and (3). Even then, the
caller still needs a live kiosk key (for the ticket) or a fresh ticket (for the attach). Local-only is a second wall,
not the only one.

### Revoking

**Settings → Displays** lists a display's kiosk key beside its voice keys: when it was made, its last use, and
**Revoke**.
- Revoking marks the key revoked and removes the devices it attached. The kiosk's screen then shows the pairing code
  at its next read, and it can't attach again until `kiosk-setup.sh` runs again (or an adult pairs it by hand).
- It is logged as `kiosk_key.revoked`.
- Removing the display revokes its keys.

### What the file is worth to someone who has it

On this machine, with the key, someone gets what the kiosk's screen gets: one display's pages, as that display's
audience sees them. That includes its taps (its audience's grants, behind its PIN in safe mode) and its event stream.
Nothing in Settings, no other display, no proposals to confirm beyond what that display's PIN allows, and nothing on
the agent surface. From another machine, the file is worth nothing. It is the same reach as the `dd_display` cookie
in the browser's profile, which the same desktop user can already read.

Another local account on the machine, one that can see process command lines, could race the kiosk for a ticket in its
30 seconds. A won race gives one display's view. The kiosk then gets "ticket used" and falls back to its cookie. This
is accepted: the ticket is short-lived and single-use, and a multi-user kiosk machine is out of scope. Debian's
`hidepid` option closes it for anyone who needs to.

## Out of scope, said so

- **A kiosk on another machine.** Loopback is the point of this design. A screen elsewhere keeps the browser flags and
  pairs by hand; a network credential for it would need its own decision (TLS, and a way to bind it to that
  machine).
- **The container image.** The kiosk's browser is outside the container, so its requests reach Den Dash from the
  container network, not loopback. The routes refuse them, and the docs say to pair as today.

## Alternatives considered

- **Keep relying on the cookie** (the flags only): it covers the cases seen so far, but not a profile reset or a
  future key change. It stays as the first line.
- **The key in the start URL, or in its fragment for the page to read:** the URL lands in history and the command
  line, reusable for as long as the key lives. A fragment hands the key to page JavaScript. Refused, because the key
  must never reach the page.
- **Any loopback request may attach** (no key): every local process and user would get the display, and a same-machine
  proxy could hand it to the network. Refused.
- **Write the cookie into Chromium's own cookie store before it starts:** that depends on Chromium's private database
  and encryption format. Refused as fragile, and it touches the exact store whose loss this answers.
- **A browser extension or a local helper page that posts the key:** either one runs code in or beside the page, which
  packs and kiosks avoid. Refused.
- **TLS client certificates:** they would need HTTPS on the loopback port and certificate handling in Chromium's
  profile, the very thing that gets lost. Refused for this case. It may suit the other-machine case later.

## Plan

1. **This PR:** the ADR only. It is reviewed, then the operator approves it.
2. **The server:** `kiosk_keys`, `den-dash admin kiosk-key`, the two routes with the local check (`ConnectInfo`
   in `web::serve`), the attach cookie, and Settings listing and revoking, with tests for each refusal (a forwarding
   header, a non-loopback `Host`, a revoked key, another display's key, a reused or expired ticket).
3. **The kiosk:** `den-dash-admin kiosk-key` in `install.sh`, and in `kiosk-setup.sh` the key file and the
   launcher's ticket step, with the kiosk-setup CI step covering both. Also docs/kiosk.md and docs/reverse-proxy.md.
