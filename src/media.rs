//! Pictures from a service on the house network, served by the portal: GET /media/<binding>/<id>.
//!
//! A component integration that declares \`media\` lists pictures by id; the host fetches one only
//! when a display asks for it, under the admin-bound address (\`local_url\`), with the host's own
//! token, and passes on only raster images recognised by their bytes (\`crate::art\`). The display
//! never loads anything from the service itself, so its Content-Security-Policy stays \`img-src
//! 'self'\`, and a picture can't carry script.
//!
//! Only ids the binding's cached data currently lists are served, so a display can't use the
//! route to fetch arbitrary assets from the service. For an integration that holds a connection,
//! those are the pictures its component named (a player's art): the host checked each path is
//! under the connection's address and the manifest's media prefix, and gave it an id. And only to
//! whoever may see the binding: the signed-in admin, or a paired screen whose display's audience
//! may see it ([`crate::display_web::request_may_see`]). Anyone else gets the same 404 as for an
//! unknown picture, before anything is fetched.
//!
//! A display wall can't stampede the service (or the machine Den Dash runs on): pictures fetched
//! are kept in memory for a while ([`Pictures`]), at most [`MAX_PICTURE_FETCHES`] are fetched at
//! once, and a request that can't get a turn within a few seconds is told to try again (503).
//! Both checks above run before the memory is consulted.
//!
//! Clips (D52) stream from the same service at `/media/<binding>/<id>/clip`: only an id the
//! binding's data lists as a clip, to the same people, from the manifest's `media.clip` path (the
//! service's playback stream, never an original) under the same address and with the same token,
//! which never reaches the page. A paired screen gets one only where its display plays that
//! binding's clips (Show clips here on a picture show that reads it), so a display with them off
//! never streams one, even given an id. A screen's `Range` request is passed on, so a clip can
//! seek; the answer is passed back chunk by chunk, never held whole, only as a video type Den Dash
//! names, at most [`MAX_CLIP_STREAMS_EACH`] at once for one display (or the admin),
//! [`MAX_CLIP_STREAMS`] for the install, and [`MAX_CLIP_BYTES`] each. A redirect is not followed.

use crate::art::{self, ArtError};
use crate::capability::Data;
use crate::egress::LocalEndpoint;
use crate::integration_host::header_pairs;
use crate::pack::integration::media_id_ok;
use crate::web::{AppError, AppState};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most pictures fetched from services at the same time; further requests wait their turn.
pub const MAX_PICTURE_FETCHES: usize = 4;
/// How long a request waits for its turn before it is refused with 503.
pub const FETCH_WAIT: Duration = Duration::from_secs(10);
/// The most picture bytes kept in memory.
pub const CACHE_BYTES: usize = 16 * 1024 * 1024;
/// The size a screen asks for when a person zooms into a picture (`Media::large`).
pub const LARGE: &str = "large";
/// How long a kept picture is served before it is fetched again.
pub const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
/// The most clips streamed from services at the same time, for the whole install (D52); further
/// requests wait their turn.
pub const MAX_CLIP_STREAMS: usize = 8;
/// The most clip streams one display's screens (or the admin) may hold at once: a browser often
/// asks twice for one clip (its start, then its end, where an MP4's index may be), and a clip that
/// just went may still be closing.
pub const MAX_CLIP_STREAMS_EACH: usize = 3;
/// The most bytes one clip's answer may carry: a three-minute 1080p playback stream is far less.
pub const MAX_CLIP_BYTES: usize = 512 * 1024 * 1024;
/// How long the service may take to start answering for a clip.
pub const CLIP_CONNECT: Duration = Duration::from_secs(10);
/// How long a clip's next chunk may take before its stream is cut.
pub const CLIP_IDLE: Duration = Duration::from_secs(30);
/// The video types a clip is passed on as; anything else the service answers with is refused.
pub const CLIP_TYPES: [&str; 3] = ["video/mp4", "video/webm", "video/quicktime"];

/// Pictures fetched recently, and the turns for fetching more.
pub struct Pictures {
    turns: tokio::sync::Semaphore,
    kept: Mutex<Kept>,
    /// The turns for streaming clips (D52), each held for as long as its stream runs: the whole
    /// install's, and each asker's (by display id, or the admin).
    clip_turns: Arc<tokio::sync::Semaphore>,
    clip_each: ClipEach,
}

/// Each asker's clip turns, by key: an entry lives only while a stream holds it or a request waits
/// for it, so the map never holds more than the requests in flight.
type ClipEach = Arc<Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>>;

/// A clip stream's turns, the asker's and the install's, given back when it is dropped (the stream
/// ended, or the screen went); the asker's entry goes with its last user.
pub struct ClipTurn {
    key: String,
    each: ClipEach,
    mine: Option<Arc<tokio::sync::Semaphore>>,
    held: Option<(
        tokio::sync::OwnedSemaphorePermit,
        tokio::sync::OwnedSemaphorePermit,
    )>,
}

impl Drop for ClipTurn {
    fn drop(&mut self) {
        self.held = None;
        let mine = self.mine.take();
        let mut each = self.each.lock().unwrap_or_else(|p| p.into_inner());
        drop(mine);
        if each
            .get(&self.key)
            .is_some_and(|s| Arc::strong_count(s) == 1)
        {
            each.remove(&self.key);
        }
    }
}

#[derive(Default)]
struct Kept {
    by_key: HashMap<String, (Instant, art::Art)>,
    /// Least recently used first.
    order: VecDeque<String>,
    bytes: usize,
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            turns: tokio::sync::Semaphore::new(MAX_PICTURE_FETCHES),
            kept: Mutex::default(),
            clip_turns: Arc::new(tokio::sync::Semaphore::new(MAX_CLIP_STREAMS)),
            clip_each: ClipEach::default(),
        }
    }
}

impl Pictures {
    fn kept(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A picture kept under `key` that is still fresh.
    fn get(&self, key: &str) -> Option<art::Art> {
        let mut k = self.kept();
        let fresh = k
            .by_key
            .get(key)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)?
            .1
            .clone();
        k.order.retain(|x| x != key);
        k.order.push_back(key.to_string());
        Some(fresh)
    }

    /// Keep a picture, dropping the least recently used ones beyond [`CACHE_BYTES`].
    fn put(&self, key: String, a: &art::Art) {
        let mut k = self.kept();
        if let Some((_, old)) = k.by_key.remove(&key) {
            k.bytes -= old.bytes.len();
            k.order.retain(|x| x != &key);
        }
        k.bytes += a.bytes.len();
        k.by_key.insert(key.clone(), (Instant::now(), a.clone()));
        k.order.push_back(key);
        while k.bytes > CACHE_BYTES {
            let Some(oldest) = k.order.pop_front() else {
                break;
            };
            if let Some((_, gone)) = k.by_key.remove(&oldest) {
                k.bytes -= gone.bytes.len();
            }
        }
    }

    /// A turn to stream a clip for `key` (a display's id, or the admin's): one of its own
    /// [`MAX_CLIP_STREAMS_EACH`], then one of the install's [`MAX_CLIP_STREAMS`], both within
    /// `wait`. `None`: none came in time.
    pub async fn clip_turn(&self, key: &str, wait: Duration) -> Option<ClipTurn> {
        let mine = {
            let mut each = self.clip_each.lock().unwrap_or_else(|p| p.into_inner());
            each.entry(key.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(MAX_CLIP_STREAMS_EACH)))
                .clone()
        };
        let mut turn = ClipTurn {
            key: key.to_string(),
            each: self.clip_each.clone(),
            mine: Some(mine.clone()),
            held: None,
        };
        let all = self.clip_turns.clone();
        let got = tokio::time::timeout(wait, async move {
            let m = mine.acquire_owned().await.ok()?;
            let a = all.acquire_owned().await.ok()?;
            Some((m, a))
        })
        .await
        .ok()
        .flatten()?;
        turn.held = Some(got);
        Some(turn)
    }

    /// How many askers hold or wait for a clip turn (for tests).
    pub fn clip_askers(&self) -> usize {
        self.clip_each
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// How many pictures are kept, and their bytes (for tests).
    pub fn kept_count(&self) -> (usize, usize) {
        let k = self.kept();
        (k.by_key.len(), k.bytes)
    }
}

pub(crate) async fn media(
    State(st): State<Arc<AppState>>,
    Path((binding, id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let not_found = || Ok((StatusCode::NOT_FOUND, "no such picture\n").into_response());
    if !media_id_ok(&id) || !crate::capability::provider::is_binding_id(&binding) {
        return not_found();
    }
    let Some(b) = st.store.binding(&binding)? else {
        return not_found();
    };
    if !crate::display_web::request_may_see(&st, &headers, &b)? {
        return not_found();
    }
    // The sample household's invented pictures are part of the binary (samples.rs).
    if b.capability == crate::capability::Capability::Photos
        && let Some(bytes) = crate::samples::sample_picture(&b.provider, &id)
    {
        return Ok(picture(art::Art {
            mime: "image/png",
            bytes: hyper::body::Bytes::from_static(bytes),
        }));
    }
    let reg = st.registry()?;
    let Some(entry) = reg.integration(&b.provider).map(|i| i.entry.clone()) else {
        return not_found();
    };
    let Some(media) = entry.media.as_ref() else {
        return not_found();
    };
    // Only a picture the binding's data lists now: a photo by its id, or a picture a connection's
    // component named (a player's art), by the id the host gave it.
    let named = if entry.connection.is_some() {
        match st.integrations.picture_path(&b, &id) {
            Some(path) => Some(path),
            None => return not_found(),
        }
    } else {
        let listed =
            st.integrations.read(&b).and_then(|r| r.data).is_some_and(
                |d| matches!(d, Data::Photos(p) if p.photos.iter().any(|x| x.id == id)),
            );
        if !listed {
            return not_found();
        }
        None
    };
    // A zoomed picture's larger size is asked for as "large", whatever the service calls it.
    let large = q
        .get("size")
        .is_some_and(|s| s == LARGE && !media.sizes.contains(s));
    let size = match q.get("size") {
        Some(_) if large => match &media.large {
            Some(s) => s.clone(),
            None => return not_found(),
        },
        Some(s) if media.sizes.contains(s) => s.clone(),
        Some(_) => return Ok((StatusCode::BAD_REQUEST, "unknown size\n").into_response()),
        None => media.sizes.first().cloned().unwrap_or_default(),
    };
    let path = named.unwrap_or_else(|| {
        media
            .path
            .replacen("{id}", &id, 1)
            .replacen("{size}", &size, 1)
    });
    // Kept by binding, its settings (new settings, new pictures), picture and size.
    let key = format!(
        "{}\n{:x}\n{id}\n{size}",
        b.id,
        crate::integration_host::fingerprint(&b)
    );
    if let Some(a) = st.pictures.get(&key) {
        return Ok(picture(a));
    }
    // A picture the service didn't give a moment ago isn't asked for again until its wait is over
    // (the binding's photos leave it out meanwhile, so a card shows the next one).
    if !large && st.integrations.picture_missed(&b, &id) {
        return Ok(not_fetched());
    }
    let Ok(Ok(_turn)) = tokio::time::timeout(FETCH_WAIT, st.pictures.turns.acquire()).await else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "5")],
            "busy fetching pictures; try again shortly\n",
        )
            .into_response());
    };
    // Someone may have fetched it while this request waited.
    if let Some(a) = st.pictures.get(&key) {
        return Ok(picture(a));
    }
    let address = b
        .settings
        .get(&media.setting)
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let fetched =
        match LocalEndpoint::parse(address).and_then(|ep| ep.http_url(&path).map(|u| (ep, u))) {
            Ok((ep, url)) => {
                let headers = header_pairs(&crate::integration_host::auth_headers_for(&entry, &b));
                let max = if large {
                    art::MAX_LARGE_ART
                } else {
                    art::MAX_ART
                };
                art::fetch_up_to(&ep, st.integrations.resolver(), &url, &headers, max).await
            }
            Err(e) => Err(ArtError::Refused(e)),
        };
    match fetched {
        // Too big to keep in memory beside the others; the screen's browser keeps it. A picture the
        // service has no larger size of still shows, so it isn't one the cards should pass over.
        Ok(a) if large => Ok(picture(a)),
        Err(_) if large => not_found(),
        Ok(a) => {
            st.integrations.note_picture_ok(&b, &id);
            st.pictures.put(key, &a);
            Ok(picture(a))
        }
        Err(e) => {
            // Once per picture in the log, however often a display asks; the detail never names the
            // address or the token.
            if st.integrations.note_picture_miss(&b, &id) {
                tracing::warn!(
                    "binding {}: picture {id}: {}; showing the next one, and asking again later",
                    b.id,
                    short(&e)
                );
            }
            Ok(not_fetched())
        }
    }
}

/// GET /media/<binding>/<id>/clip: a clip the binding lists, streamed from its service (D52).
pub(crate) async fn clip(
    State(st): State<Arc<AppState>>,
    Path((binding, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let not_found = || Ok((StatusCode::NOT_FOUND, "no such clip\n").into_response());
    if !media_id_ok(&id) || !crate::capability::provider::is_binding_id(&binding) {
        return not_found();
    }
    let Some(b) = st.store.binding(&binding)? else {
        return not_found();
    };
    // The admin, or a paired screen whose display may see the binding and plays its clips (Show
    // clips here on one of its picture shows that read it). Anyone else: the same 404.
    let reg = st.registry()?;
    let key = match crate::display_web::asker(&st, &headers)? {
        Some(crate::display_web::Asker::Admin) => "admin".to_string(),
        Some(crate::display_web::Asker::Display(d)) => {
            if !crate::web::audience_may_see(&st.store, &d, &b)?
                || !crate::this_day::display_plays_clips_of(&st.store, &reg, &d, &b)?
            {
                return not_found();
            }
            format!("display:{}", d.id)
        }
        None => return not_found(),
    };
    // The sample household's invented clip is part of the binary (samples.rs).
    if b.capability == crate::capability::Capability::Photos
        && let Some(bytes) = crate::samples::sample_clip(&b.provider, &id)
    {
        return Ok(sample_clip(bytes, headers.get(header::RANGE)));
    }
    let Some(entry) = reg.integration(&b.provider).map(|i| i.entry.clone()) else {
        return not_found();
    };
    let Some((media, path)) = entry
        .media
        .as_ref()
        .and_then(|m| m.clip.as_ref().map(|c| (m, c.replacen("{id}", &id, 1))))
    else {
        return not_found();
    };
    // Only a clip the binding's data lists now.
    let listed = st.integrations.read(&b).and_then(|r| r.data).is_some_and(
        |d| matches!(d, Data::Photos(p) if p.photos.iter().any(|x| x.id == id && x.clip.is_some())),
    );
    if !listed {
        return not_found();
    }
    let Some(turn) = st.pictures.clip_turn(&key, FETCH_WAIT).await else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, "5")],
            "busy playing clips; try again shortly\n",
        )
            .into_response());
    };
    let address = b
        .settings
        .get(&media.setting)
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut asked = header_pairs(&crate::integration_host::auth_headers_for(&entry, &b));
    if let Some(r) = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .filter(|r| range_ok(r))
        .and_then(|r| header::HeaderValue::from_str(r).ok())
    {
        asked.push((header::RANGE, r));
    }
    let opened = match LocalEndpoint::parse(address) {
        Ok(ep) => {
            ep.get_stream(
                st.integrations.resolver(),
                &path,
                &asked,
                CLIP_CONNECT,
                MAX_CLIP_BYTES,
            )
            .await
        }
        Err(e) => Err(e),
    };
    let (head, body) = match opened {
        Ok(o) => o,
        Err(_) => {
            // The detail never names the address or the token.
            tracing::warn!(
                "binding {}: clip {id}: the service could not be reached",
                b.id
            );
            return Ok(not_fetched());
        }
    };
    let status = match body.status {
        200 => StatusCode::OK,
        206 => StatusCode::PARTIAL_CONTENT,
        416 => return Ok((StatusCode::RANGE_NOT_SATISFIABLE, "").into_response()),
        other => {
            tracing::warn!("binding {}: clip {id}: the service answered {other}", b.id);
            return Ok(not_fetched());
        }
    };
    let Some(kind) = head
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .and_then(|v| CLIP_TYPES.iter().find(|t| **t == v))
    else {
        tracing::warn!("binding {}: clip {id}: the answer is not a video", b.id);
        return Ok(not_fetched());
    };
    let mut res = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, *kind)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, max-age=600")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'");
    if let Some(n) = head
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|n| *n <= MAX_CLIP_BYTES as u64)
    {
        res = res.header(header::CONTENT_LENGTH, n);
    }
    if status == StatusCode::PARTIAL_CONTENT
        && let Some(r) = head
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .filter(|r| content_range_ok(r))
    {
        res = res.header(header::CONTENT_RANGE, r);
    }
    // Chunk by chunk, holding the turn until the stream ends or the screen goes.
    let chunks = futures_util::stream::unfold(Some((body, turn)), |s| async move {
        let (mut body, turn) = s?;
        match body.next(CLIP_IDLE).await {
            Some(Ok(chunk)) => Some((Ok::<_, std::io::Error>(chunk), Some((body, turn)))),
            Some(Err(e)) => Some((Err(std::io::Error::other(e.to_string())), None)),
            None => None,
        }
    });
    Ok(res
        .body(axum::body::Body::from_stream(chunks))
        .unwrap_or_else(|_| not_fetched()))
}

/// The sample's clip, whole or the one byte range a screen asks for (as a service would answer).
fn sample_clip(bytes: &'static [u8], range: Option<&header::HeaderValue>) -> Response {
    let len = bytes.len();
    let head = |status: StatusCode| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "video/webm")
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CACHE_CONTROL, "private, max-age=600")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
            .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
    };
    let asked = range
        .and_then(|r| r.to_str().ok())
        .filter(|r| range_ok(r))
        .and_then(|r| r["bytes=".len()..].split_once('-'))
        .map(|(from, to)| {
            let from = from.parse::<usize>().unwrap_or(usize::MAX);
            let to = to
                .parse::<usize>()
                .map_or(len.saturating_sub(1), |t| t.min(len.saturating_sub(1)));
            (from, to)
        });
    let res = match asked {
        None => head(StatusCode::OK).body(axum::body::Body::from(bytes)),
        Some((from, to)) if from >= len || from > to => head(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{len}"))
            .body(axum::body::Body::empty()),
        Some((from, to)) => head(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_RANGE, format!("bytes {from}-{to}/{len}"))
            .body(axum::body::Body::from(&bytes[from..=to])),
    };
    res.unwrap_or_else(|_| not_fetched())
}

/// A screen's `Range` a clip passes on: one byte range, `bytes=N-` or `bytes=N-M`.
pub fn range_ok(r: &str) -> bool {
    let Some(spec) = r.strip_prefix("bytes=") else {
        return false;
    };
    let Some((from, to)) = spec.split_once('-') else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.len() <= 15 && s.bytes().all(|c| c.is_ascii_digit());
    digits(from) && (to.is_empty() || digits(to))
}

/// A service's `Content-Range` a clip passes back: `bytes N-M/T` or `bytes N-M/*`.
pub fn content_range_ok(r: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.len() <= 15 && s.bytes().all(|c| c.is_ascii_digit());
    let Some(rest) = r.strip_prefix("bytes ") else {
        return false;
    };
    let Some((span, total)) = rest.split_once('/') else {
        return false;
    };
    let Some((from, to)) = span.split_once('-') else {
        return false;
    };
    digits(from) && digits(to) && (total == "*" || digits(total))
}

fn not_fetched() -> Response {
    (
        StatusCode::BAD_GATEWAY,
        "the picture could not be fetched\n",
    )
        .into_response()
}

fn picture(a: art::Art) -> Response {
    (
        [
            (header::CONTENT_TYPE, a.mime),
            (header::CACHE_CONTROL, "private, max-age=3600"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'"),
        ],
        a.bytes,
    )
        .into_response()
}

fn short(e: &ArtError) -> &'static str {
    match e {
        ArtError::Refused(_) => "the service could not be reached",
        ArtError::Status(_) => "the service did not return it",
        ArtError::NotAnImage => "the answer is not a PNG, JPEG, GIF or WebP image",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(n: usize) -> art::Art {
        art::Art {
            mime: "image/png",
            bytes: vec![0u8; n].into(),
        }
    }

    #[test]
    fn kept_pictures_stay_under_the_byte_limit_dropping_the_least_recently_used() {
        let p = Pictures::default();
        let mib = 1024 * 1024;
        for i in 0..8 {
            p.put(format!("k{i}"), &pic(2 * mib));
        }
        assert_eq!(p.kept_count(), (8, 16 * mib));
        // Using k0 makes k1 the least recently used: the next picture drops it, not k0.
        assert!(p.get("k0").is_some());
        p.put("k8".into(), &pic(mib));
        assert!(p.get("k0").is_some() && p.get("k1").is_none() && p.get("k8").is_some());
        assert!(p.kept_count().1 <= CACHE_BYTES);
        // The same key again replaces the picture, not adds to it.
        p.put("k8".into(), &pic(10));
        assert_eq!(p.get("k8").unwrap().bytes.len(), 10);
        assert!(p.kept_count().1 <= CACHE_BYTES);
    }

    #[tokio::test]
    async fn clip_streams_are_limited_per_display_and_for_the_install() {
        let p = Pictures::default();
        let soon = Duration::from_millis(50);
        // One display: its own few at once (a clip's two ranged requests, and one closing), no more.
        let mut hall = Vec::new();
        for _ in 0..MAX_CLIP_STREAMS_EACH {
            hall.push(p.clip_turn("display:hall", soon).await.expect("a turn"));
        }
        assert!(p.clip_turn("display:hall", soon).await.is_none());
        // Others still get theirs, up to the install's limit.
        let mut others = Vec::new();
        for n in 0.. {
            let Some(t) = p.clip_turn(&format!("display:d{n}"), soon).await else {
                break;
            };
            others.push(t);
        }
        assert_eq!(hall.len() + others.len(), MAX_CLIP_STREAMS);
        assert!(p.clip_turn("admin", soon).await.is_none());
        // A stream that ends gives its turns back.
        drop(others.pop());
        assert!(p.clip_turn("admin", soon).await.is_some());
        // Nothing is kept for an asker once its streams are done and none waits: the map holds no
        // more than the streams in flight.
        drop(hall);
        drop(others);
        assert_eq!(p.clip_askers(), 0);
        assert!(p.clip_turn("display:hall", soon).await.is_some());
        assert_eq!(p.clip_askers(), 0);
    }

    #[tokio::test]
    async fn a_clip_waiting_its_displays_turn_gets_it_when_one_ends() {
        let p = std::sync::Arc::new(Pictures::default());
        let mut hall = Vec::new();
        for _ in 0..MAX_CLIP_STREAMS_EACH {
            hall.push(p.clip_turn("display:hall", FETCH_WAIT).await.unwrap());
        }
        let waiter = tokio::spawn({
            let p = p.clone();
            async move { p.clip_turn("display:hall", FETCH_WAIT).await.is_some() }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(p.clip_askers(), 1, "the waiter keeps its display's entry");
        drop(hall.pop());
        assert!(waiter.await.unwrap());
        drop(hall);
        assert_eq!(p.clip_askers(), 0);
    }

    #[test]
    fn only_one_plain_byte_range_is_passed_on_and_back() {
        for ok in ["bytes=0-", "bytes=0-3", "bytes=1024-2047"] {
            assert!(range_ok(ok), "{ok}");
        }
        for bad in [
            "bytes=0-3,5-9",
            "bytes=-500",
            "bytes= 0-3",
            "items=0-3",
            "bytes=0-3\r\nx: y",
            "bytes=1234567890123456-",
            "",
        ] {
            assert!(!range_ok(bad), "{bad:?}");
        }
        for ok in ["bytes 0-3/30", "bytes 0-3/*"] {
            assert!(content_range_ok(ok), "{ok}");
        }
        for bad in [
            "bytes 0-3",
            "bytes */30",
            "bytes 0-3/30\r\nx",
            "0-3/30",
            "bytes a-3/30",
        ] {
            assert!(!content_range_ok(bad), "{bad:?}");
        }
    }
}
