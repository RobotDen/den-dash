//! The TUF client (D66, ADR 0009) on Sigstore's own repository as it was on 2027-01-02: the root
//! from version 14 to 16, then timestamp, snapshot, targets and `trusted_root.json`. Each check
//! is flipped on its own: a threshold, a version, a rollback, a hash, an expiry.

use den_dash::update::tuf::{self, Fetch, Seen, TufError};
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
