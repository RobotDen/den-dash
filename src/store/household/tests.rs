use super::*;
use crate::samples::SAMPLE_HOUSEHOLD;

fn sample() -> Store {
    let s = Store::open_in_memory().unwrap();
    s.install_fixture(&fixture::parse(SAMPLE_HOUSEHOLD).unwrap(), "setup")
        .unwrap();
    s
}

fn events(s: &Store, action: &str) -> Vec<String> {
    let conn = s.conn();
    let mut stmt = conn
        .prepare("SELECT subject FROM events WHERE action = ?1 ORDER BY rowid")
        .unwrap();
    stmt.query_map([action], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

/// An invented household file of someone's own: two people, the two places the sample's
/// displays stand in (renamed), and one list.
const OWN: &str = r#"
format = "den-dash/fixture@0"
kind = "household"
id = "own-household"
name = "The Invented Family"

[[places]]
id = "kitchen"
name = "Galley"

[[places]]
id = "hallway"
name = "Front hall"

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
"#;

#[test]
fn people_are_added_changed_and_removed_with_their_grants() {
    let s = sample();
    let id = s
        .add_person("Morgan Example", Role::Guest, None, "admin")
        .unwrap();
    assert_eq!(id, "morgan-example");
    // The same name again gets its own id.
    assert_eq!(
        s.add_person("Morgan Example", Role::Child, None, "admin")
            .unwrap(),
        "morgan-example-2"
    );
    s.update_person(&id, "Morgan", Role::Adult, None, "admin")
        .unwrap();
    let p = s.person(&id).unwrap().unwrap();
    assert_eq!((p.name.as_str(), p.role.as_str()), ("Morgan", "adult"));

    // Their own grants and their name on list items go with them; the items stay.
    s.set_grants(&format!("person:{id}"), &["lights.*".to_string()], "admin")
        .unwrap();
    s.update_list("chores", "Chores", "Water the plants", "admin")
        .unwrap();
    {
        let conn = s.conn();
        let items: String = conn
            .query_row("SELECT items FROM lists WHERE id = 'chores'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let mut items: Vec<ListItem> = serde_json::from_str(&items).unwrap();
        items[0].person = Some(id.clone());
        conn.execute(
            "UPDATE lists SET items = ?1 WHERE id = 'chores'",
            [serde_json::to_string(&items).unwrap()],
        )
        .unwrap();
    }
    s.remove_person(&id, "admin").unwrap();
    assert!(s.person(&id).unwrap().is_none());
    assert!(s.grants(&format!("person:{id}")).unwrap().is_empty());
    let chores = s.list("chores").unwrap().unwrap();
    assert_eq!(chores.items.len(), 1);
    assert_eq!(chores.items[0].person, None);
    assert_eq!(events(&s, "people.removed"), [id]);
}

#[test]
fn the_last_adult_stays_an_adult() {
    let s = sample();
    // The sample has two adults: one can go, the other can't.
    s.remove_person("ada", "admin").unwrap();
    let err = s.remove_person("rowan", "admin").unwrap_err().to_string();
    assert!(err.contains("last adult"), "{err}");
    let err = s
        .update_person("rowan", "Rowan", Role::Child, None, "admin")
        .unwrap_err()
        .to_string();
    assert!(err.contains("last adult"), "{err}");
    assert_eq!(s.person("rowan").unwrap().unwrap().role, "adult");
}

#[test]
fn names_and_roles_are_checked() {
    let s = sample();
    for bad in ["", "   ", &"x".repeat(81), "tab\there"] {
        assert!(
            s.add_person(bad, Role::Adult, None, "admin").is_err(),
            "{bad:?}"
        );
        assert!(s.add_place(bad, "admin").is_err(), "{bad:?}");
        assert!(s.add_list(bad, "admin").is_err(), "{bad:?}");
    }
    assert!(s.add_person("Robo", Role::Service, None, "admin").is_err());
    let id = s
        .add_person("Robo", Role::Service, Some(ServiceKind::Robot), "admin")
        .unwrap();
    assert_eq!(
        s.person(&id).unwrap().unwrap().kind.as_deref(),
        Some("robot")
    );
    // A kind given with another role is dropped, not stored.
    let id = s
        .add_person("Guest", Role::Guest, Some(ServiceKind::Agent), "admin")
        .unwrap();
    assert_eq!(s.person(&id).unwrap().unwrap().kind, None);
    assert!(
        s.update_person("nobody", "X", Role::Adult, None, "admin")
            .is_err()
    );
}

#[test]
fn a_place_with_a_display_in_it_stays() {
    let s = sample();
    let err = s.remove_place("kitchen", "admin").unwrap_err().to_string();
    assert!(err.contains("Kitchen") && err.contains("display"), "{err}");
    s.rename_place("kitchen", "Galley", "admin").unwrap();
    assert!(s.places().unwrap().iter().any(|p| p.name == "Galley"));
    let id = s.add_place("Garden shed", "admin").unwrap();
    assert_eq!(id, "garden-shed");
    s.remove_place(&id, "admin").unwrap();
    s.remove_place("living-room", "admin").unwrap();
    assert!(s.remove_place("living-room", "admin").is_err());
}

#[test]
fn list_items_are_one_per_line_and_keep_who_they_name() {
    let s = sample();
    let before = s.list("chores").unwrap().unwrap();
    let named = before
        .items
        .iter()
        .find(|i| i.person.is_some())
        .expect("the sample names someone on a chore")
        .clone();
    let text = format!("New chore\n\n  {}  \nAnother", named.text);
    s.update_list("chores", "House chores", &text, "admin")
        .unwrap();
    let after = s.list("chores").unwrap().unwrap();
    assert_eq!(after.name, "House chores");
    let texts: Vec<&str> = after.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["New chore", named.text.as_str(), "Another"]);
    assert_eq!(after.items[1].person, named.person);
    assert_eq!(after.items[0].person, None);

    let too_many = vec!["x"; MAX_ITEMS + 1].join("\n");
    assert!(s.update_list("chores", "C", &too_many, "admin").is_err());
    assert!(
        s.update_list("chores", "C", &"y".repeat(MAX_ITEM + 1), "admin")
            .is_err()
    );
    let id = s.add_list("Packing", "admin").unwrap();
    assert!(s.list(&id).unwrap().unwrap().items.is_empty());
    s.remove_list(&id, "admin").unwrap();
    assert!(s.list(&id).unwrap().is_none());
    assert_eq!(s.lists().unwrap().len(), 4);
}

#[test]
fn replacing_the_household_keeps_the_displays_and_says_what_changes() {
    let s = sample();
    s.set_grants("person:juniper", &["media_player.*".to_string()], "admin")
        .unwrap();
    s.set_grants("role:child", &["lights.*".to_string()], "admin")
        .unwrap();
    let f = read_file(OWN).unwrap();
    let displays_before = s.displays().unwrap().len();

    // A dry run changes nothing.
    let plan = s.plan_household(&f).unwrap();
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
    assert_eq!(plan.people.added, ["sam", "kit"]);
    assert_eq!(plan.people.removed.len(), 6);
    assert_eq!(plan.places.kept, ["kitchen", "hallway"]);
    assert_eq!(plan.places.removed, ["living-room"]);
    assert_eq!(plan.lists.kept, ["shopping"]);
    assert_eq!(plan.grants_dropped, ["person:juniper"]);
    assert_eq!(plan.displays_kept.len(), displays_before);
    // The sample's list cards for "today" and "chores" lose their list.
    assert!(
        plan.cards_without_list
            .iter()
            .any(|c| c.contains("list today"))
            && plan
                .cards_without_list
                .iter()
                .any(|c| c.contains("list chores")),
        "{:?}",
        plan.cards_without_list
    );
    assert!(plan.describe().contains("living-room"));
    assert_eq!(s.people().unwrap().len(), 6);

    let done = s.replace_household(&f, "admin-cli").unwrap();
    assert_eq!(done, plan);
    let people: Vec<String> = s.people().unwrap().into_iter().map(|p| p.id).collect();
    assert_eq!(people, ["sam", "kit"]);
    let places: Vec<(String, String)> = s
        .places()
        .unwrap()
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    assert_eq!(
        places,
        [
            ("kitchen".to_string(), "Galley".to_string()),
            ("hallway".to_string(), "Front hall".to_string())
        ]
    );
    assert!(s.list("today").unwrap().is_none());
    assert_eq!(
        s.list("shopping").unwrap().unwrap().items[0].text,
        "Oat milk"
    );
    // Displays, role grants and the install's name.
    assert_eq!(s.displays().unwrap().len(), displays_before);
    assert!(s.grants("person:juniper").unwrap().is_empty());
    assert_eq!(s.grants("role:child").unwrap(), ["lights.*"]);
    assert_eq!(
        s.install_name().unwrap().as_deref(),
        Some("The Invented Family")
    );
    assert_eq!(events(&s, "household.replaced"), ["own-household"]);
}

#[test]
fn replacing_is_refused_whole_when_a_display_would_lose_its_place_or_no_adult_is_left() {
    let s = sample();
    let no_hallway = OWN.replace("[[places]]\nid = \"hallway\"\nname = \"Front hall\"\n", "");
    let f = read_file(&no_hallway).unwrap();
    let plan = s.plan_household(&f).unwrap();
    assert!(
        plan.blockers.iter().any(|b| b.contains("hallway")),
        "{:?}",
        plan.blockers
    );
    let err = s
        .replace_household(&f, "admin-cli")
        .unwrap_err()
        .to_string();
    assert!(err.contains("hallway"), "{err}");
    assert_eq!(s.people().unwrap().len(), 6, "nothing changed");

    let no_adult = OWN.replace("role = \"adult\"", "role = \"guest\"");
    let err = s
        .replace_household(&read_file(&no_adult).unwrap(), "admin-cli")
        .unwrap_err()
        .to_string();
    assert!(err.contains("no adult"), "{err}");

    // An install that isn't set up yet starts with --fixture instead.
    let fresh = Store::open_in_memory().unwrap();
    assert!(
        fresh
            .replace_household(&read_file(OWN).unwrap(), "admin-cli")
            .is_err()
    );
    // A file that isn't valid is refused before anything is read from the store.
    assert!(read_file("format = \"den-dash/fixture@0\"").is_err());
}

#[test]
fn a_removed_person_s_waiting_proposals_expire() {
    let s = sample();
    let params = serde_json::Map::new();
    s.add_proposal(
        "p-ada",
        "lights.activate_scene",
        None,
        &params,
        "person:ada",
        900,
    )
    .unwrap();
    s.add_proposal(
        "p-rowan",
        "lights.activate_scene",
        None,
        &params,
        "person:rowan",
        900,
    )
    .unwrap();
    assert_eq!(s.waiting_proposals().unwrap().len(), 2);
    s.remove_person("ada", "admin").unwrap();
    let waiting: Vec<String> = s
        .waiting_proposals()
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(waiting, ["p-rowan"]);
    // Expired, not decided: nobody can confirm it now.
    assert!(
        s.claim_proposal("p-ada", true, "person:rowan")
            .unwrap()
            .is_none()
    );

    // Replacing the household does the same for everyone it removes.
    s.add_proposal(
        "p-pip",
        "lights.activate_scene",
        None,
        &params,
        "person:pip",
        900,
    )
    .unwrap();
    s.replace_household(&read_file(OWN).unwrap(), "admin-cli")
        .unwrap();
    assert!(s.waiting_proposals().unwrap().is_empty());
}

#[test]
fn renaming_a_place_and_removing_a_list_are_logged_once_each() {
    let s = sample();
    s.rename_place("kitchen", "Galley", "admin").unwrap();
    assert!(s.rename_place("nowhere", "X", "admin").is_err());
    s.remove_list("today", "admin").unwrap();
    assert!(s.remove_list("today", "admin").is_err());
    assert_eq!(events(&s, "places.changed"), ["kitchen"]);
    assert_eq!(events(&s, "lists.removed"), ["today"]);
}
