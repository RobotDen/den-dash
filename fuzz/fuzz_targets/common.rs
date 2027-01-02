//! What the fuzz targets share: the real v0.1.0-beta.33 bundle, its asset's digest, and the pinned
//! trust root.

use den_dash::update::trust::{PINNED, TrustedRoot};
use den_dash::update::verify;
use std::sync::OnceLock;

pub const BUNDLE: &[u8] = include_bytes!("../../tests/fixtures/update/beta33-x86_64.bundle.json");
pub const VERSION: &str = "0.1.0-beta.33";
const DIGEST: &str = "dda84cd8d8dc439041a51a292b8c08965686aa7058b2e9704976bc07da08ed18";

pub fn digest() -> [u8; 32] {
    let mut d = [0u8; 32];
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&DIGEST[2 * i..2 * i + 2], 16).unwrap();
    }
    d
}

pub fn trust() -> &'static TrustedRoot {
    static T: OnceLock<TrustedRoot> = OnceLock::new();
    T.get_or_init(|| TrustedRoot::parse(PINNED).unwrap())
}

pub fn real() -> &'static verify::Parsed {
    static P: OnceLock<verify::Parsed> = OnceLock::new();
    P.get_or_init(|| verify::parse(BUNDLE).unwrap())
}

/// A checkpoint's signed text: everything before the blank line.
pub fn signed_text(note: &str) -> &str {
    note.split_once("\n\n").map_or(note, |(t, _)| t)
}
