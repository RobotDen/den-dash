//! The clean-up sprint's music can be something a search found (D65): on Settings → Clean-up sprint,
//! a search of the media player's service as the admin, beside the library, and the chosen item's
//! URI and name saved.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability, Data};
use den_dash::integration_host::Integrations;
use den_dash::intent::{Executor, Intent};
use den_dash::pack::Registry;
use den_dash::store::Store;
use den_dash::store::sprints::Target;
use den_dash::web::{self, AppState};
use den_dash::{fixture, samples};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PAGE: &str = "/settings/sprint";

/// Each intent asked for, with its parameters.
type Asked = Vec<(String, Map<String, Value>)>;

/// A music service that notes what it is asked, and whose search finds an invented catalog's items.
#[derive(Clone, Default)]
struct Catalog(Arc<Mutex<Asked>>);

impl Executor for Catalog {
    fn execute(
        &self,
        _: &Registry,
        _: Option<&Binding>,
        i: &Intent,
        p: &Map<String, Value>,
    ) -> Result<Value, String> {
        self.0.lock().unwrap().push((i.name.clone(), p.clone()));
        if i.name != "media_player.search" {
            return Ok(json!({}));
        }
        Ok(answered(match p["query"].as_str().unwrap_or("") {
            "sample band" => json!({ "items": [
                { "id": "spotify://artist/r1", "name": "Sample Band", "kind": "artist" },
                { "id": "spotify://playlist/p1", "name": "Tidy <up>", "kind": "playlist", "by": "Sample DJ" },
            ] }),
            // An id with a `|` in it, and a name that turns itself around or carries a control
            // character.
            "odd" => json!({ "items": [
                { "id": "spotify://track/a|b", "name": "Song\u{202e}gnos\u{2066}\u{0007}", "kind": "track", "by": "\u{200f}Band" },
            ] }),
            "broken" => return Err("the service is down".into()),
            _ => json!({ "items": [] }),
        }))
    }
}

/// A search's answer as the component host gives it to the executor's caller: the reply, one
/// level down, beside how many frames were sent.
fn answered(reply: Value) -> Value {
    json!({ "sent": 1, "result": reply })
}

struct Home {
    st: Arc<AppState>,
    router: Router,
    asked: Catalog,
}

fn home() -> Home {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let b = Binding {
        id: "music".into(),
        capability: Capability::MediaPlayer,
        provider: "music-assistant/server".into(),
        label: "Music".into(),
        settings: Map::new(),
        is_default: false,
        secret_keys: Vec::new(),
    };
    store.save_binding(&b, "test").unwrap();
    let ints = Arc::new(Integrations::inert());
    let data = json!({
        "players": [{ "id": "stereo", "name": "Stereo", "state": "idle" }],
        "library": [{ "id": "library://playlist/7", "name": "Chores mix", "kind": "playlist" }],
    });
    ints.accept_push(&b, Data::parse(Capability::MediaPlayer, data).unwrap());
    let asked = Catalog::default();
    let st = AppState::with_integrations(store, None, None, Box::new(asked.clone()), ints);
    let app = web::router(st.clone());
    Home {
        st,
        router: app,
        asked,
    }
}

struct Res {
    status: StatusCode,
    body: String,
}

async fn post(app: &Router, uri: &str, cookie: &str, body: &str) -> Res {
    let req = Request::post(uri)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn admin() -> String {
    format!("dd_admin={ADMIN}")
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// The hidden `found` fields a page carries, as the browser sends them back.
fn found_fields(page: &str) -> String {
    page.split("name=\"found\" value=\"")
        .skip(1)
        .map(|rest| {
            let v = &rest[..rest.find('"').unwrap()];
            let v = v
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&amp;", "&");
            format!("&found={}", enc(&v))
        })
        .collect()
}

#[tokio::test]
async fn a_search_s_result_can_be_the_sprint_s_music() {
    let h = home();
    let search = format!("{PAGE}/search");
    // The page offers a search beside the library.
    let p = post(&h.router, &search, &admin(), "q=").await;
    assert_eq!(p.status, StatusCode::OK);
    assert!(
        p.body.contains("name=\"q\"") && p.body.contains("Chores mix"),
        "{}",
        p.body
    );
    assert!(p.body.contains("Type what to search for"), "{}", p.body);

    // A search, as the admin: its results join the list, with what they are, and nothing is saved.
    let p = post(
        &h.router,
        &search,
        &admin(),
        "q=sample+band&player=music%7Cstereo",
    )
    .await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    assert!(p.body.contains("Found 2"), "{}", p.body);
    assert!(p.body.contains("Sample Band (artist)"), "{}", p.body);
    assert!(
        p.body.contains("Tidy &lt;up&gt; (playlist, Sample DJ)"),
        "{}",
        p.body
    );
    assert!(p.body.contains("Chores mix"));
    // What was picked and not saved yet stays picked.
    assert!(
        p.body.contains("value=\"music|stereo\" selected"),
        "{}",
        p.body
    );
    let asked = h.asked.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "media_player.search");
    assert_eq!(asked[0].1["query"], "sample band");
    assert_eq!(h.st.store.sprint_house().unwrap().item, None);

    // Pick one and Save: its URI and name are kept.
    let save = format!(
        "item=music%7Cspotify%3A%2F%2Fplaylist%2Fp1&player=music%7Cstereo{}",
        found_fields(&p.body)
    );
    let r = post(&h.router, PAGE, &admin(), &save).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let house = h.st.store.sprint_house().unwrap();
    assert_eq!(
        house.item,
        Some(Target {
            binding: "music".into(),
            id: "spotify://playlist/p1".into(),
            name: "Tidy <up> (playlist, Sample DJ)".into(),
        })
    );
    // It stays on the page, and saving the page again keeps it.
    let req = Request::get(PAGE)
        .header(header::COOKIE, admin())
        .body(Body::empty())
        .unwrap();
    let res = h.router.clone().oneshot(req).await.unwrap();
    let page =
        String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned();
    assert!(
        page.contains("Tidy &lt;up&gt; (playlist, Sample DJ) (not there now)"),
        "{page}"
    );
    let again = "item=music%7Cspotify%3A%2F%2Fplaylist%2Fp1&player=music%7Cstereo";
    assert_eq!(
        post(&h.router, PAGE, &admin(), again).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(h.st.store.sprint_house().unwrap(), house);
}

#[tokio::test]
async fn only_what_a_search_can_give_is_kept() {
    let h = home();
    let try_save = |(binding, id, name): (&str, &str, &str)| {
        let found = json!({ "binding": binding, "id": id, "name": name }).to_string();
        format!(
            "item={}&player=music%7Cstereo&found={}",
            enc(&format!("{binding}|{id}")),
            enc(&found)
        )
    };
    // An address, a binding that doesn't search, an empty name (or one of only characters that
    // are dropped), and not an item id: refused, as a made-up item is.
    for bad in [
        ("music", "https://example.com/x.mp3", "A stream"),
        ("lamps", "spotify://track/t1", "Song"),
        ("music", "spotify://track/t1", " "),
        ("music", "spotify://track/t1", "\u{202e}\u{0007}"),
        ("music", "not-an-id", "Song"),
    ] {
        let r = post(&h.router, PAGE, &admin(), &try_save(bad)).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad:?}: {}", r.body);
        assert!(r.body.contains("pick again"), "{bad:?}");
    }
    assert_eq!(h.st.store.sprint_house().unwrap().item, None);
    // Found and well formed: kept.
    let ok = try_save(("music", "spotify://track/t1", "Song (track)"));
    assert_eq!(
        post(&h.router, PAGE, &admin(), &ok).await.status,
        StatusCode::SEE_OTHER
    );

    // A search that fails, or finds nothing, says so; signed out, no search at all.
    let search = format!("{PAGE}/search");
    let p = post(&h.router, &search, &admin(), "q=broken").await;
    assert!(
        p.body.contains("didn&#39;t work") && p.body.contains("the service is down"),
        "{}",
        p.body
    );
    let p = post(&h.router, &search, &admin(), "q=nothing+like+it").await;
    assert!(p.body.contains("found nothing"), "{}", p.body);
    let before = h.asked.0.lock().unwrap().len();
    let r = post(&h.router, &search, "", "q=sample+band").await;
    assert_ne!(r.status, StatusCode::OK);
    assert_eq!(h.asked.0.lock().unwrap().len(), before);
}

#[tokio::test]
async fn an_odd_id_comes_back_whole_and_a_name_can_t_turn_itself_around() {
    let h = home();
    let p = post(&h.router, &format!("{PAGE}/search"), &admin(), "q=odd").await;
    assert_eq!(p.status, StatusCode::OK, "{}", p.body);
    // Shown without the characters that reverse text or control the terminal.
    assert!(p.body.contains("Songgnos (track, Band)"), "{}", p.body);
    assert!(!p.body.contains('\u{202e}') && !p.body.contains('\u{0007}'));
    let save = format!(
        "item={}&player=music%7Cstereo{}",
        enc("music|spotify://track/a|b"),
        found_fields(&p.body)
    );
    let r = post(&h.router, PAGE, &admin(), &save).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER, "{}", r.body);
    let item = h.st.store.sprint_house().unwrap().item.unwrap();
    assert_eq!(item.id, "spotify://track/a|b");
    assert_eq!(item.name, "Songgnos (track, Band)");
    // A name sent back with them in it is made plain too.
    let sent =
        json!({ "binding": "music", "id": "spotify://track/t9", "name": "A\u{202e}B\u{200e}" });
    let save = format!(
        "item={}&player=music%7Cstereo&found={}",
        enc("music|spotify://track/t9"),
        enc(&sent.to_string())
    );
    assert_eq!(
        post(&h.router, PAGE, &admin(), &save).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(h.st.store.sprint_house().unwrap().item.unwrap().name, "AB");
}
