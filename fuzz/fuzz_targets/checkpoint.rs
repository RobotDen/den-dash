//! Any text as the real entry's checkpoint note: no panic, and only a note whose signed text is
//! the real one's (signed by the log) is accepted.
#![no_main]

mod common;
use common::*;
use den_dash::update::verify;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut e = real().entry.clone();
    e.checkpoint = String::from_utf8_lossy(data).into_owned();
    if verify::check_checkpoint(trust(), &e).is_ok() {
        assert_eq!(signed_text(&e.checkpoint), signed_text(&real().entry.checkpoint));
    }
});
