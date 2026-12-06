# The lab pack

The built-in `lab` pack (D20) is a set of read-only cards for a lab's wall screen, and the **command center**
display template (D36) built from them. It shows what the machines and jobs are doing, and what to do when one of
them isn't. Nothing on it acts: its audience can't act, and no card has an action.

![The command center's overview at 1920x1080, from the sample lab](images/command-center-1920x1080.png)

## The cards

Every card reads a capability any provider can serve ([capabilities](capabilities.md)). So the pack is a plugin
like any other: nothing in the core knows about labs but the fixture format's list of card kinds and the sample lab's
bindings. A Kubernetes cluster, a Proxmox host or a camera
system arrives as one more provider of those capabilities (a [component](capabilities.md#component-integrations),
an [MQTT feed](mqtt-status.md) or a [push connector](push.md)). A new view of the lab, such as a fleet display
(D41), is one more card in this pack.

| Kind | Data | Settings | Shows |
|---|---|---|---|
| `lab/kubernetes` | status | `group` (`kubernetes` if unset), `title`, `max_items` | nodes and workloads, each with its state and detail |
| `lab/proxmox` | status | `group` (`proxmox`), `title`, `max_items` | nodes, guests and storage |
| `lab/gpus` | status | `group` (`gpus`), `title`, `max_items` | each GPU's state and how busy it is (the item's `progress`, in percent) |
| `lab/jobs` | status | `group` (`tasks`), `title`, `max_items` | the job queue, failed jobs first, with progress and since when |
| `lab/alerts` | status | `title`, `max_items` | every item, in any group, that is `warning`, `failing` or `offline`; "All clear." when none is |
| `lab/sensors` | sensors | `area` (every area if unset), `title`, `max_items` | each sensor's reading and unit |
| `lab/cameras` | photos | `album` (`cameras`), `title`, `max_items` | each camera's latest snapshot, or "no picture yet" |
| `lab/runbook` | tasks | `list` (`runbook`), `title` | a runbook's steps, from a tasks list |
| `lab/experiment-log` | tasks | `list` (`experiment-log`), `title`, `max_items` | the log's entries in order: done ones are logged, open ones are marked *next* |

Like every capability card, each takes an optional `binding` setting for a binding other than the default one, so
two clusters can have a card each.

What a provider sends, in each capability's shape:
- **Kubernetes, Proxmox, GPUs, jobs:** status items in the group the card shows. A GPU's `progress` is its
  utilisation; a job's is how far it has got.
- **Alerts:** nothing of their own. An alert is a status item in trouble, wherever it is.
- **Cameras:** a photo album of snapshots, served through the portal's `/media/` route like any picture. Live
  video and camera control are not here: they would be a capability of their own, and sensitive (D44).
- **Runbooks and the experiment log:** tasks lists. A runbook's steps are its items; a log entry is an item, done
  once it's logged, with its day as the due date.

## The command center template

**Settings → Displays → New display → Command center** makes a 1920x1080 display with two scenes:
- **Overview:** the clock, the alerts, the sensors, Kubernetes, Proxmox, the GPUs, the job queue and the cameras.
- **Incident:** the alerts, the job queue, the runbook, the experiment log and the sensors.

![The incident scene at 1920x1080, from the sample lab](images/command-center-incident-1920x1080.png)

**Settings → Displays → New display → Workshop** makes a 1920x1080 display with one scene: the assistant, large,
beside the clock, the alerts and the job queue. Pick which assistant it talks to with **Assistant** on New display (a
workshop's own Hermes profile, say). It starts in safe mode: nothing acts from it until it's unlocked with its PIN.
Then an adult may ask the assistant, which is an action (`assistant.ask`). Grants belong to roles, not displays, so an
unlocked Workshop screen may request whatever the adult role is granted, as an unlocked day board may for its adults,
though its cards offer nothing but the assistant's box. A sensitive intent from any display only becomes a proposal
waiting for an adult on **Settings**.

The command center is for adults and service actors (`audience.see`), and nobody acts from it (`act = []`). Status lists are
for adults and service actors anyway, so on a display for anyone else the status cards say **Not shown on this
display**
([what a display may show](displays.md#what-a-display-may-show)).

## On the sample lab

The sample lab's shelf screen is this command center, and its data is invented
(`packs/sample-data/data/lab.toml`): four machines in Kubernetes and Proxmox, four GPUs (one gone missing),
a job queue with a failed job, shelf and bench sensors, a runbook, an experiment log and three cameras without
pictures. CI draws both scenes at 1920x1080 from it, fails if anything scrolls or is cut off or a touch target is under
48 px, and keeps the
screenshots.
