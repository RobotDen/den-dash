//! A test TUF repository for the updater's CI harness, for the trust-root refresh (ADR 0009): one
//! target, `trusted_root.json`, with consistent snapshots as Sigstore's repository has them, and a
//! root that rotates once (1.root.json to 2.root.json), each role signed over its canonical JSON by
//! a threshold of its keys. Den Dash's own TUF client reads it like Sigstore's.

use super::keys::{Key, hex};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// One file of the repository, by its path under the repository's root.
pub struct File {
    pub path: String,
    pub bytes: Vec<u8>,
}

fn rfc3339(t: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(t)
        .expect("a time in range")
        .format(&time::format_description::well_known::Rfc3339)
        .expect("RFC 3339 formats")
}

fn canonical(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    den_dash::update::tuf::canonical(v, &mut out).expect("test metadata is integers and strings");
    out
}

/// A TUF key's description, and its id (the SHA-256 of that description's canonical JSON).
fn described(k: &Key) -> (String, Value) {
    let d = json!({
        "keytype": "ecdsa",
        "scheme": "ecdsa-sha2-nistp256",
        "keyval": { "public": k.spki_pem() },
    });
    (hex(&Sha256::digest(canonical(&d))), d)
}

/// `signed`, signed by each of `keys`, as a metadata file.
fn sign(signed: Value, keys: &[&Key]) -> Vec<u8> {
    let msg = canonical(&signed);
    let signatures: Vec<Value> = keys
        .iter()
        .map(|k| json!({ "keyid": described(k).0, "sig": hex(&k.sign(&msg)) }))
        .collect();
    serde_json::to_vec_pretty(&json!({ "signed": signed, "signatures": signatures }))
        .expect("JSON encodes")
}

/// The repository's keys: two root key sets (before and after the rotation), and one key each for
/// timestamp, snapshot and targets.
pub struct Repo {
    root_v1: [Key; 2],
    root_v2: [Key; 2],
    timestamp: Key,
    snapshot: Key,
    targets: Key,
}

impl Repo {
    pub fn new() -> Self {
        Self {
            root_v1: [Key::new(), Key::new()],
            root_v2: [Key::new(), Key::new()],
            timestamp: Key::new(),
            snapshot: Key::new(),
            targets: Key::new(),
        }
    }

    /// A root of `version` with `root_keys` (threshold 2), expiring at `expires`.
    fn root(&self, version: u64, root_keys: &[Key; 2], expires: i64) -> Value {
        let mut keys = serde_json::Map::new();
        let mut ids = |ks: &[&Key]| -> Vec<Value> {
            ks.iter()
                .map(|k| {
                    let (id, d) = described(k);
                    keys.insert(id.clone(), d);
                    json!(id)
                })
                .collect()
        };
        let root_ids = ids(&[&root_keys[0], &root_keys[1]]);
        let ts_ids = ids(&[&self.timestamp]);
        let snap_ids = ids(&[&self.snapshot]);
        let tg_ids = ids(&[&self.targets]);
        json!({
            "_type": "root",
            "spec_version": "1.0",
            "version": version,
            "expires": rfc3339(expires),
            "consistent_snapshot": true,
            "keys": keys,
            "roles": {
                "root": { "keyids": root_ids, "threshold": 2 },
                "timestamp": { "keyids": ts_ids, "threshold": 1 },
                "snapshot": { "keyids": snap_ids, "threshold": 1 },
                "targets": { "keyids": tg_ids, "threshold": 1 },
            },
        })
    }

    /// The root the updater starts from (what a test build pins): version 1, current until
    /// `expires`.
    pub fn first_root(&self, expires: i64) -> Vec<u8> {
        let [a, b] = &self.root_v1;
        sign(self.root(1, &self.root_v1, expires), &[a, b])
    }

    /// The repository serving `trusted_root`, current until `expires`: 1.root.json, 2.root.json
    /// (signed by both root key sets), timestamp, snapshot, targets and the target itself.
    pub fn files(&self, trusted_root: &[u8], expires: i64) -> Vec<File> {
        let [a1, b1] = &self.root_v1;
        let [a2, b2] = &self.root_v2;
        let root1 = self.first_root(expires);
        let root2 = sign(self.root(2, &self.root_v2, expires), &[a1, b1, a2, b2]);
        let sha = hex(&Sha256::digest(trusted_root));
        let targets = sign(
            json!({
                "_type": "targets",
                "spec_version": "1.0",
                "version": 1,
                "expires": rfc3339(expires),
                "targets": {
                    "trusted_root.json": {
                        "length": trusted_root.len(),
                        "hashes": { "sha256": sha },
                    },
                },
            }),
            &[&self.targets],
        );
        let snapshot = sign(
            json!({
                "_type": "snapshot",
                "spec_version": "1.0",
                "version": 1,
                "expires": rfc3339(expires),
                "meta": {
                    "targets.json": {
                        "version": 1,
                        "length": targets.len(),
                        "hashes": { "sha256": hex(&Sha256::digest(&targets)) },
                    },
                },
            }),
            &[&self.snapshot],
        );
        let timestamp = sign(
            json!({
                "_type": "timestamp",
                "spec_version": "1.0",
                "version": 1,
                "expires": rfc3339(expires),
                "meta": {
                    "snapshot.json": {
                        "version": 1,
                        "length": snapshot.len(),
                        "hashes": { "sha256": hex(&Sha256::digest(&snapshot)) },
                    },
                },
            }),
            &[&self.timestamp],
        );
        vec![
            File {
                path: "1.root.json".into(),
                bytes: root1,
            },
            File {
                path: "2.root.json".into(),
                bytes: root2,
            },
            File {
                path: "timestamp.json".into(),
                bytes: timestamp,
            },
            File {
                path: "1.snapshot.json".into(),
                bytes: snapshot,
            },
            File {
                path: "1.targets.json".into(),
                bytes: targets,
            },
            File {
                path: format!("targets/{sha}.trusted_root.json"),
                bytes: trusted_root.to_vec(),
            },
        ]
    }
}
