//! The invented sample installations, embedded in the binary and offered on the setup page.
//!
//! They are the fixtures in `fixtures/` (format v0, see `fixtures/README.md`), compiled in so a fresh
//! install can load one with no files beside the binary.

pub const SAMPLE_HOUSEHOLD: &str = include_str!("../fixtures/sample-household.toml");
pub const SAMPLE_LAB: &str = include_str!("../fixtures/sample-lab.toml");

/// The samples the setup page offers: (id, label, fixture text).
pub const SAMPLES: &[(&str, &str, &str)] = &[
    (
        "sample-household",
        "The sample household (invented)",
        SAMPLE_HOUSEHOLD,
    ),
    ("sample-lab", "The sample lab (invented)", SAMPLE_LAB),
];

pub fn by_id(id: &str) -> Option<&'static str> {
    SAMPLES
        .iter()
        .find(|(i, _, _)| *i == id)
        .map(|(_, _, text)| *text)
}
