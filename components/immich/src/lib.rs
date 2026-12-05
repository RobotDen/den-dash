//! Den Dash's Immich integration, as a component. The host fetches from the Immich address an
//! admin bound (a local_url setting, with the API key added host-side) and hands the answers here;
//! this turns them into the photos capability's data. Pictures themselves are served by the
//! portal at /media/<binding>/<id> (the host fetches them when a display asks); this only lists
//! them. It never sees the API key, the network or files.
//!
//! Rounds of one poll (the host's op "fetched", with "round"):
//! 1. /api/albums (the manifest's poll path): pick the albums (the "albums" setting names them;
//!    all of them, up to [MAX_ALBUMS], when it's empty) and ask for each album's assets and for
//!    today's memories ("on this day").
//! 2. The albums' assets and the memories: the photos. Memories are asked for with `for` as a
//!    plain date, as Immich 3.2 and later require; an Immich that answers 400 to that (older
//!    versions took a date and time) is asked again with the time, and one too old for
//!    /api/memories (404) is asked for its older memory lane instead, and
//! 3. that answer completes the photos.
//!
//! Memories never fail the binding: when they can't be read (an error, a refusal, an API key
//! without the memory permission), the albums' photos still show, there is no "on this day", and
//! the answer carries the note [`MEMORIES_UNAVAILABLE`] for Settings.

use serde_json::{Map, Value, json};

/// The most albums read in one poll.
pub const MAX_ALBUMS: usize = 10;
/// The most photos listed, unless the "max_photos" setting asks for fewer.
pub const MAX_PHOTOS: usize = 500;
const DEFAULT_PHOTOS: usize = 100;
/// The synthetic album "on this day" photos are listed under.
pub const ON_THIS_DAY: &str = "on-this-day";
/// The note an answer carries when the albums were read but the memories couldn't be.
pub const MEMORIES_UNAVAILABLE: &str = "memories unavailable";

pub fn handle(input: &str) -> String {
    let out = match serde_json::from_str::<Value>(input) {
        Ok(v) => match v["op"].as_str() {
            Some("fetched") => fetched(&v).unwrap_or_else(|e| json!({ "error": cut(&e) })),
            Some(_) => json!({}),
            None => json!({ "error": "no op" }),
        },
        Err(_) => json!({ "error": "the input is not JSON" }),
    };
    out.to_string()
}

fn cut(s: &str) -> String {
    s.chars().take(300).collect()
}

/// A response's body as JSON, or why not (never the address: responses don't carry it).
fn body(r: &Value, what: &str) -> Result<Value, String> {
    if let Some(e) = r["error"].as_str() {
        return Err(format!("Immich: {what}: {e}"));
    }
    match r["status"].as_u64() {
        Some(200) => {}
        Some(401 | 403) => return Err(format!("Immich refused the API key ({what})")),
        Some(s) => return Err(format!("Immich: {what}: HTTP {s}")),
        None => return Err(format!("Immich: {what}: no answer")),
    }
    serde_json::from_str(r["body"].as_str().unwrap_or(""))
        .map_err(|_| format!("Immich: {what}: the answer is not JSON"))
}

fn by_path<'a>(v: &'a Value, prefix: &str) -> Vec<&'a Value> {
    v["responses"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| r["path"].as_str().is_some_and(|p| p.starts_with(prefix)))
                .collect()
        })
        .unwrap_or_default()
}

/// Today's date in the household's zone (UTC when unset or unknown).
fn today(v: &Value) -> Option<jiff::civil::Date> {
    let now: jiff::Timestamp = v["now"].as_str()?.parse().ok()?;
    let tz = v["settings"]["time_zone"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| jiff::tz::TimeZone::get(s).ok())
        .unwrap_or(jiff::tz::TimeZone::UTC);
    Some(tz.to_datetime(now).date())
}

fn fetched(v: &Value) -> Result<Value, String> {
    let round = v["round"].as_u64().unwrap_or(1);
    let s = &v["settings"];
    match round {
        1 => {
            let r = by_path(v, "/api/albums")
                .into_iter()
                .next()
                .ok_or("Immich: no album list")?;
            let all = body(r, "listing albums")?;
            let wanted: Vec<String> = s["albums"]
                .as_str()
                .unwrap_or("")
                .split(',')
                .map(|a| a.trim().to_lowercase())
                .filter(|a| !a.is_empty())
                .collect();
            let mut albums: Vec<(String, String)> = all
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|a| {
                    Some((
                        a["id"].as_str()?.to_string(),
                        a["albumName"].as_str()?.trim().to_string(),
                    ))
                })
                .filter(|(id, name)| ok_id(id) && !name.is_empty())
                .filter(|(_, name)| wanted.is_empty() || wanted.contains(&name.to_lowercase()))
                .collect();
            albums.sort_by_key(|a| a.1.to_lowercase());
            albums.truncate(MAX_ALBUMS);
            let date = today(v).ok_or("now is not an RFC 3339 time")?;
            let mut fetch: Vec<Value> = albums
                .iter()
                .map(|(id, _)| json!({ "setting": "address", "path": format!("/api/albums/{id}?withoutAssets=false") }))
                .collect();
            fetch.push(json!({ "setting": "address", "path": memories_path(date, false) }));
            let names: Map<String, Value> = albums
                .into_iter()
                .map(|(id, n)| (id, Value::String(n)))
                .collect();
            Ok(json!({ "state": { "albums": names }, "fetch": fetch }))
        }
        2 | 3 => {
            let names = v["state"]["albums"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let mut photos = Photos::new(s);
            // On this day comes first: it is what a picture frame shows today.
            let memories = by_path(v, "/api/memories")
                .into_iter()
                .next()
                .or_else(|| by_path(v, "/api/assets/memory-lane").into_iter().next());
            let status = memories.and_then(|m| m["status"].as_u64());
            if round == 2 && matches!(status, Some(400 | 404)) {
                // An Immich before 3.2 (400: `for` wants a date and time) is asked again; one too
                // old for /api/memories (404) is asked for its memory lane. The albums' photos are
                // carried over to the next round.
                let date = today(v).ok_or("now is not an RFC 3339 time")?;
                let carried: Vec<Value> = by_path(v, "/api/albums/").into_iter().cloned().collect();
                let path = if status == Some(400) {
                    memories_path(date, true)
                } else {
                    format!(
                        "/api/assets/memory-lane?day={}&month={}",
                        date.day(),
                        date.month()
                    )
                };
                return Ok(json!({
                    "state": { "albums": names, "carried": carried_photos(&carried, &names, s)? },
                    "fetch": [{ "setting": "address", "path": path }],
                }));
            }
            // Quietly: a memories answer that can't be read leaves the albums as they are.
            let mut note = None;
            match memories.map(memory_assets) {
                Some(Some(assets)) => {
                    for a in &assets {
                        photos.add(a, ON_THIS_DAY);
                    }
                }
                Some(None) => note = Some(MEMORIES_UNAVAILABLE),
                None => {}
            }
            if round == 3 {
                for p in v["state"]["carried"].as_array().into_iter().flatten() {
                    photos.push_ready(p.clone());
                }
            } else {
                for p in carried_photos(
                    &by_path(v, "/api/albums/")
                        .into_iter()
                        .cloned()
                        .collect::<Vec<_>>(),
                    &names,
                    s,
                )? {
                    photos.push_ready(p);
                }
            }
            let mut albums: Vec<Value> = Vec::new();
            if photos.has_on_this_day {
                albums.push(json!({ "id": ON_THIS_DAY, "name": "On this day" }));
            }
            albums.extend(names.iter().map(|(id, n)| json!({ "id": id, "name": n })));
            let mut out = json!({ "data": { "photos": { "albums": albums, "photos": photos.list } }, "state": { "albums": names } });
            if let Some(n) = note {
                out["note"] = json!(n);
            }
            Ok(out)
        }
        _ => Ok(json!({})),
    }
}

/// Where today's memories are asked for. Immich 3.2 and later take `for` as a plain date
/// (YYYY-MM-DD) and answer 400 to anything else; before that, it was a date and time.
fn memories_path(date: jiff::civil::Date, with_time: bool) -> String {
    if with_time {
        format!("/api/memories?for={date}T00%3A00%3A00.000Z&type=on_this_day")
    } else {
        format!("/api/memories?for={date}&type=on_this_day")
    }
}

/// The assets of a memories (or memory lane) answer: a list of memories, each with its assets.
/// `None` when it can't be read, for whatever reason; the caller carries on without them.
fn memory_assets(r: &Value) -> Option<Vec<Value>> {
    let m = body(r, "reading memories").ok()?;
    Some(
        m.as_array()?
            .iter()
            .flat_map(|memory| memory["assets"].as_array().cloned().unwrap_or_default())
            .collect(),
    )
}

/// The photos of the albums' answers, in the capability's shape.
fn carried_photos(
    responses: &[Value],
    names: &Map<String, Value>,
    s: &Value,
) -> Result<Vec<Value>, String> {
    let mut photos = Photos::new(s);
    for r in responses {
        let Some(id) = r["path"]
            .as_str()
            .and_then(|p| p.strip_prefix("/api/albums/"))
            .map(|p| p.split('?').next().unwrap_or(p))
        else {
            continue;
        };
        if !names.contains_key(id) {
            continue;
        }
        let album = body(r, "reading an album")?;
        for a in album["assets"].as_array().into_iter().flatten() {
            photos.add(a, id);
        }
    }
    Ok(photos.list)
}

struct Photos {
    list: Vec<Value>,
    seen: std::collections::HashSet<String>,
    max: usize,
    has_on_this_day: bool,
}

impl Photos {
    fn new(s: &Value) -> Self {
        let max = s["max_photos"]
            .as_f64()
            .map(|n| n.clamp(1.0, MAX_PHOTOS as f64) as usize)
            .unwrap_or(DEFAULT_PHOTOS);
        Photos {
            list: Vec::new(),
            seen: Default::default(),
            max,
            has_on_this_day: false,
        }
    }

    fn push_ready(&mut self, p: Value) {
        let Some(id) = p["id"].as_str().map(str::to_string) else {
            return;
        };
        if self.list.len() < self.max && self.seen.insert(id) {
            self.list.push(p);
        }
    }

    /// One Immich asset, if it is a picture that belongs on a display.
    fn add(&mut self, a: &Value, album: &str) {
        if self.list.len() >= self.max {
            return;
        }
        let Some(id) = a["id"].as_str().filter(|i| ok_id(i)) else {
            return;
        };
        if a["type"].as_str() != Some("IMAGE")
            || a["isTrashed"].as_bool() == Some(true)
            || a["isArchived"].as_bool() == Some(true)
        {
            return;
        }
        if !self.seen.insert(id.to_string()) {
            return;
        }
        let exif = &a["exifInfo"];
        let dim = |k: &str| exif[k].as_u64().filter(|n| *n <= 100_000).unwrap_or(0) as u32;
        // EXIF orientations 5 to 8 turn the picture a quarter: the displayed size swaps.
        let turned = matches!(
            exif["orientation"]
                .as_str()
                .and_then(|o| o.parse::<u8>().ok())
                .or(exif["orientation"].as_u64().map(|o| o as u8)),
            Some(5..=8)
        );
        let (w, h) = if turned {
            (dim("exifImageHeight"), dim("exifImageWidth"))
        } else {
            (dim("exifImageWidth"), dim("exifImageHeight"))
        };
        let mut p = json!({ "id": id, "album": album, "width": w, "height": h });
        if let Some(t) = a["fileCreatedAt"]
            .as_str()
            .filter(|t| t.parse::<jiff::Timestamp>().is_ok())
        {
            p["taken_at"] = json!(t);
        }
        if let Some(c) = exif["description"]
            .as_str()
            .map(|c| c.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|c| !c.is_empty())
        {
            p["caption"] = json!(c.chars().take(200).collect::<String>());
        }
        if album == ON_THIS_DAY {
            self.has_on_this_day = true;
        }
        self.list.push(p);
    }
}

/// An id safe in a path and a portal address: 1 to 100 of A-Z, a-z, 0-9, - and _.
fn ok_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(target_arch = "wasm32")]
mod guest {
    wit_bindgen::generate!({ world: "integration", path: "wit" });

    struct Immich;

    impl Guest for Immich {
        fn render(input: String) -> String {
            super::handle(&input)
        }
    }

    export!(Immich);
}
