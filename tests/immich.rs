//! Immich end to end: the built-in pack's real component, run by the host against a fake Immich on
//! a local server (invented data, no network beyond this machine), and its pictures served by the
//! portal through the bound address only.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::routing::get;
use den_dash::capability::{Binding, Capability, Data};
use den_dash::egress::{Resolve, SystemResolver};
use den_dash::integration_host::{Egress, Integrations};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path as FsPath;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const KEY: &str = "invented-key";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-invented-picture";

/// How many bytes the fake Immich adds to a picture's full size; 0 when it has none. Only the test
/// about zooming asks for that size.
static FULL_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Every name resolves to this machine, where the fake Immich listens.
struct Here;
impl Resolve for Here {
    fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
    }
}

/// What the fake Immich's /api/memories does.
#[derive(Clone, Copy, PartialEq)]
enum Memories {
    /// Immich 3.2 and later: `for` must be a plain date (YYYY-MM-DD), else 400; none today.
    None,
    /// The same, with one "on this day" memory (Immich 3.x's MemoryResponseDto, invented data).
    OnThisDay,
    /// Always 400, whatever is asked.
    Refused,
}

/// A fake Immich: wants the API key, lists one album with a picture and an SVG, no memories.
async fn immich(sizes: Arc<Mutex<Vec<String>>>) -> u16 {
    immich_with(sizes, Memories::None).await
}

/// The memories answer of Immich 3.x for the query given (`for`, `type`).
fn memories_3x(mode: Memories, q: &HashMap<String, String>) -> (StatusCode, String) {
    let bad = |m: &str| {
        (
            StatusCode::BAD_REQUEST,
            json!({ "message": m, "error": "Bad Request", "statusCode": 400 }).to_string(),
        )
    };
    if mode == Memories::Refused {
        return bad("Invalid input");
    }
    let date_only = q
        .get("for")
        .is_some_and(|f| f.len() == 10 && f.parse::<jiff::civil::Date>().is_ok());
    if !date_only {
        return bad("Invalid input: expected ISO date string (YYYY-MM-DD)");
    }
    if mode == Memories::None || q.get("type").map(String::as_str) != Some("on_this_day") {
        return (StatusCode::OK, "[]".into());
    }
    let memory = json!({
        "id": "f0e1d2c3-0000-4000-8000-0000000000a1", "type": "on_this_day", "data": { "year": 2023 },
        "createdAt": "2026-12-05T00:00:00.000Z", "updatedAt": "2026-12-05T00:00:00.000Z",
        "memoryAt": "2023-12-05T00:00:00.000Z", "showAt": "2026-12-05T00:00:00.000Z",
        "hideAt": "2026-12-06T00:00:00.000Z", "ownerId": "f0e1d2c3-0000-4000-8000-0000000000b2",
        "isSaved": false,
        "assets": [{
            "id": "p-otd", "type": "IMAGE", "ownerId": "f0e1d2c3-0000-4000-8000-0000000000b2",
            "originalFileName": "snow-day.jpg", "originalPath": "/invented/snow-day.jpg",
            "originalMimeType": "image/jpeg", "thumbhash": null, "checksum": "aW52ZW50ZWQ=",
            "fileCreatedAt": "2023-12-05T10:00:00.000Z", "fileModifiedAt": "2023-12-05T10:00:00.000Z",
            "localDateTime": "2023-12-05T11:00:00.000Z", "updatedAt": "2023-12-05T10:00:00.000Z",
            "createdAt": "2023-12-05T10:00:00.000Z", "isFavorite": false, "isArchived": false,
            "isTrashed": false, "isOffline": false, "isEdited": false, "hasMetadata": true,
            "visibility": "timeline", "duration": null, "width": 1600, "height": 1200,
            "exifInfo": { "exifImageWidth": 1600, "exifImageHeight": 1200, "description": "Snow day" }
        }]
    });
    (StatusCode::OK, json!([memory]).to_string())
}

/// A month of the timeline as Immich 3 answers it (TimeBucketAssetResponseDto): one column per
/// field. `entries`: (id, is an image, aspect ratio).
fn month_3x(entries: &[(&str, bool, f64)], taken: &str) -> Value {
    let n = entries.len();
    json!({
        "id": entries.iter().map(|e| e.0).collect::<Vec<_>>(),
        "isImage": entries.iter().map(|e| e.1).collect::<Vec<_>>(),
        "ratio": entries.iter().map(|e| e.2).collect::<Vec<_>>(),
        "isTrashed": vec![false; n], "isFavorite": vec![false; n],
        "visibility": vec!["timeline"; n], "fileCreatedAt": vec![taken; n], "createdAt": vec![taken; n],
        "ownerId": vec!["f0e1d2c3-0000-4000-8000-0000000000b2"; n], "thumbhash": vec![Value::Null; n],
        "duration": entries.iter().map(|e| if e.1 { Value::Null } else { json!(12000) }).collect::<Vec<_>>(),
        "livePhotoVideoId": vec![Value::Null; n], "localOffsetHours": vec![1; n],
        "projectionType": vec![Value::Null; n],
    })
}

async fn immich_with(sizes: Arc<Mutex<Vec<String>>>, memories: Memories) -> u16 {
    fn authed(h: &HeaderMap) -> bool {
        h.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(KEY)
    }
    let app = Router::new()
        .route(
            "/api/albums",
            get(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                (
                    StatusCode::OK,
                    json!([{ "id": "a-1", "albumName": "Garden" }]).to_string(),
                )
            }),
        )
        // Immich 3 lists no assets with an album: they come by the month, from the timeline.
        .route(
            "/api/albums/{id}",
            get(|h: HeaderMap, Path(id): Path<String>| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                (
                    StatusCode::OK,
                    json!({ "id": id, "albumName": "Garden", "assetCount": 2 }).to_string(),
                )
            }),
        )
        .route(
            "/api/timeline/buckets",
            get(
                |h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    if !authed(&h) {
                        return (StatusCode::UNAUTHORIZED, String::new());
                    }
                    let n = if q.get("albumId").map(String::as_str) == Some("a-1") {
                        2
                    } else {
                        0
                    };
                    (
                        StatusCode::OK,
                        json!([{ "timeBucket": "2026-08-01", "count": n }]).to_string(),
                    )
                },
            ),
        )
        .route(
            "/api/timeline/bucket",
            get(
                |h: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    if !authed(&h) || q.get("albumId").map(String::as_str) != Some("a-1") {
                        return (StatusCode::UNAUTHORIZED, String::new());
                    }
                    (
                        StatusCode::OK,
                        month_3x(
                            &[("p-1", true, 0.75), ("p-svg", true, 1.0)],
                            "2026-08-02T09:05:00.000Z",
                        )
                        .to_string(),
                    )
                },
            ),
        )
        .route(
            "/api/memories",
            get(move |Query(q): Query<HashMap<String, String>>| async move {
                memories_3x(memories, &q)
            }),
        )
        .route(
            "/api/assets/{id}/thumbnail",
            get(
                move |h: HeaderMap,
                      Path(id): Path<String>,
                      Query(q): Query<HashMap<String, String>>| {
                    let sizes = sizes.clone();
                    async move {
                        sizes
                            .lock()
                            .unwrap()
                            .push(q.get("size").cloned().unwrap_or_default());
                        match (authed(&h), id.as_str()) {
                            (false, _) => (StatusCode::UNAUTHORIZED, Vec::new()),
                            (true, "p-svg") => (
                                StatusCode::OK,
                                b"<svg xmlns='http://www.w3.org/2000/svg'><script>x</script></svg>"
                                    .to_vec(),
                            ),
                            // Immich has a full size of some pictures only.
                            (true, _) if q.get("size").is_some_and(|s| s == "fullsize") => {
                                match FULL_SIZE.load(Ordering::SeqCst) {
                                    0 => (StatusCode::NOT_FOUND, Vec::new()),
                                    n => (StatusCode::OK, [PNG, &vec![0; n][..]].concat()),
                                }
                            }
                            (true, _) => (StatusCode::OK, PNG.to_vec()),
                        }
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

fn binding(port: u16, key: &str) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://photos.example:{port}").into(),
    );
    settings.insert("api_key".into(), key.into());
    settings.insert("albums".into(), "Garden".into());
    Binding {
        id: "family-photos".into(),
        capability: Capability::Photos,
        provider: "immich/photos".into(),
        label: "Family photos".into(),
        settings,
        is_default: true,
        secret_keys: vec!["api_key".into()],
    }
}

fn host(dir: &FsPath) -> Integrations {
    Integrations::new(
        &dir.join("components"),
        FsPath::new(env!("CARGO_BIN_EXE_den-dash")),
        Arc::new(Egress {
            resolver: Arc::new(SystemResolver),
        }),
    )
    .unwrap()
    .with_resolver(Arc::new(Here))
}

/// The signed-in admin's session: pictures are served only to whoever may see the binding.
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

async fn get_media(app: &Router, uri: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    get_media_as(app, uri, Some(&format!("dd_admin={ADMIN}"))).await
}

async fn get_media_as(
    app: &Router,
    uri: &str,
    cookie: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::get(uri);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    (
        status,
        headers,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test]
async fn photos_are_listed_and_served_through_the_bound_address_only() {
    let tmp = tempfile::tempdir().unwrap();
    let sizes = Arc::new(Mutex::new(Vec::new()));
    let port = immich(sizes.clone()).await;
    let ints = Arc::new(host(tmp.path()));
    let reg = Registry::builtin_only();
    let b = binding(port, KEY);

    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let Some(Data::Photos(p)) = read.data else {
        panic!("{:?}", read.error)
    };
    let mut urls: Vec<Option<&str>> = p.photos.iter().map(|x| x.url.as_deref()).collect();
    urls.sort();
    assert_eq!(
        urls,
        [
            Some("/media/family-photos/p-1"),
            Some("/media/family-photos/p-svg")
        ]
    );
    // The timeline gives a picture's shape, not its size: a 3:4 picture, at a nominal size.
    let p1 = p.photos.iter().find(|x| x.id == "p-1").unwrap();
    assert_eq!((p1.width, p1.height), (1000, 1333));
    assert_eq!(
        serde_json::to_value(&p.albums).unwrap(),
        json!([{ "id": "a-1", "name": "Garden" }])
    );

    // The portal serves the pictures it lists, and nothing else.
    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let (status, headers, body) = get_media(&app, "/media/family-photos/p-1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, PNG);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'"
    );
    assert_eq!(
        get_media(&app, "/media/family-photos/p-1?size=thumbnail")
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        *sizes.lock().unwrap(),
        ["preview", "thumbnail"],
        "the first size is the default"
    );
    // Asked again, a picture comes from memory: Immich isn't asked twice.
    let (status, _, body) = get_media(&app, "/media/family-photos/p-1").await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, PNG));
    assert_eq!(sizes.lock().unwrap().len(), 2, "served from memory");
    assert_eq!(
        get_media(&app, "/media/family-photos/p-1?size=huge")
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    // An SVG is not passed on, an id the binding doesn't list is not fetched at all, and neither
    // is one from a binding that doesn't exist or an id that couldn't be a path.
    assert_eq!(
        get_media(&app, "/media/family-photos/p-svg").await.0,
        StatusCode::BAD_GATEWAY
    );
    let before = sizes.lock().unwrap().len();
    for uri in [
        "/media/family-photos/p-2",
        "/media/elsewhere/p-1",
        "/media/family-photos/..%2Fapi%2Falbums",
    ] {
        assert_eq!(get_media(&app, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }
    // Only whoever may see the binding gets its pictures: without the admin's session or a paired
    // screen's device cookie, a listed picture is the same 404, and nothing is fetched.
    for cookie in [
        None,
        Some("dd_display=not-a-paired-screen"),
        Some("dd_admin=not-a-session"),
    ] {
        assert_eq!(
            get_media_as(&app, "/media/family-photos/p-1", cookie)
                .await
                .0,
            StatusCode::NOT_FOUND,
            "{cookie:?}"
        );
    }
    assert_eq!(
        sizes.lock().unwrap().len(),
        before,
        "nothing was fetched for them"
    );
}

#[tokio::test]
async fn a_zoomed_picture_is_served_larger_when_immich_has_it_so() {
    let tmp = tempfile::tempdir().unwrap();
    let sizes = Arc::new(Mutex::new(Vec::new()));
    let port = immich(sizes.clone()).await;
    let ints = Arc::new(host(tmp.path()));
    let b = binding(port, KEY);
    ints.poll(&Registry::builtin_only(), &b).await.unwrap();
    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let large = "/media/family-photos/p-1?size=large";

    // Immich has no full size: not found, and the picture itself still shows, unlike a missed one.
    FULL_SIZE.store(0, Ordering::SeqCst);
    assert_eq!(get_media(&app, large).await.0, StatusCode::NOT_FOUND);
    assert_eq!(*sizes.lock().unwrap(), ["fullsize"]);
    assert_eq!(
        get_media(&app, "/media/family-photos/p-1").await.0,
        StatusCode::OK
    );
    // It has one, larger than a card's picture may be.
    let n = den_dash::art::MAX_ART + 1;
    FULL_SIZE.store(n, Ordering::SeqCst);
    let (status, headers, body) = get_media(&app, large).await;
    assert_eq!((status, body.len()), (StatusCode::OK, PNG.len() + n));
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    // Too large even for that.
    FULL_SIZE.store(den_dash::art::MAX_LARGE_ART, Ordering::SeqCst);
    assert_eq!(get_media(&app, large).await.0, StatusCode::NOT_FOUND);
    // Only for whoever may see the picture.
    let before = sizes.lock().unwrap().len();
    assert_eq!(
        get_media_as(&app, large, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(sizes.lock().unwrap().len(), before);
}

#[tokio::test]
async fn a_refused_key_is_reported_without_showing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let port = immich(Arc::default()).await;
    let ints = host(tmp.path());
    let b = binding(port, "wrong-invented-key");
    let err = ints.poll(&Registry::builtin_only(), &b).await.unwrap_err();
    assert_eq!(err, "Immich refused the API key (listing albums)");
    let read: Value = serde_json::to_value(ints.read(&b).unwrap().error).unwrap();
    assert!(!read.to_string().contains("invented-key"));
}

#[test]
fn the_immich_pack_is_built_in_and_pinned() {
    let reg = Registry::builtin_only();
    let i = reg.integration("immich/photos").expect("built in");
    let bytes = den_dash::pack::builtin_component("immich", "immich.wasm").unwrap();
    use sha2::Digest;
    let sum: String = sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(Some(sum.as_str()), i.entry.component_sha256.as_deref());
    assert_eq!(
        den_dash::integration_host::min_poll_secs(&i.entry),
        den_dash::egress::LOCAL_MIN_POLL_SECS
    );
}

#[tokio::test]
async fn immich_3_memories_are_asked_with_a_plain_date_and_come_first() {
    let tmp = tempfile::tempdir().unwrap();
    let port = immich_with(Arc::new(Mutex::new(Vec::new())), Memories::OnThisDay).await;
    let ints = host(tmp.path());
    let reg = Registry::builtin_only();
    let b = binding(port, KEY);
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let Some(Data::Photos(p)) = &read.data else {
        panic!("{:?}", read.error)
    };
    let ids: Vec<&str> = p.photos.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids[0], "p-otd", "on this day first: {ids:?}");
    let mut rest = ids[1..].to_vec();
    rest.sort();
    assert_eq!(rest, ["p-1", "p-svg"]);
    assert_eq!(p.photos[0].caption.as_deref(), Some("Snow day"));
    assert_eq!(
        serde_json::to_value(&p.albums).unwrap(),
        json!([{ "id": "on-this-day", "name": "On this day" }, { "id": "a-1", "name": "Garden" }])
    );
    assert!(read.error.is_none() && read.note.is_none(), "{read:?}");
}

#[tokio::test]
async fn memories_that_fail_leave_the_albums_working_and_settings_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let port = immich_with(Arc::new(Mutex::new(Vec::new())), Memories::Refused).await;
    let ints = Arc::new(host(tmp.path()));
    let reg = Registry::builtin_only();
    let b = binding(port, KEY);
    // A 400 to the plain date, and to the date and time asked next: the binding still works.
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let Some(Data::Photos(p)) = &read.data else {
        panic!("{:?}", read.error)
    };
    let mut ids: Vec<&str> = p.photos.iter().map(|x| x.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["p-1", "p-svg"]);
    assert!(read.error.is_none(), "{read:?}");
    assert_eq!(read.note.as_deref(), Some("memories unavailable"));

    // Settings: working, with a small note, and nothing the component said.
    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let res = app
        .clone()
        .oneshot(
            Request::get("/settings")
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let page =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let line = page
        .split("<li>")
        .find(|l| l.contains("(family-photos)"))
        .unwrap_or_default();
    assert!(line.contains("Working"), "{line}");
    assert!(
        line.contains("isn&#39;t available: Immich didn&#39;t give its memories"),
        "{line}"
    );
    assert!(
        !line.contains("Not working") && !line.contains("HTTP 400"),
        "{line}"
    );
}

/// What the large fake was asked: each path, and the bytes of each answer.
type Asked = Arc<Mutex<Vec<(String, usize)>>>;

/// A large invented library, generated on each request (nothing stored): one album of about 75,000
/// photos and 9,000 videos over twenty years, 240 months of 350 assets. Answers as Immich 3.4 does,
/// and remembers every request with the size of its answer.
async fn large_immich(asked: Asked) -> u16 {
    const MONTHS: usize = 240;
    const PER_MONTH: usize = 350;
    fn month_name(m: usize) -> String {
        format!("{}-{:02}-01", 2006 + m / 12, m % 12 + 1)
    }
    let log = |asked: &Asked, path: String, body: String| {
        asked.lock().unwrap().push((path, body.len()));
        (StatusCode::OK, body)
    };
    let a1 = asked.clone();
    let a2 = asked.clone();
    let a3 = asked.clone();
    let a4 = asked.clone();
    let a5 = asked.clone();
    let app = Router::new()
        .route(
            "/api/albums",
            get(move || {
                let a = a1.clone();
                async move {
                    log(
                        &a,
                        "/api/albums".into(),
                        json!([{ "id": "a-all", "albumName": "Everything",
                "assetCount": MONTHS * PER_MONTH }])
                        .to_string(),
                    )
                }
            }),
        )
        // Asked for its assets, an album would be tens of megabytes: it must never be.
        .route(
            "/api/albums/{id}",
            get(move |Path(id): Path<String>| {
                let a = a2.clone();
                async move {
                    log(
                        &a,
                        format!("/api/albums/{id}"),
                        json!({ "id": id, "albumName": "Everything" }).to_string(),
                    )
                }
            }),
        )
        .route(
            "/api/timeline/buckets",
            get(move || {
                let a = a3.clone();
                async move {
                    let months: Vec<Value> = (0..MONTHS)
                        .map(|m| json!({ "timeBucket": month_name(m), "count": PER_MONTH }))
                        .collect();
                    log(
                        &a,
                        "/api/timeline/buckets".into(),
                        json!(months).to_string(),
                    )
                }
            }),
        )
        .route(
            "/api/timeline/bucket",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let a = a4.clone();
                async move {
                    let t = q.get("timeBucket").cloned().unwrap_or_default();
                    let names: Vec<String> = (0..PER_MONTH)
                        .map(|i| {
                            // About one asset in nine is a video.
                            if i % 9 == 0 {
                                format!("vid-{t}-{i}")
                            } else {
                                format!("img-{t}-{i}")
                            }
                        })
                        .collect();
                    let entries: Vec<(&str, bool, f64)> = names
                        .iter()
                        .map(|n| (n.as_str(), n.starts_with("img-"), 1.5))
                        .collect();
                    log(
                        &a,
                        format!("/api/timeline/bucket?{t}"),
                        month_3x(&entries, "2016-05-01T12:00:00.000Z").to_string(),
                    )
                }
            }),
        )
        .route(
            "/api/memories",
            get(move || {
                let a = a5.clone();
                async move { log(&a, "/api/memories".into(), "[]".into()) }
            }),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

#[tokio::test]
async fn a_large_library_costs_a_few_small_requests_per_refresh() {
    let tmp = tempfile::tempdir().unwrap();
    let asked: Asked = Arc::default();
    let port = large_immich(asked.clone()).await;
    let ints = host(tmp.path());
    let reg = Registry::builtin_only();
    // No album named: the favourites, read the same bounded way.
    let mut b = binding(port, KEY);
    b.settings.remove("albums");
    for poll in 0..3 {
        asked.lock().unwrap().clear();
        ints.poll(&reg, &b).await.unwrap();
        let read = ints.read(&b).unwrap();
        let Some(Data::Photos(p)) = &read.data else {
            panic!("{:?}", read.error)
        };
        // A full show, of pictures only.
        assert_eq!(p.photos.len(), 100, "poll {poll}");
        assert!(
            p.photos.iter().all(|x| x.id.starts_with("img-")),
            "no videos"
        );
        let a = asked.lock().unwrap().clone();
        // The album list, its months, today's memories and six months: nine requests, whatever the
        // library's size; never an album's assets.
        assert_eq!(a.len(), 9, "{a:?}");
        assert!(
            !a.iter().any(|(p, _)| p.starts_with("/api/albums/")),
            "{a:?}"
        );
        let bytes: usize = a.iter().map(|x| x.1).sum();
        assert!(bytes < 1_000_000, "{bytes} bytes for one refresh");
        assert!(
            a.iter()
                .all(|x| x.1 < den_dash::integration_host::MAX_FETCH_BYTES / 8)
        );
    }
}

#[tokio::test]
async fn with_no_album_and_no_favourites_the_binding_works_and_says_what_to_do() {
    let tmp = tempfile::tempdir().unwrap();
    // The fake has an album, but none is named, and it has no favourites.
    let port = immich(Arc::default()).await;
    let ints = Arc::new(host(tmp.path()));
    let reg = Registry::builtin_only();
    let mut b = binding(port, KEY);
    b.settings.remove("albums");
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    assert!(read.error.is_none(), "{read:?}");
    assert_eq!(read.note.as_deref(), Some("no favourites"));
    let Some(Data::Photos(p)) = &read.data else {
        panic!("{read:?}")
    };
    assert!(p.photos.is_empty());

    // Settings tells the admin what to do; a card would say it calmly (plain::card_hint).
    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let res = app
        .clone()
        .oneshot(
            Request::get("/settings")
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let page =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let line = page
        .split("<li>")
        .find(|l| l.contains("(family-photos)"))
        .unwrap_or_default();
    assert!(line.contains("Working"), "{line}");
    assert!(
        line.contains("mark favourites in Immich, or choose Whole library"),
        "{line}"
    );
}

/// An Immich before the compact timeline (1.133): albums carry their assets, the timeline
/// wants a size it no longer takes (400 here), and there is no /api/memories (404).
async fn old_immich() -> u16 {
    let app = Router::new()
        .route("/api/albums", get(|| async {
            (StatusCode::OK, json!([{ "id": "a-1", "albumName": "Garden" }]).to_string())
        }))
        .route("/api/albums/{id}", get(|| async {
            let asset = |id: &str| json!({ "id": id, "type": "IMAGE", "fileCreatedAt": "2024-08-02T09:05:00.000Z",
                "exifInfo": { "exifImageWidth": 1200, "exifImageHeight": 1600, "description": "First tomatoes" } });
            (StatusCode::OK, json!({ "assets": [asset("p-old")] }).to_string())
        }))
        .route("/api/timeline/buckets", get(|| async {
            (StatusCode::BAD_REQUEST, json!({ "message": ["size must be one of: DAY, MONTH"], "statusCode": 400 }).to_string())
        }))
        .route("/api/assets/memory-lane", get(|| async { (StatusCode::OK, "[]".to_string()) }));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

#[tokio::test]
async fn an_older_immich_with_no_album_named_shows_its_albums_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let port = old_immich().await;
    let ints = host(tmp.path());
    let mut b = binding(port, KEY);
    b.settings.remove("albums");
    ints.poll(&Registry::builtin_only(), &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let Some(Data::Photos(p)) = &read.data else {
        panic!("{read:?}")
    };
    assert_eq!(p.photos.len(), 1);
    assert_eq!(p.photos[0].id, "p-old");
    assert_eq!(p.photos[0].caption.as_deref(), Some("First tomatoes"));
    assert!(read.error.is_none() && read.note.is_none(), "{read:?}");
}

/// A fake Immich whose album holds two phone screenshots (9:19.5 and 18:9, no place) and two camera
/// photos (3:4 and 9:16, no place either), and which remembers the month queries it was asked.
async fn immich_with_a_screenshot(queries: Arc<Mutex<Vec<HashMap<String, String>>>>) -> u16 {
    let app = Router::new()
        .route(
            "/api/albums",
            get(|| async {
                (
                    StatusCode::OK,
                    json!([{ "id": "a-1", "albumName": "Garden" }]).to_string(),
                )
            }),
        )
        .route(
            "/api/timeline/buckets",
            get(|| async {
                (
                    StatusCode::OK,
                    json!([{ "timeBucket": "2026-08-01", "count": 4 }]).to_string(),
                )
            }),
        )
        .route(
            "/api/timeline/bucket",
            get(move |Query(q): Query<HashMap<String, String>>| {
                let queries = queries.clone();
                async move {
                    queries.lock().unwrap().push(q);
                    // As Immich rounds them: width / height to three places.
                    let mut m = month_3x(
                        &[
                            ("p-shot", true, 0.461),
                            ("p-shot-18-9", true, 0.5),
                            ("p-camera", true, 0.75),
                            ("p-camera-9-16", true, 0.563),
                        ],
                        "2026-08-02T09:05:00.000Z",
                    );
                    m["city"] = json!(vec![Value::Null; 4]);
                    m["country"] = json!(vec![Value::Null; 4]);
                    m["latitude"] = json!(vec![Value::Null; 4]);
                    m["longitude"] = json!(vec![Value::Null; 4]);
                    (StatusCode::OK, m.to_string())
                }
            }),
        )
        .route(
            "/api/memories",
            get(|| async { (StatusCode::OK, "[]".to_string()) }),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

#[tokio::test]
async fn a_screenshot_is_left_out_by_default_and_shown_when_the_setting_says_no() {
    let tmp = tempfile::tempdir().unwrap();
    let queries = Arc::new(Mutex::new(Vec::new()));
    let port = immich_with_a_screenshot(queries.clone()).await;
    let ints = host(tmp.path());
    let reg = Registry::builtin_only();
    for (setting, want) in [
        (None, vec!["p-camera", "p-camera-9-16"]),
        (Some("yes"), vec!["p-camera", "p-camera-9-16"]),
        (
            Some("no"),
            vec!["p-camera", "p-camera-9-16", "p-shot", "p-shot-18-9"],
        ),
    ] {
        let mut b = binding(port, KEY);
        if let Some(s) = setting {
            b.settings.insert("leave_out_screenshots".into(), s.into());
        }
        ints.poll(&reg, &b).await.unwrap();
        let read = ints.read(&b).unwrap();
        let Some(Data::Photos(p)) = &read.data else {
            panic!("{:?}", read.error)
        };
        let mut ids: Vec<&str> = p.photos.iter().map(|x| x.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, want, "setting {setting:?}");
    }
    // The place comes with the month that is read anyway: no request per photo.
    let q = queries.lock().unwrap();
    assert_eq!(q.len(), 3, "one month per poll");
    assert!(
        q.iter()
            .all(|q| q.get("withCoordinates").map(String::as_str) == Some("true")),
        "{q:?}"
    );
}

#[test]
fn the_immich_pack_offers_leave_out_screenshots() {
    let reg = Registry::builtin_only();
    let i = reg.integration("immich/photos").unwrap();
    let s = i
        .entry
        .settings
        .iter()
        .find(|s| s.key == "leave_out_screenshots")
        .expect("the setting");
    assert_eq!(s.label, "Leave out screenshots");
    assert_eq!(s.choices, ["yes", "no"]);
}

/// The bytes the fake Immich's playback stream gives for a clip (not a real video: the portal
/// passes them on as they come).
const CLIP: &[u8] = b"invented-clip-bytes-0123456789";

/// A clip as Immich 3's `/api/assets/{id}` answers it.
fn clip_3x(id: &str, w: u64, h: u64) -> Value {
    json!({ "id": id, "type": "VIDEO", "originalFileName": "VID_0001.mp4",
            "originalMimeType": "video/mp4", "duration": "0:00:12.000000",
            "isTrashed": false, "isArchived": false, "visibility": "timeline",
            "width": w, "height": h,
            "exifInfo": { "exifImageWidth": w, "exifImageHeight": h, "make": "Sample" } })
}

/// A fake Immich with clips (D52): a month with a picture and four clips. `c-1` streams (with
/// Range), `c-4k` is larger than 1080p, `c-html` answers a web page, `c-away` redirects elsewhere.
/// Every request is noted in `asked` (its path, and its Range if any).
async fn immich_with_clips(asked: Arc<Mutex<Vec<String>>>) -> u16 {
    fn authed(h: &HeaderMap) -> bool {
        h.get("x-api-key").and_then(|v| v.to_str().ok()) == Some(KEY)
    }
    let month = json!({
        "id": ["p-1", "c-1", "c-4k", "c-html", "c-away"],
        "isImage": [true, false, false, false, false],
        "ratio": [0.75, 1.778, 1.778, 1.778, 1.778],
        "isTrashed": [false, false, false, false, false],
        "visibility": ["timeline", "timeline", "timeline", "timeline", "timeline"],
        "fileCreatedAt": vec!["2026-08-02T09:05:00.000Z"; 5],
        "city": vec!["Sample Town"; 5],
        "duration": [Value::Null, "0:00:12.000000", "0:00:12.000000", "0:00:12.000000", "0:00:12.000000"],
    });
    let note =
        move |asked: &Arc<Mutex<Vec<String>>>, what: String| asked.lock().unwrap().push(what);
    let app = Router::new()
        .route(
            "/api/albums",
            get(|| async { json!([{ "id": "a-1", "albumName": "Garden" }]).to_string() }),
        )
        .route(
            "/api/timeline/buckets",
            get(|| async { json!([{ "timeBucket": "2026-08-01", "count": 5 }]).to_string() }),
        )
        .route(
            "/api/timeline/bucket",
            get(move || {
                let m = month.clone();
                async move { m.to_string() }
            }),
        )
        .route("/api/memories", get(|| async { "[]" }))
        .route(
            "/api/assets/{id}",
            get(|h: HeaderMap, Path(id): Path<String>| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                let (w, hh) = if id == "c-4k" {
                    (3840, 2160)
                } else {
                    (1920, 1080)
                };
                (StatusCode::OK, clip_3x(&id, w, hh).to_string())
            }),
        )
        .route(
            "/api/assets/{id}/thumbnail",
            get(|| async { ([(header::CONTENT_TYPE, "image/png")], PNG) }),
        )
        .route(
            "/api/assets/{id}/video/playback",
            get({
                let asked = asked.clone();
                move |h: HeaderMap, Path(id): Path<String>| {
                    let asked = asked.clone();
                    async move {
                        let range = h
                            .get(header::RANGE)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        note(&asked, format!("playback {id} {range}"));
                        if !authed(&h) {
                            return (StatusCode::UNAUTHORIZED, HeaderMap::new(), Vec::new());
                        }
                        let mut out = HeaderMap::new();
                        match id.as_str() {
                            "c-html" => {
                                out.insert(header::CONTENT_TYPE, "text/html".parse().unwrap());
                                (StatusCode::OK, out, b"<script>x</script>".to_vec())
                            }
                            "c-away" => {
                                out.insert(
                                    header::LOCATION,
                                    "http://elsewhere.example/clip.mp4".parse().unwrap(),
                                );
                                (StatusCode::FOUND, out, Vec::new())
                            }
                            _ => {
                                out.insert(header::CONTENT_TYPE, "video/mp4".parse().unwrap());
                                out.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
                                if range == "bytes=0-3" {
                                    out.insert(
                                        header::CONTENT_RANGE,
                                        format!("bytes 0-3/{}", CLIP.len()).parse().unwrap(),
                                    );
                                    (StatusCode::PARTIAL_CONTENT, out, CLIP[..4].to_vec())
                                } else {
                                    (StatusCode::OK, out, CLIP.to_vec())
                                }
                            }
                        }
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    port
}

async fn get_clip(
    app: &Router,
    uri: &str,
    cookie: Option<&str>,
    range: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut req = Request::get(uri);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    if let Some(r) = range {
        req = req.header(header::RANGE, r);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    (
        status,
        headers,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

#[tokio::test]
async fn clips_are_listed_and_streamed_through_the_portal_only() {
    let tmp = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let port = immich_with_clips(asked.clone()).await;
    let ints = Arc::new(host(tmp.path()));
    let reg = Registry::builtin_only();
    let b = binding(port, KEY);
    ints.poll(&reg, &b).await.unwrap();
    let read = ints.read(&b).unwrap();
    let Some(Data::Photos(p)) = read.data else {
        panic!("{:?}", read.error)
    };
    // The 4K clip is left out once its size is known; the others are clips, each with its stream
    // on the portal and its still as a picture.
    let mut ids: Vec<&str> = p.photos.iter().map(|x| x.id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["c-1", "c-away", "c-html", "p-1"]);
    let c1 = p.photos.iter().find(|x| x.id == "c-1").unwrap();
    let clip = c1.clip.as_ref().expect("a clip");
    assert_eq!(clip.seconds, 12);
    assert_eq!(clip.url.as_deref(), Some("/media/family-photos/c-1/clip"));
    assert_eq!(c1.url.as_deref(), Some("/media/family-photos/c-1"));
    assert_eq!((c1.width, c1.height), (1920, 1080));
    assert!(
        p.photos
            .iter()
            .find(|x| x.id == "p-1")
            .unwrap()
            .clip
            .is_none()
    );

    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let admin = format!("dd_admin={ADMIN}");
    // Streamed whole, as a video the portal names, with the key added by the host.
    let (status, headers, body) =
        get_clip(&app, "/media/family-photos/c-1/clip", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, CLIP);
    assert_eq!(headers[header::CONTENT_TYPE], "video/mp4");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'"
    );
    assert!(
        !format!("{headers:?}").contains(KEY),
        "the key stays with the host"
    );
    // A screen seeking: one byte range is passed on, and the answer's range comes back.
    let (status, headers, body) = get_clip(
        &app,
        "/media/family-photos/c-1/clip",
        Some(&admin),
        Some("bytes=0-3"),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, &CLIP[..4]);
    assert_eq!(
        headers[header::CONTENT_RANGE],
        format!("bytes 0-3/{}", CLIP.len())
    );
    // Several ranges, or anything else, are not passed on.
    get_clip(
        &app,
        "/media/family-photos/c-1/clip",
        Some(&admin),
        Some("bytes=0-3,5-9"),
    )
    .await;
    assert!(
        asked.lock().unwrap().contains(&"playback c-1 ".to_string()),
        "{asked:?}"
    );
    // A web page is not passed on as a clip, nor is a redirect followed elsewhere.
    for id in ["c-html", "c-away"] {
        let (status, _, body) = get_clip(
            &app,
            &format!("/media/family-photos/{id}/clip"),
            Some(&admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{id}");
        assert!(!String::from_utf8_lossy(&body).contains("script"), "{id}");
    }
    let before = asked.lock().unwrap().len();
    // Only a clip the binding lists, only to whoever may see it; nothing is fetched otherwise.
    for uri in [
        "/media/family-photos/p-1/clip",
        "/media/family-photos/c-4k/clip",
        "/media/family-photos/c-2/clip",
        "/media/elsewhere/c-1/clip",
        "/media/family-photos/..%2Fapi%2Falbums/clip",
    ] {
        assert_eq!(
            get_clip(&app, uri, Some(&admin), None).await.0,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    for cookie in [
        None,
        Some("dd_display=not-a-paired-screen"),
        Some("dd_admin=not-a-session"),
    ] {
        assert_eq!(
            get_clip(&app, "/media/family-photos/c-1/clip", cookie, None)
                .await
                .0,
            StatusCode::NOT_FOUND,
            "{cookie:?}"
        );
    }
    assert_eq!(
        asked.lock().unwrap().len(),
        before,
        "nothing was fetched for them"
    );
}

/// A paired screen, by its display: the store's own pairing steps (the screen asks, the admin
/// approves, the screen claims), giving its device cookie.
fn paired(store: &Store, display: &str, n: u8) -> String {
    // A device token is 64 hex digits.
    let token = format!("{n:02x}").repeat(32);
    assert!(
        store
            .add_pairing(display, "ABCDEF", "request-1", 600)
            .unwrap()
    );
    assert!(store.approve_pairing(display, "ABCDEF", "admin").unwrap());
    assert!(
        store
            .claim_pairing(display, "request-1", &token, None)
            .unwrap()
    );
    format!("dd_display={token}")
}

#[tokio::test]
async fn a_screen_streams_a_clip_only_where_its_display_shows_clips() {
    let tmp = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let port = immich_with_clips(asked.clone()).await;
    let ints = Arc::new(host(tmp.path()));
    let reg = Registry::builtin_only();
    let b = binding(port, KEY);
    ints.poll(&reg, &b).await.unwrap();

    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    // Three day boards for the household, whose picture show plays clips from the default photos
    // binding: one as the template makes it (clips on), one with Show clips here off, and one whose
    // picture show reads another binding.
    let t = reg.display_template("day-board/day-board").unwrap();
    let place = store.add_place("Hall", "test").unwrap();
    for id in ["clips-on", "clips-off", "other-photos"] {
        let mut d = t.template.display(id, id, &place);
        d.audience.see = vec![
            den_dash::fixture::Role::Adult,
            den_dash::fixture::Role::Child,
        ];
        store.create_display(&d, "test").unwrap();
    }
    store
        .set_card_setting("clips-off", &["photo"], "clips", None, "test")
        .unwrap();
    store
        .set_card_setting(
            "other-photos",
            &["photo"],
            "binding",
            Some(&json!("holiday-photos")),
            "test",
        )
        .unwrap();
    let on = paired(&store, "clips-on", 1);
    let off = paired(&store, "clips-off", 2);
    let other = paired(&store, "other-photos", 3);
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints,
    ));
    let uri = "/media/family-photos/c-1/clip";
    let (status, _, body) = get_clip(&app, uri, Some(&on), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, CLIP);
    let before = asked.lock().unwrap().len();
    // Show clips here off, or a picture show that reads another binding: the same 404 as for a
    // clip that isn't there, and nothing fetched. The still stays theirs to see.
    for cookie in [&off, &other] {
        assert_eq!(
            get_clip(&app, uri, Some(cookie), None).await.0,
            StatusCode::NOT_FOUND,
            "{cookie}"
        );
        assert_eq!(
            get_media_as(&app, "/media/family-photos/c-1", Some(cookie))
                .await
                .0,
            StatusCode::OK,
            "{cookie}"
        );
    }
    let playbacks = |a: &[String]| a.iter().filter(|x| x.starts_with("playback")).count();
    let now = asked.lock().unwrap().clone();
    assert_eq!(
        playbacks(&now),
        playbacks(&now[..before]),
        "no clip was fetched for them"
    );
    // The admin's preview plays it, whatever the displays say.
    let admin = format!("dd_admin={ADMIN}");
    assert_eq!(
        get_clip(&app, uri, Some(&admin), None).await.0,
        StatusCode::OK
    );
}
