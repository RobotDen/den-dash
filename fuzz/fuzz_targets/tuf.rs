//! Any bytes as TUF metadata: canonical JSON never panics; as the timestamp of Sigstore's real
//! repository, only one whose signed part is the real one's is accepted; as a trusted root, the
//! client never panics.
#![no_main]

use den_dash::update::tuf::{self, Fetch, Seen};
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

const NOW: i64 = 1_798_858_800;
const TIMESTAMP: &[u8] = include_bytes!("../../tests/fixtures/update/timestamp.json");

struct Repo<'a>(&'a [u8]);

impl Fetch for Repo<'_> {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        let f: &[u8] = match path {
            "timestamp.json" => self.0,
            "166.snapshot.json" => include_bytes!("../../tests/fixtures/update/166.snapshot.json"),
            "14.targets.json" => include_bytes!("../../tests/fixtures/update/14.targets.json"),
            "targets/6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.trusted_root.json" => {
                include_bytes!("../../tests/fixtures/update/6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.trusted_root.json")
            }
            _ => return Ok(None),
        };
        Ok((f.len() <= max).then(|| f.to_vec()))
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(v) = serde_json::from_slice::<Value>(data) {
        let _ = tuf::canonical(&v, &mut Vec::new());
    }
    if tuf::refresh(tuf::PINNED_ROOT, Seen::default(), &Repo(data), NOW).is_ok() {
        let signed = |b: &[u8]| serde_json::from_slice::<Value>(b).unwrap()["signed"].clone();
        assert_eq!(signed(data), signed(TIMESTAMP));
    }
    let _ = tuf::refresh(data, Seen::default(), &Repo(TIMESTAMP), NOW);
    let _ = tuf::root_current(data, NOW);
});
