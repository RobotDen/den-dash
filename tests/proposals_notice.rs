//! The notice of agents' proposals waiting for an adult (D44, step 1b), as a display's JSON gives
//! it: only on a display that shows to adults alone, only for agents' proposals on bindings its
//! audience may see, never with parameters, and gone once an adult decides.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::fixture::{self, Role};
use den_dash::samples;
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use serde_json::{Map, Value};
use std::sync::Arc;
use tower::ServiceExt;

const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn household() -> (Arc<AppState>, Router) {
    let store = Store::open_in_memory().unwrap();
    let f = fixture::parse(samples::SAMPLE_HOUSEHOLD).unwrap();
    store.install_fixture(&f, "test").unwrap();
    den_dash::settings::bind_samples(&store, "test").unwrap();
    // A study screen for adults alone, as the kitchen panel's copy.
    let mut study = f.displays[0].clone();
    study.id = "study".into();
    study.name = "Study".into();
    study.audience.see = vec![Role::Adult];
    study.audience.act = vec![Role::Adult];
    store.create_display(&study, "test").unwrap();
    store.add_admin_session(ADMIN, 3600).unwrap();
    store
        .add_agent_token(
            "t1",
            "dd_agent_x",
            "house-helper",
            Some("juniper"),
            "hermes",
            "admin",
        )
        .unwrap();
    let st = AppState::new(store, None);
    (st.clone(), web::router(st))
}

async fn waiting(app: &Router, display: &str) -> Value {
    let res = app
        .clone()
        .oneshot(
            Request::get(format!("/api/v0/displays/{display}"))
                .header(header::COOKIE, format!("dd_admin={ADMIN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice::<Value>(&body).unwrap()["waiting"].clone()
}

fn propose(st: &AppState, id: &str, binding: Option<&str>, by: &str) {
    let mut params = Map::new();
    params.insert("list".into(), "groceries".into());
    params.insert("item".into(), "a private item".into());
    st.store
        .add_proposal(id, "tasks.remove_item", binding, &params, by, 900)
        .unwrap();
}

#[tokio::test]
async fn an_adults_only_display_shows_agents_proposals_and_nothing_more() {
    let (st, app) = household();
    assert_eq!(waiting(&app, "study").await, Value::Array(vec![]));

    propose(
        &st,
        "p1",
        Some("sample-tasks"),
        "person:house-helper (token t1, for person:juniper)",
    );
    // Not an agent's: an adult's own device, and a ledger rule's.
    propose(&st, "p2", Some("sample-tasks"), "person:rowan (token r1)");
    propose(&st, "p3", None, "ledger:ledger/chore-done");

    let w = waiting(&app, "study").await;
    let w = w.as_array().unwrap();
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0]["intent"], "tasks.remove_item");
    assert_eq!(w[0]["from"], "House helper");
    assert_eq!(w[0]["for"], "Juniper");
    assert!(w[0].get("params").is_none());
    assert!(!w[0].to_string().contains("a private item"));

    // A display children and guests stand in front of shows nothing.
    assert_eq!(waiting(&app, "kitchen-panel").await, Value::Array(vec![]));

    // A proposal on a binding the study's audience may not see is left out.
    st.store
        .set_binding_audience("sample-tasks", Some(&[Role::Child]), "test")
        .unwrap();
    assert_eq!(waiting(&app, "study").await, Value::Array(vec![]));
    st.store
        .set_binding_audience("sample-tasks", None, "test")
        .unwrap();

    // Gone once an adult decides.
    assert!(
        st.store
            .claim_proposal("p1", false, "admin")
            .unwrap()
            .is_some()
    );
    assert_eq!(waiting(&app, "study").await, Value::Array(vec![]));
}
