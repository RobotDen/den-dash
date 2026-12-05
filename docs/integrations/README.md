# Connecting your services

Step-by-step walkthroughs, from a new install to cards that show your own data, entirely on the settings pages:

| Service | Shows | Walkthrough |
|---|---|---|
| Home Assistant | weather, lights and scenes, sensors, presence, tasks and lists, timers | [Connect Home Assistant](home-assistant.md) |
| Any calendar with an iCal address (Google, Nextcloud, Outlook…) | calendar | [Connect a calendar](ical.md) |
| Immich | photos | [Connect Immich photos](immich.md) |
| Music Assistant | what's playing, with play, pause, skip and volume | [Connect Music Assistant](music-assistant.md) |

Each walkthrough is followed step by step by a test (`tests/walkthroughs.rs`) against a fake service with invented
data, and its screenshot comes from that run, so the steps and the forms don't drift apart. To take the screenshots
again, point the test at a headless Chrome or Chromium:

```sh
DEN_DASH_WALKTHROUGH_SHOTS=$(command -v chromium) cargo test --test walkthroughs
```

## Record your result

The tests run against fake services. When you bind a real one on a real panel, record what you saw here, so the next
person knows it works against the real thing. Name the service and its version, never the house: no addresses, host
names, people's names, album names or calendar titles.

| Date | Den Dash | Service and version | Bound on | Cards that showed real data | Notes |
|---|---|---|---|---|---|
| | | Home Assistant | | | |
| | | iCal (which provider) | | | |
| | | Immich | | | |
| | | Music Assistant | | | |

"Bound on" is the screen: for example "a Pi 5 kiosk on the day board at 1920x860". A card that stayed empty, or showed
an error, is a result too: say which, and what **Settings** said under the binding.
