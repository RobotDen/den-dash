# Capabilities and bindings

A card asks for **a capability**, such as "a calendar", never for one vendor's calendar. An **integration** says which
capabilities it provides. An admin joins the two with a **binding** on the settings page. Bindings are data in the
install's database, not code, so changing where a household's calendar comes from never touches a card.

The same seam is how later providers arrive with no change to the core or the cards: a robot's sensors, a fleet, a
new service. Each is one more provider of the same typed capabilities, bound the same way.

## The capabilities

Interface version 0. The shapes are defined in `src/capability/model.rs`, and every provider's data is checked against
them before a card sees it: unknown fields, duplicate ids, bad times and out-of-range values are refused.

| Id | What a card gets | Actions |
|---|---|---|
| `weather` | `location`, `unit` (`c`/`f`), `current` (condition, temperature, feels like, humidity), `forecast` days | none |
| `lights` | `lights` (on, brightness 0 to 100, area) and `scenes` | `turn_on`, `turn_off`, `set_brightness`, `activate_scene` |
| `sensors` | `sensors` (kind, value, unit, area, updated) | none |
| `presence` | `people` (home, away or unknown, since) | none |
| `tasks` | `lists`, each with `items` (done, due, assignee) | `add_item`, `complete_item`, `remove_item` (sensitive) |
| `timers` | `timers` (running, paused or done, ends at, remaining) | `start`, `pause`, `cancel` |
| `calendar` | `calendars` and `events` (start and end: a time, or a date when all day) | none |
| `photos` | `albums` and `photos` (caption, taken at, size, a portal address) | none |
| `media_player` | `players` (state, title, artist, album, art, volume) | `play`, `pause`, `next`, `previous`, `set_volume` |
| `status` | `groups` (a cluster, the hardware, the agents, the running jobs) and `items`, each in a group with a state (`ok`, `warning`, `failing`, `running`, `idle`, `offline` or `unknown`), a one-line detail, since when, and progress 0 to 100 | none (read-only) |

- Times are RFC 3339 with an offset; dates are `YYYY-MM-DD`.
- Images are addresses on the portal itself (`/…`). A capability never makes the page load something from elsewhere.
- Actions become named intents in milestone 1 step 2. Each carries the D44 sensitivity default: here only deletions
  are sensitive. Locks, doors, alarms and cameras are not sensors: they will be capabilities of their own, sensitive
  by default.

`GET /api/v0/capabilities` lists the capabilities, their actions and every installed provider, with the settings each
provider asks for.

## A card on a capability

In a card pack's manifest, set the card's `data` to the capability's id:

```toml
[[cards]]
id = "agenda"
name = "Agenda"
data = "calendar"
template = "cards/agenda.toml"
```

The template reads the data under the capability's id (`{{ calendar.events }}`), and where it came from under `source`
(`connected`, `label`, `binding`, `provider`). When nothing is bound, or the provider can't answer, the data is null
and `source.connected` is false, so the card can show an empty state rather than an error. `basic-cards/agenda` is
an example.

A card uses the capability's **default** binding, or the binding its settings name: `settings = { binding =
"school-calendar" }`. A named binding of another capability counts as no binding.

## An integration

An integration is declared in a pack's manifest:

```toml
[[integrations]]
id = "hub"
name = "Weather hub"
provides = ["weather"]
source = "static"
data = "data/weather.toml"

[[integrations.settings]]
key = "address"
label = "Address"
kind = "url"          # text, url, local_url, number, secret or choice (with choices = [...])
required = true

[[integrations.settings]]
key = "token"
label = "Access token"
kind = "secret"
```

| `source` | Where the data comes from | Status |
|---|---|---|
| `static` | A TOML file in the pack with one table per capability it provides, exactly those, each in its shape. Nothing runs. | Works now. Installable from a Git URL like any pack. |
| `component` | A WebAssembly component (`component = "….wasm"`) that may reach only the exact host names in `hosts` (its permission list, D4). | Checked in manifests. Installs and runs with the Home Assistant step. |
| `connector` | A program outside the portal that sends data with a token. | Checked in manifests. Comes with the API for it. |

A provider's id is `pack-id/integration-id`. The built-in `sample-data` pack's `household` integration provides every
capability but `status` with the invented sample household's data, and its `lab` integration provides `status` with
the invented sample lab's machines, agents and jobs. An install started from a sample is bound to them from the start.

## Binding, on the settings page

1. On the machine running Den Dash, run `den-dash admin code`. It prints a one-time code, valid for 15 minutes.
2. Open `/admin` and enter it. That starts an admin session for 12 hours, kept in an `HttpOnly`, `SameSite=Strict`
   cookie and stored only as a hash. Behind a proxy that serves Den Dash over https and says so (`X-Forwarded-Proto:
   https` or `Forwarded: proto=https`), the cookie is also `Secure`.
3. `/settings` lists every capability with its bindings. Choose a provider for a capability, fill in the settings it
   asks for, and save. The first binding of a capability becomes its default.

- Settings are checked against what the provider declares: required ones, kinds, and choices.
- **A secret is stored, and never shown again**, not on the page, not in the API and not in the event log. Leaving a
  secret empty when editing keeps the stored one. Den Dash remembers which settings were saved as secrets, so one stays
  hidden even if a later version of the provider's manifest stops declaring it secret.
- **A `local_url` setting is the one way to reach the house network.** Integrations otherwise reach only public
  addresses over https. A service at home (a music server, a home-automation hub, a photo library) usually has a
  private address, so its integration declares its address as `kind = "local_url"`, and the admin fills it in. Den
  Dash then connects to exactly that scheme (`http`, `https`, `ws` or `wss`), host and port, and nothing else
  private:
  - a redirect elsewhere is refused;
  - the name is resolved and checked again before every connection;
  - unspecified, multicast, broadcast and link-local addresses (where cloud metadata services live) are never
    contacted, even when bound;
  - a user name or password in the address is refused (use a `secret` setting for the token, which the host adds to
    each request);
  - loopback is allowed, for a service on the same machine; it can reach anything else listening there, Den Dash
    included, so bind only a service you mean to;
  - with `https` or `wss`, the service's certificate must be trusted by the machine running Den Dash; a service with
    a self-signed certificate needs plain `http` or `ws` for now;
  - error messages name only the scheme, host and port, never a path or query.

  Den Dash may poll a `local_url` service every 15 seconds, more often than the once a minute allowed for public
  addresses.
- Every change is a same-origin form `POST` and is written to the event log with the provider's name, never the
  settings.
- `GET /api/v0/bindings` lists the bindings, with secrets redacted, to a signed-in admin only.

This interim admin access is replaced by people, roles and grants when intents arrive (milestone 1 step 2), and by
pairing and PINs for displays (step 10).
