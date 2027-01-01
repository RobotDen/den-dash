//! The Immich component through its rounds, against invented Immich answers.

use serde_json::{Value, json};

const NOW: &str = "2026-12-04T23:30:00Z";

fn call_at(now: &str, round: u64, settings: Value, state: Value, responses: Value) -> Value {
    let input = json!({ "op": "fetched", "round": round, "now": now,
                        "settings": settings, "state": state, "responses": responses });
    serde_json::from_str(&den_immich::handle(&input.to_string())).unwrap()
}

fn call(round: u64, settings: Value, state: Value, responses: Value) -> Value {
    call_at(NOW, round, settings, state, responses)
}

fn ok(path: &str, body: Value) -> Value {
    json!({ "setting": "address", "path": path, "status": 200, "body": body.to_string() })
}

fn status(path: &str, code: u16) -> Value {
    json!({ "setting": "address", "path": path, "status": code, "body": "{}" })
}

/// An asset as Immich's full answers have it (memories, and an older Immich's albums).
fn asset(id: &str, kind: &str, extra: Value) -> Value {
    let mut a = json!({ "id": id, "type": kind, "fileCreatedAt": "2021-12-05T10:00:00.000Z",
                        "exifInfo": { "exifImageWidth": 4000, "exifImageHeight": 3000 } });
    if let (Value::Object(a), Value::Object(e)) = (&mut a, extra) {
        a.extend(e);
    }
    a
}

/// One kind of entry in a month's columns.
#[derive(Clone, Copy)]
enum Kind {
    Picture,
    Video,
    Trashed,
    Archived,
}

/// A month of an album as Immich's compact timeline answers it (TimeBucketAssetResponseDto).
fn month(entries: &[(&str, Kind, f64)]) -> Value {
    let col = |f: &dyn Fn(&(&str, Kind, f64)) -> Value| -> Value {
        Value::Array(entries.iter().map(f).collect())
    };
    json!({
        "id": col(&|e| json!(e.0)),
        "isImage": col(&|e| json!(!matches!(e.1, Kind::Video))),
        "isTrashed": col(&|e| json!(matches!(e.1, Kind::Trashed))),
        "visibility": col(&|e| json!(if matches!(e.1, Kind::Archived) { "archive" } else { "timeline" })),
        "ratio": col(&|e| json!(e.2)),
        "fileCreatedAt": col(&|_| json!("2026-08-02T09:05:00.000Z")),
        "isFavorite": col(&|_| json!(false)),
        "ownerId": col(&|_| json!("f0e1d2c3-0000-4000-8000-000000000001")),
        "thumbhash": col(&|_| Value::Null),
        "duration": col(&|_| Value::Null),
        "livePhotoVideoId": col(&|_| Value::Null),
        "localOffsetHours": col(&|_| json!(1)),
        "projectionType": col(&|_| Value::Null),
        "createdAt": col(&|_| json!("2026-08-02T09:05:00.000Z")),
    })
}

fn buckets(album: &str) -> String {
    format!("/api/timeline/buckets?albumId={album}&visibility=timeline")
}

fn bucket(album: &str, t: &str) -> String {
    format!(
        "/api/timeline/bucket?albumId={album}&timeBucket={t}&visibility=timeline&withCoordinates=true"
    )
}

fn paths(r: &Value) -> Vec<String> {
    r["fetch"]
        .as_array()
        .unwrap_or_else(|| panic!("asks for more: {r}"))
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

fn ids(r: &Value) -> Vec<String> {
    r["data"]["photos"]["photos"]
        .as_array()
        .unwrap_or_else(|| panic!("photos: {r}"))
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect()
}

const GARDEN: &str = "a1b2c3d4-0000-4000-8000-000000000001";
const SUMMER: &str = "a1b2c3d4-0000-4000-8000-000000000002";
const ALBUMS: &str = r#"[
  { "id": "a1b2c3d4-0000-4000-8000-000000000001", "albumName": "Garden" },
  { "id": "a1b2c3d4-0000-4000-8000-000000000002", "albumName": "Summer" },
  { "id": "a1b2c3d4-0000-4000-8000-000000000003", "albumName": "Receipts" }
]"#;
const MEMORIES: &str = "/api/memories?for=2026-12-05&type=on_this_day";

#[test]
fn albums_are_read_by_the_month_with_on_this_day_first() {
    let settings =
        json!({ "albums": "garden, Summer", "time_zone": "Europe/Berlin", "max_photos": 10 });
    // Round 1: the album list. It asks for the two named albums' months and for today's memories,
    // in Berlin (already 5 December there, at 23:30 UTC). Immich 3 lists no assets with an album.
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok("/api/albums", serde_json::from_str(ALBUMS).unwrap())]),
    );
    assert_eq!(
        paths(&r1),
        [buckets(GARDEN), buckets(SUMMER), MEMORIES.to_string()]
    );

    // Round 2: each album's months, and the memories (Immich 3: a list, each with its assets).
    let memories = json!([{
        "id": "f0e1d2c3-0000-4000-8000-000000000009", "type": "on_this_day", "data": { "year": 2021 },
        "memoryAt": "2021-12-05T00:00:00.000Z", "createdAt": "2026-12-05T00:00:00.000Z",
        "updatedAt": "2026-12-05T00:00:00.000Z", "ownerId": "f0e1d2c3-0000-4000-8000-000000000001",
        "isSaved": false, "assets": [asset("p-9", "IMAGE", json!({ "exifInfo": { "description": "Snow  day" } }))] }]);
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(
                &buckets(GARDEN),
                json!([{ "timeBucket": "2026-08-01", "count": 4 }])
            ),
            ok(
                &buckets(SUMMER),
                json!([{ "timeBucket": "2025-07-01", "count": 2 }])
            ),
            ok(MEMORIES, memories),
        ]),
    );
    let mut asked = paths(&r2);
    asked.sort();
    let mut want = [bucket(SUMMER, "2025-07-01"), bucket(GARDEN, "2026-08-01")];
    want.sort();
    assert_eq!(asked, want);

    // Round 3: the months. Pictures only: no video, nothing trashed or archived, no repeat.
    let r3 = call(
        3,
        settings,
        r2["state"].clone(),
        json!([
            ok(
                &bucket(GARDEN, "2026-08-01"),
                month(&[
                    ("p-1", Kind::Picture, 4.0 / 3.0),
                    ("v-1", Kind::Video, 1.0),
                    ("p-2", Kind::Trashed, 1.0),
                    ("p-3", Kind::Archived, 1.0),
                ])
            ),
            ok(
                &bucket(SUMMER, "2025-07-01"),
                month(&[
                    ("p-4", Kind::Picture, 0.75),
                    ("p-1", Kind::Picture, 4.0 / 3.0),
                ])
            ),
        ]),
    );
    let got = ids(&r3);
    assert_eq!(got[0], "p-9", "on this day first: {got:?}");
    let mut rest = got[1..].to_vec();
    rest.sort();
    assert_eq!(rest, ["p-1", "p-4"]);
    let photos = r3["data"]["photos"]["photos"].as_array().unwrap();
    assert_eq!(photos[0]["caption"], "Snow day");
    let p4 = photos.iter().find(|p| p["id"] == "p-4").unwrap();
    assert_eq!(
        p4["caption"], "Summer · 2 August 2026",
        "the album and the day stand in for a caption"
    );
    let shape = |id: &str| {
        let p = photos.iter().find(|p| p["id"] == id).unwrap();
        (
            p["width"].as_u64(),
            p["height"].as_u64(),
            p["album"].as_str(),
        )
    };
    assert_eq!(
        shape("p-4"),
        (Some(1000), Some(1333), Some(SUMMER)),
        "the shape from the ratio"
    );
    assert_eq!(
        r3["data"]["photos"]["albums"][0],
        json!({ "id": "on-this-day", "name": "On this day" })
    );
    assert!(r3.get("fetch").is_none() && r3.get("error").is_none() && r3.get("note").is_none());
}

#[test]
fn a_refresh_costs_the_same_however_large_the_library() {
    // One album of 72,000 photos over 20 years: 240 months of 300. A poll still reads six months,
    // each once; a month too large to read is never picked; the picks change from poll to poll.
    let months: Vec<Value> = (0..240)
        .map(|m| json!({ "timeBucket": format!("{}-{:02}-01", 2006 + m / 12, m % 12 + 1), "count": 300 }))
        .chain([json!({ "timeBucket": "2026-01-01", "count": 50_000 })])
        .collect();
    let picks = |now: &str| {
        let r1 = call_at(
            now,
            1,
            json!({ "albums": "Everything" }),
            Value::Null,
            json!([ok(
                "/api/albums",
                json!([{ "id": "a-1", "albumName": "Everything" }])
            )]),
        );
        assert_eq!(paths(&r1).len(), 2, "the months and the memories");
        let r2 = call_at(
            now,
            2,
            json!({}),
            r1["state"].clone(),
            json!([
                ok(&buckets("a-1"), json!(months)),
                ok("/api/memories?for=2026-12-04&type=on_this_day", json!([])),
            ]),
        );
        let p = paths(&r2);
        assert_eq!(p.len(), den_immich::MAX_MONTHS, "{p:?}");
        let distinct: std::collections::HashSet<_> = p.iter().collect();
        assert_eq!(distinct.len(), p.len());
        assert!(
            !p.iter().any(|x| x.contains("2026-01-01")),
            "too large to read: {p:?}"
        );
        p
    };
    assert_ne!(picks("2026-12-04T08:00:00Z"), picks("2026-12-04T08:15:00Z"));
    assert_eq!(
        picks("2026-12-04T08:00:00Z"),
        picks("2026-12-04T08:00:00Z"),
        "repeatable"
    );
}

#[test]
fn photos_are_shared_across_the_months_and_capped() {
    let settings = json!({ "max_photos": 100000, "albums": "All" });
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "All" }])
        )]),
    );
    let months: Vec<Value> = (1..=6)
        .map(|m| json!({ "timeBucket": format!("2025-{m:02}-01"), "count": 1000 }))
        .collect();
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(&buckets("a-1"), json!(months)),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([])),
        ]),
    );
    let answers: Vec<Value> = paths(&r2)
        .iter()
        .enumerate()
        .map(|(m, p)| {
            let names: Vec<String> = (0..1000).map(|i| format!("p-{m}-{i}")).collect();
            let entries: Vec<(&str, Kind, f64)> = names
                .iter()
                .map(|n| (n.as_str(), Kind::Picture, 1.5))
                .collect();
            ok(p, month(&entries))
        })
        .collect();
    let r3 = call(3, settings, r2["state"].clone(), json!(answers));
    let got = ids(&r3);
    assert_eq!(got.len(), den_immich::MAX_PHOTOS);
    // Every month gives its share.
    for m in 0..6 {
        let n = got
            .iter()
            .filter(|id| id.starts_with(&format!("p-{m}-")))
            .count();
        assert!((80..=90).contains(&n), "month {m}: {n}");
    }
}

#[test]
fn a_month_that_cant_be_read_is_left_out() {
    let r1 = call(
        1,
        json!({ "albums": "Family" }),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let r2 = call(
        2,
        json!({}),
        r1["state"].clone(),
        json!([
            ok(
                &buckets("a-1"),
                json!([
            { "timeBucket": "2025-01-01", "count": 1 }, { "timeBucket": "2025-02-01", "count": 1 }])
            ),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([])),
        ]),
    );
    let p = paths(&r2);
    let r3 = call(
        3,
        json!({}),
        r2["state"].clone(),
        json!([
            status(&p[0], 500),
            ok(&p[1], month(&[("p-1", Kind::Picture, 1.0)])),
        ]),
    );
    assert!(r3.get("error").is_none(), "{r3}");
    assert_eq!(ids(&r3), ["p-1"]);
}

#[test]
fn an_immich_before_the_compact_timeline_reads_its_albums_assets() {
    let r1 = call(
        1,
        json!({ "albums": "Family" }),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    // No compact timeline here (before 1.133): the months list is refused.
    let r2 = call(
        2,
        json!({}),
        r1["state"].clone(),
        json!([
            status(&buckets("a-1"), 400),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([])),
        ]),
    );
    assert_eq!(paths(&r2), ["/api/albums/a-1?withoutAssets=false"]);
    let r3 = call(
        3,
        json!({}),
        r2["state"].clone(),
        json!([ok(
            "/api/albums/a-1?withoutAssets=false",
            json!({ "assets": [
            asset("p-1", "IMAGE", json!({ "exifInfo": { "exifImageWidth": 4000, "exifImageHeight": 3000, "orientation": "6", "description": "First  tomatoes" } })),
            asset("v-1", "VIDEO", json!({})),
        ] }),
        )]),
    );
    assert_eq!(ids(&r3), ["p-1"]);
    let p = &r3["data"]["photos"]["photos"][0];
    assert_eq!(p["caption"], "First tomatoes");
    assert_eq!(
        (p["width"].as_u64(), p["height"].as_u64()),
        (Some(3000), Some(4000)),
        "turned a quarter"
    );
}

/// Rounds 1 to 3 of a poll with one album of one month holding p-1: the memories answer of round
/// 2, and the answers to what round 2 asked besides the month.
fn poll(memories: Value, then: impl Fn(&str) -> Option<Value>) -> (Value, Value) {
    let r1 = call(
        1,
        json!({ "albums": "Family" }),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let r2 = call(
        2,
        json!({}),
        r1["state"].clone(),
        json!([
            ok(
                &buckets("a-1"),
                json!([{ "timeBucket": "2025-01-01", "count": 1 }])
            ),
            memories,
        ]),
    );
    let answers: Vec<Value> = paths(&r2)
        .iter()
        .map(|p| {
            if p.starts_with("/api/timeline/bucket?") {
                ok(p, month(&[("p-1", Kind::Picture, 1.0)]))
            } else {
                then(p).unwrap_or_else(|| panic!("unexpected {p}"))
            }
        })
        .collect();
    let r3 = call(3, json!({}), r2["state"].clone(), json!(answers));
    (r2, r3)
}

#[test]
fn an_older_immich_is_asked_for_its_memory_lane() {
    let (r2, r3) = poll(
        status("/api/memories?for=2026-12-04&type=on_this_day", 404),
        |p| {
            (p == "/api/assets/memory-lane?day=4&month=12").then(|| {
                ok(
                    p,
                    json!([{ "yearsAgo": 3, "assets": [asset("p-7", "IMAGE", json!({}))] }]),
                )
            })
        },
    );
    assert!(paths(&r2).contains(&"/api/assets/memory-lane?day=4&month=12".to_string()));
    assert_eq!(ids(&r3), ["p-7", "p-1"]);
}

#[test]
fn an_immich_before_3_2_is_asked_again_with_a_date_and_time() {
    let again = "/api/memories?for=2026-12-04T00%3A00%3A00.000Z&type=on_this_day";
    let (r2, r3) = poll(
        json!({ "setting": "address", "path": "/api/memories?for=2026-12-04&type=on_this_day",
            "status": 400, "body": r#"{"message":["for must be a Date instance"],"statusCode":400}"# }),
        |p| {
            (p == again).then(|| {
                ok(
                    p,
                    json!([{ "type": "on_this_day", "data": { "year": 2020 },
            "assets": [asset("p-8", "IMAGE", json!({}))] }]),
                )
            })
        },
    );
    assert!(paths(&r2).contains(&again.to_string()));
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
    let again = |q: &str| Some(status(q, 400));
    let none = |_: &str| None;
    for r in [
        poll(status(p, 400), again).1,
        poll(status(p, 403), none).1,
        poll(
            json!({ "setting": "address", "path": p, "status": 500, "body": "oops" }),
            none,
        )
        .1,
        poll(
            json!({ "setting": "address", "path": p, "error": "it took too long to answer" }),
            none,
        )
        .1,
        poll(ok(p, json!({ "not": "a list" })), none).1,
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
    assert!(poll(ok(p, json!([])), none).1.get("note").is_none());
}

#[test]
fn refusals_and_junk_are_errors_that_name_no_address() {
    let r = call(
        1,
        json!({}),
        Value::Null,
        json!([status("/api/albums", 401)]),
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
        json!({ "albums": "Family" }),
        Value::Null,
        json!([ok("/api/albums", json!("not a list"))]),
    );
    assert_eq!(paths(&r).len(), 1, "no such album, just memories: {r}");
    // Ids that couldn't be put in a path are left out.
    let r = call(
        1,
        json!({ "albums": "Bad" }),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "../../x", "albumName": "Bad" }])
        )]),
    );
    assert_eq!(paths(&r).len(), 1);
    // A refused key on an album's months is the binding's error too.
    let r1 = call(
        1,
        json!({ "albums": "Family" }),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let r2 = call(
        2,
        json!({}),
        r1["state"].clone(),
        json!([
            status(&buckets("a-1"), 403),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([]))
        ]),
    );
    assert_eq!(
        r2["error"],
        "Immich refused the API key (listing an album's months)"
    );
    assert!(den_immich::handle("not json").contains("error"));
}

/// Round 2 of a poll with no album named: the months answer for the given source and no memories.
fn favourites_round_two(settings: Value, months: Value) -> (Value, Value) {
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    let p = paths(&r1);
    let r2 = call(
        2,
        settings,
        r1["state"].clone(),
        json!([
            ok(&p[0], months),
            ok("/api/memories?for=2026-12-04&type=on_this_day", json!([]))
        ]),
    );
    (r1, r2)
}

#[test]
fn with_no_album_named_the_favourites_show_and_the_whole_library_only_when_chosen() {
    // No album named: the library's favourites, even though the account has an album.
    let r1 = call(
        1,
        json!({}),
        Value::Null,
        json!([ok(
            "/api/albums",
            json!([{ "id": "a-1", "albumName": "Family" }])
        )]),
    );
    assert_eq!(
        paths(&r1),
        [
            "/api/timeline/buckets?isFavorite=true&visibility=timeline",
            "/api/memories?for=2026-12-04&type=on_this_day",
        ]
    );
    // The whole library only when the binding chooses it.
    let all = call(
        1,
        json!({ "without_albums": "whole library" }),
        Value::Null,
        json!([ok("/api/albums", json!([]))]),
    );
    assert_eq!(paths(&all)[0], "/api/timeline/buckets?visibility=timeline");

    // The favourites, by the month, captioned with where they're from and the day.
    let (_, r2) = favourites_round_two(
        json!({}),
        json!([{ "timeBucket": "2026-08-01", "count": 1 }]),
    );
    let p = paths(&r2);
    assert_eq!(
        p,
        [
            "/api/timeline/bucket?isFavorite=true&timeBucket=2026-08-01&visibility=timeline&withCoordinates=true"
        ]
    );
    let r3 = call(
        3,
        json!({}),
        r2["state"].clone(),
        json!([ok(&p[0], month(&[("p-1", Kind::Picture, 1.0)]))]),
    );
    assert_eq!(ids(&r3), ["p-1"]);
    let photo = &r3["data"]["photos"]["photos"][0];
    assert_eq!(photo["album"], "favourites");
    assert_eq!(photo["caption"], "Favourites · 2 August 2026");
    assert_eq!(
        r3["data"]["photos"]["albums"],
        json!([{ "id": "favourites", "name": "Favourites" }])
    );
    assert!(r3.get("note").is_none(), "{r3}");
}

#[test]
fn an_album_photo_is_captioned_with_its_album_and_day() {
    // The day in the household's zone: 23:30 UTC on 1 August is 2 August in Berlin.
    let settings = json!({ "albums": "Family", "time_zone": "Europe/Berlin" });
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
            ok(
                &buckets("a-1"),
                json!([{ "timeBucket": "2026-08-01", "count": 1 }])
            ),
            ok("/api/memories?for=2026-12-05&type=on_this_day", json!([])),
        ]),
    );
    let p = paths(&r2);
    let mut m = month(&[("p-1", Kind::Picture, 1.0)]);
    m["fileCreatedAt"] = json!(["2026-08-01T23:30:00.000Z"]);
    let r3 = call(3, settings, r2["state"].clone(), json!([ok(&p[0], m)]));
    assert_eq!(
        r3["data"]["photos"]["photos"][0]["caption"],
        "Family · 2 August 2026"
    );
}

#[test]
fn no_album_and_no_favourites_is_a_calm_empty_show_with_a_note() {
    for months in [
        json!([]),
        json!([{ "timeBucket": "2026-08-01", "count": 0 }]),
    ] {
        let (_, r2) = favourites_round_two(json!({}), months);
        assert!(
            r2.get("fetch").is_none() && r2.get("error").is_none(),
            "{r2}"
        );
        assert!(ids(&r2).is_empty());
        assert_eq!(r2["note"], den_immich::NO_FAVOURITES, "{r2}");
    }
    // Chosen, the whole library has no favourites to miss.
    let (_, r2) = favourites_round_two(json!({ "without_albums": "whole library" }), json!([]));
    assert!(r2.get("note").is_none(), "{r2}");
}

#[test]
fn an_immich_before_the_compact_timeline_with_no_album_named_shows_its_albums() {
    // Before 1.133 the timeline can't be asked for favourites (or this way at all): its albums
    // show instead, read as before, and nothing claims there are no favourites.
    for settings in [json!({}), json!({ "without_albums": "whole library" })] {
        let r1 = call(
            1,
            settings.clone(),
            Value::Null,
            json!([ok(
                "/api/albums",
                json!([
                    { "id": "a-2", "albumName": "Garden" }, { "id": "a-1", "albumName": "Family" },
                ])
            )]),
        );
        let months = paths(&r1)[0].clone();
        let r2 = call(
            2,
            settings.clone(),
            r1["state"].clone(),
            json!([
                status(&months, 400),
                status("/api/memories?for=2026-12-04&type=on_this_day", 404),
            ]),
        );
        let mut asked = paths(&r2);
        asked.sort();
        assert_eq!(
            asked,
            [
                "/api/albums/a-1?withoutAssets=false",
                "/api/albums/a-2?withoutAssets=false",
                "/api/assets/memory-lane?day=4&month=12",
            ]
        );
        assert!(r2.get("note").is_none(), "{r2}");
        let r3 = call(
            3,
            settings,
            r2["state"].clone(),
            json!([
                ok(
                    "/api/albums/a-1?withoutAssets=false",
                    json!({ "assets": [asset("p-1", "IMAGE", json!({}))] })
                ),
                ok(
                    "/api/albums/a-2?withoutAssets=false",
                    json!({ "assets": [asset("p-2", "IMAGE", json!({}))] })
                ),
                ok("/api/assets/memory-lane?day=4&month=12", json!([])),
            ]),
        );
        let mut got = ids(&r3);
        got.sort();
        assert_eq!(got, ["p-1", "p-2"]);
        assert!(r3.get("note").is_none(), "{r3}");
        assert_eq!(
            r3["data"]["photos"]["albums"],
            json!([
                { "id": "a-1", "name": "Family" }, { "id": "a-2", "name": "Garden" },
            ])
        );
    }
}

/// One month of the whole library: a phone screenshot (tall, no place), a camera photo at 9:16
/// with no place, a landscape screenshot (wide, no place) and a tall photo with a place.
fn a_month_with_screenshots(settings: Value) -> Vec<String> {
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok("/api/albums", json!([]))]),
    );
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(
                "/api/timeline/buckets?visibility=timeline",
                json!([{ "timeBucket": "2026-08-01", "count": 5 }])
            ),
            ok(MEMORIES, json!([])),
        ]),
    );
    let p = paths(&r2);
    assert_eq!(
        p,
        ["/api/timeline/bucket?timeBucket=2026-08-01&visibility=timeline&withCoordinates=true"],
        "the place comes with the month: no request per photo"
    );
    let mut m = month(&[
        ("shot-tall", Kind::Picture, 1179.0 / 2556.0),
        ("camera-916", Kind::Picture, 0.5625),
        ("shot-wide", Kind::Picture, 2400.0 / 1080.0),
        ("camera-34", Kind::Picture, 0.75),
        ("pano-placed", Kind::Picture, 0.4),
    ]);
    m["latitude"] = json!([null, null, null, null, 48.1]);
    m["longitude"] = json!([null, null, null, null, 11.5]);
    m["city"] = json!([null, null, null, null, "Invented Town"]);
    m["country"] = json!([null, null, null, null, null]);
    let r3 = call(3, settings, r2["state"].clone(), json!([ok(&p[0], m)]));
    let mut got = ids(&r3);
    got.sort();
    got
}

#[test]
fn screenshots_are_left_out_of_the_whole_library_unless_the_setting_says_no() {
    // On by default, and for a binding made before the setting.
    for settings in [
        json!({ "without_albums": "whole library" }),
        json!({ "without_albums": "whole library", "leave_out_screenshots": "yes" }),
    ] {
        assert_eq!(
            a_month_with_screenshots(settings),
            ["camera-34", "camera-916", "pano-placed"]
        );
    }
    // Turned off: every picture shows, screenshots too.
    assert_eq!(
        a_month_with_screenshots(
            json!({ "without_albums": "whole library", "leave_out_screenshots": "no" })
        ),
        [
            "camera-34",
            "camera-916",
            "pano-placed",
            "shot-tall",
            "shot-wide"
        ]
    );
}

#[test]
fn a_month_from_an_immich_without_place_columns_still_leaves_out_screen_shapes() {
    // No latitude, longitude, city or country columns at all: no place is known.
    let settings = json!({ "albums": "Garden" });
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            serde_json::from_str::<Value>(ALBUMS).unwrap()
        )]),
    );
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(
                &buckets(GARDEN),
                json!([{ "timeBucket": "2026-08-01", "count": 2 }])
            ),
            ok(MEMORIES, json!([])),
        ]),
    );
    let p = paths(&r2);
    let m = month(&[
        ("shot", Kind::Picture, 0.46),
        ("photo", Kind::Picture, 0.75),
    ]);
    let r3 = call(3, settings, r2["state"].clone(), json!([ok(&p[0], m)]));
    assert_eq!(ids(&r3), ["photo"]);
}

#[test]
fn on_this_day_leaves_out_screenshots_by_name_type_or_shape() {
    let camera = |id: &str| {
        asset(
            id,
            "IMAGE",
            json!({ "originalFileName": "IMG_0001.HEIC", "originalMimeType": "image/heic",
                    "exifInfo": { "exifImageWidth": 4032, "exifImageHeight": 3024, "make": "Invented Camera Co" } }),
        )
    };
    let memories = json!([{ "type": "on_this_day", "assets": [
        camera("camera"),
        // A camera photo with no EXIF make at all, 4:3: kept.
        asset("no-make", "IMAGE", json!({ "originalFileName": "scan.jpg", "originalMimeType": "image/jpeg" })),
        asset("named", "IMAGE", json!({ "originalFileName": "Screenshot_20211205-101500.jpg",
                                         "originalMimeType": "image/jpeg" })),
        asset("png", "IMAGE", json!({ "originalFileName": "IMG_0002.PNG", "originalMimeType": "image/png",
                                       "exifInfo": { "exifImageWidth": 1170, "exifImageHeight": 2532 } })),
        asset("shaped", "IMAGE", json!({ "originalFileName": "IMG_0003.JPG", "originalMimeType": "image/jpeg",
                                          "exifInfo": { "exifImageWidth": 1080, "exifImageHeight": 2400 } })),
    ]}]);
    for (setting, want) in [
        (json!(null), vec!["camera", "no-make"]),
        (
            json!("no"),
            vec!["camera", "named", "no-make", "png", "shaped"],
        ),
    ] {
        let settings = json!({ "albums": "Garden", "leave_out_screenshots": setting });
        let r1 = call(
            1,
            settings.clone(),
            Value::Null,
            json!([ok(
                "/api/albums",
                serde_json::from_str::<Value>(ALBUMS).unwrap()
            )]),
        );
        let r2 = call(
            2,
            settings.clone(),
            r1["state"].clone(),
            json!([
                ok(&buckets(GARDEN), json!([])),
                ok(MEMORIES, memories.clone()),
            ]),
        );
        let mut got = ids(&r2);
        got.sort();
        assert_eq!(got, want, "setting {setting}");
    }
}

#[test]
fn the_line_sits_just_past_9_by_16_so_18_by_9_screenshots_go_and_camera_photos_stay() {
    let settings = json!({ "albums": "Garden" });
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok(
            "/api/albums",
            serde_json::from_str::<Value>(ALBUMS).unwrap()
        )]),
    );
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(
                &buckets(GARDEN),
                json!([{ "timeBucket": "2026-08-01", "count": 8 }])
            ),
            ok(MEMORIES, json!([])),
        ]),
    );
    let p = paths(&r2);
    // As Immich gives them: width / height, rounded to three places.
    let m = month(&[
        ("shot-18-9", Kind::Picture, 0.5),
        ("shot-9-19-5", Kind::Picture, 0.462),
        ("shot-9-17", Kind::Picture, 0.529),
        ("shot-18-9-side", Kind::Picture, 2.0),
        ("camera-9-16-up", Kind::Picture, 0.563),
        ("camera-9-16-down", Kind::Picture, 0.562),
        ("camera-16-9", Kind::Picture, 1.778),
        ("camera-3-4", Kind::Picture, 0.75),
    ]);
    let r3 = call(3, settings, r2["state"].clone(), json!([ok(&p[0], m)]));
    let mut got = ids(&r3);
    got.sort();
    assert_eq!(
        got,
        [
            "camera-16-9",
            "camera-3-4",
            "camera-9-16-down",
            "camera-9-16-up"
        ]
    );
}

/// A month whose entries are pictures or clips: (id, None for a picture or Some(duration), ratio).
fn month_with_clips(entries: &[(&str, Option<&str>, f64)]) -> Value {
    let base: Vec<(&str, Kind, f64)> = entries
        .iter()
        .map(|e| {
            (
                e.0,
                if e.1.is_some() {
                    Kind::Video
                } else {
                    Kind::Picture
                },
                e.2,
            )
        })
        .collect();
    let mut m = month(&base);
    m["duration"] = Value::Array(entries.iter().map(|e| json!(e.1)).collect());
    // A clip shot somewhere: a screen-shaped one with a place isn't taken for a screen recording.
    m["city"] = Value::Array(entries.iter().map(|_| json!("Sample Town")).collect());
    m
}

/// Rounds 1 to 3 for one album with one month, as `albums_are_read_by_the_month...` does them.
fn to_round_three(settings: &Value, month: Value) -> Value {
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok("/api/albums", serde_json::from_str(ALBUMS).unwrap())]),
    );
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([
            ok(
                &buckets(GARDEN),
                json!([{ "timeBucket": "2026-08-01", "count": 9 }])
            ),
            ok(MEMORIES, json!([])),
        ]),
    );
    call(
        3,
        settings.clone(),
        r2["state"].clone(),
        json!([ok(&bucket(GARDEN, "2026-08-01"), month)]),
    )
}

/// A clip as `/api/assets/{id}` answers: a video of this size and length.
fn clip_asset(id: &str, w: u64, h: u64, duration: &str, extra: Value) -> Value {
    asset(
        id,
        "VIDEO",
        json!({ "duration": duration, "originalFileName": "VID_0001.mp4",
                "exifInfo": { "exifImageWidth": w, "exifImageHeight": h, "make": "Sample" } })
        .as_object()
        .unwrap()
        .clone()
        .into_iter()
        .chain(extra.as_object().cloned().unwrap_or_default())
        .collect::<serde_json::Map<_, _>>()
        .into(),
    )
}

#[test]
fn clips_come_with_their_length_after_their_size_is_checked() {
    let settings = json!({ "albums": "garden", "max_photos": 20 });
    let r3 = to_round_three(
        &settings,
        month_with_clips(&[
            ("p-1", None, 1.5),
            ("c-1", Some("0:00:12.400000"), 16.0 / 9.0),
            ("c-2", Some("0:00:20.000000"), 16.0 / 9.0),
            ("c-3", Some("0:03:00.500000"), 16.0 / 9.0),
            ("c-4", Some("0:00:00.000000"), 16.0 / 9.0),
            ("c-5", Some("not a length"), 16.0 / 9.0),
            ("c-6", None, 1.0),
        ]),
    );
    // The timeline doesn't say how big a clip is: round 4 asks for the ones of a length to show
    // (at most three minutes; none of no length or an unreadable one).
    let mut asked = paths(&r3);
    asked.sort();
    assert_eq!(asked, ["/api/assets/c-1", "/api/assets/c-2"]);
    let r4 = call(
        4,
        settings,
        r3["state"].clone(),
        json!([
            ok(
                "/api/assets/c-1",
                clip_asset("c-1", 1920, 1080, "0:00:12.400000", json!({}))
            ),
            // Larger than 1080p: left out.
            ok(
                "/api/assets/c-2",
                clip_asset("c-2", 3840, 2160, "0:00:20.000000", json!({}))
            ),
        ]),
    );
    let mut got = ids(&r4);
    got.sort();
    assert_eq!(got, ["c-1", "c-6", "p-1"]);
    let photos = r4["data"]["photos"]["photos"].as_array().unwrap();
    let c1 = photos.iter().find(|p| p["id"] == "c-1").unwrap();
    assert_eq!(c1["clip"], json!({ "seconds": 13 }));
    assert_eq!(
        (c1["width"].as_u64(), c1["height"].as_u64()),
        (Some(1920), Some(1080))
    );
    assert!(photos.iter().all(|p| p.get("_unchecked").is_none()), "{r4}");
    assert!(
        photos
            .iter()
            .find(|p| p["id"] == "p-1")
            .unwrap()
            .get("clip")
            .is_none()
    );
}

#[test]
fn a_clip_that_cant_be_checked_or_is_a_screen_recording_is_left_out() {
    let settings = json!({ "albums": "garden" });
    let r3 = to_round_three(
        &settings,
        month_with_clips(&[
            ("c-1", Some("0:00:05.000000"), 1.0),
            ("c-2", Some("0:00:05.000000"), 1.0),
            ("c-3", Some("0:00:05.000000"), 1.0),
        ]),
    );
    let r4 = call(
        4,
        settings.clone(),
        r3["state"].clone(),
        json!([
            status("/api/assets/c-1", 404),
            ok(
                "/api/assets/c-2",
                clip_asset(
                    "c-2",
                    886,
                    1920,
                    "0:00:05.000000",
                    json!({ "originalFileName": "Screen Recording 2026-08-02.mov" })
                )
            ),
            ok(
                "/api/assets/c-3",
                clip_asset("c-3", 1080, 1920, "0:00:05.000000", json!({}))
            ),
        ]),
    );
    assert_eq!(ids(&r4), ["c-3"], "a portrait 1080p clip stays");
    // With screenshots shown, a screen recording is shown too.
    let shown = json!({ "albums": "garden", "leave_out_screenshots": "no" });
    let r3 = to_round_three(
        &shown,
        month_with_clips(&[("c-2", Some("0:00:05.000000"), 1.0)]),
    );
    let r4 = call(
        4,
        shown,
        r3["state"].clone(),
        json!([ok(
            "/api/assets/c-2",
            clip_asset(
                "c-2",
                886,
                1920,
                "0:00:05.000000",
                json!({ "originalFileName": "Screen Recording 2026-08-02.mov" })
            )
        )]),
    );
    assert_eq!(ids(&r4), ["c-2"]);
}

#[test]
fn at_most_eight_clips_are_checked_in_a_poll() {
    let settings = json!({ "albums": "garden", "max_photos": 50 });
    let entries: Vec<(String, Option<&str>, f64)> = (0..12)
        .map(|i| (format!("c-{i}"), Some("0:00:05.000000"), 1.0))
        .collect();
    let refs: Vec<(&str, Option<&str>, f64)> =
        entries.iter().map(|e| (e.0.as_str(), e.1, e.2)).collect();
    let r3 = to_round_three(&settings, month_with_clips(&refs));
    assert_eq!(paths(&r3).len(), 8);
    // Nothing answered: none of them shows this poll.
    let r4 = call(4, settings, r3["state"].clone(), json!([]));
    assert!(ids(&r4).is_empty(), "{r4}");
}

#[test]
fn a_memorys_clip_is_checked_from_its_own_details() {
    let settings = json!({ "albums": "garden", "time_zone": "Europe/Berlin" });
    let r1 = call(
        1,
        settings.clone(),
        Value::Null,
        json!([ok("/api/albums", serde_json::from_str(ALBUMS).unwrap())]),
    );
    let memories = json!([{ "type": "on_this_day", "data": { "year": 2021 }, "assets": [
        clip_asset("m-1", 1280, 720, "0:00:09.000000", json!({})),
        clip_asset("m-2", 1280, 720, "0:04:00.000000", json!({})),
        clip_asset("m-3", 0, 0, "0:00:09.000000", json!({})),
        asset("m-4", "IMAGE", json!({})),
    ] }]);
    let r2 = call(
        2,
        settings.clone(),
        r1["state"].clone(),
        json!([ok(&buckets(GARDEN), json!([])), ok(MEMORIES, memories),]),
    );
    // No month to read: the answer comes now, with no round 4 for the memory's clip.
    let got = ids(&r2);
    assert_eq!(
        got,
        ["m-1", "m-4"],
        "too long and of unknown size are left out: {r2}"
    );
    let photos = r2["data"]["photos"]["photos"].as_array().unwrap();
    assert_eq!(photos[0]["clip"], json!({ "seconds": 9 }));
}

#[test]
fn a_clips_length_reads_as_immich_writes_it() {
    use den_immich::clip_seconds;
    assert_eq!(clip_seconds("0:00:12.400000"), Some(13));
    assert_eq!(clip_seconds("0:03:00.000000"), Some(180));
    assert_eq!(clip_seconds("1:00:00.0"), Some(3600));
    assert_eq!(clip_seconds("0:00:00.000000"), Some(0));
    for bad in [
        "",
        "12",
        "0:61:00",
        "0:00:60.5",
        "0:00:-1",
        "a:b:c",
        "0:00:12:00",
        "0:00:NaN",
    ] {
        assert_eq!(clip_seconds(bad), None, "{bad}");
    }
    assert!(den_immich::clip_size_ok(1920, 1080) && den_immich::clip_size_ok(1080, 1920));
    assert!(!den_immich::clip_size_ok(1920, 1081) && !den_immich::clip_size_ok(0, 1080));
}

#[test]
fn an_immich_3_clip_is_sized_by_its_own_width_and_height() {
    let a = json!({ "id": "c-9", "type": "VIDEO", "duration": "0:00:07.000000",
                    "width": 1280, "height": 720, "exifInfo": {} });
    assert_eq!(den_immich::clip_checked(&a, true), Some(7));
    let big = json!({ "id": "c-9", "type": "VIDEO", "duration": "0:00:07.000000",
                      "width": 3840, "height": 2160, "exifInfo": {} });
    assert_eq!(den_immich::clip_checked(&big, true), None);
}

/// The host's cap on a component's state (den-dash's `integration_host::MAX_STATE_BYTES`): past it,
/// every poll fails with "the component's state is too large".
const HOST_MAX_STATE_BYTES: usize = 256 * 1024;

#[test]
fn a_full_show_of_clips_waiting_to_be_checked_fits_the_hosts_state_cap() {
    // The most photos a binding shows, with clips waiting for their size (round 4) among them, and
    // ids as long as Immich's: round 3 parks the whole answer in its state (its pictures, and the
    // clips it asks about), which must stay under the host's cap with room to spare.
    let settings = json!({ "albums": "garden", "max_photos": den_immich::MAX_PHOTOS });
    let entries: Vec<(String, Option<&str>, f64)> = (0..den_immich::MAX_PHOTOS + 100)
        .map(|i| {
            (
                format!("f0e1d2c3-{:04x}-4000-8000-{:012x}", i % 0xffff, i),
                (i < den_immich::MAX_CLIP_CHECKS).then_some("0:02:59.999999"),
                0.75,
            )
        })
        .collect();
    let refs: Vec<(&str, Option<&str>, f64)> =
        entries.iter().map(|e| (e.0.as_str(), e.1, e.2)).collect();
    let r3 = to_round_three(&settings, month_with_clips(&refs));
    // The show picks its photos from the month, so some of the clips are among them: round 4 asks.
    let asked = paths(&r3).len();
    assert!(
        (1..=den_immich::MAX_CLIP_CHECKS).contains(&asked),
        "{asked}"
    );
    let parked = r3["state"].to_string().len();
    let answer = r3["state"]["answer"]["data"]["photos"]["photos"]
        .as_array()
        .map_or(0, Vec::len);
    assert_eq!(answer, den_immich::MAX_PHOTOS, "the whole answer is parked");
    assert!(
        parked * 2 <= HOST_MAX_STATE_BYTES,
        "round 3's state is {parked} bytes, past half the host's {HOST_MAX_STATE_BYTES}"
    );
}
