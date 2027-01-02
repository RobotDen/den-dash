//! The updater's CI harness (examples/update-harness) makes what Den Dash's own verifier and TUF
//! client accept: a bundle from the test Sigstore passes every provenance check against the test
//! trust root, one signed as another repository fails on its identity alone, and the test TUF
//! repository refreshes from its first root, while an expired root can't be used.

#[path = "../examples/update-harness/keys.rs"]
mod keys;
#[path = "../examples/update-harness/sigstore.rs"]
mod sigstore;
#[path = "../examples/update-harness/tls.rs"]
#[allow(dead_code)]
mod tls;
#[path = "../examples/update-harness/tuf_repo.rs"]
mod tuf_repo;

use den_dash::update::trust::TrustedRoot;
use den_dash::update::tuf::{self, Fetch, Seen, TufError};
use den_dash::update::verify::{self, Fail};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const VERSION: &str = "0.1.0-beta.99";
const NOW: i64 = 1_800_000_000;

fn subjects() -> Vec<(String, [u8; 32])> {
    ["den-dash-x86_64-unknown-linux-musl.tar.gz", "release.json"]
        .iter()
        .map(|n| (n.to_string(), Sha256::digest(n.as_bytes()).into()))
        .collect()
}

fn bundle_of(s: &sigstore::Sigstore, who: sigstore::Identity) -> Vec<u8> {
    serde_json::to_vec(&s.bundle(&subjects(), VERSION, who, NOW - 3600)).unwrap()
}

fn trust(s: &sigstore::Sigstore) -> TrustedRoot {
    TrustedRoot::parse(&serde_json::to_vec(&s.trusted_root()).unwrap()).unwrap()
}

#[test]
fn a_test_release_s_bundle_passes_every_check_against_the_test_trust_root() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    // Read out of the attestations API's answer, as the updater reads it.
    let bundle = s.bundle(
        &subjects(),
        VERSION,
        sigstore::Identity::Release,
        NOW - 3600,
    );
    let answer = sigstore::attestations_answer(&[bundle]);
    let b = serde_json::to_vec(&answer["attestations"][0]["bundle"]).unwrap();
    for (_, digest) in subjects() {
        assert_eq!(
            verify::verify(&trust(&s), &b, &digest, VERSION),
            Ok(NOW - 3600)
        );
    }
}

#[test]
fn a_bundle_signed_as_another_repository_fails_on_its_identity() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let b = bundle_of(&s, sigstore::Identity::Wrong);
    let (_, digest) = subjects()[0].clone();
    assert!(
        matches!(
            verify::verify(&trust(&s), &b, &digest, VERSION),
            Err(Fail::Identity(_))
        ),
        "{:?}",
        verify::verify(&trust(&s), &b, &digest, VERSION)
    );
}

#[test]
fn it_is_the_test_trust_root_that_makes_it_pass() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let b = bundle_of(&s, sigstore::Identity::Release);
    let (_, digest) = subjects()[0].clone();
    // The real, pinned trust root: the test log isn't in it, so the bundle can't be checked
    // against it (Unknown, "can't check"), which is not the same as failing a check.
    let real = TrustedRoot::parse(den_dash::update::trust::PINNED).unwrap();
    assert!(matches!(
        verify::verify(&real, &b, &digest, VERSION),
        Err(Fail::Unknown(_))
    ));
    // Another test Sigstore's root: its log isn't this one's either.
    let other = sigstore::Sigstore::new(NOW - 365 * 86_400);
    assert!(matches!(
        verify::verify(&trust(&other), &b, &digest, VERSION),
        Err(Fail::Unknown(_))
    ));
    // Another version's tag, and a digest the statement doesn't name.
    assert!(matches!(
        verify::verify(&trust(&s), &b, &digest, "0.1.0-beta.98"),
        Err(Fail::Identity(_))
    ));
    assert!(matches!(
        verify::verify(&trust(&s), &b, &[7u8; 32], VERSION),
        Err(Fail::Dsse(_))
    ));
}

/// The test repository's files, by path: a 404 for anything else.
struct Served(HashMap<String, Vec<u8>>);

impl Fetch for Served {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        match self.0.get(path) {
            Some(b) if b.len() <= max => Ok(Some(b.clone())),
            Some(_) => Err(format!("{path} is too large")),
            None => Ok(None),
        }
    }
}

#[test]
fn the_test_tuf_repository_refreshes_from_its_first_root_through_a_rotation() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let trusted = serde_json::to_vec(&s.trusted_root()).unwrap();
    let repo = tuf_repo::Repo::new();
    let served = Served(
        repo.files(&trusted, NOW + 86_400)
            .into_iter()
            .map(|f| (f.path, f.bytes))
            .collect(),
    );
    let r = tuf::refresh(
        &repo.first_root(NOW + 86_400),
        Seen::default(),
        &served,
        NOW,
    )
    .unwrap();
    assert_eq!(r.trusted_root, trusted);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&r.root).unwrap()["signed"]["version"],
        2
    );
    assert_eq!(
        r.seen,
        Seen {
            timestamp: 1,
            snapshot: 1,
            targets: 1
        }
    );
}

#[test]
fn an_expired_first_root_with_nothing_newer_can_t_be_used() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let trusted = serde_json::to_vec(&s.trusted_root()).unwrap();
    let repo = tuf_repo::Repo::new();
    let expired = repo.first_root(NOW - 86_400);
    assert!(!tuf::root_current(&expired, NOW));
    assert!(tuf::root_current(&repo.first_root(NOW + 86_400), NOW));
    // The TUF host down, or serving no newer root: the expired root stays, and it has expired.
    let mut files: HashMap<String, Vec<u8>> = repo
        .files(&trusted, NOW + 86_400)
        .into_iter()
        .map(|f| (f.path, f.bytes))
        .collect();
    files.remove("2.root.json");
    assert_eq!(
        tuf::refresh(&expired, Seen::default(), &Served(files), NOW),
        Err(TufError::RootExpired)
    );
}

#[test]
fn metadata_signed_by_keys_the_root_doesn_t_name_is_refused() {
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let trusted = serde_json::to_vec(&s.trusted_root()).unwrap();
    let (repo, other) = (tuf_repo::Repo::new(), tuf_repo::Repo::new());
    // Another repository's files, from this one's first root.
    let served = Served(
        other
            .files(&trusted, NOW + 86_400)
            .into_iter()
            .map(|f| (f.path, f.bytes))
            .collect(),
    );
    assert!(matches!(
        tuf::refresh(
            &repo.first_root(NOW + 86_400),
            Seen::default(),
            &served,
            NOW
        ),
        Err(TufError::Invalid(_))
    ));
}

/// Each verifier check, run on its own against a bundle: the names of those that fail. With the
/// CA's own certificate as the SCT's issuer, so a broken chain doesn't also break the SCT check.
fn failing(s: &sigstore::Sigstore, bundle: &[u8]) -> Vec<&'static str> {
    let t = trust(s);
    let (_, digest) = subjects()[0].clone();
    let p = verify::parse(bundle).expect("it parses");
    let at = NOW - 3600;
    let mut out = Vec::new();
    if verify::check_set(&t, &p.entry).is_err() {
        out.push("set");
    }
    if verify::check_inclusion(&p.entry).is_err() {
        out.push("inclusion");
    }
    if verify::check_checkpoint(&t, &p.entry).is_err() {
        out.push("checkpoint");
    }
    if verify::check_log_entry(&p).is_err() {
        out.push("log_entry");
    }
    if verify::check_chain(&t, &p.cert_der, at).is_err() {
        out.push("chain");
    }
    if verify::check_sct(&t, &p.cert_der, s.ca_der()).is_err() {
        out.push("sct");
    }
    if verify::check_identity(&p.cert_der, VERSION).is_err() {
        out.push("identity");
    }
    if verify::check_dsse(&p, &digest).is_err() {
        out.push("dsse");
    }
    out
}

/// The test Sigstore drives each of the verifier's steps, rather than passing because one is
/// lenient: a bundle with one thing wrong fails that one check, and every other check on it passes.
#[test]
fn each_thing_made_wrong_fails_its_own_check_alone() {
    use sigstore::Broken;
    let s = sigstore::Sigstore::new(NOW - 365 * 86_400);
    let made = |broken: Broken| {
        serde_json::to_vec(&s.bundle_broken(
            &subjects(),
            VERSION,
            sigstore::Identity::Release,
            NOW - 3600,
            broken,
        ))
        .unwrap()
    };
    assert_eq!(failing(&s, &made(Broken::Nothing)), Vec::<&str>::new());
    for (broken, check) in [
        (Broken::SctKey, "sct"),
        (Broken::NotCa, "chain"),
        (Broken::SetKey, "set"),
        (Broken::Proof, "inclusion"),
    ] {
        assert_eq!(failing(&s, &made(broken)), [check], "{broken:?}");
    }
    // And a wrong identity fails only the identity check.
    let wrong = bundle_of(&s, sigstore::Identity::Wrong);
    assert_eq!(failing(&s, &wrong), ["identity"]);
}
