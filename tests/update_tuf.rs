//! The TUF client (D66, ADR 0009) on Sigstore's own repository as it was on 2027-01-02: the root
//! from version 14 to 16, then timestamp, snapshot, targets and `trusted_root.json`. Each check
//! is flipped on its own: a threshold, a version, a rollback, a hash, an expiry.

use den_dash::update::tuf::{self, Fetch, Seen, TufError};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;

/// 2027-01-02T03:00:00Z.
const NOW: i64 = 1_798_858_800;
const TR: &str =
    "targets/6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.trusted_root.json";

struct Repo {
    files: RefCell<HashMap<String, Vec<u8>>>,
    down: bool,
}

impl Fetch for Repo {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        if self.down {
            return Err("unreachable".into());
        }
        Ok(self
            .files
            .borrow()
            .get(path)
            .filter(|b| b.len() <= max)
            .cloned())
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/update/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn repo() -> Repo {
    let mut files = HashMap::new();
    for (path, name) in [
        ("15.root.json", "root-15.json"),
        ("16.root.json", "root-16.json"),
        ("timestamp.json", "timestamp.json"),
        ("166.snapshot.json", "166.snapshot.json"),
        ("14.targets.json", "14.targets.json"),
    ] {
        files.insert(path.to_string(), fixture(name));
    }
    files.insert(TR.to_string(), fixture(&TR["targets/".len()..]));
    Repo {
        files: RefCell::new(files),
        down: false,
    }
}

fn edit(r: &Repo, path: &str, f: impl FnOnce(&mut Value)) {
    let mut v: Value = serde_json::from_slice(&r.files.borrow()[path]).unwrap();
    f(&mut v);
    r.files
        .borrow_mut()
        .insert(path.into(), serde_json::to_vec(&v).unwrap());
}

fn root14() -> Vec<u8> {
    fixture("root-14.json")
}

#[test]
fn the_root_is_followed_to_its_newest_and_the_target_fetched() {
    let got = tuf::refresh(&root14(), Seen::default(), &repo(), NOW).unwrap();
    assert_eq!(got.root, fixture("root-16.json"));
    assert_eq!(
        got.seen,
        Seen {
            timestamp: 877,
            snapshot: 166,
            targets: 14
        }
    );
    assert_eq!(got.trusted_root, fixture(&TR["targets/".len()..]));
    // From the pinned root, the same target.
    let pinned = tuf::refresh(tuf::PINNED_ROOT, got.seen, &repo(), NOW).unwrap();
    assert_eq!(pinned.trusted_root, got.trusted_root);
}

#[test]
fn a_root_needs_a_threshold_of_the_old_keys_and_of_its_own() {
    // Three of five root keys sign: with two, it isn't enough.
    let r = repo();
    edit(&r, "15.root.json", |v| {
        v["signatures"].as_array_mut().unwrap().truncate(2);
    });
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // The same signature twice still counts once.
    let r = repo();
    edit(&r, "15.root.json", |v| {
        let s = v["signatures"].as_array_mut().unwrap();
        let first = s[0].clone();
        s.truncate(2);
        s.push(first);
    });
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // A changed field: no signature covers it.
    let r = repo();
    edit(&r, "15.root.json", |v| {
        v["signed"]["expires"] = json!("2099-01-01T00:00:00Z")
    });
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // A root served as the wrong version: refused.
    let r = repo();
    let sixteen = r.files.borrow()["16.root.json"].clone();
    r.files.borrow_mut().insert("15.root.json".into(), sixteen);
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
}

#[test]
fn versions_never_go_back() {
    for seen in [
        Seen {
            timestamp: 878,
            ..Seen::default()
        },
        Seen {
            snapshot: 167,
            ..Seen::default()
        },
        Seen {
            targets: 15,
            ..Seen::default()
        },
    ] {
        assert!(
            matches!(
                tuf::refresh(&root14(), seen, &repo(), NOW),
                Err(TufError::Rollback(_))
            ),
            "{seen:?}"
        );
    }
    // The versions seen now are fine.
    let seen = Seen {
        timestamp: 877,
        snapshot: 166,
        targets: 14,
    };
    tuf::refresh(&root14(), seen, &repo(), NOW).unwrap();
}

#[test]
fn each_file_is_the_one_the_role_above_names() {
    // The target's bytes changed: its hash isn't the one the targets give.
    let r = repo();
    let mut b = r.files.borrow()[TR].clone();
    b[100] ^= 1;
    r.files.borrow_mut().insert(TR.into(), b);
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // The timestamp re-signed by nobody: its threshold.
    let r = repo();
    edit(&r, "timestamp.json", |v| v["signatures"] = json!([]));
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // Targets with a changed target entry: no signature covers it.
    let r = repo();
    edit(&r, "14.targets.json", |v| {
        v["signed"]["targets"]["trusted_root.json"]["length"] = json!(1)
    });
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Invalid(_))
    ));
    // A file that isn't there, or the repository down: a fetch error.
    let r = repo();
    r.files.borrow_mut().remove("166.snapshot.json");
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Fetch(_))
    ));
    let mut r = repo();
    r.down = true;
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &r, NOW),
        Err(TufError::Fetch(_))
    ));
}

/// ADR 0009, n1: which expiry ends "keep the root it has".
#[test]
fn an_expired_timestamp_keeps_the_cached_root_and_an_expired_root_doesn_t() {
    // 2027-01-09: the timestamp (to 2027-01-08) has expired, the root (to 2027-04-22) hasn't. The
    // refresh fails, and the cached root is still current, so the cached trust root is kept.
    let jan9 = 1_799_452_800;
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &repo(), jan9),
        Err(TufError::Expired(_))
    ));
    assert!(tuf::root_current(&fixture("root-16.json"), jan9));
    // 2027-05-01: the newest root has expired. Tell only.
    let may1 = 1_808_956_800;
    assert!(matches!(
        tuf::refresh(&root14(), Seen::default(), &repo(), may1),
        Err(TufError::RootExpired)
    ));
    assert!(!tuf::root_current(&fixture("root-16.json"), may1));
    assert!(!tuf::root_current(b"not a root", NOW));
}

#[test]
fn canonical_json_is_tuf_s() {
    let mut out = Vec::new();
    tuf::canonical(
        &json!({ "b": [1, "x\"y\\z", true, null], "a": { "d": "é", "c": -2 } }),
        &mut out,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        r#"{"a":{"c":-2,"d":"é"},"b":[1,"x\"y\\z",true,null]}"#
    );
    assert!(tuf::canonical(&json!(1.5), &mut Vec::new()).is_err());
}

/// A repository of our own, signed in the test, for what Sigstore's published metadata can't show:
/// many root versions, and a rotation of the timestamp key.
struct Signer {
    id: String,
    pem: String,
    pair: EcdsaKeyPair,
}

fn signer(name: &str) -> Signer {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    let pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
    // A P-256 SubjectPublicKeyInfo: the fixed header, then the point.
    let mut spki = vec![
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    spki.extend_from_slice(pair.public_key().as_ref());
    use base64::Engine as _;
    let b = base64::engine::general_purpose::STANDARD.encode(&spki);
    Signer {
        id: format!("key-{name}"),
        pem: format!("-----BEGIN PUBLIC KEY-----\n{b}\n-----END PUBLIC KEY-----\n"),
        pair,
    }
}

fn sign(signed: Value, by: &[&Signer]) -> Vec<u8> {
    let mut canon = Vec::new();
    tuf::canonical(&signed, &mut canon).unwrap();
    let rng = SystemRandom::new();
    let sigs: Vec<Value> = by
        .iter()
        .map(|s| {
            let sig = s.pair.sign(&rng, &canon).unwrap();
            let hex: String = sig.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            json!({ "keyid": s.id, "sig": hex })
        })
        .collect();
    serde_json::to_vec(&json!({ "signed": signed, "signatures": sigs })).unwrap()
}

fn root(version: u64, root_key: &Signer, ts_key: &Signer) -> Value {
    let key = |s: &Signer| json!({ "keytype": "ecdsa", "scheme": "ecdsa-sha2-nistp256", "keyval": { "public": s.pem } });
    let role = |s: &Signer| json!({ "keyids": [s.id], "threshold": 1 });
    json!({
        "_type": "root", "spec_version": "1.0", "version": version,
        "expires": "2030-01-01T00:00:00Z", "consistent_snapshot": false,
        "keys": { root_key.id.clone(): key(root_key), ts_key.id.clone(): key(ts_key) },
        "roles": { "root": role(root_key), "timestamp": role(ts_key), "snapshot": role(root_key), "targets": role(root_key) },
    })
}

/// A repository whose roots run from 1 to `roots`, the timestamp key `ts` from root `rotate_at`
/// on (and `ts0` before), and a timestamp of version `ts_version`.
fn ours(roots: u64, rotate_at: u64, ts_version: u64) -> (Repo, Vec<u8>) {
    let (k, ts0, ts) = (signer("root"), signer("ts0"), signer("ts"));
    let mut files = HashMap::new();
    let root_at = |v: u64| root(v, &k, if v >= rotate_at { &ts } else { &ts0 });
    let first = sign(root_at(1), &[&k]);
    for v in 2..=roots {
        files.insert(format!("{v}.root.json"), sign(root_at(v), &[&k]));
    }
    let target = fixture(&TR["targets/".len()..]);
    let sha: String = {
        use sha2::Digest;
        sha2::Sha256::digest(&target)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let targets = sign(
        json!({ "_type": "targets", "spec_version": "1.0", "version": 1, "expires": "2030-01-01T00:00:00Z",
                "targets": { "trusted_root.json": { "length": target.len(), "hashes": { "sha256": sha } } } }),
        &[&k],
    );
    let snapshot = sign(
        json!({ "_type": "snapshot", "spec_version": "1.0", "version": 1, "expires": "2030-01-01T00:00:00Z",
                "meta": { "targets.json": { "version": 1 } } }),
        &[&k],
    );
    let last_ts = if roots >= rotate_at { &ts } else { &ts0 };
    let timestamp = sign(
        json!({ "_type": "timestamp", "spec_version": "1.0", "version": ts_version, "expires": "2030-01-01T00:00:00Z",
                "meta": { "snapshot.json": { "version": 1 } } }),
        &[last_ts],
    );
    files.insert("timestamp.json".into(), timestamp);
    files.insert("snapshot.json".into(), snapshot);
    files.insert("targets.json".into(), targets);
    files.insert("targets/trusted_root.json".into(), target);
    (
        Repo {
            files: RefCell::new(files),
            down: false,
        },
        first,
    )
}

/// TUF 5.3.11: after a rotation of the timestamp key, the versions seen under the old one don't
/// hold; without one, they do.
#[test]
fn a_rotated_timestamp_key_resets_the_versions_seen() {
    let seen = Seen {
        timestamp: 100,
        snapshot: 1,
        targets: 1,
    };
    let (repo, first) = ours(3, 2, 1);
    let got = tuf::refresh(&first, seen, &repo, NOW).unwrap();
    assert_eq!(got.seen.timestamp, 1);
    let (repo, first) = ours(3, 99, 1);
    assert!(matches!(
        tuf::refresh(&first, seen, &repo, NOW),
        Err(TufError::Rollback(_))
    ));
    // Our own repository otherwise refreshes like Sigstore's.
    let (repo, first) = ours(3, 99, 100);
    tuf::refresh(&first, seen, &repo, NOW).unwrap();
    // The comparison itself.
    let (a, b) = (signer("a"), signer("b"));
    assert!(!tuf::role_changed(
        &root(1, &a, &b),
        &root(2, &a, &b),
        "timestamp"
    ));
    assert!(tuf::role_changed(
        &root(1, &a, &b),
        &root(2, &a, &a),
        "timestamp"
    ));
}

/// More new roots than one refresh follows is an error, not a root short of the newest.
#[test]
fn a_root_chain_too_long_to_follow_is_an_error() {
    let (repo, first) = ours(1 + 64, 999, 1);
    tuf::refresh(&first, Seen::default(), &repo, NOW).unwrap();
    let (repo, first) = ours(1 + 65, 999, 1);
    assert!(matches!(
        tuf::refresh(&first, Seen::default(), &repo, NOW),
        Err(TufError::Invalid(_))
    ));
}

#[test]
fn a_signature_that_isn_t_hex_is_refused_not_a_panic() {
    // Found by fuzzing: a non-ASCII "sig" of even length once panicked the hex decoder. Each
    // role's file, and a root's keys, with such signatures: the refresh fails, it doesn't panic.
    for path in [
        "16.root.json",
        "timestamp.json",
        "166.snapshot.json",
        "14.targets.json",
    ] {
        for bad in ["a\u{41d}", "+f", "0g"] {
            let r = repo();
            edit(&r, path, |v| {
                for s in v["signatures"].as_array_mut().unwrap() {
                    let sig = s["sig"].as_str().unwrap().to_string();
                    s["sig"] = format!("{bad}{}", &sig[bad.len()..]).into();
                }
            });
            assert!(
                tuf::refresh(&root14(), Seen::default(), &r, NOW).is_err(),
                "{path} {bad:?}"
            );
        }
    }
    let seed = std::fs::read(format!(
        "{}/fuzz/corpus/tuf/regress-non-ascii-sig",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let mut r = repo();
    r.files.get_mut().insert("timestamp.json".into(), seed);
    assert!(tuf::refresh(tuf::PINNED_ROOT, Seen::default(), &r, NOW).is_err());
}
