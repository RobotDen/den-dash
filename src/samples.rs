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

/// The sample household's pictures: invented, plain shapes drawn for it (a sandcastle, tomatoes, a bay
/// at dusk), served at /media like any photo source's, so a picture show has something to show before
/// a real one is connected. Only the built-in sample's photos have them.
const SAMPLE_PICTURES: &[(&str, &[u8])] = &[
    ("p1", include_bytes!("../packs/sample-data/pictures/p1.png")),
    ("p2", include_bytes!("../packs/sample-data/pictures/p2.png")),
    ("p3", include_bytes!("../packs/sample-data/pictures/p3.png")),
    ("p4", include_bytes!("../packs/sample-data/pictures/p4.png")),
    ("p5", include_bytes!("../packs/sample-data/pictures/p5.png")),
];

/// The sample household's clips (D52): an invented one, drawn over its still (p5: a sled crossing the
/// hill), eight seconds of VP8 in WebM, a few kilobytes, served at /media/<binding>/<id>/clip like a
/// photo service's, so a picture show plays one before a real one is connected.
const SAMPLE_CLIPS: &[(&str, &[u8])] = &[(
    "p5",
    include_bytes!("../packs/sample-data/pictures/p5.webm"),
)];

/// The clip of the sample household's photo `id`, for a binding to `provider`: a WebM.
pub fn sample_clip(provider: &str, id: &str) -> Option<&'static [u8]> {
    if provider != "sample-data/household" {
        return None;
    }
    SAMPLE_CLIPS
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, bytes)| *bytes)
}

/// The picture of the sample household's photo `id`, for a binding to `provider`: a PNG.
pub fn sample_picture(provider: &str, id: &str) -> Option<&'static [u8]> {
    if provider != "sample-data/household" {
        return None;
    }
    SAMPLE_PICTURES
        .iter()
        .find(|(i, _)| *i == id)
        .map(|(_, bytes)| *bytes)
}

pub fn by_id(id: &str) -> Option<&'static str> {
    SAMPLES
        .iter()
        .find(|(i, _, _)| *i == id)
        .map(|(_, _, text)| *text)
}
