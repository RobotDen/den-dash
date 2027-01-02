//! Den Dash's Music Assistant integration, as a component. The host holds the WebSocket to the
//! server the admin bound (a `local_url` setting) and hands this component each event. Music
//! Assistant 2.7 and later (API schema 28 on) answer nothing before an `auth` command with a
//! long-lived access token: the host sends it, with the token, as the connection's first message,
//! so the token never reaches this component. The component waits for the server's answer to it
//! before asking for the players, and a refused token stops the connection (a wrong token isn't
//! tried again and again). An older server, which has no sign-in, says so by its API schema in its
//! first frame and is listed at once; its answer that it doesn't know the command is ignored. The component never sees the network, and
//! treats everything the server sends as untrusted: names and titles are cut and cleaned, the
//! number of players is capped, and anything it doesn't recognise is ignored.
//!
//! Input (JSON), one of:
//!   { "op": "open", "state": … }                      the connection is up
//!   { "op": "message", "text": "<frame>", "state": … } a frame from the server
//!   { "op": "messages", "texts": ["<frame>", …], "state": … }  frames that arrived together
//!   { "op": "closed", "state": … }                    the connection dropped
//!   { "op": "act", "intent": "media_player.<action>", "params": {…}, "reply"?, "state": … }
//! Output: { "state"?, "data"?, "media"?, "send"?: [frames], "replies"?, "error"? }.
//!
//! `media_player.search` waits for the server's answer (the host's `{reply}`): its command carries
//! the key the host gave it as its `message_id`, and the answer to that id comes back as a reply
//! to the key, `{ "items": [{ "id", "name", "kind", "by"? }] }`, each id the server's item URI, which
//! `media_player.play_item` plays.
//!
//! `media` names each playing player's art, by player id, as the server gave it (its
//! `current_media.image_url`). The host serves only art on the server's own address, under the
//! manifest's media prefix, and gives each picture its address on the portal.
//!
//! The server's protocol: commands are `{ "message_id", "command", "args"? }` and answered with
//! `{ "message_id", "result" }` or `{ "message_id", "error_code", "details" }`. Changes arrive as
//! `{ "event", "object_id", "data" }`, with `player_added`, `player_updated` and `player_removed`.
//!
//! The library (D47): with the players, the component asks on each new connection for the server's
//! library of playlists, albums, artists and radio stations (Spotify's among them, when the server
//! has its Spotify provider). The capability's `library` lists them, favourites first, bounded,
//! each by its URI on the server (what `player_queues/play_media` plays). It stays current while
//! the connection is up: the server's `media_item_added`, `media_item_updated` and
//! `media_item_deleted` events have that kind asked for again (one request per kind at a time, and
//! one more after it if the kind changed meanwhile), and the whole library is asked for again
//! every [`LIBRARY_EVERY`] seconds, in case an event was missed.

use serde_json::{Map, Value, json};

/// The most players kept; a server reporting more is cut, in its order.
const MAX_PLAYERS: usize = 64;
/// The longest name, title, artist or album kept, in characters.
const MAX_TEXT: usize = 200;
/// The longest player id accepted.
const MAX_ID: usize = 100;
/// The longest art address passed on.
const MAX_ART: usize = 2000;
/// The message id of the command that lists the players.
const LIST_ID: &str = "players";
/// The message id of the sign-in the host sends first (the manifest's `first_message`).
const AUTH_ID: &str = "auth";
/// The first API schema whose server requires the sign-in (Music Assistant 2.7).
const AUTH_SCHEMA: u64 = 28;
/// The server's error codes that mean the sign-in was refused: authentication required, failed,
/// and an invalid or expired token.
const AUTH_REFUSED: [i64; 3] = [20, 21, 23];
/// What a refused sign-in says (`plain` words it for people).
const REFUSED: &str = "Music Assistant refused the token";
/// The kinds of library item listed, in the order they are shown, with the command that lists
/// each.
const LIBRARY: [(&str, &str); 4] = [
    ("playlist", "music/playlists/library_items"),
    ("album", "music/albums/library_items"),
    ("artist", "music/artists/library_items"),
    ("radio", "music/radios/library_items"),
];
/// What each library request's message id starts with; the kind follows.
const LIBRARY_ID: &str = "library-";
/// The most library items shown, all kinds together, favourites first.
const MAX_LIBRARY: usize = 200;
/// The order each library kind is asked in: newest first, so what was added last is among the ones
/// listed when a kind has more than [`MAX_LIBRARY`]. A server that refuses it is asked once more
/// in its own order (by name), and in that order for the rest of the connection.
const LIBRARY_ORDER: &str = "timestamp_added_desc";
/// How often, in seconds, the whole library is asked for again while connected.
const LIBRARY_EVERY: i64 = 3600;
/// The longest item URI accepted.
const MAX_URI: usize = 500;
/// The most items a search returns, of all kinds together.
const MAX_FOUND: usize = 10;
/// The most searches waiting for the server's answer at once; an older one is forgotten.
const MAX_SEARCHES: usize = 8;
/// The kinds a search returns, as the media_player library names them, with the server's own
/// name for each list in its answer.
const KINDS: [(&str, &str); 5] = [
    ("artist", "artists"),
    ("album", "albums"),
    ("track", "tracks"),
    ("playlist", "playlists"),
    ("radio", "radio"),
];

/// Handle one call.
pub fn handle(input: &str) -> String {
    let out = match serde_json::from_str::<Value>(input) {
        Ok(v) => {
            let mut state = State::from(&v["state"]);
            state.now = v["now"].as_str().and_then(seconds).unwrap_or(0);
            let before = state.clone();
            let out = match v["op"].as_str() {
                Some("open") => open(),
                Some("message") => message(state, v["text"].as_str().unwrap_or("")),
                // Frames that arrived together while the last call ran: one answer for all.
                Some("messages") => {
                    let texts: Vec<&str> = v["texts"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    messages(state, &texts)
                }
                Some("closed") => closed(state),
                Some("act") => act(state, &v),
                Some(_) => json!({}),
                None => json!({ "error": "no op" }),
            };
            match v["op"].as_str() {
                Some("message" | "messages") => when_due(out, before),
                _ => out,
            }
        }
        Err(_) => json!({ "error": "the input is not JSON" }),
    };
    out.to_string()
}

/// What the component remembers between calls: the players it knows, as the capability shows
/// them, in the server's order, and the next command number.
#[derive(Default, Clone)]
struct State {
    players: Vec<Value>,
    /// Each player's art, as the server gave it, by player id.
    art: Map<String, Value>,
    next: u64,
    /// The players were asked for on this connection: asked once, however the server got there.
    asked: bool,
    /// The library, by kind, as listed: each item as the capability shows it, plus `favorite`.
    library: Map<String, Value>,
    /// Searches waiting for the server's answer: each one's key (its command's message id) and
    /// the kind asked for ("" for any), oldest first.
    searches: Vec<(String, String)>,
    /// When the whole library was last asked for (seconds since 1970), 0 for not on this
    /// connection.
    library_at: i64,
    /// The library kinds asked for and not answered yet.
    waiting: Vec<String>,
    /// The kinds that changed while they were being asked for: asked again once answered.
    again: Vec<String>,
    /// The kinds the server refused to list newest first: asked in its own order on this
    /// connection.
    plain: Vec<String>,
    /// The host's time for this call (seconds since 1970; 0 when it gave none). Not kept.
    now: i64,
}

/// Library kinds as the state keeps them: known ones only, each once.
fn kinds(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for k in v.as_array().into_iter().flatten().filter_map(Value::as_str) {
        if LIBRARY.iter().any(|(x, _)| *x == k) && !out.iter().any(|o| o == k) {
            out.push(k.to_string());
        }
    }
    out
}

/// An RFC 3339 time in UTC, as the host gives `now` (`2027-01-02T00:08:53Z`, a fraction allowed),
/// in seconds since 1970. None for anything else.
fn seconds(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if !s.ends_with('Z') || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss)
}

/// Ask for the library's `wanted` kinds: each one not being asked for already, and one that is
/// asked again once its answer comes. Asking for every kind notes the time.
fn ask_library(state: &mut State, wanted: &[&str]) -> Vec<String> {
    let mut send = Vec::new();
    for (kind, command) in LIBRARY {
        if !wanted.contains(&kind) {
            continue;
        }
        if state.waiting.iter().any(|k| k == kind) {
            if !state.again.iter().any(|k| k == kind) {
                state.again.push(kind.to_string());
            }
            continue;
        }
        state.waiting.push(kind.to_string());
        let mut args = json!({ "limit": MAX_LIBRARY });
        if !state.plain.iter().any(|k| k == kind) {
            args["order_by"] = json!(LIBRARY_ORDER);
        }
        send.push(
            json!({
                "message_id": format!("{LIBRARY_ID}{kind}"),
                "command": command,
                "args": args,
            })
            .to_string(),
        );
    }
    if wanted.len() == LIBRARY.len() {
        state.library_at = state.now;
    }
    send
}

/// After a frame: when the whole library was last asked for an hour ago or more, ask again, in
/// case an event was missed. Only once the players were asked for on this connection, and never
/// after a stop.
fn when_due(mut out: Value, before: State) -> Value {
    let mut state = match out.get("state") {
        Some(s) => State::from(s),
        None => before.clone(),
    };
    state.now = before.now;
    let due = state.asked
        && state.now > 0
        && state.library_at > 0
        && state.now - state.library_at >= LIBRARY_EVERY;
    if !due || out["stop"] == true {
        return out;
    }
    let all: Vec<&str> = LIBRARY.iter().map(|(k, _)| *k).collect();
    let more = ask_library(&mut state, &all);
    let mut send: Vec<Value> = out["send"].as_array().cloned().unwrap_or_default();
    send.extend(more.into_iter().map(Value::from));
    out["state"] = state.to_json();
    if !send.is_empty() {
        out["send"] = json!(send);
    }
    out
}

impl State {
    fn from(v: &Value) -> Self {
        Self {
            players: v["players"]
                .as_array()
                .map(|a| a.iter().take(MAX_PLAYERS).cloned().collect())
                .unwrap_or_default(),
            art: v["art"].as_object().cloned().unwrap_or_default(),
            next: v["next"].as_u64().unwrap_or(1),
            asked: v["asked"].as_bool().unwrap_or(false),
            library: v["library"].as_object().cloned().unwrap_or_default(),
            searches: v["searches"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| {
                            Some((s[0].as_str()?.to_string(), s[1].as_str()?.to_string()))
                        })
                        .take(MAX_SEARCHES)
                        .collect()
                })
                .unwrap_or_default(),
            library_at: v["library_at"].as_i64().unwrap_or(0),
            waiting: kinds(&v["waiting"]),
            again: kinds(&v["again"]),
            plain: kinds(&v["plain"]),
            now: 0,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "players": self.players,
            "art": self.art,
            "next": self.next,
            "asked": self.asked,
            "library": self.library,
            "searches": self.searches.iter().map(|(k, kind)| json!([k, kind])).collect::<Vec<_>>(),
            "library_at": self.library_at,
            "waiting": self.waiting,
            "again": self.again,
            "plain": self.plain,
        })
    }

    /// The state plus the capability's data, for any change to the players or the library.
    fn changed(&self) -> Value {
        json!({
            "state": self.to_json(),
            "data": { "media_player": { "players": self.shown_players(), "library": self.shown_library() } },
            "media": self.art,
        })
    }

    /// The players as the capability shows them: one playing along with another (`joined_to`) has
    /// that player's name too (`joined_to_name`), and loses `joined_to` when that player isn't
    /// listed, so it never names a player the data doesn't have.
    fn shown_players(&self) -> Vec<Value> {
        let name = |id: &Value| {
            self.players
                .iter()
                .find(|p| p["id"] == *id)
                .map(|p| p["name"].clone())
        };
        self.players
            .iter()
            .map(|p| {
                let mut p = p.clone();
                if let Some(leader) = p.get("joined_to").cloned() {
                    match name(&leader) {
                        Some(n) => p["joined_to_name"] = n,
                        None => {
                            p.as_object_mut().map(|o| o.remove("joined_to"));
                        }
                    }
                }
                p
            })
            .collect()
    }

    /// The library as the capability shows it: favourites first, then by kind (playlists, albums,
    /// artists, stations), each kind in the server's order; at most [`MAX_LIBRARY`].
    fn shown_library(&self) -> Vec<Value> {
        let mut all: Vec<(bool, usize, Value)> = Vec::new();
        for (rank, (kind, _)) in LIBRARY.iter().enumerate() {
            for it in self
                .library
                .get(*kind)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let favourite = it["favorite"] == true;
                let mut shown = it.clone();
                if let Some(o) = shown.as_object_mut() {
                    o.remove("favorite");
                }
                all.push((favourite, rank, shown));
            }
        }
        // Stable: within a kind, the server's order stays.
        all.sort_by_key(|(fav, rank, _)| (!*fav, *rank));
        // An item listed twice (the same URI) is shown once: a repeat would make the whole
        // capability's data invalid.
        let mut seen = std::collections::HashSet::new();
        all.into_iter()
            .map(|(_, _, v)| v)
            .filter(|v| seen.insert(v["id"].as_str().unwrap_or_default().to_string()))
            .take(MAX_LIBRARY)
            .collect()
    }

    fn upsert(&mut self, (p, art): (Value, Option<String>)) {
        let id = p["id"].clone();
        if let Some(i) = self.players.iter().position(|x| x["id"] == id) {
            self.players[i] = p;
        } else if self.players.len() < MAX_PLAYERS {
            self.players.push(p);
        } else {
            return;
        }
        let key = id.as_str().unwrap_or_default().to_string();
        match art {
            Some(a) => self.art.insert(key, json!(a)),
            None => self.art.remove(&key),
        };
    }
}

/// Several frames in order, as if each came alone: one answer, with the data once, every frame to
/// send in order, and a stop if any frame asked for one (nothing after it is acted on).
fn messages(mut state: State, texts: &[&str]) -> Value {
    let (mut changed, mut data, mut error, mut send, mut stop) =
        (false, false, None, Vec::new(), false);
    let mut replies = Vec::new();
    for t in texts {
        let out = message(state.clone(), t);
        if let Some(s) = out.get("state") {
            state = State::from(s);
            changed = true;
        }
        // Data only when a frame gave some (players listed or changed); a state change alone (the
        // players asked for) shows nothing yet.
        data |= out.get("data").is_some();
        if let Some(e) = out.get("error") {
            error = Some(e.clone());
        }
        if let Some(a) = out["send"].as_array() {
            send.extend(a.iter().cloned());
        }
        if let Some(r) = out["replies"].as_array() {
            replies.extend(r.iter().cloned());
        }
        if out["stop"] == true {
            stop = true;
            break;
        }
    }
    let mut out = if data {
        state.changed()
    } else if changed {
        json!({ "state": state.to_json() })
    } else {
        json!({})
    };
    if let Some(e) = error {
        out["error"] = e;
    }
    if !send.is_empty() {
        out["send"] = json!(send);
    }
    if !replies.is_empty() {
        out["replies"] = json!(replies);
    }
    if stop {
        out["stop"] = json!(true);
    }
    out
}

/// The connection is up, and the host has sent the sign-in: wait for the server's answer to it
/// before asking for anything.
fn open() -> Value {
    json!({ "state": State::default().to_json() })
}

/// Ask for every player, and the library, once per connection (the library is kept current after
/// that by the server's events and [`when_due`]).
fn list(mut state: State) -> Value {
    if state.asked {
        return json!({});
    }
    state.asked = true;
    let mut send = vec![json!({ "message_id": LIST_ID, "command": "players/all" }).to_string()];
    let all: Vec<&str> = LIBRARY.iter().map(|(k, _)| *k).collect();
    send.extend(ask_library(&mut state, &all));
    json!({ "state": state.to_json(), "send": send })
}

/// The connection dropped: show every player as off until it is back, rather than stale music.
/// With no players ever listed (a refused sign-in, say) there is nothing to show: no data, so the
/// card says why rather than that nothing is playing.
fn closed(mut state: State) -> Value {
    if state.players.is_empty() && state.library.is_empty() {
        return json!({ "state": state.to_json() });
    }
    state.art.clear();
    for p in &mut state.players {
        p["state"] = json!("off");
        if let Some(m) = p.as_object_mut() {
            for k in ["title", "artist", "album", "volume"] {
                m.remove(k);
            }
        }
    }
    state.changed()
}

fn message(mut state: State, text: &str) -> Value {
    let Ok(m) = serde_json::from_str::<Value>(text) else {
        return json!({});
    };
    // The server's first frame says who it is: a server from before the sign-in won't answer
    // the auth command usefully, so ask for the players at once.
    if m.get("message_id").is_none()
        && m["schema_version"]
            .as_u64()
            .is_some_and(|v| v < AUTH_SCHEMA)
    {
        return list(state);
    }
    if m["message_id"] == AUTH_ID {
        if let Some(code) = m["error_code"].as_i64() {
            if AUTH_REFUSED.contains(&code) {
                return json!({ "error": REFUSED, "stop": true });
            }
            // Any other error isn't a refusal: a server without the sign-in doesn't know the
            // command (12), whether or not its first frame said so. Ask for the players; if the
            // first frame already did, this asks nothing more.
            return list(state);
        }
        // Signed in (the answer is `{"authenticated": true, "user": …}`; any answer without an
        // error code is taken as yes, so a change in its shape doesn't stop a working server).
        return list(state);
    }
    if m["message_id"] == LIST_ID {
        if m["error_code"]
            .as_i64()
            .is_some_and(|c| AUTH_REFUSED.contains(&c))
        {
            return json!({ "error": REFUSED, "stop": true });
        }
        if m.get("error_code").is_some() {
            return json!({ "error": "the server refused to list its players" });
        }
        let Some(list) = m["result"].as_array() else {
            return json!({});
        };
        let listed: Vec<(Value, Option<String>)> =
            list.iter().filter_map(player).take(MAX_PLAYERS).collect();
        state.art = listed
            .iter()
            .filter_map(|(p, a)| Some((p["id"].as_str()?.to_string(), json!(a.as_ref()?))))
            .collect();
        state.players = listed.into_iter().map(|(p, _)| p).collect();
        return state.changed();
    }
    if let Some(kind) = m["message_id"]
        .as_str()
        .and_then(|id| id.strip_prefix(LIBRARY_ID))
        .and_then(|k| LIBRARY.iter().map(|(k, _)| *k).find(|x| *x == k))
    {
        state.waiting.retain(|k| k != kind);
        // Refused newest first (an older server, say): ask once more in the server's own order. Any
        // error marks the kind plain until the next connection (`open` starts afresh).
        if m.get("error_code").is_some() && !state.plain.iter().any(|k| k == kind) {
            state.plain.push(kind.to_string());
            let send = ask_library(&mut state, &[kind]);
            return json!({ "state": state.to_json(), "send": send });
        }
        // Changed while it was being asked for: ask once more.
        let send = if state.again.iter().any(|k| k == kind) {
            state.again.retain(|k| k != kind);
            ask_library(&mut state, &[kind])
        } else {
            Vec::new()
        };
        // A kind the server can't list (an error, or no such command on an older server) keeps
        // what it had: nothing, the first time.
        let mut out = match m["result"].as_array() {
            Some(items) => {
                let listed: Vec<Value> = items
                    .iter()
                    .filter_map(|it| library_item(it, kind))
                    .take(MAX_LIBRARY)
                    .collect();
                state.library.insert(kind.into(), json!(listed));
                state.changed()
            }
            None => json!({ "state": state.to_json() }),
        };
        if !send.is_empty() {
            out["send"] = json!(send);
        }
        return out;
    }
    // The answer to a search: the reply to the key it was sent with.
    if let Some(id) = m["message_id"].as_str()
        && let Some(i) = state.searches.iter().position(|(k, _)| k == id)
    {
        let (key, kind) = state.searches.remove(i);
        let reply = if m.get("error_code").is_some() {
            json!({ "to": key, "error": "Music Assistant couldn't search" })
        } else {
            json!({ "to": key, "result": { "items": found(&m["result"], &kind) } })
        };
        return json!({ "state": state.to_json(), "replies": [reply] });
    }
    if m.get("error_code").is_some() {
        // A command we sent failed. Say so; the next player_updated event shows the real state.
        if m["message_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("act-"))
        {
            return json!({ "error": "the server refused a command" });
        }
        return json!({});
    }
    match m["event"].as_str() {
        Some("player_added" | "player_updated") => match player(&m["data"]) {
            Some(p) => {
                state.upsert(p);
                state.changed()
            }
            None => json!({}),
        },
        // Something in the library was added, changed or removed: ask for that kind again. Its
        // kind is the item URI's (the event's object) or the item's own; tracks and anything else
        // the library doesn't list are ignored.
        Some("media_item_added" | "media_item_updated" | "media_item_deleted") if state.asked => {
            let from_uri = m["object_id"]
                .as_str()
                .and_then(|u| u.split_once("://"))
                .and_then(|(_, rest)| rest.split('/').next());
            let kind = from_uri
                .or(m["data"]["media_type"].as_str())
                .and_then(|k| LIBRARY.iter().map(|(x, _)| *x).find(|x| *x == k));
            match kind {
                Some(kind) => {
                    let send = ask_library(&mut state, &[kind]);
                    let mut out = json!({ "state": state.to_json() });
                    if !send.is_empty() {
                        out["send"] = json!(send);
                    }
                    out
                }
                None => json!({}),
            }
        }
        Some("player_removed") => {
            let id = m["object_id"].as_str().or(m["data"]["player_id"].as_str());
            match id {
                Some(id) => {
                    state.players.retain(|p| p["id"] != id);
                    state.art.remove(id);
                    state.changed()
                }
                None => json!({}),
            }
        }
        _ => json!({}),
    }
}

/// One server player, as the media_player capability shows it, and its art as the server gave it
/// (only while it is on). Players the server marks as unavailable are shown as off; ones without a
/// usable id are skipped.
fn player(p: &Value) -> Option<(Value, Option<String>)> {
    let id = p["player_id"].as_str().filter(|s| valid_id(s))?;
    let name = [&p["display_name"], &p["name"]]
        .into_iter()
        .find_map(|v| v.as_str().map(clean).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| clean(id));
    let available = p["available"].as_bool().unwrap_or(true);
    let powered = p["powered"].as_bool().unwrap_or(true);
    let state = if !available || !powered {
        "off"
    } else {
        match p["state"].as_str() {
            Some("playing") => "playing",
            Some("paused") => "paused",
            _ => "idle",
        }
    };
    let mut art = None;
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(name));
    out.insert("state".into(), json!(state));
    // Playing along with another player (Music Assistant's sync group): that player's id. Its name
    // is added once every player is known (State::shown_players).
    if let Some(leader) = p["synced_to"].as_str().filter(|s| valid_id(s) && *s != id) {
        out.insert("joined_to".into(), json!(leader));
    }
    if state != "off" {
        let media = &p["current_media"];
        for (from, to) in [("title", "title"), ("artist", "artist"), ("album", "album")] {
            if let Some(s) = media[from].as_str().map(clean).filter(|s| !s.is_empty()) {
                out.insert(to.into(), json!(s));
            }
        }
        if let Some(v) = p["volume_level"].as_f64().filter(|v| v.is_finite()) {
            out.insert("volume".into(), json!(v.clamp(0.0, 100.0).round() as u8));
        }
        art = media["image_url"]
            .as_str()
            .filter(|u| !u.is_empty() && u.len() <= MAX_ART && !u.contains(char::is_control))
            .map(str::to_string);
    }
    Some((Value::Object(out), art))
}

/// One library item, as the capability shows it (`id` is the server's URI, `kind`, `name`, `by`),
/// plus whether it is a favourite. Ones without a usable URI or name are skipped.
fn library_item(it: &Value, kind: &str) -> Option<Value> {
    // Only what play_item can play: a catalog item's URI, never an address.
    let uri = it["uri"].as_str().filter(|u| is_item_uri(u))?;
    let name = it["name"].as_str().map(clean).filter(|s| !s.is_empty())?;
    let mut out = json!({ "id": uri, "name": name, "kind": kind });
    let by = match kind {
        "album" => it["artists"][0]["name"].as_str(),
        "playlist" => it["owner"].as_str(),
        _ => None,
    };
    if let Some(by) = by.map(clean).filter(|s| !s.is_empty()) {
        out["by"] = json!(by);
    }
    if it["favorite"] == true {
        out["favorite"] = json!(true);
    }
    Some(out)
}

/// Schemes that name a location, not the server's catalog: never played (a URL would make the
/// server fetch any address it can reach).
const LOCATION_SCHEMES: [&str; 12] = [
    "http", "https", "file", "ftp", "ftps", "rtsp", "rtmp", "ws", "wss", "smb", "nfs", "data",
];

/// An item URI on the server, `<provider>://<kind>/<id>` (`library://playlist/12`,
/// `spotify--a1b2://track/x`), never a URL. The host checks the same (its `is_item_id`); this is
/// the component's own check.
fn is_item_uri(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let part = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    // A provider's instance is its own id, which Music Assistant may write in either case
    // (`spotify--ZPx9Qk2A`); the provider's name stays lowercase, so no location scheme, in any
    // case, gets through as a name.
    let instance =
        |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    // The provider's name, before any `--`, is never a location scheme: `http--x://` names no
    // catalog, and a fetcher that stopped at the `--` would read it as a web address.
    let (name, inst) = match scheme.split_once("--") {
        Some((name, inst)) => (name, Some(inst)),
        None => (scheme, None),
    };
    let scheme_ok = part(name) && inst.is_none_or(instance) && !LOCATION_SCHEMES.contains(&name);
    let Some((kind, id)) = rest.split_once('/') else {
        return false;
    };
    scheme_ok
        && s.len() <= MAX_URI
        && matches!(kind, "track" | "album" | "artist" | "playlist" | "radio")
        && !id.is_empty()
        && !id.contains(|c: char| c == '@' || c.is_whitespace() || c.is_control())
}

/// The Unicode bidirectional embedding, override and isolate controls, and the marks.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_ID && !s.contains(char::is_control)
}

/// Text from the server: control characters and bidirectional overrides dropped (a name can't
/// reorder what is shown or read after it), surrounding space trimmed, cut to length.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_TEXT)
        .collect()
}

/// What a search found, at most MAX_FOUND items: of the kind asked for, or of every kind in
/// turn (an artist, an album, a track, a playlist, a station, then the next of each), so one
/// kind can't crowd out the rest. Each item is the server's URI, its name, its kind and who it is
/// by; anything without a usable URI or name is left out.
fn found(result: &Value, kind: &str) -> Vec<Value> {
    let lists: Vec<(&str, Vec<Value>)> = KINDS
        .iter()
        .filter(|(k, _)| kind.is_empty() || *k == kind)
        .map(|(k, list)| {
            let items = result[*list]
                .as_array()
                .map(|a| a.iter().filter_map(|i| item(i, k)).collect())
                .unwrap_or_default();
            (*k, items)
        })
        .collect();
    let mut out = Vec::new();
    let longest = lists.iter().map(|(_, l)| l.len()).max().unwrap_or(0);
    'outer: for n in 0..longest {
        for (_, l) in &lists {
            if let Some(i) = l.get(n) {
                out.push(i.clone());
                if out.len() == MAX_FOUND {
                    break 'outer;
                }
            }
        }
    }
    out
}

/// One item the server found, as the library shows items.
fn item(i: &Value, kind: &str) -> Option<Value> {
    // Only what play_item can play: a catalog item's URI, never an address (the host checks the
    // same); anything else is left out rather than failing the whole search.
    let uri = i["uri"].as_str().filter(|u| is_item_uri(u))?;
    let name = i["name"].as_str().map(clean).filter(|s| !s.is_empty())?;
    let mut out = Map::new();
    out.insert("id".into(), json!(uri));
    out.insert("name".into(), json!(name));
    out.insert("kind".into(), json!(kind));
    let by = i["artists"][0]["name"]
        .as_str()
        .or(i["owner"].as_str())
        .map(clean)
        .filter(|s| !s.is_empty());
    if let Some(by) = by {
        out.insert("by".into(), json!(by));
    }
    Some(Value::Object(out))
}

/// `media_player.search`: one `music/search` command, sent with the key the host gave this action
/// as its message id, so the server's answer can be reported back to it.
fn search(mut state: State, v: &Value) -> Value {
    let Some(key) = v["reply"].as_str().filter(|k| !k.is_empty()) else {
        return json!({ "error": "this host can't wait for a search's answer" });
    };
    let params = &v["params"];
    let Some(query) = params["query"].as_str().filter(|q| !q.trim().is_empty()) else {
        return json!({ "error": "say what to search for" });
    };
    let kind = params["kind"].as_str().unwrap_or("").trim().to_lowercase();
    if !kind.is_empty() && !KINDS.iter().any(|(k, _)| *k == kind) {
        return json!({ "error": "kind is one of artist, album, track, playlist or radio" });
    }
    if state.searches.len() >= MAX_SEARCHES {
        state.searches.remove(0);
    }
    state.searches.push((key.to_string(), kind));
    json!({
        "state": state.to_json(),
        "send": [json!({
            "message_id": key,
            "command": "music/search",
            "args": { "search_query": query, "limit": MAX_FOUND },
        })
        .to_string()],
    })
}

/// A media intent: one command to the server. Only players the component knows are addressed.
fn act(mut state: State, v: &Value) -> Value {
    let intent = v["intent"].as_str().unwrap_or("");
    let params = &v["params"];
    if intent == "media_player.search" {
        return search(state, v);
    }
    let Some(player) = params["player"].as_str() else {
        return json!({ "error": "no player given" });
    };
    if !state.players.iter().any(|p| p["id"] == player) {
        return json!({ "error": "no such player" });
    }
    let (command, mut args) = match intent {
        "media_player.play" => ("players/cmd/play", Map::new()),
        "media_player.pause" => ("players/cmd/pause", Map::new()),
        "media_player.next" => ("players/cmd/next", Map::new()),
        "media_player.previous" => ("players/cmd/previous", Map::new()),
        // Play along with another player (Music Assistant's sync group, `players/cmd/group`): the
        // player joins the leader's group. Both must be players the component knows.
        "media_player.join" => {
            let Some(leader) = params["leader"].as_str() else {
                return json!({ "error": "say which speaker to join" });
            };
            if leader == player {
                return json!({ "error": "a speaker can't join itself" });
            }
            if !state.players.iter().any(|p| p["id"] == leader) {
                return json!({ "error": "no such player to join" });
            }
            let mut a = Map::new();
            a.insert("target_player".into(), json!(leader));
            ("players/cmd/group", a)
        }
        // Stop playing along: the player leaves whatever group it is in (`players/cmd/ungroup`).
        "media_player.leave" => ("players/cmd/ungroup", Map::new()),
        "media_player.set_volume" => {
            let volume = params["volume"]
                .as_f64()
                .or_else(|| {
                    params["volume"]
                        .as_str()
                        .and_then(|s| s.trim().parse().ok())
                })
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));
            let Some(volume) = volume else {
                return json!({ "error": "volume must be 0 to 100" });
            };
            let mut a = Map::new();
            a.insert("volume_level".into(), json!(volume.round() as u8));
            ("players/cmd/volume_set", a)
        }
        // D47: play an item (its URI on the server, from the library or a search) on the player,
        // in place of what it was playing.
        "media_player.play_item" => {
            let item = params["item"].as_str().filter(|u| is_item_uri(u));
            let Some(item) = item else {
                return json!({ "error": "give the item's id on the server" });
            };
            let id = state.next;
            state.next += 1;
            let args = json!({ "queue_id": player, "media": item, "option": "replace" });
            return json!({
                "state": state.to_json(),
                "send": [json!({ "message_id": format!("act-{id}"), "command": "player_queues/play_media", "args": args }).to_string()],
            });
        }
        _ => return json!({ "error": "this integration doesn't do that" }),
    };
    args.insert("player_id".into(), json!(player));
    let id = state.next;
    state.next += 1;
    json!({
        "state": state.to_json(),
        "send": [json!({ "message_id": format!("act-{id}"), "command": command, "args": args }).to_string()],
    })
}

#[cfg(target_arch = "wasm32")]
mod guest {
    wit_bindgen::generate!({ world: "integration", path: "wit" });

    struct MusicAssistant;

    impl Guest for MusicAssistant {
        fn render(input: String) -> String {
            super::handle(&input)
        }
    }

    export!(MusicAssistant);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(state: &Value, input: Value) -> Value {
        let mut input = input;
        input["state"] = state.clone();
        serde_json::from_str(&handle(&input.to_string())).unwrap()
    }

    fn item(uri: &str, name: &str, favourite: bool) -> Value {
        json!({ "item_id": "1", "provider": "library", "uri": uri, "name": name,
                "favorite": favourite, "owner": "Invented owner",
                "artists": [{ "name": "The Sample Quartet" }] })
    }

    #[test]
    fn the_library_is_asked_for_once_and_shown_favourites_first() {
        let out = call(&Value::Null, json!({ "op": "open" }));
        let ok = json!({ "message_id": "auth", "result": { "authenticated": true } });
        let out = call(
            &out["state"],
            json!({ "op": "message", "text": ok.to_string() }),
        );
        let sent: Vec<Value> = out["send"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| serde_json::from_str(f.as_str().unwrap()).unwrap())
            .collect();
        let commands: Vec<&str> = sent
            .iter()
            .map(|f| f["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            commands,
            [
                "players/all",
                "music/playlists/library_items",
                "music/albums/library_items",
                "music/artists/library_items",
                "music/radios/library_items",
            ]
        );
        assert_eq!(
            sent[1]["args"],
            json!({ "limit": MAX_LIBRARY, "order_by": LIBRARY_ORDER })
        );

        let mut state = out["state"].clone();
        let answer =
            |id: &str, items: Value| json!({ "message_id": id, "result": items }).to_string();
        let out = call(
            &state,
            json!({ "op": "messages", "texts": [
                answer("library-album", json!([item("library://album/7", "Indoor Weather", false)])),
                answer("library-playlist", json!([
                    item("spotify://playlist/abc", "Morning", false),
                    item("library://playlist/2", "Dinner", true),
                    { "uri": "nothing-here", "name": "No URI" },
                    { "uri": "http://192.0.2.1/stream", "name": "An address" },
                    { "uri": "library://playlist/3", "name": "  " },
                ])),
                answer("library-radio", json!([item("library://radio/1", "Coast FM", true)])),
                json!({ "message_id": "library-artist", "error_code": 12, "details": "no" }).to_string(),
            ] }),
        );
        state = out["state"].clone();
        assert_eq!(
            out["data"]["media_player"]["library"],
            json!([
                { "id": "library://playlist/2", "name": "Dinner", "kind": "playlist", "by": "Invented owner" },
                { "id": "library://radio/1", "name": "Coast FM", "kind": "radio" },
                { "id": "spotify://playlist/abc", "name": "Morning", "kind": "playlist", "by": "Invented owner" },
                { "id": "library://album/7", "name": "Indoor Weather", "kind": "album", "by": "The Sample Quartet" },
            ])
        );
        // A dropped link keeps the library; asking again only on a new connection.
        let out = call(&state, json!({ "op": "closed" }));
        assert_eq!(
            out["data"]["media_player"]["library"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }

    #[test]
    fn a_repeated_item_shows_once_and_names_lose_bidi_overrides() {
        let state = State {
            asked: true,
            ..Default::default()
        };
        let text = json!({ "message_id": "library-playlist", "result": [
            item("library://playlist/1", "Mor\u{202E}gninn", false),
            item("library://playlist/1", "Again", false),
        ] })
        .to_string();
        let out = call(&state.to_json(), json!({ "op": "message", "text": text }));
        let lib = out["data"]["media_player"]["library"].as_array().unwrap();
        assert_eq!(lib.len(), 1, "{lib:?}");
        assert_eq!(lib[0]["name"], "Morgninn");
    }

    #[test]
    fn the_library_is_bounded() {
        let mut state = State::default();
        let many: Vec<Value> = (0..300)
            .map(|i| {
                item(
                    &format!("library://playlist/{i}"),
                    &format!("P{i}"),
                    i % 2 == 0,
                )
            })
            .collect();
        let text = json!({ "message_id": "library-playlist", "result": many }).to_string();
        state.asked = true;
        let out = call(&state.to_json(), json!({ "op": "message", "text": text }));
        let lib = out["data"]["media_player"]["library"].as_array().unwrap();
        assert_eq!(lib.len(), MAX_LIBRARY);
    }
}
