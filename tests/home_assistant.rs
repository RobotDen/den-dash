//! The first-party Home Assistant component (packs/home-assistant) loads in the component host and
//! speaks its protocol. Its logic is tested in its own crate; this proves the built `.wasm` that
//! ships in the pack is one the host can run.

use den_dash::component::{Host, Limits};
use serde_json::{Value, json};
use std::path::Path;

const WASM: &[u8] = include_bytes!("../packs/home-assistant/home-assistant.wasm");

fn call(h: &Host, c: &den_dash::component::Loaded, input: Value) -> Value {
    serde_json::from_str(&h.render(c, &input.to_string()).expect("the call succeeds"))
        .expect("the component answers JSON")
}

#[test]
fn the_shipped_component_loads_and_answers() {
    let dir = tempfile::tempdir().unwrap();
    let h = Host::new(
        &dir.path().join("components"),
        Path::new(env!("CARGO_BIN_EXE_den-dash")),
        Limits::default(),
    )
    .unwrap();
    let installed = h.install(WASM).expect("the component installs");
    let c = h.load(&installed.key).expect("and loads");

    let now = "2026-12-04T08:00:00+00:00";
    let out = call(&h, &c, json!({ "op": "open", "now": now, "state": null }));
    let state = out["state"].clone();
    let out = call(
        &h,
        &c,
        json!({
            "op": "message", "now": now, "state": state,
            "text": json!({ "type": "auth_ok" }).to_string(),
        }),
    );
    let sent: Vec<&str> = out["send"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["type"].as_str().unwrap())
        .collect();
    assert_eq!(sent[0], "get_states");
    assert!(sent.contains(&"subscribe_events"));
}
