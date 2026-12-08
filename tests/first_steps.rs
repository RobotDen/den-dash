//! The landing page's "next steps" on a new install: shown to a signed-out visitor until the
//! admin has signed in and a screen is paired or a service is connected.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use den_dash::capability::{Binding, Capability};
use den_dash::store::Store;
use den_dash::web::{self, AppState};
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

const CODE: &str = "ABCDE-FGH23";
const ADMIN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A first run set up with the sample household, as the setup page leaves it.
async fn fresh() -> (Arc<AppState>, Router) {
    let st = AppState::new(Store::open_in_memory().unwrap(), Some(CODE.into()));
    let app = web::router(st.clone());
    let res = app
        .clone()
        .oneshot(
            Request::post("/setup")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("code=abcde+fgh23&start=sample-household"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    (st, app)
}

async fn landing(app: &Router, cookie: Option<&str>) -> String {
    let mut r = Request::get("/");
    if let Some(c) = cookie {
        r = r.header(header::COOKIE, c);
    }
    let res = app
        .clone()
        .oneshot(r.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&body).into_owned()
}

/// The steps as the page lists them: (class, text) per item.
fn steps(page: &str) -> Vec<(String, String)> {
    let Some(start) = page.find("<section class=\"next-steps") else {
        return Vec::new();
    };
    let section = &page[start..start + page[start..].find("</section>").unwrap()];
    section
        .split("<li class=\"")
        .skip(1)
        .map(|li| {
            let (class, rest) = li.split_once('"').unwrap();
            let text = rest[1..rest.find("</li>").unwrap()].to_string();
            (class.to_string(), text)
        })
        .collect()
}

#[tokio::test]
async fn a_signed_out_visitor_on_a_new_install_is_told_what_to_do_next() {
    let (_, app) = fresh().await;
    let page = landing(&app, None).await;
    let s = steps(&page);
    assert_eq!(s.len(), 3, "{page}");
    assert_eq!(s[0].0, "now");
    assert!(s[0].1.contains("Get an admin code"));
    assert!(s[0].1.contains(web::ADMIN_CODE_DOC));
    assert!(web::ADMIN_CODE_DOC.ends_with("docs/install.md#getting-an-admin-code"));
    assert_eq!(s[1].0, "later");
    assert!(s[1].1.contains("pair this screen") && s[1].1.contains("href=\"/admin\""));
    assert_eq!(s[2].0, "later");
    assert!(s[2].1.contains("Home Assistant") && s[2].1.contains("href=\"/settings\""));
    // The rest of the page is still there.
    assert!(page.contains("/d/kitchen-panel"));
}

#[tokio::test]
async fn signing_in_ticks_the_first_step_and_the_block_goes_once_a_service_is_connected() {
    let (st, app) = fresh().await;
    st.store.add_admin_session(ADMIN, 3600).unwrap();
    let cookie = format!("dd_admin={ADMIN}");
    let s = steps(&landing(&app, Some(&cookie)).await);
    assert_eq!(
        s.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(),
        ["done", "now", "later"]
    );

    // A real service bound (the sample data the setup bound doesn't count): set up.
    st.store
        .save_binding(
            &Binding {
                id: "family".into(),
                capability: Capability::Calendar,
                provider: "ical/url".into(),
                label: "Family".into(),
                settings: Default::default(),
                is_default: false,
                secret_keys: vec![],
            },
            "admin",
        )
        .unwrap();
    for cookie in [None, Some(cookie.as_str())] {
        let page = landing(&app, cookie).await;
        assert!(steps(&page).is_empty(), "{page}");
        assert!(page.contains("/d/kitchen-panel"));
    }
}

#[tokio::test]
async fn a_paired_screen_with_an_admin_is_set_up_too() {
    let (st, app) = fresh().await;
    let s = &st.store;
    // A screen asks, the admin approves its code, the screen claims it.
    assert!(
        s.add_pairing("kitchen-panel", "ABCDEF", "request-1", 600)
            .unwrap()
    );
    s.add_admin_session(ADMIN, 3600).unwrap();
    assert!(
        s.approve_pairing("kitchen-panel", "ABCDEF", "admin")
            .unwrap()
    );
    assert!(
        s.claim_pairing("kitchen-panel", "request-1", "device-token-1", None)
            .unwrap()
    );
    assert!(steps(&landing(&app, None).await).is_empty());
}
