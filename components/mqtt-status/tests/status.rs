use den_mqtt_status::{MAX_GROUPS, MAX_ITEMS, handle};
use serde_json::{Value, json};

const NOW: &str = "2026-12-04T08:00:00Z";
const LATER: &str = "2026-12-04T08:05:00Z";

fn msg(topic: &str, payload: &str) -> String {
    json!({ "topic": topic, "payload": payload }).to_string()
}

fn call(op: &str, texts: &[String], state: &Value, now: &str) -> Value {
    let input = if op == "message" {
        json!({ "op": op, "text": texts[0], "state": state, "now": now })
    } else {
        json!({ "op": op, "texts": texts, "state": state, "now": now })
    };
    serde_json::from_str(&handle(&input.to_string())).unwrap()
}

fn item<'a>(out: &'a Value, id: &str) -> &'a Value {
    out["data"]["status"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == id)
        .unwrap_or_else(|| panic!("no item {id}: {out}"))
}

#[test]
fn each_topic_is_an_item_grouped_by_its_first_level() {
    let out = call(
        "messages",
        &[
            msg("lab/nodes/atlas", "up"),
            msg("lab/nodes/borealis", "down"),
            msg(
                "jobs/nightly",
                r#"{"state":"running","name":"Nightly build","detail":"step 3 of 5","progress":60}"#,
            ),
            msg("lab/agents/scout", "calibrating the arm"),
        ],
        &Value::Null,
        NOW,
    );
    let s = &out["data"]["status"];
    assert_eq!(
        s["groups"],
        json!([{ "id": "jobs", "name": "jobs" }, { "id": "lab", "name": "lab" }])
    );
    assert_eq!(item(&out, "lab/nodes/atlas")["state"], "ok");
    assert_eq!(item(&out, "lab/nodes/atlas")["name"], "atlas");
    assert_eq!(item(&out, "lab/nodes/borealis")["state"], "offline");
    let job = item(&out, "jobs/nightly");
    assert_eq!(
        (
            &job["state"],
            &job["name"],
            &job["detail"],
            &job["progress"],
            &job["since"]
        ),
        (
            &json!("running"),
            &json!("Nightly build"),
            &json!("step 3 of 5"),
            &json!(60),
            &json!(NOW)
        )
    );
    let free = item(&out, "lab/agents/scout");
    assert_eq!(free["state"], "unknown");
    assert_eq!(free["detail"], "calibrating the arm");
    assert!(out.get("error").is_none());
}

#[test]
fn since_moves_only_when_the_state_changes_and_an_empty_payload_clears() {
    let first = call("message", &[msg("lab/door", "ok")], &Value::Null, NOW);
    let same = call(
        "message",
        &[msg("lab/door", "pass")],
        &first["state"],
        LATER,
    );
    assert_eq!(item(&same, "lab/door")["since"], NOW);
    let changed = call(
        "message",
        &[msg("lab/door", "failed")],
        &same["state"],
        LATER,
    );
    assert_eq!(item(&changed, "lab/door")["since"], LATER);
    assert_eq!(item(&changed, "lab/door")["state"], "failing");
    let cleared = call(
        "message",
        &[msg("lab/door", "  ")],
        &changed["state"],
        LATER,
    );
    assert_eq!(cleared["data"]["status"]["items"], json!([]));
}

#[test]
fn open_answers_with_what_it_already_knows_and_closed_changes_nothing() {
    let first = call("message", &[msg("lab/door", "ok")], &Value::Null, NOW);
    let open = call("open", &[], &first["state"], LATER);
    assert_eq!(open["data"], first["data"]);
    let closed: Value = serde_json::from_str(&handle(
        &json!({ "op": "closed", "reason": "x", "state": first["state"] }).to_string(),
    ))
    .unwrap();
    assert_eq!(closed, json!({}));
}

#[test]
fn it_stays_inside_the_status_shape_s_limits() {
    let texts: Vec<String> = (0..MAX_ITEMS + 5)
        .map(|i| msg(&format!("g{}/t{i}", i % (MAX_GROUPS + 10)), "ok"))
        .collect();
    let out = call("messages", &texts, &Value::Null, NOW);
    let s = &out["data"]["status"];
    assert_eq!(s["items"].as_array().unwrap().len(), MAX_ITEMS);
    assert!(s["groups"].as_array().unwrap().len() <= MAX_GROUPS + 1);
    assert!(out["error"].as_str().unwrap().contains("narrow"));
    // Every item's group is a listed group.
    let groups: Vec<&Value> = s["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| &g["id"])
        .collect();
    assert!(
        s["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| groups.contains(&&i["group"]))
    );

    let long = "x".repeat(5000);
    let out = call("message", &[msg("lab/long", &long)], &Value::Null, NOW);
    assert!(
        item(&out, "lab/long")["detail"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 200
    );
    let out = call(
        "message",
        &[msg(
            "lab/p",
            r#"{"state":"running","progress":250,"name":"\u0007"}"#,
        )],
        &Value::Null,
        NOW,
    );
    let p = item(&out, "lab/p");
    assert!(p.get("progress").is_none());
    assert_eq!(
        p["name"], "p",
        "a name with nothing printable falls back to the topic's"
    );
}

#[test]
fn bad_input_is_an_error_not_a_crash() {
    let out: Value = serde_json::from_str(&handle("not json")).unwrap();
    assert!(out["error"].is_string());
    let out = call("message", &["not json".to_string()], &Value::Null, NOW);
    assert_eq!(out["data"]["status"]["items"], json!([]));
}

#[test]
fn ids_stay_short_and_stable_however_long_the_topic() {
    let long = format!("lab/{}", "x".repeat(300));
    let wide = format!("{}/b", "\u{fc}".repeat(100));
    let grouped = json!({ "state": "ok", "group": "\u{1d11e}".repeat(100) }).to_string();
    let texts = [msg(&long, "ok"), msg(&wide, "ok"), msg("lab/g", &grouped)];
    let out = call("messages", &texts, &Value::Null, NOW);
    let s = &out["data"]["status"];
    let ids = s["items"].as_array().unwrap().iter().map(|i| &i["id"]);
    let groups = s["groups"].as_array().unwrap().iter().map(|g| &g["id"]);
    for id in ids.chain(groups) {
        let id = id.as_str().unwrap();
        assert!(!id.is_empty() && id.len() <= 200, "{} bytes", id.len());
    }
    // The same topic again is the same item, not a second one.
    let again = call("message", &[msg(&long, "failed")], &out["state"], LATER);
    assert_eq!(
        again["data"]["status"]["items"].as_array().unwrap().len(),
        3
    );
    // And the state is keyed by the short id, so it stays small.
    assert!(again["state"].to_string().len() < 4096);
}
