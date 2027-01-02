//! Any bytes as the signing certificate (DER): no panic in reading its Fulcio extensions, its SCT
//! or its chain, and only the real certificate chains to Fulcio at the log time.
#![no_main]

mod common;
use common::*;
use den_dash::update::verify;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let at = real().entry.integrated_time;
    let _ = verify::check_identity(data, VERSION);
    if let Ok(issuer) = verify::check_chain(trust(), data, at) {
        assert_eq!(data, real().cert_der.as_slice());
        let _ = verify::check_sct(trust(), data, &issuer);
    }
    if let Ok(issuer) = verify::check_chain(trust(), &real().cert_der, at) {
        let _ = verify::check_sct(trust(), data, &issuer);
        let _ = verify::check_sct(trust(), &real().cert_der, data);
    }
});
