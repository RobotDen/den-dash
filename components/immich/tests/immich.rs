//! The Immich component through its rounds, against invented Immich answers.

use serde_json::{Value, json};

fn call(round: u64, settings: Value, state: Value, responses: Value) -> Value {
    let input = json!({ "op": "fetched", "round": round, "now": "2026-12-04T23:30:00Z",
                        "settings": settings, "state": state, "responses": responses });
    serde_json::from_str(&den_immich::handle(&input.to_string())).unwrap()
}

fn ok(path: &str, body: Value) -> Value {
    json!({ "setting": "address", "path": path, "status": 200, "body": body.to_string() })
}

fn asset(id: &str, kind: &str, extra: Value) -> Value {
    let mut a = json!({ "id": id, "type": kind, "fileCreatedAt": "2021-12-05T10:00:00.000Z",
                        "exifInfo": { "exifImageWidth": 4000, "exifImageHeight": 3000 } });
    if let (Value::Object(a), Value::Object(e)) = (&mut a, extra) {
        a.extend(e);
    }
    a
}

const ALBUMS: &str = r#"[
  { "id": "a1b2c3d4-0000-4000-8000-000000000001", "albumName": "Garden" },
  { "id": "a1b2c3d4-0000-4000-8000-000000000002", "albumName": "Summer" },
  { "id": "a1b2c3d4-0000-4000-8000-000000000003", "albumName": "Receipts" }
]"#;

#[test]
fn albums_and_on_this_day_become_photos_over_two_rounds() {
    let settings =
        json!({ "albums": "garden, Summer", "time_zone": "Europe/Berlin", "max_photos": 10 });
    // Round 1: the album list. It asks for the two named albums and for today's memories, in
    // Berlin (already 5 December there, at 23:30 UTC).
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok("/api/albums", serde_json::from_str(ALBUMS).unwrap())]),
    );
    let paths: Vec<&str> = r1["fetch"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "/api/albums/a1b2c3d4-0000-4000-8000-000000000001?withoutAssets=false",
            "/api/albums/a1b2c3d4-0000-4000-8000-000000000002?withoutAssets=false",
            "/api/memories?for=2026-12-05&type=on_this_day",
        ]
    );
    // Round 2: the albums' assets and the memories.
    let garden = json!({ "assets": [
        asset("p-1", "IMAGE", json!({ "exifInfo": { "exifImageWidth": 4000, "exifImageHeight": 3000, "description": "First  tomatoes" } })),
        asset("v-1", "VIDEO", json!({})),
        asset("p-2", "IMAGE", json!({ "isTrashed": true })),
        asset("p-3", "IMAGE", json!({ "exifInfo": { "exifImageWidth": 4000, "exifImageHeight": 3000, "orientation": "6" } })),
    ]});
    let summer =
        json!({ "assets": [asset("p-4", "IMAGE", json!({})), asset("p-1", "IMAGE", json!({}))] });
    // Immich 3.x's answer: a plain list of memories (MemoryResponseDto), each with its assets.
    let memories = json!([{
        "id": "f0e1d2c3-0000-4000-8000-000000000009", "type": "on_this_day", "data": { "year": 2021 },
        "memoryAt": "2021-12-05T00:00:00.000Z", "createdAt": "2026-12-05T00:00:00.000Z",
        "updatedAt": "2026-12-05T00:00:00.000Z", "ownerId": "f0e1d2c3-0000-4000-8000-000000000001",
        "isSaved": false, "assets": [asset("p-9", "IMAGE", json!({}))] }]);
    let r2 = call(
        2,
        settings,
        r1["state"].clone(),
        json!([
            ok(paths[0], garden),
            ok(paths[1], summer),
            ok(paths[2], memories),
        ]),
    );
    let photos = &r2["data"]["photos"];
    let ids: Vec<&str> = photos["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["p-9", "p-1", "p-3", "p-4"],
        "on this day first; no video, trashed or repeated photo"
    );
    assert_eq!(
        photos["albums"][0],
        json!({ "id": "on-this-day", "name": "On this day" })
    );
    let p1 = &photos["photos"][1];
    assert_eq!(p1["caption"], "First tomatoes");
    assert_eq!(
        (p1["width"].as_u64(), p1["height"].as_u64()),
        (Some(4000), Some(3000))
    );
    let p3 = &photos["photos"][2];
    assert_eq!(
        (p3["width"].as_u64(), p3["height"].as_u64()),
        (Some(3000), Some(4000)),
        "turned a quarter"
    );
    assert!(r2.get("fetch").is_none() && r2.get("error").is_none());
}

#[test]
fn an_older_immich_is_asked_for_its_memory_lane() {
    let settings = json!({});
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok("/api/albums/a-1?withoutAssets=false", json!({ "assets": [asset("p-1", "IMAGE", json!({}))] })),
            { "setting": "address", "path": "/api/memories?for=2026-12-04&type=on_this_day", "status": 404, "body": "" },
        ]),
    );
    assert_eq!(
        r2["fetch"][0]["path"],
        "/api/assets/memory-lane?day=4&month=12"
    );
    assert!(r2.get("data").is_none());
    let r3 = call(
        3,
        settings,
        r2["state"].clone(),
        json!([ok(
            "/api/assets/memory-lane?day=4&month=12",
            json!([{ "yearsAgo": 3, "assets": [asset("p-7", "IMAGE", json!({}))] }])
        ),]),
    );
    let ids: Vec<&str> = r3["data"]["photos"]["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["p-7", "p-1"]);
}

#[test]
fn refusals_and_junk_are_errors_that_name_no_address() {
    let r = call(
        1,
        json!({}),
        Value::Null,
        json!([{ "setting": "address", "path": "/api/albums", "status": 401, "body": "" }]),
    );
    assert_eq!(r["error"], "Immich refused the API key (listing albums)");
    let r = call(
        1,
        json!({}),
        Value::Null,
        json!([{ "setting": "address", "path": "/api/albums", "error": "could not connect" }]),
    );
    assert_eq!(r["error"], "Immich: listing albums: could not connect");
    let r = call(
        1,
        json!({}),
        Value::Null,
        json!([ok("/api/albums", json!("not a list"))]),
    );
    assert!(
        r["fetch"].as_array().unwrap().len() == 1,
        "no albums, just memories: {r}"
    );
    // Ids that couldn't be put in a path are left out.
    let r = call(
        1,
        json!({}),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "../../x", "albumName": "Bad" }])
        )]),
    );
    assert_eq!(r["fetch"].as_array().unwrap().len(), 1);
    assert!(den_immich::handle("not json").contains("error"));
}

#[test]
fn photos_are_capped() {
    let many: Vec<Value> = (0..1000)
        .map(|i| asset(&format!("p-{i}"), "IMAGE", json!({})))
        .collect();
    let settings = json!({ "max_photos": 100000 });
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "All" }])
        )]),
    );
    let r2 = call(
        2,
        settings,
        r1["state"].clone(),
        json!([
            ok(
                "/api/albums/a-1?withoutAssets=false",
                json!({ "assets": many })
            ),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([])),
        ]),
    );
    assert_eq!(
        r2["data"]["photos"]["photos"].as_array().unwrap().len(),
        den_immich::MAX_PHOTOS
    );
}

/// Round 1 and 2 of a poll with one album, the album's answer and the given memories answer.
fn round_two(memories: Value) -> (Value, Value) {
    let settings = json!({});
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let r2 = call(
        2,
        settings,
        r1["state"].clone(),
        json!([
            ok(
                "/api/albums/a-1?withoutAssets=false",
                json!({ "assets": [asset("p-1", "IMAGE", json!({}))] })
            ),
            memories,
        ]),
    );
    (r1, r2)
}

fn ids(r: &Value) -> Vec<String> {
    r["data"]["photos"]["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn an_immich_before_3_2_is_asked_again_with_a_date_and_time() {
    // An older Immich: `for` must be a date and time, so a plain date is a 400.
    let (_, r2) = round_two(json!({ "setting": "address",
        "path": "/api/memories?for=2026-12-04&type=on_this_day", "status": 400,
        "body": r#"{"message":["for must be a Date instance"],"error":"Bad Request","statusCode":400}"# }));
    assert_eq!(
        r2["fetch"][0]["path"],
        "/api/memories?for=2026-12-04T00%3A00%3A00.000Z&type=on_this_day"
    );
    assert!(
        r2.get("error").is_none() && r2.get("data").is_none(),
        "{r2}"
    );
    let r3 = call(
        3,
        json!({}),
        r2["state"].clone(),
        json!([ok(
            "/api/memories?for=2026-12-04T00%3A00%3A00.000Z&type=on_this_day",
            json!([{ "type": "on_this_day", "data": { "year": 2020 }, "assets": [asset("p-8", "IMAGE", json!({}))] }]),
        )]),
    );
    assert_eq!(ids(&r3), ["p-8", "p-1"]);
    assert!(
        r3.get("note").is_none() && r3.get("error").is_none(),
        "{r3}"
    );
}

#[test]
fn memories_that_cant_be_read_never_fail_the_albums() {
    // A 400 both ways, a key without the memory permission, an error, junk: the album's photo
    // still shows, there's no "on this day", and the answer says memories are unavailable.
    let p = "/api/memories?for=2026-12-04&type=on_this_day";
    let (_, r2) =
        round_two(json!({ "setting": "address", "path": p, "status": 400, "body": "{}" }));
    let r3 = call(
        3,
        json!({}),
        r2["state"].clone(),
        json!([{ "setting": "address",
        "path": "/api/memories?for=2026-12-04T00%3A00%3A00.000Z&type=on_this_day", "status": 400, "body": "{}" }]),
    );
    for r in [
        r3,
        round_two(json!({ "setting": "address", "path": p, "status": 403, "body": "{}" })).1,
        round_two(json!({ "setting": "address", "path": p, "status": 500, "body": "oops" })).1,
        round_two(
            json!({ "setting": "address", "path": p, "error": "it took too long to answer" }),
        )
        .1,
        round_two(ok(p, json!({ "not": "a list" }))).1,
    ] {
        assert!(r.get("error").is_none(), "{r}");
        assert_eq!(ids(&r), ["p-1"], "{r}");
        assert_eq!(r["note"], den_immich::MEMORIES_UNAVAILABLE, "{r}");
        assert!(
            r["data"]["photos"]["albums"]
                .as_array()
                .unwrap()
                .iter()
                .all(|a| a["id"] != "on-this-day")
        );
    }
    // An empty day is no note: there just are no memories today.
    let (_, r2) = round_two(ok(p, json!([])));
    assert!(r2.get("note").is_none(), "{r2}");
}
