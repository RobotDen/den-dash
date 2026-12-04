//! The JSON feed integration, as a component. The host polls one address (a public `https` one,
//! or one on the house network the admin bound) and hands its answer here. The answer is a
//! capability's data, in that capability's shape (the same body the push API takes); this
//! component passes it on under the binding's capability, and the host checks the shape before
//! any card sees it. It never reaches the network, files or secrets.
//!
//! Input (JSON): { "op": "fetched", "capability": id, "responses": [ { "status", "body" } | { "error" } ] }
//! Output: { "data": { "<capability>": <the body> } } or { "error": text }. Any other op answers {}.

#[cfg(target_arch = "wasm32")]
mod component;

use serde_json::{Value, json};

/// The largest answer passed on: the host refuses a component's output above 4 MiB.
pub const MAX_BODY: usize = 3 * 1024 * 1024;

/// Handle one call.
pub fn handle(input: &str) -> String {
    let out = match serde_json::from_str::<Value>(input) {
        Ok(v) if v["op"] == "fetched" => fetched(&v).unwrap_or_else(|e| json!({ "error": e })),
        Ok(v) if v["op"].is_string() => json!({}),
        Ok(_) => json!({ "error": "no op" }),
        Err(_) => json!({ "error": "the input is not JSON" }),
    };
    out.to_string()
}

fn fetched(v: &Value) -> Result<Value, String> {
    let cap = v["capability"]
        .as_str()
        .filter(|c| !c.is_empty() && c.len() <= 64)
        .ok_or("no capability")?;
    let r = v["responses"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or("no address is set")?;
    if let Some(e) = r["error"].as_str() {
        return Err(format!("the address could not be read: {}", cut(e)));
    }
    match r["status"].as_u64() {
        Some(200) => {}
        Some(s) => return Err(format!("the address answered {s}")),
        None => return Err("the address gave no answer".into()),
    }
    let body = r["body"].as_str().unwrap_or("");
    if body.len() > MAX_BODY {
        return Err("the answer is larger than 3 MiB".into());
    }
    let data: Value =
        serde_json::from_str(body).map_err(|_| "the answer is not JSON".to_string())?;
    if !data.is_object() {
        return Err(format!(
            "the answer must be a JSON object in the {cap} shape"
        ));
    }
    Ok(json!({ "data": { cap: data } }))
}

fn cut(s: &str) -> String {
    s.chars().take(200).collect()
}
