//! Any bytes as a bundle: no panic, and nothing accepted but the real release's bundle, in its
//! authenticated content (the JSON around it may differ: whitespace, order, fields it doesn't read).
#![no_main]

mod common;
use common::*;
use den_dash::update::verify;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if verify::verify(trust(), data, &digest(), VERSION).is_ok() {
        let (p, r) = (verify::parse(data).unwrap(), real());
        assert_eq!(p.cert_der, r.cert_der);
        assert_eq!(p.payload, r.payload);
        assert_eq!(p.payload_type, r.payload_type);
        assert_eq!(p.sig, r.sig);
        let (e, f) = (&p.entry, &r.entry);
        assert_eq!(
            (e.log_index, &e.log_id, e.integrated_time, &e.body, &e.set),
            (f.log_index, &f.log_id, f.integrated_time, &f.body, &f.set)
        );
        assert_eq!(
            (e.proof_index, e.tree_size, &e.root_hash, &e.hashes),
            (f.proof_index, f.tree_size, &f.root_hash, &f.hashes)
        );
        assert_eq!(signed_text(&e.checkpoint), signed_text(&f.checkpoint));
    }
});
