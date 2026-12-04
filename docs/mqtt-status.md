# MQTT status

The built-in `mqtt-status` pack shows a status list from an MQTT broker on the house network: machines, jobs, agents or
anything else that publishes its state on a topic. Changes appear as they arrive. It only reads: Den Dash never
publishes to the broker.

## Binding a broker

On `/settings`, choose **MQTT status** for the status capability and fill in:

| Setting | |
|---|---|
| Broker address | `mqtt://` (port 1883 by default) or `mqtts://` (port 8883, the broker's certificate checked), like `mqtt://192.0.2.40`. Den Dash connects to exactly this scheme, host and port and nothing else on your network. |
| Topics | The topic filters to show, separated by spaces or commas, like `lab/nodes/+ lab/jobs/#`: up to 16, `+` for one whole level, `#` for everything below, at least one named level each (never `#` or `+/#` alone), nothing under `$`. |
| User name, Password | Optional, if the broker asks for a sign-in. The password is kept secret and never shown again. |

## What it shows

Each topic is one line, named after its last level, in a group named after its first level. The latest message on a
topic sets its line:

- **A state word.** `ok`, `up`, `online` or `pass` show as OK; `warning` or `degraded` as a warning; `failed`,
  `error` or `critical` as failing; `running`, `busy` or `active` as running; `idle`, `ready` or `done` as idle;
  `offline`, `down` or `unreachable` as offline. Any other text is shown as the line's detail, in an unknown state.
- **A JSON object** with any of `state` (a word as above, as text: `"ok"`, not `true`), `name`, `detail`, `group`
  and `progress` (0 to 100):

  ```json
  { "state": "running", "name": "Nightly build", "detail": "step 3 of 5", "progress": 60 }
  ```

- **An empty message** (a cleared retained message) removes the line.

Each line's data also records when it entered its state (`since`). Up to 200 topics are shown, in up to 40 groups; past that, the card
says to narrow the topics. Messages over 64 KiB end the connection, which Den Dash opens again on its own. While it is
down, cards keep the last list, marked stale.

How the connection is held, checked and limited is in [capabilities](capabilities.md#an-mqtt-broker-read-only).
