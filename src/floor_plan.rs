//! The floor-plan card's data (D58). Before a floor-plan card is rendered, its lights data gets
//! `plan`: the plan the card's `plan` setting names (`pack-id/plan-id`), or the first any pack
//! provides, with its size and rooms. Each room has its shape, the ids of the lights in its area
//! (`lights`) and of those on (`lit`), `motion` (a motion or occupancy sensor in its area says so
//! now; never who), and `here` (the display stands in that room's place). The sensors are read as
//! the display may see them (D37): a display that may not see them gets no motion.

use crate::pack::Registry;
use serde_json::{Value, json};

/// The card kinds that are a floor plan.
pub fn is_card(kind: &str) -> bool {
    kind.strip_prefix("basic-cards/").unwrap_or(kind) == "floor-plan"
}

/// The plan's data for a floor-plan card: see the module. `None` when no pack provides a plan, or
/// the one named isn't there.
pub fn data(
    reg: &Registry,
    settings: &Value,
    lights: &Value,
    sensors: Option<&Value>,
    place: Option<&str>,
) -> Option<Value> {
    let loaded = match settings
        .get("plan")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(id) => reg.plan(id)?,
        None => reg.plans().into_iter().next()?.1,
    };
    let list = |v: Option<&Value>, key: &str| -> Vec<Value> {
        v.and_then(|v| v.get(key))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let all_lights = list(Some(lights), "lights");
    let all_sensors = list(sensors, "sensors");
    let in_area = |v: &Value, area: Option<&str>| {
        area.is_some() && v.get("area").and_then(Value::as_str) == area
    };
    let rooms: Vec<Value> = loaded
        .plan
        .rooms
        .iter()
        .map(|r| {
            let area = r.area.as_deref();
            let here: Vec<&Value> = all_lights.iter().filter(|l| in_area(l, area)).collect();
            let id = |l: &&Value| l.get("id").and_then(Value::as_str).map(str::to_string);
            let ids: Vec<String> = here.iter().filter_map(id).collect();
            let lit: Vec<String> = here
                .iter()
                .filter(|l| l.get("on").and_then(Value::as_bool) == Some(true))
                .filter_map(id)
                .collect();
            let motion = all_sensors.iter().any(|s| {
                in_area(s, area)
                    && matches!(
                        s.get("kind").and_then(Value::as_str),
                        Some("motion" | "occupancy")
                    )
                    && s.get("value").and_then(Value::as_bool) == Some(true)
            });
            let mut room = json!({
                "id": r.id,
                "name": r.name,
                "lights": ids,
                "lit": lit,
                "motion": motion,
                "here": place.is_some() && r.place.as_deref() == place,
            });
            match (&r.rect, r.points.is_empty()) {
                (Some(rect), _) => room["rect"] = json!(rect),
                (None, false) => room["points"] = json!(r.points),
                _ => {}
            }
            room
        })
        .collect();
    Some(json!({
        "name": loaded.entry.name,
        "width": loaded.plan.width,
        "height": loaded.plan.height,
        "rooms": rooms,
    }))
}
