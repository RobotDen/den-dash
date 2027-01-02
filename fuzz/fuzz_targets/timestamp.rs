//! Any bytes as a Rekor v2 entry's RFC 3161 timestamp (the conformance suite's DSSE bundle, with
//! its trust root): no panic, and only the real timestamp's time is ever vouched for.
#![no_main]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use den_dash::update::trust::TrustedRoot;
use den_dash::update::tsa;
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

const BUNDLE: &[u8] =
    include_bytes!("../../tests/fixtures/update/conformance/rekor2-dsse-happy-path/bundle.sigstore.json");
const TRUST: &[u8] =
    include_bytes!("../../tests/fixtures/update/conformance/rekor2-dsse-happy-path/trusted_root.json");
/// The real timestamp's time.
const AT: i64 = 1_778_700_213;

fn trust() -> &'static TrustedRoot {
    static T: OnceLock<TrustedRoot> = OnceLock::new();
    T.get_or_init(|| TrustedRoot::parse(TRUST).unwrap())
}

fn sig() -> &'static [u8] {
    static S: OnceLock<Vec<u8>> = OnceLock::new();
    S.get_or_init(|| {
        let v: serde_json::Value = serde_json::from_slice(BUNDLE).unwrap();
        B64.decode(v["dsseEnvelope"]["signatures"][0]["sig"].as_str().unwrap())
            .unwrap()
    })
}

fuzz_target!(|data: &[u8]| {
    if let Ok(at) = tsa::check_timestamp(trust(), data, sig()) {
        assert_eq!(at, AT);
    }
});
