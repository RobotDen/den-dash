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
