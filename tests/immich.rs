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
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const KEY: &str = "invented-key";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-invented-picture";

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
                (StatusCode::OK, json!([{ "id": "a-1", "albumName": "Garden" }]).to_string())
            }),
        )
        .route(
            "/api/albums/{id}",
            get(|h: HeaderMap| async move {
                if !authed(&h) {
                    return (StatusCode::UNAUTHORIZED, String::new());
                }
                let asset = |id: &str| json!({ "id": id, "type": "IMAGE", "fileCreatedAt": "2026-08-02T09:05:00.000Z",
                    "exifInfo": { "exifImageWidth": 1200, "exifImageHeight": 1600, "description": "First tomatoes" } });
                (StatusCode::OK, json!({ "assets": [asset("p-1"), asset("p-svg")] }).to_string())
            }),
        )
        .route(
            "/api/memories",
            get(move |Query(q): Query<HashMap<String, String>>| async move { memories_3x(memories, &q) }),
        )
        .route(
            "/api/assets/{id}/thumbnail",
            get(move |h: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>| {
                let sizes = sizes.clone();
                async move {
                    sizes.lock().unwrap().push(q.get("size").cloned().unwrap_or_default());
                    match (authed(&h), id.as_str()) {
                        (false, _) => (StatusCode::UNAUTHORIZED, Vec::new()),
                        (true, "p-svg") => (StatusCode::OK, b"<svg xmlns='http://www.w3.org/2000/svg'><script>x</script></svg>".to_vec()),
                        (true, _) => (StatusCode::OK, PNG.to_vec()),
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

fn binding(port: u16, key: &str) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://photos.example:{port}").into(),
    );
    settings.insert("api_key".into(), key.into());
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
    let urls: Vec<Option<&str>> = p.photos.iter().map(|x| x.url.as_deref()).collect();
    assert_eq!(
        urls,
        [
            Some("/media/family-photos/p-1"),
            Some("/media/family-photos/p-svg")
        ]
    );
    assert_eq!(p.photos[0].caption.as_deref(), Some("First tomatoes"));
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
    assert_eq!(ids, ["p-otd", "p-1", "p-svg"]);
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
    let ids: Vec<&str> = p.photos.iter().map(|x| x.id.as_str()).collect();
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
