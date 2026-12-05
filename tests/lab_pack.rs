//! The lab pack (D20) on the sample lab: the command center (D36) shows the cluster, Proxmox, the
//! GPUs, the job queue, sensors, cameras, alerts, the runbook and the experiment log, read-only,
//! from the sample data; and the command center template makes the same display for any install.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture;
use den_dash::samples;
use den_dash::store::Store;
use den_dash::web;
use http_body_util::BodyExt;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// The sample lab as setup leaves it: the fixture, and its capabilities bound to the sample data.
/// The sample's dates move so that the day they are written for is today: the cards are drawn on
/// that day here (the lab's `dates_from`), so the dates below are as the data writes them.
fn lab() -> Router {
    lab_on("2026-12-04T12:00:00Z")
}

fn lab_on(now: &str) -> Router {
    let store = Store::open_in_memory().unwrap();
    store
        .install_fixture(&fixture::parse(samples::SAMPLE_LAB).unwrap(), "test")
        .unwrap();
    den_dash::settings::bind_samples_for(&store, "test", "sample-lab").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    let st = web::AppState::new(store, None);
    st.fix_clock(now.parse().unwrap());
    web::router(st)
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, String) {
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// A scene as the admin's preview gets it: the cards' view trees, as JSON.
async fn scene(app: &Router, display: &str, scene: &str) -> serde_json::Value {
    let req = Request::get(format!("/api/v0/displays/{display}/scenes/{scene}"))
        .header(header::HOST, "den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// Every text and badge of one card, in order, joined with " | ".
fn texts(scene: &serde_json::Value, card: &str) -> String {
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(t) = m.get("text").and_then(|t| t.as_str()) {
                    out.push(t.to_string());
                }
                for (k, x) in m {
                    if k != "text" {
                        walk(x, out);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let c = scene["cards"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == card)
        .unwrap_or_else(|| panic!("no card {card} in {scene}"));
    let mut out = vec![];
    walk(&c["view"], &mut out);
    out.join(" | ")
}

#[tokio::test]
async fn the_command_center_shows_the_whole_lab() {
    let app = lab();
    let o = scene(&app, "shelf-screen", "overview").await;

    let k = texts(&o, "kubernetes");
    assert!(k.starts_with("Kubernetes"), "{k}");
    assert!(
        k.contains("node dune") && k.contains("memory pressure"),
        "{k}"
    );
    assert!(k.contains("failing | robotics/arm-replay"), "{k}");
    assert!(!k.contains("VM 101"), "only the Kubernetes group: {k}");

    let p = texts(&o, "proxmox");
    assert!(
        p.contains("VM 101 files") && p.contains("CT 201 dns"),
        "{p}"
    );
    assert!(p.contains("warning | cedar pool tank"), "{p}");

    let g = texts(&o, "gpus");
    assert!(g.contains("atlas GPU 0 | 94%"), "{g}");
    assert!(g.contains("offline | birch GPU 1"), "{g}");

    // The job queue, failed jobs first.
    let j = texts(&o, "jobs");
    assert!(
        j.starts_with("Job queue | failing | Arm calibration replay"),
        "{j}"
    );
    assert!(j.contains("Training run 3 of 5 | 40%"), "{j}");

    // Alerts gather every group's warnings, failures and machines gone missing.
    let a = texts(&o, "alerts");
    for name in [
        "robotics/arm-replay",
        "Arm calibration replay",
        "birch GPU 1",
        "node dune",
        "cedar pool tank",
        "atlas fans",
    ] {
        assert!(a.contains(name), "{name} in {a}");
    }
    assert!(!a.contains("VM 101") && !a.contains("atlas GPU 0"), "{a}");

    // This sensor panel is the server shelf's: the bench's sensors are left out.
    let s = texts(&o, "sensors");
    assert!(
        s.contains("Shelf air | 27.5°C") && s.contains("Shelf power | 1840W"),
        "{s}"
    );
    assert!(!s.contains("Bench air"), "{s}");

    // The sample cameras have no pictures, and each tile says so rather than showing nothing.
    let c = texts(&o, "cameras");
    assert!(
        c.contains("Server shelf | no picture yet") && c.contains("Lab door"),
        "{c}"
    );
}

#[tokio::test]
async fn the_incident_scene_has_the_runbook_and_the_experiment_log() {
    let app = lab();
    let i = scene(&app, "shelf-screen", "incident").await;

    let r = texts(&i, "runbook");
    assert!(r.starts_with("Runbook | Disk filling"), "{r}");
    assert!(r.contains("Pod crash-looping"), "{r}");

    // In order, the open entry marked as what's next.
    let e = texts(&i, "experiment-log");
    let warm = e.find("Warmed up the arm").unwrap();
    let pad = e.find("Replaced the left gripper pad").unwrap();
    let next = e
        .find("next | Grasp trial set B")
        .unwrap_or_else(|| panic!("{e}"));
    assert!(warm < pad && pad < next, "{e}");
    assert!(
        e.contains("Fri 4 Dec | 01:00 Warmed up") && e.contains("noor"),
        "{e}"
    );
}

#[tokio::test]
async fn the_command_center_is_read_only() {
    let app = lab();
    for s in ["overview", "incident"] {
        let v = scene(&app, "shelf-screen", s).await.to_string();
        assert!(
            !v.contains("\"action\"") && !v.contains("\"intent\""),
            "{v}"
        );
    }
}

#[tokio::test]
async fn the_template_makes_a_command_center() {
    let app = lab();
    let req = Request::post("/settings/displays/new")
        .header(header::HOST, "den.example")
        .header(header::ORIGIN, "http://den.example")
        .header(header::COOKIE, format!("dd_admin={ADMIN}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            "name=Rack+wall&place=server-shelf&template=lab%2Fcommand-center",
        ))
        .unwrap();
    let (status, body) = send(&app, req).await;
    assert!(
        status.is_success() || status.is_redirection(),
        "{status}: {body}"
    );

    let o = scene(&app, "rack-wall", "overview").await;
    let ids: Vec<_> = o["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect();
    for id in [
        "clock",
        "alerts",
        "sensors",
        "kubernetes",
        "proxmox",
        "gpus",
        "jobs",
        "cameras",
    ] {
        assert!(ids.iter().any(|i| i == id), "{id} in {ids:?}");
    }
    assert!(texts(&o, "gpus").contains("atlas GPU 0 | 94%"));
    let i = scene(&app, "rack-wall", "incident").await;
    assert!(texts(&i, "runbook").contains("Disk filling"));
}

#[tokio::test]
async fn the_samples_dates_move_with_today() {
    // Six days after the day the sample is written for, its log is six days on too.
    let app = lab_on("2026-12-10T12:00:00Z");
    let i = scene(&app, "shelf-screen", "incident").await;
    let e = texts(&i, "experiment-log");
    assert!(e.contains("Thu 10 Dec | 01:00 Warmed up"), "{e}");
    assert!(!e.contains("4 Dec"), "{e}");
}
