use den_json_feed::handle;
use serde_json::{Value, json};

fn call(v: Value) -> Value {
    serde_json::from_str(&handle(&v.to_string())).unwrap()
}

fn fetched(cap: &str, response: Value) -> Value {
    call(
        json!({ "op": "fetched", "capability": cap, "now": "2026-12-04T08:00:00Z", "responses": [response] }),
    )
}

#[test]
fn the_answer_is_passed_on_under_the_binding_s_capability() {
    let body = json!({ "groups": [{ "id": "cluster", "name": "Cluster" }], "items": [] });
    let out = fetched(
        "status",
        json!({ "setting": "url", "index": 0, "status": 200, "body": body.to_string() }),
    );
    assert_eq!(out, json!({ "data": { "status": body } }));
}

#[test]
fn failures_are_reported_not_guessed_at() {
    for (response, needle) in [
        (
            json!({ "setting": "url", "index": 0, "error": "it took too long to answer" }),
            "too long",
        ),
        (
            json!({ "setting": "url", "index": 0, "status": 404, "body": "" }),
            "answered 404",
        ),
        (
            json!({ "setting": "url", "index": 0, "status": 200, "body": "<html>" }),
            "not JSON",
        ),
        (
            json!({ "setting": "url", "index": 0, "status": 200, "body": "[1,2]" }),
            "JSON object",
        ),
        (
            json!({ "setting": "url", "index": 0, "status": 200, "body": "x".repeat(3 * 1024 * 1024 + 1) }),
            "larger",
        ),
    ] {
        let out = fetched("status", response);
        assert!(out["error"].as_str().unwrap().contains(needle), "{out}");
        assert!(out.get("data").is_none());
    }
    assert!(call(json!({ "op": "fetched", "responses": [] }))["error"].is_string());
    assert_eq!(call(json!({ "op": "open" })), json!({}));
    assert!(serde_json::from_str::<Value>(&handle("nope")).unwrap()["error"].is_string());
}
