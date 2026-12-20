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
- usable from this machine only (loopback; the design makes the key step a Unix socket);
- revocable on **Settings → Displays**, like a voice key, and listed with its last use.

`--password-store=basic` and the portal flags stay: they are the first line, and this is the second.

## Decision

### A kiosk key

A **kiosk key** names one display, as a voice key does:
- It is a random 256-bit secret, shown once when it is made and kept by Den Dash only as its hash.
- It is stored in a new `kiosk_keys` table (`id`, `display`, `key_hash`, `created_at`, `last_used`, `revoked_at`), the same shape as `voice_keys`, in the next schema version.
- A display has at most one live kiosk key: making a new one revokes the one before.
- The key does one thing: it attaches a browser on this machine to its display. It isn't a session, it opens nothing in Settings, and the agent surface (`/mcp`, `/v1`) refuses it.

### Made on the machine, by root, for one desktop user

`kiosk-setup.sh` gets the key with `sudo den-dash-admin kiosk-key <display> <desktop user's uid>` (one sudo prompt,
as it already asks for the browser policy file). That runs `den-dash admin kiosk-key create --display <display> --uid
<uid>` as the service's user, like the other admin commands.
- It prints the key once.
- It refuses a display that doesn't exist.
- It records the user's uid with the key.
- It logs `kiosk_key.created` (never the key).
- It writes the kiosk socket's unit (below) for that user's group.

Being root on the Den Dash machine is the admin authentication: whoever has it can already read the database.

The script writes the key to `~/.local/share/den-dash-kiosk/key`:
- the directory is 0700 and the file 0600, owned by the desktop user;
- the file is created new each time (O_EXCL on a temporary name, then renamed over the old one), never through a link;
- it is outside the browser's profile, so a profile reset doesn't lose it.

Running the script again keeps a key that works, so the script stays safe to run again (it changes nothing that is
already right). It makes a new key, revoking the old one, when the kept one is refused (revoked, or for another display
or user), when there is none, or when asked with `--new-key`: that is the rotation. The script prints which it did.
(Amended in the build. The first text had every run make a new key, which would have restarted Den Dash and changed
the key on every run.)

### How the browser is attached: a one-time ticket, never the key

The key never reaches the browser. The launcher (`kiosk browser`, which already starts Chromium) does this before each
browser start, including restarts after a crash:

1. **Trade the key for a ticket, over a Unix socket.** `curl --unix-socket /run/den-dash-kiosk/kiosk.sock -X POST
   http://kiosk/d/<display>/kiosk-ticket` with `Authorization: Bearer <key>` (Raspberry Pi OS and Debian have
   `curl`). Den Dash serves nothing else on that socket.
   - It checks the caller's uid from the socket itself (`SO_PEERCRED`) against the uid the key was made for, that
     the key is live, and that it names this display.
   - Refused requests (a wrong key, a revoked key, another uid) are logged and slowed down per caller uid, the way wrong
     PINs are per display. A local process hammering it shows up, and it can't slow the kiosk user's own requests.
   - It answers with a **ticket**: 128 random bits, kept in memory only (a hash, the display, the key's id), for
     **30 seconds**, usable **once**.
   - It records the key's `last_used`.
   - Den Dash may not be up yet at boot, so the launcher tries for up to 60 seconds. Without a ticket, it starts the
     browser on the plain display page, as today.
2. **Start Chromium on the ticket's address:** `http://127.0.0.1:<port>/d/<display>/attach?ticket=<ticket>`.
3. **Exchange the ticket for the display cookie.** `GET /d/<display>/attach` checks that the request is local (below),
   then takes the ticket (gone after this) and checks that the display in the path is the ticket's.
   - It gives the browser the normal `dd_display` cookie for a new device token. The `display_devices` row records
     the kiosk key's id and `kind = kiosk`.
   - It answers `303` to `/d/<display>`, with `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.
   - A missing, used or expired ticket also redirects to `/d/<display>`. That page works if the browser still has
     its cookie, and shows the pairing code otherwise.
   - A browser that still has a working `dd_display` cookie for this display gets nothing new: the ticket is spent and
     it is simply redirected. Only a browser that lost its cookie gets a new device token.
   - A key keeps at most **two** device rows: a new attach adds its row and drops the one beyond two that was
     **least recently seen**. The kiosk's screen reads its display all day, so its own row is the one seen last, and
     a racer's attach drops an idle row, not the kiosk's. So attaching doesn't pile up screens on **Settings →
     Displays**, and a racer can only push the kiosk out by keeping two of its own rows busier than the kiosk's (see
     the race below).

So the key stays in a file only the kiosk user reads, in the launcher's memory, and in one request over the kiosk socket.
The ticket appears in Chromium's command line and its history, but it is spent within seconds and is useless after.
Den Dash never logs the ticket or the key: it keeps no access log of requests, and the two routes log only the
display and the outcome. The build adds a test that neither ever appears in the log or the event log, and if Den Dash
ever gains a request log, it must leave query strings out.

### The kiosk socket

The socket is the only way to get a ticket, so whether a request came from this machine doesn't depend on addresses or
headers. Nothing reaches a Unix socket through a proxy.
- `den-dash-admin kiosk-key` writes a systemd socket unit, `den-dash-kiosk.socket`. It has
  `ListenStream=/run/den-dash-kiosk/kiosk.sock`, owned by root with the kiosk user's group, `SocketMode=0660`, and
  `Service=den-dash.service`.
- systemd hands the socket to Den Dash at start (socket activation, `FileDescriptorName=kiosk`). Den Dash serves only
  `POST /d/<display>/kiosk-ticket` on it.
- So only root and the kiosk user's group can connect at all, and Den Dash then checks the caller's uid against the
  key's.
- Without the socket unit (a hand install, or before `kiosk-setup.sh` has run), there is no ticket and the kiosk pairs
  as today.

### The attach URL is local too: defense in depth

The attach step has to be HTTP, because Chromium can't open a Unix socket. Its wall is the ticket (128 bits, 30
seconds, one use, made only through the socket). On top of that, Den Dash today never uses the client's address
(docs/reverse-proxy.md), and this route is the exception. It accepts a request only when all three of these hold:

1. **The TCP peer is a loopback address** (127.0.0.0/8 or ::1), read from the connection itself (axum's
   `ConnectInfo`), never from a header.
2. **It names a loopback host:** `Host` is `127.0.0.1`, `localhost` or `[::1]`, with Den Dash's port.
   docs/reverse-proxy.md already requires a proxy to pass the browser's own `Host` on, so a request that came
   through a proxy on the same machine (whose TCP peer is loopback too) names the public host and is refused.
3. **It carries no forwarding headers:** none of `Forwarded`, `X-Forwarded-For`, `X-Forwarded-Host`,
   `X-Forwarded-Proto`, `X-Real-IP` or `Via`. A proxy that adds any of them can't pass.

`X-Forwarded-For` can't make a remote request local, because it is never read as an address: its presence alone
refuses. A request from another machine fails (1) whatever it says. The `Host` check also stops DNS rebinding: a page
on an attacker's hostname never names a loopback host.

**One common proxy defeats (2) and (3): nginx with its defaults.** `proxy_pass http://127.0.0.1:<port>;` without
`proxy_set_header Host $http_host;` sends `Host: 127.0.0.1:<port>` and adds no forwarding header, so every request
through it looks local here. Settings would fail its same-origin check behind such a proxy, but a proxy that only
serves the display pages could run that way unnoticed. docs/reverse-proxy.md names this case and its one-line fix.
It doesn't open the key step, which isn't on TCP at all. At worst it lets a remote caller try a ticket, which it can't
have: it's on the kiosk's command line for 30 seconds and is used once.

### Revoking

**Settings → Displays** lists a display's kiosk key beside its voice keys: when it was made, its last use, and
**Revoke**.
- Revoking marks the key revoked and removes the devices it attached. The kiosk's screen then shows the pairing code
  at its next read, and it can't attach again until `kiosk-setup.sh` runs again (or an adult pairs it by hand).
- It is logged as `kiosk_key.revoked`.
- Removing the display revokes its keys.

### What the design assumes about the machine

- **A single-user kiosk machine:** the desktop user runs the kiosk, and other local accounts, if any, are trusted
  about as much as the desktop user.
- **No other user can read the key file:** it's 0600 in a 0700 directory of the desktop user's.
- **Another local user _can_ read process arguments,** and so a ticket on Chromium's command line, unless `/proc` is
  mounted with `hidepid`.
- **Nothing on the machine relays the kiosk socket elsewhere.** A process that did would still need the key, and would
  have to run as the key's uid.

### What the file is worth to someone who has it

On this machine, with the key, someone gets what the kiosk's screen gets: one display's pages, as that display's
audience sees them. That includes its taps (its audience's grants, behind its PIN in safe mode) and its event stream.
Nothing in Settings, no other display, no proposals to confirm beyond what that display's PIN allows, and nothing on
the agent surface. From another machine, the file is worth nothing. It is the same reach as the `dd_display` cookie
in the browser's profile, which the same desktop user can already read.

**The race.** Another local account that can read process arguments could take the ticket from Chromium's command line
and spend it first, within its 30 seconds. What that costs:
- The racer gets a device for that one display: its view, as above.
- The kiosk's attach then finds the ticket used and is redirected to the display page. If its browser still has its
  cookie, it carries on: the racer's attach drops the least recently seen row, which isn't the kiosk's busy one. If it
  had lost the cookie too, it shows the pairing code until its next start, when the launcher gets a fresh ticket.
- A racer who wins at two starts and keeps both of its devices reading the display more often than the kiosk could
  then push the kiosk's row out. That needs a local process polling the display all day. It shows as two kiosk
  screens that aren't the kiosk, and **Revoke** clears all of them.
- The racer's device shows on **Settings → Displays** under the kiosk key, as a second kiosk screen, and **Revoke**
  removes both.

This is accepted for a single-user kiosk machine, which the design assumes. `hidepid` on `/proc` closes it for a
machine that needs more.

## Out of scope, said so

- **A kiosk on another machine.** Loopback is the point of this design. A screen elsewhere keeps the browser flags and
  pairs by hand; a network credential for it would need its own decision (TLS, and a way to bind it to that
  machine).
- **The container image.** The kiosk's browser is outside the container, so its requests reach Den Dash from the
  container network, not loopback, and the kiosk socket is inside the container. The attach route refuses them, and the docs
  say to pair as today.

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
- **The key step over loopback TCP,** with the attach step's local check (the first draft): any proxy on the machine
  that rewrites `Host` and adds no headers, nginx's defaults among them, made every request through it look local.
  The key was still needed, but the key step's locality rested on a proxy's configuration. Replaced by the socket,
  where locality is a property of the transport.
- **One device row per key** (the first draft): a racer's attach would have replaced the kiosk's own row, so a lost
  race cost the kiosk its display until the next start. Two rows per key, and nothing new for a browser that still
  has its cookie, keep the kiosk working.

## Plan

1. **This PR:** the ADR only. It is reviewed, then the operator approves it.
2. **The server:**
   - `kiosk_keys` (with the uid) and `den-dash admin kiosk-key`;
   - the kiosk socket (socket activation, `SO_PEERCRED`), serving only the ticket route;
   - the attach route with its local check (`ConnectInfo` in `web::serve`), and the two-row rule;
   - Settings listing and revoking.

   Tests cover each refusal: another uid on the socket, a revoked key, another display's key, a reused or expired
   ticket, a ticket for another display, a forwarding header and a non-loopback `Host` on the attach. A test also
   checks that the key and the ticket never reach the log or the event log.
3. **The kiosk:** `den-dash-admin kiosk-key` and the socket unit in `install.sh`; in `kiosk-setup.sh`, the key file
   and the launcher's ticket step; the kiosk-setup and installer CI steps covering both; and docs/kiosk.md.
