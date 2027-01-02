//! Any bytes as the DSSE payload (the in-toto statement) of the real bundle: no panic, and only
//! the real payload verifies.
#![no_main]

mod common;
use common::*;
use den_dash::update::verify;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut p = real().clone();
    p.payload = data.to_vec();
    if verify::check_dsse(&p, &digest()).is_ok() {
        assert_eq!(data, real().payload.as_slice());
    }
    let _ = verify::check_log_entry(&p);
    let _ = verify::pae(&p.payload_type, data);
});
