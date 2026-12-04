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

## Not yet

An address on the house network (a `local_url` one) comes once local polling lands with the Immich integration.
