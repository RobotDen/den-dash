# Connect Immich photos

This walkthrough takes a new install, set up with the sample household, to a photo card that shows pictures from your
Immich server. Everything happens on the settings pages.

What Den Dash reaches on Immich, and what it never does, is in [the Immich reference](../immich.md).

## Before you start

- Den Dash is installed and set up ([installing](../install.md)), and you can get an admin code on its machine.
- Immich runs on your network, and the machine running Den Dash can reach it.
- In Immich, open **Account settings**, then **API keys**, and create a key. Copy it: Immich shows it only once.

## Steps

1. **Sign in to the settings pages.** Open `/admin` on your Den Dash (for example `http://den-dash.example:8080/admin`)
   and enter an admin code. On the machine Den Dash runs on, `sudo den-dash-admin code` prints one after the
   one-line installer, or `den-dash admin code` otherwise ([getting an admin code](../install.md#getting-an-admin-code)).
   You land on **Settings**.
2. **Choose Immich for the photos.** Under **Photos**, choose **Immich (immich/photos)** in **Bind to**, and press
   **Next**.
3. **Fill in the form**, leaving **Id** and **Name** as they are:

   | Field | Enter |
   |---|---|
   | Immich address | Where Immich answers, with `http://` and the port. This walkthrough uses `http://photos.example:2283`; yours may be an address like `http://192.0.2.30:2283`. |
   | API key | The API key you created. |
   | Albums | The albums to show, by name, separated by commas. This walkthrough uses `Garden`; empty shows all of them, up to 10. |
   | Time zone | Your household's time zone, for *on this day*. This walkthrough uses `Europe/Berlin`. |

   **Most photos** can stay empty (100). Keep **The default for Photos** ticked.
4. **Press Save.** Back on **Settings**, the binding is listed under **Photos** with the **default** badge. It says
   *Waiting for the first answer*, then *Working* once Immich has answered (reload the page).

**The API key stays on this install.** Den Dash keeps it like a password: the form never shows it again (type a new
one to change it; leave it empty to keep it), it isn't logged, the Immich component never sees it (Den Dash sends it
on its own requests to the address you bound, and nowhere else), and `den-dash export` leaves it out, so after a
restore you enter it again.

## What you should now see

On **Settings**, the binding says *Working*. On a display with a photo card, such as the sample kitchen panel's
**Family** scene, the card shows the album's pictures one after another, each with its Immich description as the
caption when the card has room for it (here `Evening over the hills`), and *on this day* pictures first when there
are any. The pictures come
from Den Dash itself (its /media addresses), never straight from Immich.

![The kitchen panel after binding Immich: the photo card shows an evening landscape with the caption Evening over the hills](img/immich.png)

The screenshot is the sample household's kitchen panel (its **Family** scene), taken by the test that follows
this walkthrough against a fake Immich with invented data.

## If it doesn't work

Look under the binding on **Settings**. When it isn't working, it says what happened and what to do, in the same
words as below; it never repeats the address or the API key. Den Dash's log has the details.

- **Immich turned down the API key.** The key is wrong or was deleted. In Immich, open **Account settings**, then
  **API keys**, create one, open the binding with **Edit**, paste it and save.
- **Den Dash can't find Immich's server.** The name in the address doesn't resolve on the machine Den Dash runs on.
  Check it for typos, or use the IP address, like `http://192.0.2.30:2283`.
- **Nothing at that address accepted the connection.** Immich isn't running there, or listens on another port (it's
  usually 2283).
- **Immich didn't answer in time**, or **Den Dash can't reach Immich**: it's off, or not reachable from the machine
  Den Dash runs on. `curl http://192.0.2.30:2283/api/server/ping` answers `pong` there when it is.
- **Something answers at that address, but it isn't Immich.** The host or port points to another program, or to a
  proxy's sign-in page. Use the address you open Immich at in a browser.
- **Immich's HTTPS certificate isn't trusted** by this machine: self-signed, expired, or made for another name. Use
  the `http://` address on your home network, or a certificate the machine trusts. Den Dash never skips certificate
  checks.
- **The form says the address can't be used:** write the whole address, starting with `http://`, then the host and
  the port.
- **"On this day" isn't available** (under *Working*): Immich didn't give its memories, so only the albums show.
  Check the API key has the `memory.read` permission in Immich (a key made with all permissions does); the albums
  keep working either way.
- The card says there are no pictures: check the album names (they must match Immich's exactly), or leave **Albums**
  empty to show all of them. Videos are never shown.
