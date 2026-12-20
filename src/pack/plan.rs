//! Floor plans (D58): a house's rooms as shapes, each tied to a place and a home-automation area.
//! A pack lists its plans in its manifest (`[[plans]]`), each in a file of its own; the
//! floor-plan card draws one, with each room's lights and whether there is motion in it.
//!
//! A plan is a drawing in its own units (`width` by `height`, any scale). A room is a rectangle
//! (`rect = [x, y, w, h]`) or a polygon (`points = [[x, y], ...]`, 3 to 32 corners), inside the
//! plan. `area` is the area its lights and sensors name (as the lights and sensors data name it);
//! `place` the household's place it is, so a display there can mark "here". Nothing in a plan
//! names a person.

use serde::{Deserialize, Serialize};

/// The most rooms a plan may have.
pub const MAX_ROOMS: usize = 64;
/// The most corners a room's polygon may have.
pub const MAX_POINTS: usize = 32;
/// The largest a plan's width or height may be, in its own units.
pub const MAX_SIZE: f64 = 10_000.0;

/// A plan as a manifest lists it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanEntry {
    pub id: String,
    pub name: String,
    /// The plan's file, relative to the pack's root.
    pub plan: String,
}

/// A plan's file.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub width: f64,
    pub height: f64,
    pub rooms: Vec<Room>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Room {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<[f64; 2]>,
}

impl Plan {
    /// Parse and check a plan's file.
    pub fn parse(text: &str) -> Result<Self, String> {
        let p: Plan = toml::from_str(text).map_err(|e| e.message().to_string())?;
        p.validate()?;
        Ok(p)
    }

    fn validate(&self) -> Result<(), String> {
        let size_ok = |v: f64| v.is_finite() && v > 0.0 && v <= MAX_SIZE;
        if !size_ok(self.width) || !size_ok(self.height) {
            return Err(format!(
                "width and height are more than 0 and at most {MAX_SIZE}"
            ));
        }
        if self.rooms.is_empty() || self.rooms.len() > MAX_ROOMS {
            return Err(format!("a plan has 1 to {MAX_ROOMS} rooms"));
        }
        let mut ids = std::collections::HashSet::new();
        let inside = |x: f64, y: f64| {
            x.is_finite()
                && y.is_finite()
                && (0.0..=self.width).contains(&x)
                && (0.0..=self.height).contains(&y)
        };
        for r in &self.rooms {
            if !super::is_id(&r.id) {
                return Err(format!("room id {:?}: a-z, 0-9 and -", r.id));
            }
            if !ids.insert(r.id.as_str()) {
                return Err(format!("room {} appears twice", r.id));
            }
            if r.name.trim().is_empty()
                || r.name.chars().count() > 80
                || r.name.contains(char::is_control)
            {
                return Err(format!(
                    "room {}: name is 1 to 80 characters of plain text",
                    r.id
                ));
            }
            for (field, v) in [("place", &r.place), ("area", &r.area)] {
                if v.as_ref().is_some_and(|v| {
                    v.trim().is_empty() || v.chars().count() > 200 || v.contains(char::is_control)
                }) {
                    return Err(format!(
                        "room {}: {field} is 1 to 200 characters of plain text",
                        r.id
                    ));
                }
            }
            match (&r.rect, r.points.is_empty()) {
                (Some([x, y, w, h]), true) => {
                    if !(w.is_finite() && h.is_finite() && *w > 0.0 && *h > 0.0)
                        || !inside(*x, *y)
                        || !inside(x + w, y + h)
                    {
                        return Err(format!(
                            "room {}: rect is [x, y, w, h] inside the plan",
                            r.id
                        ));
                    }
                }
                (None, false) => {
                    if r.points.len() < 3 || r.points.len() > MAX_POINTS {
                        return Err(format!(
                            "room {}: points are 3 to {MAX_POINTS} corners",
                            r.id
                        ));
                    }
                    if r.points.iter().any(|[x, y]| !inside(*x, *y)) {
                        return Err(format!("room {}: every point is inside the plan", r.id));
                    }
                }
                _ => {
                    return Err(format!("room {}: a rect or points, one of the two", r.id));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_is_rooms_inside_it_each_a_rect_or_a_polygon() {
        let ok = Plan::parse(
            r#"
width = 100
height = 60
rooms = [
  { id = "kitchen", name = "Kitchen", place = "kitchen", area = "kitchen", rect = [0, 0, 40, 30] },
  { id = "hall", name = "Hall", points = [[40, 0], [60, 0], [60, 60], [40, 60]] },
]
"#,
        )
        .unwrap();
        assert_eq!(ok.rooms.len(), 2);
        for (bad, why) in [
            (
                "width = 0\nheight = 10\nrooms = [{ id = \"a\", name = \"A\", rect = [0, 0, 1, 1] }]",
                "width and height",
            ),
            ("width = 10\nheight = 10\nrooms = []", "1 to 64 rooms"),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"a\", name = \"A\", rect = [5, 5, 10, 1] }]",
                "inside the plan",
            ),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"a\", name = \"A\" }]",
                "one of the two",
            ),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"a\", name = \"A\", points = [[0, 0], [1, 1]] }]",
                "3 to 32",
            ),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"A b\", name = \"A\", rect = [0, 0, 1, 1] }]",
                "a-z",
            ),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"a\", name = \"A\", rect = [0, 0, 1, 1] }, { id = \"a\", name = \"B\", rect = [0, 0, 1, 1] }]",
                "twice",
            ),
            (
                "width = 10\nheight = 10\nrooms = [{ id = \"a\", name = \"A\", rect = [0, 0, 1, 1], who = \"x\" }]",
                "unknown field",
            ),
        ] {
            let e = Plan::parse(bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }
}
