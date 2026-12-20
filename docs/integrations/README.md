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

Each screenshot is drawn by a screen paired with the kitchen panel, as it rests on the wall (locked, in safe mode), not
by the admin's preview. CI takes them on every run: the `doc-shots` artifact of the **day board at 1920x860** job has
them, with the day board's image for [displays](../displays.md); copy them over the ones here to refresh them.

## When a card says it isn't working

A card on a bound service shows one of three things when it has nothing to show:

- **No calendar is connected** (or photos, music, ...): nothing is bound. Bind it on **Settings**.
- **Waiting for the first answer.** It's bound and hasn't answered yet; this goes within a minute.
- **Not working: ...** or **Could not start this integration: ...**, then *See Settings*. **Settings** says the same
  next to the binding, with what to do. *Could not start* means Den Dash couldn't run the integration's code at all on
  this machine: restart Den Dash (`sudo systemctl restart den-dash` on the one-line install), and update it if that
  doesn't help; `journalctl -u den-dash` has the details.

The log (`journalctl -u den-dash` on the one-line install) has one line for each change in a binding, named by its
integration and its id, never its address or secret:

- `integration <provider>: binding <id> is working`: the first answer with its current settings, so a binding you
  just saved (a new token, say) says it as soon as it works;
- `… is not working: <why>` (a warning), once each time it stops working or the reason changes;
- `… is working again`, when it comes back;
- `… has had no answer and no error for 60 s: <stage>` (a warning), when it shows nothing at all for a minute.

## Record your result

The tests run against fake services. When you bind a real one on a real panel, record what you saw here, so the next
person knows it works against the real thing. Name the service and its version, never the house: no addresses, host
names, people's names, album names or calendar titles.

| Date | Den Dash | Service and version | Bound on | Cards that showed real data | Notes |
|---|---|---|---|---|---|
| 2026-12-05 | 0.1.0-beta.5 | Home Assistant (version not recorded), six bindings | a Raspberry Pi 5 (Raspberry Pi OS trixie), one-line installer | not recorded | **Settings** said *Working* for all six |
| 2026-12-05 | 0.1.0-beta.5 | iCal (provider not recorded) | the same | not recorded | **Settings** said *Working* |
| 2026-12-05 | 0.1.0-beta.5 | Immich 3.4.2 | the same | none: the binding failed | Immich answered the memories request with HTTP 400 and the whole binding failed. Fixed in 0.1.0-beta.6 (#89): memories are asked for as Immich 3.2 and later expect, and can no longer fail the albums. |
| 2026-12-05 | 0.1.0-beta.5 | Music Assistant 2.10.15 | the same | none: the binding failed | Music Assistant 2.7 and later need a token, which 0.1.0-beta.5 didn't send. Fixed in 0.1.0-beta.6 (#91): the binding has an **Access token** field. |
| 2026-12-05 | 0.1.0-beta.7 | Home Assistant (version not recorded) | the same Pi 5, updated with the one-line installer (it restarted the service), on the day board | calendar and weather (with iCal) | *Working*. Chores and timers stayed empty: no lists or timers yet. |
| 2026-12-05 | 0.1.0-beta.7 | iCal (provider not recorded) | the same | calendar | *Working* |
| 2026-12-05 | 0.1.0-beta.7 | Immich 3.4.2 | the same | photo card: a real photo | Fixed in the field (#89, #99): no memories error after the restart, where 0.1.0-beta.5 logged HTTP 400 within a second and every 15 minutes. But the screen kept showing the old error on its picture show until its browser was restarted (it hadn't recovered after about 80 seconds); a fix is in progress. |
| 2026-12-05 | 0.1.0-beta.7 | Music Assistant 2.10.15 | the same | not yet: no token entered | **Settings** says it needs a token, as designed (#91). Playback data is unverified until a token is entered. |
| 2026-12-05 | 0.1.0-beta.7 | Music Assistant 2.10.15 | the same | not recorded | *Working* once its access token was entered on the binding (#91 confirmed). All ten of the install's bindings said *Working*. |

"Bound on" is the screen: for example "a Pi 5 kiosk on the day board at 1920x860". A card that stayed empty, or showed
an error, is a result too: say which, and what **Settings** said under the binding.
