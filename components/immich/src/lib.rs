//! Den Dash's Immich integration, as a component. The host fetches from the Immich address an
//! admin bound (a local_url setting, with the API key added host-side) and hands the answers here;
//! this turns them into the photos capability's data. Pictures themselves are served by the
//! portal at /media/<binding>/<id> (the host fetches them when a display asks); this only lists
//! them. It never sees the API key, the network or files.
//!
//! Rounds of one poll (the host's op "fetched", with "round"). A poll costs the same number of
//! requests, and about the same bytes, with ten photos or a hundred thousand:
//! 1. /api/albums (the manifest's poll path): pick the albums (the "albums" setting names them;
//!    all of them, up to [MAX_ALBUMS], when it's empty) and ask for each album's months
//!    (`/api/timeline/buckets`: a month and a count each) and for today's memories ("on this day").
//!    Immich 3 no longer lists an album's assets with the album.
//! 2. Pick up to [MAX_MONTHS] of those months at random, weighted by their counts, afresh each poll,
//!    and ask for each (`/api/timeline/bucket`: one month, in compact columns). Memories are read
//!    here: asked with `for` as a plain date, as Immich 3.2 and later require; an Immich that
//!    answers 400 to that (older versions took a date and time) is asked again with the time, and
//!    one too old for /api/memories (404) is asked for its older memory lane. An Immich older than
//!    the compact timeline (1.133) answers the months list with 400 or 404: its albums are asked
//!    for with their assets, as they still carry them there.
//! 3. A share of the photos from each month, at random: pictures, and short clips (D52: videos of at
//!    most [MAX_CLIP_SECONDS] seconds), never trashed or archived, and no screenshots or screen
//!    recordings unless the binding's "leave_out_screenshots" setting says "no" (see
//!    [`screen_shaped`], [`screenshot_asset`] and [`screen_recording`]). Pictures are served at
//!    preview or thumbnail size, never originals; a clip's still is its thumbnail, and the clip
//!    plays from Immich's playback stream, through the portal.
//! 4. Only when a month gave clips: the timeline doesn't say how big a clip is, so up to
//!    [MAX_CLIP_CHECKS] of them are asked for (`/api/assets/{id}`) and kept only if they are a
//!    video of at most 1080p and [MAX_CLIP_SECONDS] seconds, and (with screenshots left out) not a
//!    screen recording. The others are left out of this poll.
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
/// The most months read in one poll: each a single request, so a refresh costs the same with ten
/// photos or a hundred thousand.
pub const MAX_MONTHS: usize = 6;
/// A month with more assets than this is passed over (its answer could outgrow what the host
/// reads).
pub const MAX_MONTH_ASSETS: u64 = 20_000;
/// The synthetic album "on this day" photos are listed under.
pub const ON_THIS_DAY: &str = "on-this-day";
/// The note an answer carries when the albums were read but the memories couldn't be.
pub const MEMORIES_UNAVAILABLE: &str = "memories unavailable";
/// The note an answer carries when no album is named and the library has no favourites.
pub const NO_FAVOURITES: &str = "no favourites";
/// The source of the photos when no album is named: the library's favourites (the default) ...
pub const FAVOURITES: &str = "favourites";
/// ... or, when the binding's "without_albums" setting chooses it, the whole library.
pub const LIBRARY: &str = "library";
/// A picture narrower than this (width / height) is screen-shaped: taller than 9:16, as a phone's
/// screen is (18:9 is 0.5, 9:19.5 about 0.46). The line sits a little past 9:16 (0.5625), because
/// Immich rounds the ratio to three places (0.562 or 0.563), so a 9:16 camera photo always stays.
pub const SCREEN_TALL: f64 = 0.55;
/// ... or wider than this: the same line on its side (about 1.82), past a camera's 16:9 (1.78).
pub const SCREEN_WIDE: f64 = 1.0 / SCREEN_TALL;
/// The longest clip listed (D52): longer ones are left out.
pub const MAX_CLIP_SECONDS: u64 = 180;
/// The largest clip listed: its long side and its short side (1080p).
pub const MAX_CLIP_LONG_SIDE: u64 = 1920;
/// See [`MAX_CLIP_LONG_SIDE`].
pub const MAX_CLIP_SHORT_SIDE: u64 = 1080;
/// The most timeline clips checked in one poll (one request each): the rest wait for a later poll.
pub const MAX_CLIP_CHECKS: usize = 8;
/// What marks a timeline clip whose size isn't known yet, until round 4 checks it. Never in an
/// answer.
const UNCHECKED: &str = "_unchecked";

/// A clip's length in whole seconds (rounded up), from Immich's "H:MM:SS.ffffff". `None` when it
/// doesn't read as one.
pub fn clip_seconds(d: &str) -> Option<u64> {
    let mut parts = d.trim().split(':');
    let (h, m, rest) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let (h, m): (u64, u64) = (h.parse().ok()?, m.parse().ok()?);
    let secs: f64 = rest.parse().ok()?;
    if !secs.is_finite() || !(0.0..60.0).contains(&secs) || m >= 60 || h > 24 {
        return None;
    }
    Some(h * 3600 + m * 60 + secs.ceil() as u64)
}

/// Whether a clip of `seconds` is one to list: of some length, and at most [MAX_CLIP_SECONDS].
fn clip_length_ok(seconds: Option<u64>) -> Option<u64> {
    seconds.filter(|s| (1..=MAX_CLIP_SECONDS).contains(s))
}

/// Whether a clip of `w` by `h` is at most 1080p (either way up). An unknown size is not.
pub fn clip_size_ok(w: u64, h: u64) -> bool {
    w > 0 && h > 0 && w.max(h) <= MAX_CLIP_LONG_SIDE && w.min(h) <= MAX_CLIP_SHORT_SIDE
}

/// Whether a full Immich asset that is a video is a screen recording: named like one (as phones
/// and computers name them), or screen-shaped with neither a camera make nor a place, as a
/// screenshot is told.
pub fn screen_recording(a: &Value) -> bool {
    let name = a["originalFileName"].as_str().unwrap_or("").to_lowercase();
    let named = [
        "screen recording",
        "screen_recording",
        "screenrecord",
        "screencast",
        "rpreplay",
        "screen-",
    ]
    .iter()
    .any(|p| name.starts_with(p));
    named || screenshot_asset(a)
}

/// A full Immich asset's length in seconds if it is a clip to list: a video of some length up to
/// [MAX_CLIP_SECONDS], at most 1080p by its EXIF size, and (with `no_shots`) not a screen recording.
pub fn clip_checked(a: &Value, no_shots: bool) -> Option<u64> {
    if a["type"].as_str() != Some("VIDEO") || (no_shots && screen_recording(a)) {
        return None;
    }
    let (w, h) = clip_size(a);
    if !clip_size_ok(w, h) {
        return None;
    }
    clip_length_ok(a["duration"].as_str().and_then(clip_seconds))
}

/// A full asset's size: its EXIF size, or (Immich 3) the asset's own `width` and `height`.
fn clip_size(a: &Value) -> (u64, u64) {
    let exif = &a["exifInfo"];
    let from =
        |v: &Value, w: &str, h: &str| (v[w].as_u64().unwrap_or(0), v[h].as_u64().unwrap_or(0));
    match from(exif, "exifImageWidth", "exifImageHeight") {
        (w, h) if w > 0 && h > 0 => (w, h),
        _ => from(a, "width", "height"),
    }
}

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

/// The household's zone (UTC when unset or unknown).
fn zone(v: &Value) -> jiff::tz::TimeZone {
    v["settings"]["time_zone"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| jiff::tz::TimeZone::get(s).ok())
        .unwrap_or(jiff::tz::TimeZone::UTC)
}

/// Today's date in the household's zone.
fn today(v: &Value) -> Option<jiff::civil::Date> {
    let now: jiff::Timestamp = v["now"].as_str()?.parse().ok()?;
    Some(zone(v).to_datetime(now).date())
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
            // No album named: the library's favourites, or the whole library if the binding says so
            // (it can show anything in it).
            // An Immich before the compact timeline can't filter by favourites: it is shown these
            // albums instead, as it was before favourites (round 2).
            let mut fallback = Map::new();
            if wanted.is_empty() {
                for (id, n) in &albums {
                    fallback.insert(id.clone(), Value::String(n.clone()));
                }
                albums = vec![if s["without_albums"].as_str() == Some("whole library") {
                    (LIBRARY.to_string(), "Whole library".to_string())
                } else {
                    (FAVOURITES.to_string(), "Favourites".to_string())
                }];
            }
            let date = today(v).ok_or("now is not an RFC 3339 time")?;
            // Each album's months (a short list, whatever the album's size), then a few of them.
            let mut fetch: Vec<Value> = albums
                .iter()
                .map(|(id, _)| json!({ "setting": "address", "path": buckets_path(id) }))
                .collect();
            fetch.push(json!({ "setting": "address", "path": memories_path(date, false) }));
            let names: Map<String, Value> = albums
                .into_iter()
                .map(|(id, n)| (id, Value::String(n)))
                .collect();
            Ok(json!({ "state": { "albums": names, "fallback": fallback }, "fetch": fetch }))
        }
        2 => {
            let mut names = v["state"]["albums"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let max = max_photos(s);
            let date = today(v).ok_or("now is not an RFC 3339 time")?;
            let mut fetch: Vec<Value> = Vec::new();
            // The months to read: weighted by how many photos each holds, chosen afresh each poll.
            let mut months: Vec<(String, String, u64)> = Vec::new();
            let mut no_favourites = names.contains_key(FAVOURITES);
            for r in by_path(v, "/api/timeline/buckets") {
                let Some(album) = source_of(r["path"].as_str().unwrap_or("")) else {
                    continue;
                };
                if !names.contains_key(&album) {
                    continue;
                }
                match r["status"].as_u64() {
                    // An Immich before the columnar timeline (1.133): its albums still carry
                    // their assets.
                    Some(400 | 404) if album != FAVOURITES && album != LIBRARY => fetch
                        .push(json!({ "setting": "address",
                            "path": format!("/api/albums/{album}?withoutAssets=false") })),
                    // Favourites or the whole library on an Immich before 1.133: its albums, read as
                    // before (each with its assets), in their place.
                    Some(400 | 404) => {
                        no_favourites = false;
                        names.remove(&album);
                        for (id, n) in v["state"]["fallback"].as_object().into_iter().flatten() {
                            if ok_id(id) && !names.contains_key(id) {
                                names.insert(id.clone(), n.clone());
                                fetch.push(json!({ "setting": "address",
                                    "path": format!("/api/albums/{id}?withoutAssets=false") }));
                            }
                        }
                    }
                    _ => {
                        let list = body(r, "listing an album's months")?;
                        for b in list.as_array().into_iter().flatten() {
                            if let (Some(t), Some(n)) =
                                (b["timeBucket"].as_str(), b["count"].as_u64())
                                && n > 0
                                && n <= MAX_MONTH_ASSETS
                                && t.len() <= 40
                            {
                                months.push((album.clone(), t.to_string(), n));
                                if album == FAVOURITES {
                                    no_favourites = false;
                                }
                            }
                        }
                    }
                }
            }
            let mut rng = Rng::seeded(v["now"].as_str().unwrap_or(""));
            for (album, t, _) in rng.weighted_picks(months, MAX_MONTHS) {
                fetch.push(json!({ "setting": "address", "path": bucket_path(&album, &t) }));
            }
            // Today's memories: read now, or asked once more (see memories_path).
            let memories = by_path(v, "/api/memories").into_iter().next();
            let status = memories.and_then(|m| m["status"].as_u64());
            let mut on_this_day = Photos::with_max(max).leaving_out_screenshots(s);
            let mut note = None;
            match status {
                Some(400) => {
                    fetch.push(json!({ "setting": "address", "path": memories_path(date, true) }))
                }
                Some(404) => fetch.push(json!({ "setting": "address", "path": format!(
                    "/api/assets/memory-lane?day={}&month={}", date.day(), date.month()) })),
                _ => match memories.map(memory_assets) {
                    Some(Some(assets)) => {
                        for a in &assets {
                            on_this_day.add(a, ON_THIS_DAY);
                        }
                    }
                    Some(None) => note = Some(MEMORIES_UNAVAILABLE),
                    None => {}
                },
            }
            // Nothing named and no favourites: Settings says what to do (and the card, calmly).
            if no_favourites {
                note = Some(NO_FAVOURITES);
            }
            let state = json!({ "albums": names, "memories": on_this_day.list,
                                "note": note, "seed": rng.0.to_string() });
            if fetch.is_empty() {
                return Ok(answer(&names, on_this_day.list, Vec::new(), note, max));
            }
            Ok(json!({ "state": state, "fetch": fetch }))
        }
        3 => {
            let st = &v["state"];
            let names = st["albums"].as_object().cloned().unwrap_or_default();
            let max = max_photos(s);
            let mut note: Option<&str> = match st["note"].as_str() {
                Some(NO_FAVOURITES) => Some(NO_FAVOURITES),
                Some(_) => Some(MEMORIES_UNAVAILABLE),
                None => None,
            };
            let mut on_this_day: Vec<Value> =
                st["memories"].as_array().cloned().unwrap_or_default();
            // A memories answer asked again in this round.
            let again = by_path(v, "/api/memories")
                .into_iter()
                .next()
                .or_else(|| by_path(v, "/api/assets/memory-lane").into_iter().next());
            if let Some(m) = again {
                let mut p = Photos::with_max(max).leaving_out_screenshots(s);
                match memory_assets(m) {
                    Some(assets) => assets.iter().for_each(|a| p.add(a, ON_THIS_DAY)),
                    None if note.is_none() => note = Some(MEMORIES_UNAVAILABLE),
                    None => {}
                }
                on_this_day = p.list;
            }
            let mut rng = Rng(st["seed"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1));
            let mut album_photos: Vec<Value> = Vec::new();
            // The months read: a share of the photos from each, at random, pictures only.
            let months = by_path(v, "/api/timeline/bucket?");
            let room = max.saturating_sub(on_this_day.len());
            let tz = zone(v);
            let shots = leave_out_screenshots(s);
            for (i, r) in months.iter().enumerate() {
                let Some(album) = source_of(r["path"].as_str().unwrap_or("")) else {
                    continue;
                };
                let name = names
                    .get(&album)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !names.contains_key(&album) {
                    continue;
                }
                // A month that can't be read is left out; the others still show.
                let Ok(b) = body(r, "reading a month") else {
                    continue;
                };
                let left = months.len() - i;
                let share = (room.saturating_sub(album_photos.len())).div_ceil(left);
                album_photos.extend(month_photos(&b, &album, &name, &tz, share, shots, &mut rng));
            }
            // An older Immich's albums, with their assets.
            album_photos.extend(carried_photos(
                &by_path(v, "/api/albums/")
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                &names,
                s,
            )?);
            let out = answer(&names, on_this_day, album_photos, note, max);
            Ok(ask_clip_sizes(out))
        }
        // Round 4: the clips whose size round 3 asked for.
        4 => {
            let mut out = v["state"]["answer"].clone();
            if !out.is_object() {
                return Ok(json!({}));
            }
            let no_shots = leave_out_screenshots(s);
            if let Some(list) = out["data"]["photos"]["photos"].as_array_mut() {
                list.retain_mut(|p| {
                    if p.get(UNCHECKED).is_none() {
                        return true;
                    }
                    let id = p["id"].as_str().unwrap_or("").to_string();
                    let asked = format!("/api/assets/{id}");
                    let checked = by_path(v, &asked)
                        .into_iter()
                        .find(|r| r["path"].as_str() == Some(asked.as_str()))
                        .and_then(|r| body(r, "reading a clip").ok())
                        .and_then(|a| clip_checked(&a, no_shots).map(|secs| (a, secs)));
                    let Some((a, secs)) = checked else {
                        return false;
                    };
                    let (w, h) = clip_size(&a);
                    p["clip"] = json!({ "seconds": secs });
                    p["width"] = json!(w);
                    p["height"] = json!(h);
                    if let Some(o) = p.as_object_mut() {
                        o.remove(UNCHECKED);
                    }
                    true
                });
            }
            Ok(out)
        }
        _ => Ok(json!({})),
    }
}

/// The poll's answer: on this day first, then the albums' photos, at most `max`.
fn answer(
    names: &Map<String, Value>,
    on_this_day: Vec<Value>,
    album_photos: Vec<Value>,
    note: Option<&str>,
    max: usize,
) -> Value {
    let mut photos = Photos::with_max(max);
    let has_on_this_day = !on_this_day.is_empty();
    for p in on_this_day.into_iter().chain(album_photos) {
        photos.push_ready(p);
    }
    let mut albums: Vec<Value> = Vec::new();
    if has_on_this_day {
        albums.push(json!({ "id": ON_THIS_DAY, "name": "On this day" }));
    }
    albums.extend(names.iter().map(|(id, n)| json!({ "id": id, "name": n })));
    let mut out = json!({ "data": { "photos": { "albums": albums, "photos": photos.list } },
                          "state": { "albums": names } });
    if let Some(n) = note {
        out["note"] = json!(n);
    }
    out
}

/// The answer as round 3 made it, or, when it lists timeline clips whose size isn't known, a
/// round 4 that asks for up to [MAX_CLIP_CHECKS] of them; any others are left out of this poll.
fn ask_clip_sizes(mut out: Value) -> Value {
    let Some(list) = out["data"]["photos"]["photos"].as_array_mut() else {
        return out;
    };
    let mut asked: Vec<String> = Vec::new();
    list.retain(|p| {
        if p.get(UNCHECKED).is_none() {
            return true;
        }
        if asked.len() >= MAX_CLIP_CHECKS {
            return false;
        }
        match p["id"].as_str() {
            Some(id) if ok_id(id) => {
                asked.push(id.to_string());
                true
            }
            _ => false,
        }
    });
    if asked.is_empty() {
        return out;
    }
    let fetch: Vec<Value> = asked
        .iter()
        .map(|id| json!({ "setting": "address", "path": format!("/api/assets/{id}") }))
        .collect();
    json!({ "state": { "answer": out }, "fetch": fetch })
}

/// Whether screenshots are left out: unless the "leave_out_screenshots" setting says "no" (a
/// binding made before the setting leaves them out too).
fn leave_out_screenshots(s: &Value) -> bool {
    s["leave_out_screenshots"].as_str().map(str::trim) != Some("no")
}

/// A shape no camera takes but a screen has: taller than 9:16 or wider than 16:9.
pub fn screen_shaped(ratio: f64) -> bool {
    ratio.is_finite() && ratio > 0.0 && (ratio < SCREEN_TALL || ratio > SCREEN_WIDE)
}

/// Whether a full Immich asset (on this day, or an older Immich's album) is a screenshot: named
/// like one ("Screenshot...", as phones and computers name them), a PNG from no camera (no EXIF
/// make), or screen-shaped with neither a camera make nor a place.
pub fn screenshot_asset(a: &Value) -> bool {
    let exif = &a["exifInfo"];
    let name = a["originalFileName"].as_str().unwrap_or("").to_lowercase();
    if name.starts_with("screenshot") || name.starts_with("screen shot") {
        return true;
    }
    let made = exif["make"].as_str().is_some_and(|m| !m.trim().is_empty());
    let png = a["originalMimeType"].as_str() == Some("image/png") || name.ends_with(".png");
    if png && !made {
        return true;
    }
    let placed = ["latitude", "longitude", "city", "country"]
        .iter()
        .any(|k| !exif[*k].is_null());
    let (w, h) = (
        exif["exifImageWidth"].as_f64().unwrap_or(0.0),
        exif["exifImageHeight"].as_f64().unwrap_or(0.0),
    );
    !made && !placed && w > 0.0 && h > 0.0 && (screen_shaped(w / h) || screen_shaped(h / w))
}

fn max_photos(s: &Value) -> usize {
    s["max_photos"]
        .as_f64()
        .map(|n| n.clamp(1.0, MAX_PHOTOS as f64) as usize)
        .unwrap_or(DEFAULT_PHOTOS)
}

/// The timeline's filter for a source: an album, the favourites, or the whole library.
fn filter(source: &str) -> String {
    match source {
        FAVOURITES => "isFavorite=true&".into(),
        LIBRARY => String::new(),
        album => format!("albumId={album}&"),
    }
}

/// Which source a timeline path this component made reads.
fn source_of(path: &str) -> Option<String> {
    if let Some(a) = query_value(path, "albumId") {
        return Some(a);
    }
    if path.contains("isFavorite=true") {
        return Some(FAVOURITES.into());
    }
    path.starts_with("/api/timeline/").then(|| LIBRARY.into())
}

/// A source's months, with how many assets each holds (Immich's timeline, 1.133 and later).
fn buckets_path(source: &str) -> String {
    format!(
        "/api/timeline/buckets?{}visibility=timeline",
        filter(source)
    )
}

/// One month of a source, in the timeline's compact columns, with each asset's place (GPS) for
/// the screenshot rule (an Immich before the option drops it and still gives city and country).
fn bucket_path(source: &str, month: &str) -> String {
    format!(
        "/api/timeline/bucket?{}timeBucket={}&visibility=timeline&withCoordinates=true",
        filter(source),
        encode(month)
    )
}

/// A query parameter's value in a path this component made (ids and months: no escapes to undo
/// in an album id).
fn query_value(path: &str, key: &str) -> Option<String> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .filter(|v| ok_id(v))
        .map(str::to_string)
}

/// Percent-encode everything but A-Z, a-z, 0-9, - . _
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Up to `take` pictures of one month, at random: images only (no videos), not trashed, on the
/// timeline (not archived, hidden or locked), and, with `no_shots`, no screenshots.
///
/// The timeline's columns have no camera, file name or type, so a screenshot is told by what they
/// do have: no place (no GPS, city or country) and a screen's shape ([`screen_shaped`]). A camera
/// photo of any usual shape (3:4, 2:3, 1:1, 9:16) stays, with or without a place.
fn month_photos(
    b: &Value,
    album: &str,
    name: &str,
    tz: &jiff::tz::TimeZone,
    take: usize,
    no_shots: bool,
    rng: &mut Rng,
) -> Vec<Value> {
    let col = |k: &str| b[k].as_array().cloned().unwrap_or_default();
    let (ids, images, trashed, vis, ratio, taken, durations) = (
        col("id"),
        col("isImage"),
        col("isTrashed"),
        col("visibility"),
        col("ratio"),
        col("fileCreatedAt"),
        col("duration"),
    );
    // A clip (D52): not a picture, with a length to show. Its size is checked in round 4.
    let clip = |i: usize| {
        (images.get(i).and_then(Value::as_bool) == Some(false))
            .then(|| {
                clip_length_ok(
                    durations
                        .get(i)
                        .and_then(Value::as_str)
                        .and_then(clip_seconds),
                )
            })
            .flatten()
    };
    let places = [
        col("latitude"),
        col("longitude"),
        col("city"),
        col("country"),
    ];
    let screenshot = |i: usize| {
        let placed = places
            .iter()
            .any(|c| c.get(i).is_some_and(|v| !v.is_null()));
        !placed
            && ratio
                .get(i)
                .and_then(Value::as_f64)
                .is_some_and(screen_shaped)
    };
    let mut ok: Vec<usize> = (0..ids.len().min(MAX_MONTH_ASSETS as usize))
        .filter(|&i| {
            ids[i].as_str().is_some_and(ok_id)
                && (images.get(i).and_then(Value::as_bool) == Some(true) || clip(i).is_some())
                && trashed.get(i).and_then(Value::as_bool) != Some(true)
                && vis
                    .get(i)
                    .and_then(Value::as_str)
                    .is_none_or(|v| v == "timeline")
                && !(no_shots && screenshot(i))
        })
        .collect();
    rng.shuffle(&mut ok);
    ok.into_iter()
        .take(take)
        .map(|i| {
            // The aspect ratio is all the timeline gives: the shape, at a nominal size.
            let (w, h) = match ratio.get(i).and_then(Value::as_f64) {
                Some(r) if r.is_finite() && r > 0.01 && r < 100.0 => {
                    if r >= 1.0 {
                        ((1000.0 * r).round() as u32, 1000)
                    } else {
                        (1000, (1000.0 / r).round() as u32)
                    }
                }
                _ => (0, 0),
            };
            let mut p = json!({ "id": ids[i], "album": album, "width": w, "height": h });
            if let Some(seconds) = clip(i) {
                p["clip"] = json!({ "seconds": seconds });
                p[UNCHECKED] = json!(true);
            }
            let when = taken
                .get(i)
                .and_then(Value::as_str)
                .and_then(|t| t.parse::<jiff::Timestamp>().ok().map(|at| (t, at)));
            if let Some((t, _)) = when {
                p["taken_at"] = json!(t);
            }
            // The timeline has no description: the album's name and the day stand in for one.
            let day =
                when.map(|(_, at)| tz.to_datetime(at).date().strftime("%-d %B %Y").to_string());
            let caption = match (name.is_empty(), day) {
                (false, Some(d)) => format!("{name} · {d}"),
                (false, None) => name.to_string(),
                (true, Some(d)) => d,
                (true, None) => String::new(),
            };
            if !caption.is_empty() {
                p["caption"] = json!(caption.chars().take(200).collect::<String>());
            }
            p
        })
        .collect()
}

/// A small deterministic generator (splitmix64), seeded from the poll's time, so each poll picks
/// afresh and a test can repeat one.
struct Rng(u64);

impl Rng {
    fn seeded(now: &str) -> Self {
        Rng(now.bytes().fold(0x9E37_79B9_7F4A_7C15, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3)
        }))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i as u64 + 1) as usize;
            v.swap(i, j);
        }
    }

    /// Up to `k` of the months, without repeats, each chosen with a chance in proportion to its
    /// count.
    fn weighted_picks(
        &mut self,
        mut months: Vec<(String, String, u64)>,
        k: usize,
    ) -> Vec<(String, String, u64)> {
        let mut out = Vec::new();
        while out.len() < k && !months.is_empty() {
            let total: u64 = months.iter().map(|m| m.2).sum();
            let mut at = self.below(total);
            let i = months
                .iter()
                .position(|m| {
                    if at < m.2 {
                        true
                    } else {
                        at -= m.2;
                        false
                    }
                })
                .unwrap_or(0);
            out.push(months.swap_remove(i));
        }
        out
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
    no_shots: bool,
}

impl Photos {
    fn with_max(max: usize) -> Self {
        Photos {
            list: Vec::new(),
            seen: Default::default(),
            max,
            has_on_this_day: false,
            no_shots: false,
        }
    }

    /// Leave out screenshots ([`screenshot_asset`]) unless the binding's settings say not to.
    fn leaving_out_screenshots(mut self, s: &Value) -> Self {
        self.no_shots = leave_out_screenshots(s);
        self
    }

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
            no_shots: leave_out_screenshots(s),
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
        let video = a["type"].as_str() == Some("VIDEO");
        if !(a["type"].as_str() == Some("IMAGE") || video)
            || a["isTrashed"].as_bool() == Some(true)
            || a["isArchived"].as_bool() == Some(true)
            || (self.no_shots && !video && screenshot_asset(a))
        {
            return;
        }
        // A clip (D52): short, at most 1080p, and (with screenshots left out) no screen recording.
        let clip = if video {
            match clip_checked(a, self.no_shots) {
                Some(seconds) => Some(seconds),
                None => return,
            }
        } else {
            None
        };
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
        if let Some(seconds) = clip {
            p["clip"] = json!({ "seconds": seconds });
        }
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
