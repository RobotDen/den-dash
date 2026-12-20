# Behind an HTTPS reverse proxy

Den Dash serves plain HTTP. To reach it over HTTPS, for an agent calling `/mcp`, say, or a phone outside the
kitchen, put a reverse proxy in front of it. Den Dash needs four things from the proxy, and has no proxy setting of its
own.

## 1. Listen where the proxy can reach

Install with `--listen` set to an address the proxy reaches ([install](install.md#1-one-line-installer-a-pi-or-any-linux-machine-with-systemd)):

- `0.0.0.0:8080`, every address of this machine;
- this machine's address on the home network, such as `192.0.2.10:8080`;
- `127.0.0.1:8080`, the default, only when the proxy runs on the same machine.

**Give the same `--listen` on every reinstall and upgrade.** Without it, the service goes back to `127.0.0.1:8080`
(`DEN_DASH_LISTEN` in `packaging/install.sh`), and the proxy can't reach it any more.

> **Plain HTTP is still open.** A `--listen` other than `127.0.0.1` also answers plain HTTP on that address, to anyone
> who can reach it, beside the proxy. Limit port 8080 to the proxy: with a firewall rule (for example
> `sudo ufw allow from 192.0.2.1 to any port 8080 proto tcp`, then `sudo ufw deny 8080/tcp`), or by listening on an
> address only the proxy reaches. The display pages have no sign-in of their own.

**With `--display-networks`** ([install](install.md#1-one-line-installer-a-pi-or-any-linux-machine-with-systemd)), Den
Dash checks the connection's own address, which behind a proxy is the proxy's, so it can't tell screens apart. A
forwarded header is never read as the client's address.
- **A proxy on the Den Dash machine** connects from this machine, which is always allowed: every screen is let through,
  whatever the list says. Limit screens at the proxy, for example with nginx `allow` and `deny` on `/d/`, `/api/v0/`
  and `/media/`.
- **A proxy on another machine:** list its address, and limit screens at the proxy too.

## 2. Pass the original Host header

The proxy **must** send the browser's own `Host` header on to Den Dash, port included if the address has one.
Every change Den Dash accepts from a browser is checked against it:
- each settings form;
- a screen's unlock, lock and taps;
- the assistant on a display;
- `/mcp`, when a request carries an `Origin`.

The check passes only when the request's `Origin` (or `Referer`) names the same host as `Host` (`same_origin` in
`src/settings.rs`). `X-Forwarded-Host` isn't read. A proxy that sends its own upstream address as `Host` makes every
change fail with **cross-site request refused**.

**nginx doesn't pass it by default.** `proxy_pass http://127.0.0.1:8080;` alone sends `Host: 127.0.0.1:8080`. Add
`proxy_set_header Host $http_host;` beside it. A proxy that only serves display pages may seem to work without it, since
they are read, not changed, but requests through it then look like they come from this machine itself.

A client that sends no `Origin`, such as an agent calling `/mcp` with its token, isn't affected: it isn't a browser,
and its token is checked instead.

## 3. Say it was HTTPS

Send `X-Forwarded-Proto: https` (or `Forwarded: proto=https`). Den Dash then marks its cookies `Secure`, so a browser
sends them over HTTPS only. That covers the admin's session and a screen's pairing and display cookies (`over_https` in
`src/settings.rs`, and `cookie` in `src/display_web.rs`). This is all the header does. A forged one can only make a
cookie stricter, so Den Dash needs no list of trusted proxies.

Den Dash never uses the client's address either. Signing in, pairing a screen and a display's PIN don't depend on
where a request comes from, so `X-Forwarded-For` changes nothing.

## 4. Don't buffer the streams, and let them stay open

Three things answer as streams of server-sent events (`text/event-stream`):
- the assistant on a display, `POST /api/v0/displays/<id>/assistant`;
- a voice system's turn, `POST /v1/chat/completions` with `"stream": true` ([voice](assistant.md#voice-d19));
- a display's events, `GET /api/v0/displays/<id>/events`, which a screen keeps open all day to see voice turns as
  they happen.

A proxy that buffers them shows an answer all at once, or only at the end, and a voice turn never shows on the screen.
- Den Dash sends `X-Accel-Buffering: no` with each, which nginx obeys.
- Caddy passes event streams through as they come.
- Other proxies need buffering turned off for these paths.

**A read timeout longer than 15 seconds.** A display's events stream can be quiet for hours. Den Dash sends a comment
line (`: keep-alive`) on it every 15 seconds, so a proxy's read timeout above that (nginx's default of 60 s is
fine) never cuts it. A proxy that still drops it costs little: the screen reconnects. When Den Dash restarts, it ends the
stream itself, and the screen reconnects to the new process once it answers (a proxy's `502` meanwhile is retried).

**Pass `/v1` through.** The voice endpoint lives at `/v1/chat/completions` on the same host as everything else; a
proxy that only forwards some paths must forward `/v1/` too. Its key comes in the `Authorization` header, which the
proxy must pass on unchanged.

Nothing uses WebSockets: `/mcp` is plain HTTP POST, and `GET /mcp` answers 405 ([MCP](mcp.md)).

## Serve it at the root

Serve Den Dash at the root of its own host name (`https://dash.example.com/`), not under a path
(`https://example.com/dash/`). Its pages and redirects use absolute paths such as `/settings` and `/admin`. A
sub-path isn't supported yet.

## Examples

These use example names only: `dash.example.com` for the name the browser opens, and `192.0.2.10:8080` for Den Dash.

**Caddy.** It keeps the browser's `Host` and sets `X-Forwarded-Proto` without being told, and it gets a certificate:

```
dash.example.com {
    reverse_proxy 192.0.2.10:8080
}
```

**nginx:**

```nginx
server {
    listen 443 ssl;
    server_name dash.example.com;
    # ssl_certificate and ssl_certificate_key as usual

    location / {
        proxy_pass http://192.0.2.10:8080;
        proxy_set_header Host $http_host;               # the browser's Host, port included
        proxy_set_header X-Forwarded-Proto $scheme;     # https here
        proxy_http_version 1.1;
        proxy_read_timeout 120s;                        # an assistant's answer can take a while; above 15 s
                                                        # for the display events' keep-alive
    }
}
```

## Checking it

1. **Health.** `curl -sI https://dash.example.com/readyz` answers `200`, with `x-den-dash-version`.
2. **Cookies and Host.** Sign in at `https://dash.example.com/admin`. The browser's cookie for the site is marked
   *Secure*. Then save something on **Settings**: **cross-site request refused** means the proxy changed `Host`.
   Wrong admin codes pause the sign-in for everyone, since all requests come through the proxy
   ([getting an admin code](install.md#getting-an-admin-code)).
3. **Plain HTTP is closed.** From another machine on the network, `curl -m 5 http://192.0.2.10:8080/healthz` should
   fail, unless that machine is the proxy.
