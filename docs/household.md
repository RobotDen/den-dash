# The household

The household is who lives here (people and their roles), the places screens stand in, and the house's lists. Setup
starts it from the sample household, from an empty one with just you, or from a household file given with
`--fixture`. After that there are two ways to change it.

## Editing it on Settings → Household

Sign in at `/admin`, open **Settings → Household**, and add, rename or remove people, places and lists:

- **People.** A name and a role: adult, child, guest, or a service actor (an agent or a robot).
  - **A birthday** (optional, not for a service actor): a month and a day, no year. On a household-facing display,
    the countdown card counts down to it by itself (with a calendar bound, even with no calendar chosen on the card),
    and the calendar cards show it on its day, as an all-day "Juniper's birthday" on a calendar of its own,
    `den-dash/birthdays` (a card's `skip_calendar` leaves it out). 29 February is the 28th in a year without it.
  - **Birthdays are household-facing by default, like who's home:** a display whose audience includes guests shows
    none (a month and a day is a common answer to identity checks, unlike a first name), and a display shows only the
    birthdays of people whose role its audience sees, as its people list does. The admin's preview shows them all.
  - **Show birthdays here** (D62), on **Settings → Displays**, is an adult's choice per display: *as its audience
    says* (the default above), *on* or *off*. On a family kitchen board whose guests are family, *on* shows its
    audience's people's birthdays there although guests see it; *off* hides them on a household-only display. It is
    the same reasoning as who's home, which an adult can let guests see with the presence binding's audience: the
    default keeps it from visitors, and an adult who knows the room decides otherwise. *On* is kept as chosen: if guests
    are added to the display's audience later, it still shows birthdays (Settings → Displays says so beside it). The
    choice is logged (`display.show_birthdays`) and goes with the export and a restore.
    Birthdays are never in what an agent reads of the calendar, and the event log says only that one changed. In a
    household file: `birthday = "12-12"` on the person.
  - The role decides which displays show them and what they may do. Each display's audience lists roles, and roles
    have grants.
  - A person's own grants are on **Settings → Intents**.
  - At least one adult always remains, because only adults confirm sensitive changes.
  - Removing a person also removes their own grants, and list items stop naming them (the items stay). Any change
    they proposed that still waits for an adult expires, and so does one an agent proposed for them, and a ledger
    posting for them.
  - Removing a service actor, or a person an agent token acts for, revokes those tokens ([agents](mcp.md)). Adding
    someone later under the same id doesn't bring a token back: issue a new one.
  - Changing a role does the same for the tokens that no longer fit: a service actor that becomes anything else loses
    its tokens, and a person who becomes a service actor loses the tokens that acted for them.
  - **Their own PIN at the wall** (D49, [ADR 0004](adr/0004-a-persons-own-pin-at-the-wall.md)): **Set PIN** under an
    adult, a child or a guest, 4 to 12 digits, stored as an Argon2id hash like a display's and never shown again
    (Settings says only "PIN set."); **Remove PIN** takes it away. An agent or a robot has a token, not a PIN.
    - A person's PIN is never a display's PIN, and the other way round: either is refused with "That is a display's
      PIN" or "That is someone's own PIN", never saying whose.
    - Changing or removing someone's PIN, changing their role, or removing them locks at once every screen unlocked
      as them.
    - Wrong tries at a person's PIN count for them across every display where they may act, as well as at the
      display: so a sibling could lock another child's PIN out for 5 minutes (accepted).
    - Logged as `person_pin.set` and `person_pin.removed`, with no detail.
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

On the one-line install, Den Dash runs as its own service user, which can't read your private file. Use
`den-dash-admin` there instead: it reads the file as root and hands it over on standard input.

```sh
sudo den-dash-admin household-replace my-household.toml --dry-run
sudo den-dash-admin household-replace my-household.toml
```

Anywhere else, `-` reads the file from standard input (`den-dash … admin household replace - < my-household.toml`).

Replacing works while Den Dash is running: the change is one transaction, and the next page load shows the new
household.

In a container, it's `docker exec -i den-dash den-dash admin household replace - --dry-run < my-household.toml`
(with Kubernetes, `kubectl exec -i` on the pod).

`--fixture` only sets up a new install. Given to one that's already set up, it is ignored, and Den Dash logs a
warning that points here.

## Export and restore

An export copies the whole install, household included, and a restore brings it back exactly
([operations](operations.md#export-and-restore)). After a replace, export again, and keep that export as private as
the household file.
