//! The Music Assistant protocol against invented frames: listing players, events, a dropped
//! connection, intents, and hostile input.

use den_music_assistant::handle;
use serde_json::{Value, json};

fn call(input: Value) -> Value {
    serde_json::from_str(&handle(&input.to_string())).unwrap()
}

fn listed(state: &Value) -> Value {
    let frame = json!({
        "message_id": "players",
        "result": [
            { "player_id": "kitchen", "display_name": "Kitchen speaker", "state": "playing",
              "powered": true, "available": true, "volume_level": 35,
              "current_media": { "title": "Invented Song", "artist": "Example Band", "album": "Sample Album",
                                 "image_url": "http://music.example:8095/imageproxy?path=x" } },
            { "player_id": "den", "name": "Den", "state": "idle", "powered": false },
            { "player_id": "", "display_name": "No id" },
        ]
    });
    call(json!({ "op": "message", "text": frame.to_string(), "state": state }))
}

fn sent(out: &Value) -> Vec<Value> {
    out["send"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| serde_json::from_str(f.as_str().unwrap()).unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn frame(state: &Value, f: Value) -> Value {
    call(json!({ "op": "message", "text": f.to_string(), "state": state }))
}

/// What a signed-in connection asks for, once: every player, then the library (D47).
fn list_commands() -> Vec<Value> {
    let mut out = vec![json!({ "message_id": "players", "command": "players/all" })];
    for (kind, command) in [
        ("playlist", "music/playlists/library_items"),
        ("album", "music/albums/library_items"),
        ("artist", "music/artists/library_items"),
        ("radio", "music/radios/library_items"),
    ] {
        out.push(json!({ "message_id": format!("library-{kind}"), "command": command, "args": { "limit": 200, "order_by": "timestamp_added_desc" } }));
    }
    out
}

/// The host has already sent the sign-in when the connection opens: nothing is asked before the
/// server answers it, as Music Assistant 2.7 and later refuse any command before it.
#[test]
fn opening_waits_for_the_sign_in() {
    let out = call(json!({ "op": "open", "state": null }));
    assert!(out.get("send").is_none(), "{out}");
    assert!(
        out.get("error").is_none() && out.get("stop").is_none(),
        "{out}"
    );
}

#[test]
fn signed_in_it_asks_for_every_player() {
    let open = call(json!({ "op": "open", "state": null }));
    // The server's first frame, then its answer to the sign-in.
    let info = json!({ "server_id": "invented", "server_version": "2.10.0", "schema_version": 65 });
    let out = frame(&open["state"], info);
    assert!(sent(&out).is_empty(), "{out}");
    let out = frame(
        &open["state"],
        json!({ "message_id": "auth", "result": { "authenticated": true, "user": { "username": "invented" } } }),
    );
    assert_eq!(sent(&out), list_commands());
    assert!(out.get("stop").is_none());
}

/// A wrong, expired or deleted token, or none: said in fixed words, and the connection stops, so
/// the token isn't tried again until the binding changes.
#[test]
fn a_refused_token_stops_and_says_so() {
    for code in [20, 21, 23] {
        let out = frame(
            &Value::Null,
            json!({ "message_id": "auth", "error_code": code, "details": "Invalid or expired token: invented" }),
        );
        assert_eq!(out["error"], "Music Assistant refused the token", "{code}");
        assert_eq!(out["stop"], true, "{code}");
        assert!(sent(&out).is_empty());
        assert!(
            !out.to_string().contains("invented"),
            "the server's words aren't repeated"
        );
    }
    // A list refused for want of a sign-in says the same.
    let out = frame(
        &Value::Null,
        json!({ "message_id": "players", "error_code": 20, "details": "Authentication required" }),
    );
    assert_eq!(out["error"], "Music Assistant refused the token");
    assert_eq!(out["stop"], true);
}

/// A server from before the sign-in (API schema under 28): listed at once from its first frame,
/// and its answer to the unknown auth command doesn't stop anything.
#[test]
fn an_older_server_without_a_sign_in_is_listed() {
    let out = frame(
        &Value::Null,
        json!({ "server_id": "invented", "server_version": "2.5.0", "schema_version": 27 }),
    );
    assert_eq!(sent(&out), list_commands());
    // Its answer to the unknown auth command asks nothing more on the same connection.
    let out = frame(
        &out["state"],
        json!({ "message_id": "auth", "error_code": 12, "details": "Invalid command: auth" }),
    );
    assert!(sent(&out).is_empty(), "asked once: {out}");
    assert!(
        out.get("stop").is_none() && out.get("error").is_none(),
        "{out}"
    );
}

/// An error on the sign-in that isn't a refusal (a server whose first frame named no schema, or a
/// newer one answering 12): the players are asked for, rather than waiting for ever. No data
/// appears until they're listed, so the card keeps saying it's waiting meanwhile.
#[test]
fn a_sign_in_error_that_isnt_a_refusal_asks_for_the_players() {
    let open = call(json!({ "op": "open", "state": null }));
    for info in [
        json!({ "server_id": "invented" }),
        json!({ "server_id": "invented", "schema_version": 65 }),
    ] {
        let first = frame(&open["state"], info);
        let out = frame(
            first.get("state").unwrap_or(&open["state"]),
            json!({ "message_id": "auth", "error_code": 12, "details": "Invalid command: auth" }),
        );
        assert_eq!(sent(&out), list_commands());
        assert!(out.get("data").is_none(), "{out}");
        assert!(
            out.get("stop").is_none() && out.get("error").is_none(),
            "{out}"
        );
    }
    // In a batch too, and still no data before the list.
    let out = call(json!({ "op": "messages", "state": null, "texts": [
        json!({ "server_id": "invented" }).to_string(),
        json!({ "message_id": "auth", "error_code": 12, "details": "x" }).to_string(),
    ] }));
    assert_eq!(sent(&out), list_commands());
    assert!(out.get("data").is_none(), "{out}");
}

/// The sign-in's answer can arrive with other frames: what it asks to send goes out, and a refusal
/// stops the batch.
#[test]
fn a_batch_carries_the_sign_in_answer() {
    let info = json!({ "server_id": "invented", "schema_version": 65 });
    let ok = json!({ "message_id": "auth", "result": { "authenticated": true } });
    let out = call(json!({ "op": "messages", "state": null,
        "texts": [info.to_string(), ok.to_string()] }));
    assert_eq!(sent(&out), list_commands());
    let bad =
        json!({ "message_id": "auth", "error_code": 23, "details": "Invalid or expired token" });
    let later = json!({ "event": "player_added", "object_id": "patio",
        "data": { "player_id": "patio", "display_name": "Patio", "state": "idle" } });
    let out = call(json!({ "op": "messages", "state": null,
        "texts": [info.to_string(), bad.to_string(), later.to_string()] }));
    assert_eq!(out["stop"], true);
    assert_eq!(out["error"], "Music Assistant refused the token");
    assert!(
        out.get("data").is_none(),
        "nothing after the refusal is taken: {out}"
    );
}

#[test]
fn the_player_list_becomes_media_player_data() {
    let open = call(json!({ "op": "open", "state": null }));
    let out = listed(&open["state"]);
    assert_eq!(
        out["data"]["media_player"]["players"],
        json!([
            { "id": "kitchen", "name": "Kitchen speaker", "state": "playing", "title": "Invented Song",
              "artist": "Example Band", "album": "Sample Album", "volume": 35 },
            { "id": "den", "name": "Den", "state": "off" },
        ])
    );
    // No upstream address reaches the data. Art is named to the host, which serves it.
    assert!(!out["data"].to_string().contains("music.example"));
    assert_eq!(
        out["media"],
        json!({ "kitchen": "http://music.example:8095/imageproxy?path=x" })
    );
}

#[test]
fn art_follows_the_player_and_goes_when_it_stops_or_drops() {
    let s = listed(&Value::Null)["state"].clone();
    // A new track's art replaces the old.
    let next = json!({ "event": "player_updated", "object_id": "kitchen",
        "data": { "player_id": "kitchen", "state": "playing",
                  "current_media": { "title": "Next", "image_url": "/imageproxy?path=y" } } });
    let out = call(json!({ "op": "message", "text": next.to_string(), "state": s }));
    assert_eq!(out["media"], json!({ "kitchen": "/imageproxy?path=y" }));
    // Powered off: no art.
    let off = json!({ "event": "player_updated", "object_id": "kitchen",
        "data": { "player_id": "kitchen", "powered": false,
                  "current_media": { "image_url": "/imageproxy?path=y" } } });
    let out = call(json!({ "op": "message", "text": off.to_string(), "state": out["state"] }));
    assert_eq!(out["media"], json!({}));
    // Removed, and a dropped connection: none.
    let s = listed(&Value::Null)["state"].clone();
    let gone = json!({ "event": "player_removed", "object_id": "kitchen" });
    let out = call(json!({ "op": "message", "text": gone.to_string(), "state": s.clone() }));
    assert_eq!(out["media"], json!({}));
    let out = call(json!({ "op": "closed", "state": s }));
    assert_eq!(out["media"], json!({}));
}

#[test]
fn events_update_add_and_remove_players() {
    let s = listed(&Value::Null)["state"].clone();
    let paused = json!({ "event": "player_updated", "object_id": "kitchen",
        "data": { "player_id": "kitchen", "display_name": "Kitchen speaker", "state": "paused", "volume_level": 20.4 } });
    let out = call(json!({ "op": "message", "text": paused.to_string(), "state": s }));
    let kitchen = &out["data"]["media_player"]["players"][0];
    assert_eq!(
        (kitchen["state"].as_str(), kitchen["volume"].as_u64()),
        (Some("paused"), Some(20))
    );

    let added = json!({ "event": "player_added", "object_id": "patio",
        "data": { "player_id": "patio", "display_name": "Patio", "state": "idle" } });
    let out = call(json!({ "op": "message", "text": added.to_string(), "state": out["state"] }));
    assert_eq!(
        out["data"]["media_player"]["players"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let removed = json!({ "event": "player_removed", "object_id": "den" });
    let out = call(json!({ "op": "message", "text": removed.to_string(), "state": out["state"] }));
    let ids: Vec<&str> = out["data"]["media_player"]["players"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["kitchen", "patio"]);
}

#[test]
fn a_dropped_connection_shows_players_off_not_stale_music() {
    let s = listed(&Value::Null)["state"].clone();
    let out = call(json!({ "op": "closed", "state": s }));
    for p in out["data"]["media_player"]["players"].as_array().unwrap() {
        assert_eq!(p["state"], "off");
        assert!(p.get("title").is_none() && p.get("volume").is_none());
    }
}

/// D57: a player playing along with another (Music Assistant's synced_to) says which, by id and
/// name; joining and leaving are one command each, for players the component knows.
#[test]
fn players_play_along_and_join_and_leave() {
    let frame = json!({
        "message_id": "players",
        "result": [
            { "player_id": "kitchen", "display_name": "Kitchen speaker", "state": "playing" },
            { "player_id": "den", "name": "Den", "state": "playing", "synced_to": "kitchen" },
            { "player_id": "porch", "name": "Porch", "state": "idle", "synced_to": "porch" },
            { "player_id": "hall", "name": "Hall", "state": "idle", "synced_to": "gone" },
        ]
    });
    let out = call(json!({ "op": "message", "text": frame.to_string(), "state": null }));
    let players = &out["data"]["media_player"]["players"];
    assert_eq!(players[1]["joined_to"], "kitchen", "{players}");
    assert_eq!(players[1]["joined_to_name"], "Kitchen speaker", "{players}");
    // Never itself, and never a player that isn't listed.
    for i in [0, 2, 3] {
        assert!(players[i].get("joined_to").is_none(), "{players}");
    }
    let s = out["state"].clone();
    let act = |intent: &str, params: Value| {
        call(json!({ "op": "act", "intent": intent, "params": params, "state": s }))
    };
    let join = act(
        "media_player.join",
        json!({ "player": "porch", "leader": "kitchen" }),
    );
    assert_eq!(
        sent(&join)
            .iter()
            .map(|f| (f["command"].clone(), f["args"].clone()))
            .collect::<Vec<_>>(),
        vec![(
            json!("players/cmd/group"),
            json!({ "player_id": "porch", "target_player": "kitchen" })
        )]
    );
    let leave = act("media_player.leave", json!({ "player": "den" }));
    assert_eq!(sent(&leave)[0]["command"], "players/cmd/ungroup");
    assert_eq!(sent(&leave)[0]["args"], json!({ "player_id": "den" }));
    for (params, why) in [
        (json!({ "player": "porch" }), "which speaker"),
        (json!({ "player": "porch", "leader": "porch" }), "itself"),
        (
            json!({ "player": "porch", "leader": "nowhere" }),
            "no such player",
        ),
        (
            json!({ "player": "nowhere", "leader": "kitchen" }),
            "no such player",
        ),
    ] {
        let out = act("media_player.join", params.clone());
        assert!(
            out["error"].as_str().unwrap_or("").contains(why) && out.get("send").is_none(),
            "{params}: {out}"
        );
    }
}

#[test]
fn intents_become_commands_for_known_players_only() {
    let s = listed(&Value::Null)["state"].clone();
    let out = call(json!({ "op": "act", "intent": "media_player.set_volume",
        "params": { "player": "kitchen", "volume": "40" }, "state": s }));
    let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
    assert_eq!(frame["command"], "players/cmd/volume_set");
    assert_eq!(
        frame["args"],
        json!({ "player_id": "kitchen", "volume_level": 40 })
    );

    for (intent, command) in [
        ("media_player.play", "players/cmd/play"),
        ("media_player.pause", "players/cmd/pause"),
        ("media_player.next", "players/cmd/next"),
        ("media_player.previous", "players/cmd/previous"),
    ] {
        let out = call(
            json!({ "op": "act", "intent": intent, "params": { "player": "kitchen" }, "state": out["state"] }),
        );
        let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
        assert_eq!(frame["command"], command);
    }
    // Each command gets its own message id.
    let a = call(
        json!({ "op": "act", "intent": "media_player.play", "params": { "player": "kitchen" }, "state": s }),
    );
    let b = call(
        json!({ "op": "act", "intent": "media_player.play", "params": { "player": "kitchen" }, "state": a["state"] }),
    );
    assert_ne!(a["send"], b["send"]);

    for (intent, params) in [
        ("media_player.play", json!({ "player": "nobody" })),
        ("media_player.play", json!({})),
        (
            "media_player.set_volume",
            json!({ "player": "kitchen", "volume": 101 }),
        ),
        (
            "media_player.set_volume",
            json!({ "player": "kitchen", "volume": "loud" }),
        ),
        ("lights.turn_on", json!({ "player": "kitchen" })),
    ] {
        let out = call(json!({ "op": "act", "intent": intent, "params": params, "state": s }));
        assert!(
            out["error"].is_string() && out.get("send").is_none(),
            "{intent} {params}: {out}"
        );
    }
}

#[test]
fn hostile_frames_are_cut_cleaned_or_ignored() {
    let long = "x".repeat(10_000);
    let many: Vec<Value> = (0..500)
        .map(|i| json!({ "player_id": format!("p{i}"), "display_name": "P" }))
        .collect();
    let frame = json!({ "message_id": "players", "result": many });
    let out = call(json!({ "op": "message", "text": frame.to_string(), "state": null }));
    assert_eq!(
        out["data"]["media_player"]["players"]
            .as_array()
            .unwrap()
            .len(),
        64
    );

    let weird = json!({ "event": "player_updated", "data": {
        "player_id": "kitchen", "display_name": format!("Kitchen\u{0007}\n{long}"), "volume_level": 1e300,
        "current_media": { "title": 42, "artist": null } } });
    let out = call(json!({ "op": "message", "text": weird.to_string(), "state": null }));
    let p = &out["data"]["media_player"]["players"][0];
    assert_eq!(p["name"].as_str().unwrap().chars().count(), 200);
    assert!(!p["name"].as_str().unwrap().contains(char::is_control));
    assert_eq!(p["volume"], 100);
    assert!(p.get("title").is_none());

    for text in [
        "not json",
        "[]",
        "{}",
        "{\"event\":\"player_removed\"}",
        "{\"message_id\":\"players\",\"result\":7}",
    ] {
        let out = call(json!({ "op": "message", "text": text, "state": null }));
        assert!(out.get("data").is_none(), "{text}: {out}");
    }
    assert_eq!(
        call(
            json!({ "op": "message", "text": "{\"message_id\":\"players\",\"error_code\":1}", "state": null })
        )["error"],
        "the server refused to list its players"
    );
    assert!(serde_json::from_str::<Value>(&handle("nonsense")).unwrap()["error"].is_string());
}

#[test]
fn frames_that_arrive_together_are_all_handled() {
    let list = json!({ "message_id": "players", "result": [
        { "player_id": "kitchen", "display_name": "Kitchen speaker", "state": "paused" } ] });
    let playing = json!({ "event": "player_updated", "object_id": "kitchen",
        "data": { "player_id": "kitchen", "display_name": "Kitchen speaker", "state": "playing" } });
    let added = json!({ "event": "player_added", "object_id": "patio",
        "data": { "player_id": "patio", "display_name": "Patio", "state": "idle" } });
    let out = call(json!({ "op": "messages", "state": null,
        "texts": [list.to_string(), "not json", playing.to_string(), added.to_string()] }));
    let players = out["data"]["media_player"]["players"].as_array().unwrap();
    assert_eq!(players.len(), 2);
    assert_eq!(players[0]["state"], "playing");
    // The state carries all of it to the next call.
    let next = call(
        json!({ "op": "act", "intent": "media_player.play", "params": { "player": "patio" }, "state": out["state"] }),
    );
    assert!(next["send"].is_array(), "{next}");
    // Nothing recognisable: no data, no error.
    assert_eq!(
        call(json!({ "op": "messages", "state": null, "texts": ["{}", "x"] })),
        json!({})
    );
}

#[test]
fn a_refused_command_is_reported() {
    let out = call(json!({ "op": "message", "state": null,
        "text": json!({ "message_id": "act-3", "error_code": 1, "details": "invented" }).to_string() }));
    assert_eq!(out["error"], "the server refused a command");
}

/// Closed before any player was listed (a refused sign-in): no data, so the card says why rather
/// than that nothing is playing.
#[test]
fn closed_before_any_list_gives_no_data() {
    let out = call(json!({ "op": "closed", "state": null }));
    assert!(out.get("data").is_none(), "{out}");
}

fn search(state: &Value, params: Value, reply: Option<&str>) -> Value {
    let mut input =
        json!({ "op": "act", "intent": "media_player.search", "params": params, "state": state });
    if let Some(r) = reply {
        input["reply"] = json!(r);
    }
    call(input)
}

fn answer(message_id: &str) -> Value {
    json!({
        "message_id": message_id,
        "result": {
            "artists": [
                { "uri": "spotify://artist/a1", "name": "Example Band", "media_type": "artist" },
                { "uri": "library://artist/2", "name": "Example Band Tribute", "media_type": "artist" },
                { "uri": "", "name": "No uri" },
            ],
            "albums": [
                { "uri": "spotify://album/b1", "name": "Sample Album", "artists": [{ "name": "Example Band" }] },
            ],
            "tracks": [
                { "uri": "spotify://track/t1", "name": "Invented Song\u{7}", "artists": [{ "name": "Example Band" }] },
                { "uri": "spotify://track/t2", "name": "Second Song" },
                { "uri": "spotify://track/t3", "name": "Third Song" },
            ],
            "playlists": [
                { "uri": "spotify://playlist/p1", "name": "Morning", "owner": "Household" },
            ],
            "radio": [],
        }
    })
}

#[test]
fn a_search_is_sent_with_the_host_s_key_and_its_answer_comes_back_to_it() {
    let s = listed(&Value::Null)["state"].clone();
    let out = search(&s, json!({ "query": "example band" }), Some("k1"));
    assert!(out.get("error").is_none(), "{out}");
    assert_eq!(
        sent(&out),
        vec![json!({ "message_id": "k1", "command": "music/search",
                      "args": { "search_query": "example band", "limit": 10 } })]
    );
    let s = out["state"].clone();
    // The server's answer to that message id: a reply to the key, items of every kind in turn.
    let out = frame(&s, answer("k1"));
    let replies = out["replies"].as_array().unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["to"], "k1");
    let items = replies[0]["result"]["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "spotify://artist/a1",
            "spotify://album/b1",
            "spotify://track/t1",
            "spotify://playlist/p1",
            "library://artist/2",
            "spotify://track/t2",
            "spotify://track/t3",
        ]
    );
    assert_eq!(
        items[1],
        json!({ "id": "spotify://album/b1", "name": "Sample Album", "kind": "album", "by": "Example Band" })
    );
    assert_eq!(items[2]["name"], "Invented Song");
    assert_eq!(items[3]["by"], "Household");
    // Answered once: the same id again is no reply.
    let again = frame(&out["state"], answer("k1"));
    assert!(again.get("replies").is_none(), "{again}");
}

#[test]
fn a_search_for_one_kind_returns_only_that_kind() {
    let out = search(
        &Value::Null,
        json!({ "query": "x", "kind": "Track" }),
        Some("k2"),
    );
    let out = frame(&out["state"], answer("k2"));
    let items = out["replies"][0]["result"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert!(items.iter().all(|i| i["kind"] == "track"), "{out}");
}

#[test]
fn a_search_refuses_what_it_can_t_do_and_reports_a_failed_one() {
    // No key to answer to, no query, or a kind it doesn't have: refused, nothing sent.
    for (params, reply) in [
        (json!({ "query": "x" }), None),
        (json!({ "query": "  " }), Some("k")),
        (json!({ "query": "x", "kind": "podcast" }), Some("k")),
    ] {
        let out = search(&Value::Null, params.clone(), reply);
        assert!(
            out.get("error").is_some() && out.get("send").is_none(),
            "{params}: {out}"
        );
    }
    // The server refuses the search: the reply says so.
    let out = search(&Value::Null, json!({ "query": "x" }), Some("k3"));
    let out = frame(
        &out["state"],
        json!({ "message_id": "k3", "error_code": 999, "details": "boom" }),
    );
    assert_eq!(out["replies"][0]["to"], "k3");
    assert!(out["replies"][0]["error"].as_str().is_some(), "{out}");
    // Answers that arrive together keep their replies.
    let a = search(&Value::Null, json!({ "query": "x" }), Some("k4"));
    let b = search(&a["state"], json!({ "query": "y" }), Some("k5"));
    let both = call(json!({ "op": "messages", "state": b["state"],
        "texts": [answer("k4").to_string(), answer("k5").to_string()] }));
    let to: Vec<&str> = both["replies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["to"].as_str().unwrap())
        .collect();
    assert_eq!(to, ["k4", "k5"]);
}

/// D47: playing an item is one play_media command on the player's queue, replacing what was there,
/// for a known player and an item given by its URI on the server.
#[test]
fn an_item_plays_on_a_known_player_s_queue() {
    let s = listed(&Value::Null)["state"].clone();
    let out = call(json!({ "op": "act", "intent": "media_player.play_item",
        "params": { "player": "kitchen", "item": "spotify://playlist/invented" }, "state": s }));
    let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
    assert_eq!(frame["command"], "player_queues/play_media");
    assert_eq!(
        frame["args"],
        json!({ "queue_id": "kitchen", "media": "spotify://playlist/invented", "option": "replace" })
    );
    assert!(frame["message_id"].as_str().unwrap().starts_with("act-"));
    // A provider instance's catalog plays too.
    let out = call(json!({ "op": "act", "intent": "media_player.play_item",
        "params": { "player": "kitchen", "item": "spotify--a1b2://track/abc" }, "state": s }));
    assert!(out["send"].is_array(), "{out}");
    for (player, item) in [
        ("nobody", "spotify://playlist/x"),
        ("kitchen", "Morning"),
        ("kitchen", ""),
        // An address is never played: the server would fetch it.
        ("kitchen", "http://192.0.2.1/x.mp3"),
        ("kitchen", "https://media.example/a.mp3"),
        ("kitchen", "file:///etc/passwd"),
        ("kitchen", "spotify://track/x@host"),
    ] {
        let out = call(json!({ "op": "act", "intent": "media_player.play_item",
            "params": { "player": player, "item": item }, "state": s }));
        assert!(
            out.get("send").is_none() && out.get("error").is_some(),
            "{player} {item}: {out}"
        );
    }
}

#[test]
fn a_search_leaves_out_what_play_item_could_not_play() {
    let out = search(&Value::Null, json!({ "query": "x" }), Some("k9"));
    let answer = json!({ "message_id": "k9", "result": {
        "tracks": [
            { "uri": "http://192.0.2.1/stream.mp3", "name": "A stream" },
            { "uri": "spotify://track/t1", "name": "Kept" },
            { "uri": "spotify://podcast/p1", "name": "Not a kind play_item takes" },
            { "uri": "FILE://track/t2", "name": "A location scheme, in capitals" },
        ],
    } });
    let out = frame(&out["state"], answer);
    let items = out["replies"][0]["result"]["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["spotify://track/t1"]);
}

/// A Spotify provider instance id is mixed case (`spotify--ZPx9Qk2A`, invented here): its items
/// come back from a search and play by id, as a lowercase instance's do.
#[test]
fn a_mixed_case_provider_instance_is_searched_and_played() {
    let out = search(&Value::Null, json!({ "query": "x" }), Some("k10"));
    let answer = json!({ "message_id": "k10", "result": {
        "playlists": [
            { "uri": "spotify--ZPx9Qk2A://playlist/4kQeXq7Rb2Tn8Vw1Ly3Pzd", "name": "Kitchen mix" },
            { "uri": "library://playlist/7", "name": "Saved" },
        ],
    } });
    let out = frame(&out["state"], answer);
    let items = out["replies"][0]["result"]["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "spotify--ZPx9Qk2A://playlist/4kQeXq7Rb2Tn8Vw1Ly3Pzd",
            "library://playlist/7"
        ]
    );

    let s = listed(&Value::Null)["state"].clone();
    let out = call(json!({ "op": "act", "intent": "media_player.play_item",
        "params": { "player": "kitchen", "item": "spotify--ZPx9Qk2A://playlist/4kQeXq7Rb2Tn8Vw1Ly3Pzd" },
        "state": s }));
    let frame: Value = serde_json::from_str(out["send"][0].as_str().unwrap()).unwrap();
    assert_eq!(
        frame["args"]["media"],
        "spotify--ZPx9Qk2A://playlist/4kQeXq7Rb2Tn8Vw1Ly3Pzd"
    );
    // The provider's name still has to be lowercase, and the instance letters, digits or _.
    for item in [
        "Spotify--ZPx9Qk2A://playlist/a",
        "spotify--ZP-x9://playlist/a",
        "HTTP://track/a",
        // A location scheme as the provider's name, with an instance after it.
        "http--x://track/a",
        "file--abc://track/a",
    ] {
        let out = call(json!({ "op": "act", "intent": "media_player.play_item",
            "params": { "player": "kitchen", "item": item }, "state": s }));
        assert!(
            out.get("send").is_none() && out.get("error").is_some(),
            "{item}: {out}"
        );
    }
}

/// The host's time, as it gives `now`.
const T0: &str = "2027-01-02T00:00:00Z";

fn at(state: &Value, now: &str, f: Value) -> Value {
    call(json!({ "op": "message", "text": f.to_string(), "state": state, "now": now }))
}

/// Signed in at `now`: the state, and what was sent.
fn signed_in(now: &str) -> (Value, Vec<Value>) {
    let open = call(json!({ "op": "open", "now": now }));
    let out = at(
        &open["state"],
        now,
        json!({ "message_id": "auth", "result": { "authenticated": true } }),
    );
    (out["state"].clone(), sent(&out))
}

fn library_answer(kind: &str, uris: &[&str]) -> Value {
    let items: Vec<Value> = uris
        .iter()
        .map(|u| json!({ "item_id": "1", "provider": "library", "uri": u, "name": format!("Item {u}") }))
        .collect();
    json!({ "message_id": format!("library-{kind}"), "result": items })
}

/// Every kind answered, with nothing in it but what `playlists` lists.
fn all_answered(mut state: Value, now: &str, playlists: &[&str]) -> Value {
    for kind in ["playlist", "album", "artist", "radio"] {
        let uris: &[&str] = if kind == "playlist" { playlists } else { &[] };
        state = at(&state, now, library_answer(kind, uris))["state"].clone();
    }
    state
}

fn ask(kind: &str, newest_first: bool) -> Value {
    let command = format!("music/{kind}s/library_items");
    let mut args = json!({ "limit": 200 });
    if newest_first {
        args["order_by"] = json!("timestamp_added_desc");
    }
    json!({ "message_id": format!("library-{kind}"), "command": command, "args": args })
}

fn shown_ids(out: &Value) -> Vec<String> {
    out["data"]["media_player"]["library"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|i| i["id"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// A field report: a playlist added before a restart was missing after it. The component's state
/// isn't what keeps it out: a new connection (`open`) with any state left from before asks for the
/// whole library again, newest first.
#[test]
fn a_new_connection_asks_for_the_library_again_whatever_state_is_left() {
    let (state, first) = signed_in(T0);
    assert_eq!(first, list_commands());
    let state = all_answered(state, T0, &["library://playlist/731"]);
    // The host opens a new connection with the old state (as if it had been kept).
    let open = call(json!({ "op": "open", "state": state, "now": T0 }));
    let out = at(
        &open["state"],
        T0,
        json!({ "message_id": "auth", "result": { "authenticated": true } }),
    );
    assert_eq!(sent(&out), list_commands());
}

/// The server says when something in its library is added, changed or removed: that kind is asked
/// for again, one request at a time, and once more if it changed meanwhile. Tracks, which the
/// library doesn't list, are ignored.
#[test]
fn a_library_event_asks_for_that_kind_again() {
    let (state, _) = signed_in(T0);
    let state = all_answered(state, T0, &["library://playlist/731"]);
    let added = json!({ "event": "media_item_added", "object_id": "library://playlist/747",
                        "data": { "media_type": "playlist", "uri": "library://playlist/747" } });
    let out = at(&state, T0, added.clone());
    assert_eq!(sent(&out), [ask("playlist", true)]);
    // Another change before the answer: nothing more now, one more ask after it.
    let state = out["state"].clone();
    let out = at(&state, T0, added.clone());
    assert!(sent(&out).is_empty(), "{out}");
    let out = at(
        &out["state"],
        T0,
        library_answer(
            "playlist",
            &["library://playlist/747", "library://playlist/731"],
        ),
    );
    assert_eq!(
        shown_ids(&out),
        ["library://playlist/747", "library://playlist/731"]
    );
    assert_eq!(sent(&out), [ask("playlist", true)]);
    let out = at(
        &out["state"],
        T0,
        library_answer("playlist", &["library://playlist/747"]),
    );
    assert!(sent(&out).is_empty(), "{out}");
    // A removed album asks for the albums; its kind from the item when the object isn't a URI.
    let state = out["state"].clone();
    let removed = json!({ "event": "media_item_deleted", "object_id": "7", "data": { "media_type": "album" } });
    assert_eq!(sent(&at(&state, T0, removed)), [ask("album", true)]);
    // A track, or a kind it doesn't list: nothing.
    for ignored in [
        json!({ "event": "media_item_added", "object_id": "library://track/5", "data": { "media_type": "track" } }),
        json!({ "event": "media_item_updated", "object_id": "x", "data": {} }),
    ] {
        assert!(
            sent(&at(&state, T0, ignored.clone())).is_empty(),
            "{ignored}"
        );
    }
    // Before the sign-in, an event asks for nothing.
    let open = call(json!({ "op": "open", "now": T0 }));
    assert!(sent(&at(&open["state"], T0, added)).is_empty());
}

/// In case an event was missed: the whole library again an hour after it was last asked for, on
/// the next frame from the server.
#[test]
fn the_library_is_asked_for_again_every_hour() {
    let (state, _) = signed_in(T0);
    let state = all_answered(state, T0, &[]);
    let frame = json!({ "event": "player_updated", "object_id": "den",
                        "data": { "player_id": "den", "name": "Den", "state": "idle" } });
    let out = at(&state, "2027-01-02T00:59:59Z", frame.clone());
    assert!(sent(&out).is_empty(), "{out}");
    let out = at(&out["state"], "2027-01-02T01:00:00.123Z", frame.clone());
    let all: Vec<Value> = list_commands().into_iter().skip(1).collect();
    assert_eq!(sent(&out), all);
    // Asked: not again until another hour has passed.
    let state = all_answered(out["state"].clone(), "2027-01-02T01:00:01Z", &[]);
    assert!(sent(&at(&state, "2027-01-02T01:30:00Z", frame.clone())).is_empty());
    assert_eq!(
        sent(&at(&state, "2027-01-02T02:00:00Z", frame.clone())).len(),
        4
    );
    // No time from the host: never asked on a clock it doesn't have.
    let out = call(json!({ "op": "message", "text": frame.to_string(), "state": state }));
    assert!(sent(&out).is_empty());
}

/// Newest first, so a new item is among the ones listed when a kind has more than the list holds.
/// A server that refuses that order is asked once more in its own, and in its own from then on;
/// a second refusal leaves the kind as it was.
#[test]
fn a_server_that_refuses_newest_first_is_asked_in_its_own_order() {
    let (state, first) = signed_in(T0);
    assert!(
        first
            .iter()
            .skip(1)
            .all(|f| f["args"]["order_by"] == "timestamp_added_desc")
    );
    let mut state = state;
    for kind in ["playlist", "artist", "radio"] {
        state = at(&state, T0, library_answer(kind, &[]))["state"].clone();
    }
    let refused =
        json!({ "message_id": "library-album", "error_code": 1, "details": "invalid order_by" });
    let out = at(&state, T0, refused.clone());
    assert_eq!(sent(&out), [ask("album", false)]);
    let out = at(
        &out["state"],
        T0,
        library_answer("album", &["library://album/9"]),
    );
    assert_eq!(shown_ids(&out), ["library://album/9"]);
    // Asked again later (an event), still in the server's order; the other kinds newest first.
    let state = out["state"].clone();
    let ev = |kind: &str| json!({ "event": "media_item_added", "object_id": format!("library://{kind}/1") });
    let out = at(&state, T0, ev("album"));
    assert_eq!(sent(&out), [ask("album", false)]);
    // Refused in its own order too: left as it was, and not asked again and again.
    let out = at(&out["state"], T0, refused);
    assert!(sent(&out).is_empty(), "{out}");
    let last = at(&out["state"], T0, ev("playlist"));
    assert_eq!(sent(&last), [ask("playlist", true)]);
}
