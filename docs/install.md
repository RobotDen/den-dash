# Installing Den Dash

There are three ways in, all running the same single binary (no database or language runtime to install). Linux
on amd64 and arm64 is supported, including a Raspberry Pi 4 or 5 with a 64-bit OS. On other systems, build from
source as the README shows.

Display pages have no sign-in yet, and the admin pages use an interim one-time code ([getting an admin
code](#getting-an-admin-code)). Every way
below keeps Den Dash on the machine (or cluster) it runs on until you choose otherwise; open it to your network only
if you trust everyone on it.

> **Pre-releases.** The releases so far are pre-releases; the newest is `v0.1.0-beta.5`. GitHub never counts a pre-release
> as the "latest" release, so the `releases/latest/...` links below, the installer's default version and the image's
> `latest` tag don't find it yet. Name the version instead:
>
> ```sh
> curl -fsSL https://github.com/RobotDen/den-dash/releases/download/v0.1.0-beta.5/install.sh | sh -s -- --version v0.1.0-beta.5
> docker run -d --name den-dash -p 127.0.0.1:8080:8080 -v den-dash-data:/data ghcr.io/robotden/den-dash:0.1.0-beta.5
> helm install den-dash https://github.com/RobotDen/den-dash/releases/download/v0.1.0-beta.5/den-dash-0.1.0-beta.5.tgz
> ```
>
> The same pattern works for any version: `releases/download/vX.Y.Z/` for files, `--version vX.Y.Z` for the
> installer, and the `X.Y.Z` image tag (without the `v`). Only versions without a `-` get the image's `latest` tag.

## 1. One-line installer (a Pi or any Linux machine with systemd)

```sh
curl -fsSL https://github.com/RobotDen/den-dash/releases/latest/download/install.sh | sh
```

The script is plain POSIX `sh`, and the command runs it with `sh` (it never reads `$SHELL`), so it works the same
whatever your login shell is: bash, zsh, fish or another. Keep the `| sh`; options go after `sh -s --`, as in the
pre-release commands above.

It needs `curl`. It downloads the binary for this machine over https only (redirects included), checks it against the release's `SHA256SUMS`, installs it as
`/usr/local/bin/den-dash`, and registers a `den-dash` systemd service (with `sudo` when not run as root). The
service runs as an unprivileged dynamic user and keeps its database in `/var/lib/den-dash`.

To read the script before running it:

```sh
curl -fsSLO https://github.com/RobotDen/den-dash/releases/latest/download/install.sh
curl -fsSLO https://github.com/RobotDen/den-dash/releases/latest/download/SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
less install.sh
sh install.sh
```

| Option | Environment | Default |
|---|---|---|
| `--version vX.Y.Z` | `DEN_DASH_VERSION` | the latest release |
| `--listen ADDR` | `DEN_DASH_LISTEN` | `127.0.0.1:8080` (this machine only); `0.0.0.0:8080` serves other screens |
| `--prefix DIR` | `DEN_DASH_PREFIX` | `/usr/local`; with the service, only letters, digits and `/ _ . -` |
| `--no-service` | `DEN_DASH_NO_SERVICE=1` | install the binary only |
| `--base-url URL` | `DEN_DASH_BASE_URL` | the GitHub release; for a mirror |

On first start Den Dash makes a one-time setup code. Get it with:

```sh
sudo den-dash-admin setup-code
```

Then open `http://127.0.0.1:8080/setup` (or the address you chose) and enter it.

**Reaching it from another computer.** By default the service answers on the device itself only
(`127.0.0.1:8080`). From another computer, open an SSH tunnel and use the address it gives you:

```sh
ssh -L 8080:127.0.0.1:8080 <user>@<device>     # then open http://127.0.0.1:8080 on that computer
```

To serve the screens around the home, install again with `--listen 0.0.0.0:8080` (it keeps the data).
Installing again, to upgrade or to change `--listen`, restarts a running service (or starts a stopped one) on the new
binary and settings. Give the same `--listen` each time: without it the service goes back to `127.0.0.1:8080`. The
0.1.0-beta.2 installer and earlier don't restart a running service: after installing one of them again, run
`sudo systemctl restart den-dash`. Anyone who
can reach that address then sees the display pages, which have no sign-in yet, so do it only on a network you trust.

For the settings pages, get an admin code with `sudo den-dash-admin code` ([getting an admin
code](#getting-an-admin-code)). Then connect your services: [Home Assistant, calendars, Immich and Music
Assistant, step by step](integrations/README.md).

To make a Pi with a screen show a display full screen from start-up, see [kiosk.md](kiosk.md).

To remove it: `sudo systemctl disable --now den-dash`, then delete `/etc/systemd/system/den-dash.service`,
`/usr/local/bin/den-dash`, `/usr/local/sbin/den-dash-admin` and, if you no longer want the data,
`/var/lib/private/den-dash`.

## 2. Container image (amd64 and arm64)

```sh
docker run -d --name den-dash -p 127.0.0.1:8080:8080 -v den-dash-data:/data ghcr.io/robotden/den-dash:<version>
docker logs den-dash | grep 'setup code'
```

`<version>` is a release version without the `v`, such as `0.1.0-beta.5`; `latest` names the newest full release once
there is one.

The image holds only the static binary on a distroless base. It runs as user 65532, keeps its database in `/data/den-dash` (mount a volume at `/data`),
and listens on port 8080 inside the container. `-p 127.0.0.1:8080:8080` keeps it on this machine; publish it more
widely only when you mean to. Settings are the same environment variables as everywhere else
(`DEN_DASH_FIXTURE=sample-household` sets up the invented sample without the setup page).

The image has no shell. Packs install inside it with `docker exec den-dash den-dash pack install <url> --commit <id> --yes`;
Git is built into the binary.

## 3. Kubernetes (Helm)

```sh
helm install den-dash https://github.com/RobotDen/den-dash/releases/latest/download/den-dash-<version>.tgz
```

The chart runs one pod (Den Dash keeps one SQLite database, so there is exactly one replica and updates replace the
pod) with its data on a PersistentVolumeClaim (in a `den-dash` subdirectory it creates owner-only, since many
provisioners hand out world-writable volume roots) that is kept when the release is uninstalled. The pod runs as
non-root with a read-only root filesystem and no service-account token. The install notes show how to read the
setup code and open the setup page with `kubectl port-forward`.

| Value | Default | What it does |
|---|---|---|
| `image.repository`, `image.tag` | `ghcr.io/robotden/den-dash`, the chart's appVersion | which image |
| `fixture` | empty | `sample-household` or `sample-lab` sets up without the setup page |
| `persistence.enabled`, `.size`, `.storageClass`, `.existingClaim` | on, `1Gi` | where the database lives |
| `service.type`, `service.port` | `ClusterIP`, `8080` | how the cluster reaches it |
| `ingress.enabled`, `ingress.hosts` | off | expose it through an ingress (`den-dash.example.com` in the example values) |
| `extraEnv` | none | more environment, e.g. `DEN_DASH_LOG` |

`/healthz` and `/readyz` back the liveness and readiness probes.

## Troubleshooting

### Components don't load: "unable to make memory executable"

On the one-line install of 0.1.0-beta.4 or earlier, a machine whose `/var/lib/private` is a `noexec` mount can't load
any component integration (iCal, Immich, Home Assistant, Music Assistant, the JSON feed). The cards say nothing is
connected, and `journalctl -u den-dash` repeats `failed to load code for: …/components/….cwasm: unable to make memory
executable: … Permission denied (os error 13)`. To check the mount, run `findmnt -T /var/lib/private` and look for
`noexec`.

0.1.0-beta.5 loads components on such a mount: [upgrade](#1-one-line-installer-a-pi-or-any-linux-machine-with-systemd)
by installing again. Until then, this drop-in lets the service map its own state directory executable, and nothing else:

```sh
sudo mkdir -p /etc/systemd/system/den-dash.service.d && printf '[Service]\nExecPaths=/var/lib/private/den-dash\n' | sudo tee /etc/systemd/system/den-dash.service.d/exec.conf && sudo systemctl daemon-reload && sudo systemctl restart den-dash
```

Remove it (`sudo rm /etc/systemd/system/den-dash.service.d/exec.conf`, then `sudo systemctl daemon-reload` and
`sudo systemctl restart den-dash`) once you're on 0.1.0-beta.5 or later, which doesn't need it. CI tests both: the
published 0.1.0-beta.4 with this drop-in, and the fix without it, each on a noexec state directory.

## Getting an admin code

The settings pages (`/admin`) open with a one-time code that only someone at the machine Den Dash runs on can get. It
works once, for 15 minutes.

**On the one-line install:**

```sh
sudo den-dash-admin code
```

`den-dash-admin` is a small root-only script the installer puts next to the binary (`/usr/local/sbin`). It runs
Den Dash's admin commands as the service's own user, so the database keeps its owner and the service can still
write it, and nothing it prints goes to the system log. It also does `setup-code`, `export` and `restore`
(see [operations](operations.md)), and `household-replace` (see [household](household.md)).

**In the container image:** `docker exec den-dash /usr/local/bin/den-dash admin code`.

**Anywhere else,** run Den Dash's `admin code` command as the user it runs as, with its data directory:

```sh
den-dash --data-dir <its data directory> admin code
```

Until the install is set up (the admin has signed in, and a screen is paired or a service connected), the landing page
lists these next steps. Its last step, connecting services, links to [the walkthroughs](integrations/README.md).

**Why the setup code isn't in the journal.** Members of the `adm` and `systemd-journal` groups can read the system
journal without `sudo`. A setup code there would let any of them set up the install as its admin, so on the one-line
install the code goes to a file only root and the service can read (`/var/lib/private/den-dash/setup-code`, removed
once setup is done), and the log says only how to get it (`sudo den-dash-admin setup-code`). `den-dash-admin` runs
its commands with their output connected to your terminal, not the journal.

## Checking where a download came from

Every release asset (the binaries, `install.sh` and the packaged chart) and every image carries a signed build
provenance attestation: a record, signed with the release workflow's own identity, of which workflow run in this
repository built it from which commit. `SHA256SUMS` shows that a download arrived intact; the attestation shows it
was built here. With the GitHub CLI:

```sh
gh attestation verify den-dash-x86_64-unknown-linux-musl.tar.gz --repo RobotDen/den-dash
gh attestation verify oci://ghcr.io/robotden/den-dash:<version> --repo RobotDen/den-dash
```

## How releases are built

`.github/workflows/release.yml` builds everything above on every pull request: static (musl) binaries for amd64
and arm64, cross-compiled from one machine with a zig-based C toolchain (the embedded SQLite is C); each binary is
started and probed on a machine of its own architecture; the image is built for both platforms and run; the
installer is run with and without the service and shown to refuse a tampered download; the chart is linted,
validated and installed into a throwaway kind cluster. Only a `vX.Y.Z` tag publishes: the binaries, `install.sh`,
the packaged chart and `SHA256SUMS` go to the GitHub release, and the image goes to `ghcr.io/robotden/den-dash`,
each with a build provenance attestation. Before tagging a new pre-release, update the version in the pre-release box at the top of this
page (or remove the box once a full release exists).
