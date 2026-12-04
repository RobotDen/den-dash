//! The household after setup: the settings page that edits people, places and lists, and
//! `den-dash admin household replace`, which starts over from a household file of one's own. All
//! with invented households: the sample, and a second one written here.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::store::{self, Store};
use den_dash::{fixture, samples, web};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tower::ServiceExt;

/// Someone's own household, invented: it keeps the two places the sample's displays stand in.
const OWN: &str = r#"
format = "den-dash/fixture@0"
kind = "household"
id = "own-household"
name = "The Invented Family"

[[places]]
id = "kitchen"
name = "Galley"

[[places]]
id = "hallway"
name = "Front hall"

[[people]]
id = "sam"
name = "Sam"
role = "adult"

[[people]]
id = "kit"
name = "Kit"
role = "child"

[[lists]]
id = "shopping"
name = "Shopping"
items = [{ text = "Oat milk", person = "sam" }]
"#;

struct Resp {
    status: StatusCode,
    body: String,
    location: Option<String>,
}

async fn send(app: &Router, req: Request<Body>) -> Resp {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let location = res
        .headers()
        .get(header::LOCATION)
        .map(|v| v.to_str().unwrap().to_string());
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Resp {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
        location,
    }
}

fn get(uri: &str, cookie: Option<&str>) -> Request<Body> {
    let mut r = Request::get(uri).header(header::HOST, "den.example");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::empty()).unwrap()
}

fn post(uri: &str, cookie: Option<&str>, form: &str, origin: &str) -> Request<Body> {
    let mut r = Request::post(uri)
        .header(header::HOST, "den.example")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ORIGIN, origin);
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    r.body(Body::from(form.to_string())).unwrap()
}

const HERE: &str = "http://den.example";

fn sample_app() -> (Router, Arc<web::AppState>) {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
    let st = web::AppState::new(store, None);
    (web::router(st.clone()), st)
}

async fn sign_in(app: &Router, st: &web::AppState) -> String {
    let code = den_dash::settings::new_token();
    st.store.add_admin_code(&code, 900).unwrap();
    let res = app
        .clone()
        .oneshot(post("/admin", None, &format!("code={code}"), HERE))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let set = res.headers()[header::SET_COOKIE].to_str().unwrap();
    set.split(';').next().unwrap().to_string()
}

/// The household actions in the event log, oldest first, each once.
fn events(st: &web::AppState) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in st.store.recent_events(500).unwrap().into_iter().rev() {
        let a = e.action;
        let ours = ["people.", "places.", "lists."]
            .iter()
            .any(|p| a.starts_with(p));
        if ours && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

#[tokio::test]
async fn the_household_page_needs_the_admin_and_refuses_other_sites() {
    let (app, st) = sample_app();
    let r = send(&app, get("/settings/household", None)).await;
    assert_eq!(r.location.as_deref(), Some("/admin"));
    let r = send(
        &app,
        post(
            "/settings/household/people",
            None,
            "name=X&role=adult",
            HERE,
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let cookie = sign_in(&app, &st).await;
    let r = send(
        &app,
        post(
            "/settings/household/people/ada/delete",
            Some(&cookie),
            "",
            "https://evil.example",
        ),
    )
    .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert!(st.store.person("ada").unwrap().is_some());
    // The settings index links to it.
    let r = send(&app, get("/settings", Some(&cookie))).await;
    assert!(r.body.contains("/settings/household"), "{}", r.body);
}

#[tokio::test]
async fn an_admin_edits_people_places_and_lists_and_each_change_is_logged() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let c = Some(cookie.as_str());
    let page = send(&app, get("/settings/household", c)).await;
    assert_eq!(page.status, StatusCode::OK);
    for name in ["Ada", "Kitchen", "Chores"] {
        assert!(page.body.contains(name), "{name}");
    }

    // People: add (a name with markup is shown as text), change, remove.
    let r = send(
        &app,
        post(
            "/settings/household/people",
            c,
            "name=Morgan+%3Cb%3EX%3C%2Fb%3E&role=service%3Arobot",
            HERE,
        ),
    )
    .await;
    assert_eq!(r.location.as_deref(), Some("/settings/household"));
    let page = send(&app, get("/settings/household", c)).await;
    assert!(page.body.contains("Morgan &lt;b&gt;X&lt;/b&gt;"));
    assert!(!page.body.contains("<b>X</b>"));
    let id = "morgan-b-x-b";
    assert_eq!(
        st.store.person(id).unwrap().unwrap().kind.as_deref(),
        Some("robot")
    );
    send(
        &app,
        post(
            &format!("/settings/household/people/{id}"),
            c,
            "name=Morgan&role=guest",
            HERE,
        ),
    )
    .await;
    let p = st.store.person(id).unwrap().unwrap();
    assert_eq!(
        (p.name.as_str(), p.role.as_str(), p.kind),
        ("Morgan", "guest", None)
    );
    send(
        &app,
        post(
            &format!("/settings/household/people/{id}/delete"),
            c,
            "",
            HERE,
        ),
    )
    .await;
    assert!(st.store.person(id).unwrap().is_none());

    // Refusals come back on the page, with nothing changed.
    send(
        &app,
        post("/settings/household/people/ada/delete", c, "", HERE),
    )
    .await;
    let r = send(
        &app,
        post("/settings/household/people/rowan/delete", c, "", HERE),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("last adult"), "{}", r.body);
    let r = send(
        &app,
        post("/settings/household/places/kitchen/delete", c, "", HERE),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.body.contains("move or remove that display"), "{}", r.body);
    let r = send(
        &app,
        post("/settings/household/people", c, "name=X&role=wizard", HERE),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // Places and lists.
    send(
        &app,
        post("/settings/household/places", c, "name=Garden+shed", HERE),
    )
    .await;
    send(
        &app,
        post("/settings/household/places/garden-shed/delete", c, "", HERE),
    )
    .await;
    send(
        &app,
        post(
            "/settings/household/lists/chores",
            c,
            "name=House+chores&items=Sweep%0D%0AWater+the+plants",
            HERE,
        ),
    )
    .await;
    let chores = st.store.list("chores").unwrap().unwrap();
    assert_eq!(chores.name, "House chores");
    assert_eq!(chores.items.len(), 2);

    assert_eq!(
        events(&st),
        [
            "people.added",
            "people.changed",
            "people.removed",
            "places.added",
            "places.removed",
            "lists.changed"
        ]
    );
}

#[tokio::test]
async fn a_card_whose_list_was_removed_says_so() {
    let (app, st) = sample_app();
    let cookie = sign_in(&app, &st).await;
    let c = Some(cookie.as_str());
    let scene = "/api/v0/displays/kitchen-panel/scenes/day-board";
    let before = send(&app, get(scene, c)).await;
    assert_eq!(before.status, StatusCode::OK);
    assert!(!before.body.contains("This list was removed."));
    let r = send(
        &app,
        post("/settings/household/lists/chores/delete", c, "", HERE),
    )
    .await;
    assert_eq!(r.location.as_deref(), Some("/settings/household"));
    let after = send(&app, get(scene, c)).await;
    assert_eq!(after.status, StatusCode::OK, "the display still works");
    assert!(
        after.body.contains("This list was removed."),
        "{}",
        after.body
    );
    // The other list cards are as they were.
    let v: Value = serde_json::from_str(&after.body).unwrap();
    assert!(v.to_string().contains("Shopping"));
}

// --- the command line ----------------------------------------------------------------------------

fn den_dash(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(args)
        .env("DEN_DASH_LOG", "warn")
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn install_sample(dir: &Path) {
    let db = store::prepare_data_dir(dir).unwrap();
    Store::open(&db)
        .unwrap()
        .install_fixture(&fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap(), "test")
        .unwrap();
}

fn household(dir: &Path) -> Value {
    let s = Store::open(&dir.join(store::DB_FILE)).unwrap();
    json!({
        "name": s.install_name().unwrap(),
        "people": serde_json::to_value(s.people().unwrap()).unwrap(),
        "places": serde_json::to_value(s.places().unwrap()).unwrap(),
        "lists": serde_json::to_value(s.lists().unwrap()).unwrap(),
        "displays": s.displays().unwrap().len(),
    })
}

#[test]
fn starting_over_from_an_own_household_file_with_a_dry_run_first() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install_sample(&dir);
    let file = tmp.path().join("my-household.toml");
    std::fs::write(&file, OWN).unwrap();
    let (d, f) = (dir.to_str().unwrap(), file.to_str().unwrap());
    let before = household(&dir);

    let (ok, out) = den_dash(&[
        "--data-dir",
        d,
        "admin",
        "household",
        "replace",
        f,
        "--dry-run",
    ]);
    assert!(ok, "{out}");
    for said in [
        "people: 2 added, 0 kept",
        "6 removed",
        "  - living-room",
        "list today",
        "Dry run: nothing was changed",
    ] {
        assert!(out.contains(said), "{said:?} in {out}");
    }
    assert_eq!(household(&dir), before, "a dry run changes nothing");

    let (ok, out) = den_dash(&["--data-dir", d, "admin", "household", "replace", f]);
    assert!(ok, "{out}");
    assert!(
        out.contains("Replaced the household with The Invented Family"),
        "{out}"
    );
    let after = household(&dir);
    assert_eq!(after["name"], "The Invented Family");
    assert_eq!(
        after["people"],
        json!([
            { "id": "sam", "name": "Sam", "role": "adult" },
            { "id": "kit", "name": "Kit", "role": "child" },
        ])
    );
    assert_eq!(after["displays"], before["displays"], "displays stay");

    // A file that would leave a display without its place is refused whole.
    let bad = tmp.path().join("bad.toml");
    std::fs::write(&bad, OWN.replace("id = \"hallway\"", "id = \"porch\"")).unwrap();
    let (ok, out) = den_dash(&[
        "--data-dir",
        d,
        "admin",
        "household",
        "replace",
        bad.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(
        out.contains("hallway") && out.contains("nothing was changed"),
        "{out}"
    );
    assert_eq!(household(&dir), after);
}

#[test]
fn a_replaced_household_round_trips_through_export_and_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("data");
    install_sample(&dir);
    let d = dir.to_str().unwrap();
    // From standard input, as on an install whose service user can't read the private file.
    let mut child = Command::new(env!("CARGO_BIN_EXE_den-dash"))
        .args(["--data-dir", d, "admin", "household", "replace", "-"])
        .env("DEN_DASH_LOG", "warn")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), OWN.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    let (ok, out) = (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr),
    );
    assert!(ok, "{out}");
    let replaced = household(&dir);
    assert_eq!(
        replaced["lists"][0]["items"][0],
        json!({ "text": "Oat milk", "person": "sam" })
    );

    let export = tmp.path().join("export.db");
    let (ok, out) = den_dash(&["--data-dir", d, "export", "--to", export.to_str().unwrap()]);
    assert!(ok, "{out}");
    let restored = tmp.path().join("restored");
    let (ok, out) = den_dash(&[
        "--data-dir",
        restored.to_str().unwrap(),
        "restore",
        export.to_str().unwrap(),
    ]);
    assert!(ok, "{out}");
    assert_eq!(household(&restored), replaced);
}
