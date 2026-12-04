# The household

The household is who lives here (people and their roles), the places screens stand in, and the house's lists. Setup
starts it from the sample household, from an empty one with just you, or from a household file given with
`--fixture`. After that there are two ways to change it.

## Editing it on Settings → Household

Sign in at `/admin`, open **Settings → Household**, and add, rename or remove people, places and lists:

- **People.** A name and a role: adult, child, guest, or a service actor (an agent or a robot).
  - The role decides which displays show them and what they may do. Each display's audience lists roles, and roles
    have grants.
  - A person's own grants are on **Settings → Intents**.
  - At least one adult always remains, because only adults confirm sensitive changes.
  - Removing a person also removes their own grants, and list items stop naming them. The items stay.
- **Places.** A place a display stands in can't be removed: move or remove the display first.
- **Lists.** Rename a list and edit its items, one per line. A card that shows a list that has been removed says
  "This list was removed." The rest of the display keeps working.

Changing people, roles and grants is a sensitive change (D44). These changes are made only on the settings pages,
where the signed-in admin is the adult who confirms them. Each one is written to the event log (`people.added`,
`places.removed`, `lists.changed`, and so on).

## Starting over from a household file of your own

To replace the sample household with your real one all at once, write a household file and run
`den-dash admin household replace` with it.

**Keep the file private.** It names the real people in your home. Keep it in your home directory or a password
manager, with permissions only you can read (`chmod 600`). Never put it in a Git repository, a shared folder or a
bug report. The same goes for an export, which holds the same names.

### The file

It is the fixture format the samples use (`fixtures/README.md`): TOML with `format = "den-dash/fixture@0"`,
`kind = "household"`, an `id`, a `name`, and `[[places]]`, `[[people]]` and `[[lists]]` (and `[[machines]]` for a
lab). Start from a copy of `fixtures/sample-household.toml` and change it. This example is invented, like the
sample:

```toml
format = "den-dash/fixture@0"
kind = "household"
id = "invented-family"
name = "The Invented Family"

# Keep the ids of the places your displays stand in (the sample's are kitchen and hallway).
[[places]]
id = "kitchen"
name = "Kitchen"

[[places]]
id = "hallway"
name = "Hallway"

[[people]]
id = "sam"
name = "Sam"
role = "adult"

[[people]]
id = "kit"
name = "Kit"
role = "child"

[[lists]]
id = "shopping"
name = "Shopping"
items = [{ text = "Oat milk", person = "sam" }]
```

### What it replaces

- **Replaced:** people, places, lists and machines, and the install's name, all with the file's.
- **Removed with their person:** the personal grants of people who aren't in the file.
- **Kept as they are:** displays, their scenes and safe-mode PINs, paired screens, bindings, and the grants of each
  role. Any displays in the file are not applied. Add or change displays on **Settings → Displays**.
- **Refused, with nothing changed:**
  - if a display would lose the place it stands in (keep that place's id in the file, or move the display first);
  - if the file has no adult.
- **Cards** that show a list the file doesn't have say the list was removed.

Always do a dry run first. It prints what would be added, kept and removed, and changes nothing:

```sh
den-dash --data-dir den-dash-data admin household replace my-household.toml --dry-run
den-dash --data-dir den-dash-data admin household replace my-household.toml
```

`-` reads the file from standard input. Use it where the user Den Dash runs as can't read your private file, for
example on the one-line install, where it runs as its own service user:

```sh
sudo systemd-run --quiet --pipe --wait --collect --service-type=exec \
  -p DynamicUser=yes -p User=den-dash -p StateDirectory=den-dash \
  /usr/local/bin/den-dash --data-dir /var/lib/den-dash \
  admin household replace - --dry-run < my-household.toml
```

Run it again without `--dry-run` to replace. It works while Den Dash is running: the change is one transaction, and
the next page load shows the new household.

In a container, it's `docker exec -i den-dash den-dash admin household replace - --dry-run < my-household.toml`
(with Kubernetes, `kubectl exec -i` on the pod).

`--fixture` only sets up a new install. Given to one that's already set up, it is ignored, and Den Dash logs a
warning that points here.

## Export and restore

An export copies the whole install, household included, and a restore brings it back exactly
([operations](operations.md#export-and-restore)). After a replace, export again, and keep that export as private as
the household file.
