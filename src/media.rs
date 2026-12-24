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

/// Pictures fetched recently, and the turns for fetching more.
pub struct Pictures {
    turns: tokio::sync::Semaphore,
    kept: Mutex<Kept>,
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
}
