//! A picture the photo service doesn't give (an error answer, an empty one, nothing at all): the
//! portal answers at once, leaves that picture out of the binding's photos for a while so a card
//! shows the next one, doesn't ask the service again until the wait is over, and logs it once.
//! Against a fake picture server on this machine, with invented ids.

use axum::Router;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use den_dash::capability::{Binding, Capability, Data};
use den_dash::egress::{Resolve, SystemResolver};
use den_dash::integration_host::{Egress, Integrations};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use serde_json::json;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path as FsPath;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-invented-picture";

struct Here;
impl Resolve for Here {
    fn resolve(&self, _: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))])
    }
}

/// Thumbnails: `p-404` isn't there, `p-500` breaks, `p-empty` answers with nothing, anything else
/// is a picture. Every request is counted, by id.
async fn pictures(asked: Arc<Mutex<Vec<String>>>) -> u16 {
    let app = Router::new().route(
        "/api/assets/{id}/thumbnail",
        get(move |Path(id): Path<String>| {
            let asked = asked.clone();
            async move {
                asked.lock().unwrap().push(id.clone());
                match id.as_str() {
                    "p-404" => (StatusCode::NOT_FOUND, Vec::new()),
                    "p-500" => (StatusCode::INTERNAL_SERVER_ERROR, b"oops".to_vec()),
                    "p-empty" => (StatusCode::OK, Vec::new()),
                    _ => (StatusCode::OK, PNG.to_vec()),
                }
            }
        }),
    );
    let l = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

fn binding(port: u16) -> Binding {
    let mut settings = serde_json::Map::new();
    settings.insert(
        "address".into(),
        format!("http://photos.example:{port}").into(),
    );
    settings.insert("api_key".into(), "invented-key".into());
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

async fn get_media(app: &Router, id: &str) -> StatusCode {
    app.clone()
        .oneshot(
            Request::get(format!("/media/family-photos/{id}"))
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

/// The photos the binding gives a card now: (id, has a url).
fn listed(ints: &Integrations, b: &Binding) -> Vec<(String, bool)> {
    match ints.read(b).and_then(|r| r.data) {
        Some(Data::Photos(p)) => p
            .photos
            .iter()
            .map(|x| (x.id.clone(), x.url.is_some()))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_picture_that_cant_be_fetched_is_skipped_and_not_asked_for_again_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let port = pictures(asked.clone()).await;
    let ints = Arc::new(
        Integrations::new(
            &tmp.path().join("components"),
            FsPath::new(env!("CARGO_BIN_EXE_den-dash")),
            Arc::new(Egress {
                resolver: Arc::new(SystemResolver),
            }),
        )
        .unwrap()
        .with_resolver(Arc::new(Here)),
    );
    let b = binding(port);
    let ids = ["p-404", "p-500", "p-empty", "p-1"];
    let photos = json!({ "photos": ids.iter().map(|id| json!({ "id": id, "width": 4, "height": 3,
        "url": format!("/media/family-photos/{id}") })).collect::<Vec<_>>() });
    ints.accept_push(&b, Data::parse(Capability::Photos, photos).unwrap());

    let store = Store::open_in_memory().unwrap();
    store.save_binding(&b, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let app = web::router(AppState::with_integrations(
        store,
        None,
        None,
        Box::new(den_dash::intent::Providers::new(ints.clone())),
        ints.clone(),
    ));

    // Before anything is asked, every photo is offered.
    assert!(listed(&ints, &b).iter().all(|(_, url)| *url));

    // A 404, a 500 and an empty answer: each fails once, as 502, and is then left out of the
    // photos, so the photo card (the first photo with a url) shows the next one: p-1.
    for id in ["p-404", "p-500", "p-empty"] {
        assert_eq!(get_media(&app, id).await, StatusCode::BAD_GATEWAY, "{id}");
    }
    assert_eq!(
        listed(&ints, &b),
        [
            ("p-404".to_string(), false),
            ("p-500".to_string(), false),
            ("p-empty".to_string(), false),
            ("p-1".to_string(), true),
        ]
    );
    assert_eq!(get_media(&app, "p-1").await, StatusCode::OK);

    // Asked again while it waits (a screen still holding the old scene): answered at once, and the
    // service isn't asked again. The log line is written for its first miss only.
    let before = asked.lock().unwrap().len();
    for _ in 0..5 {
        assert_eq!(get_media(&app, "p-404").await, StatusCode::BAD_GATEWAY);
    }
    assert_eq!(
        asked.lock().unwrap().len(),
        before,
        "a missed picture isn't fetched again while it waits"
    );
    assert!(ints.picture_missed(&b, "p-404"));
    assert!(
        !ints.note_picture_miss(&b, "p-404"),
        "a second miss isn't logged again"
    );

    // A picture that works again is offered again.
    ints.note_picture_ok(&b, "p-500");
    assert!(!ints.picture_missed(&b, "p-500"));
    assert!(listed(&ints, &b).contains(&("p-500".to_string(), true)));
}

#[test]
fn misses_back_off_longer_each_time_up_to_an_hour() {
    use den_dash::integration_host::{PICTURE_MISS_FIRST, PICTURE_MISS_MAX};
    assert_eq!(PICTURE_MISS_FIRST.as_secs(), 5 * 60);
    assert_eq!(PICTURE_MISS_MAX.as_secs(), 60 * 60);
    let ints = Integrations::inert();
    let b = binding(1);
    assert!(
        ints.note_picture_miss(&b, "p-x"),
        "the first miss is the one logged"
    );
    for _ in 0..10 {
        assert!(!ints.note_picture_miss(&b, "p-x"));
    }
    assert!(ints.picture_missed(&b, "p-x"));
    // Another binding's settings: another picture.
    let mut other = binding(2);
    other.id = "other-photos".into();
    assert!(!ints.picture_missed(&other, "p-x"));
}
