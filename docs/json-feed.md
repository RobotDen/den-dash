# JSON feeds

The built-in `json-feed` pack reads any capability from an `https://` address that answers with that capability's data
as JSON, in the shape [capabilities](capabilities.md) describes: a status page, a monitoring tool's export, a small
script behind a web server. It is the pulling twin of [pushing data in](push.md): the body is the same.

## Binding

On `/settings`, choose **JSON feed (internet address)** for a capability and fill in:

| Setting | |
|---|---|
| Address | An `https://` address with a host name that answers `200` with the data as JSON. |
| Token | Optional. Sent as `Authorization: Bearer <token>` with every request. Kept secret, never shown again, and never given to the component. |

Den Dash asks every 60 seconds. The answer must be at most 3 MiB, and is checked against the capability's shape before
any card sees it. When a request fails or the answer isn't the right shape, cards keep the last good data, marked
stale. As with every polled address, only that address's own host is reached, redirects stay on it, and its host must
be on the public internet.

## On the house network

For a service on your own network (a script on a lab machine, a home server), choose **JSON feed (house network)**
instead. Its **Address** is a `local_url`: `http` or `https`, any host on your network, a port and a path, like
`http://192.0.2.30:8000/status.json`. Den Dash reaches exactly that scheme, host and port and nothing else on your
network, follows no redirects off it, and asks every 15 seconds. The address can't carry a `?query`. The token works
the same way, but over plain `http` it crosses your network unencrypted: use `https` for a token that matters.
