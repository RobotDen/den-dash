//! The provenance check (D66, ADR 0009) on a real den-dash release's bundle, and on copies with
//! exactly one thing changed: each check fails on its own.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use den_dash::update::trust::{TrustedRoot, ValidFor};
use den_dash::update::verify::{self, Fail};
use serde_json::{Value, json};

const BUNDLE: &[u8] = include_bytes!("fixtures/update/beta33-x86_64.bundle.json");
const VERSION: &str = "0.1.0-beta.33";
/// den-dash-x86_64-unknown-linux-musl.tar.gz of v0.1.0-beta.33, as its SHA256SUMS says.
const DIGEST: &str = "dda84cd8d8dc439041a51a292b8c08965686aa7058b2e9704976bc07da08ed18";

fn digest() -> [u8; 32] {
    let mut d = [0u8; 32];
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&DIGEST[2 * i..2 * i + 2], 16).unwrap();
    }
    d
}

fn trust() -> TrustedRoot {
    TrustedRoot::parse(den_dash::update::trust::PINNED).unwrap()
}

#[test]
fn a_real_release_s_bundle_verifies() {
    let at = verify::verify(&trust(), BUNDLE, &digest(), VERSION).unwrap();
    assert_eq!(at, 1_798_856_402);
}

fn bundle() -> Value {
    serde_json::from_slice(BUNDLE).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

/// The bundle with one base64 field's decoded bytes changed at `at`.
fn flip(v: &mut Value, pointer: &str, at: usize) {
    let f = v.pointer_mut(pointer).unwrap();
    let mut b = B64.decode(f.as_str().unwrap()).unwrap();
    b[at] ^= 0x01;
    *f = json!(B64.encode(b));
}

fn set(v: &mut Value, pointer: &str, to: Value) {
    *v.pointer_mut(pointer).unwrap() = to;
}

fn parsed(v: &Value) -> verify::Parsed {
    verify::parse(&bytes(v)).unwrap()
}

fn entry(v: &Value) -> verify::LogEntry {
    parsed(v).entry
}

const E: &str = "/verificationMaterial/tlogEntries/0";

/// Each check's own test: exactly one thing changed, that check fails, and so does the whole.
#[test]
fn the_signed_entry_timestamp_and_the_log_time_it_authenticates() {
    let t = trust();
    let mut v = bundle();
    flip(
        &mut v,
        &format!("{E}/inclusionPromise/signedEntryTimestamp"),
        20,
    );
    assert!(matches!(
        verify::check_set(&t, &entry(&v)),
        Err(Fail::Set(_))
    ));
    assert!(matches!(
        verify::verify(&t, &bytes(&v), &digest(), VERSION),
        Err(Fail::Set(_))
    ));
    // The time can't be moved: the SET covers it.
    let mut v = bundle();
    set(&mut v, &format!("{E}/integratedTime"), json!("1798856000"));
    assert!(matches!(
        verify::check_set(&t, &entry(&v)),
        Err(Fail::Set(_))
    ));
    // Nor can the log index, the log or the body.
    let mut v = bundle();
    set(&mut v, &format!("{E}/logIndex"), json!("4699412277"));
    assert!(matches!(
        verify::check_set(&t, &entry(&v)),
        Err(Fail::Set(_))
    ));
    // A log key whose window doesn't cover the entry's time.
    let mut t2 = trust();
    for l in &mut t2.tlogs {
        l.valid_for = ValidFor {
            start: 0,
            end: Some(1_798_856_401),
        };
    }
    // Something the trust root doesn't know then: "can't check", never "rejected".
    assert!(matches!(
        verify::check_set(&t2, &entry(&bundle())),
        Err(Fail::Unknown(_))
    ));
    // A log that isn't in the trust root.
    let mut t3 = trust();
    t3.tlogs.clear();
    assert!(matches!(
        verify::check_set(&t3, &entry(&bundle())),
        Err(Fail::Unknown(_))
    ));
}

#[test]
fn the_inclusion_proof() {
    let mut v = bundle();
    flip(&mut v, &format!("{E}/inclusionProof/hashes/3"), 0);
    assert!(matches!(
        verify::check_inclusion(&entry(&v)),
        Err(Fail::Inclusion(_))
    ));
    assert!(matches!(
        verify::verify(&trust(), &bytes(&v), &digest(), VERSION),
        Err(Fail::Inclusion(_))
    ));
    let mut v = bundle();
    set(
        &mut v,
        &format!("{E}/inclusionProof/logIndex"),
        json!("352347491"),
    );
    assert!(matches!(
        verify::check_inclusion(&entry(&v)),
        Err(Fail::Inclusion(_))
    ));
    let mut v = bundle();
    v.pointer_mut(&format!("{E}/inclusionProof/hashes"))
        .and_then(Value::as_array_mut)
        .map(Vec::pop);
    assert!(matches!(
        verify::check_inclusion(&entry(&v)),
        Err(Fail::Inclusion(_))
    ));
    // The proof's own root, changed: it no longer comes to it.
    let mut v = bundle();
    flip(&mut v, &format!("{E}/inclusionProof/rootHash"), 5);
    assert!(matches!(
        verify::check_inclusion(&entry(&v)),
        Err(Fail::Inclusion(_))
    ));
}

#[test]
fn the_checkpoint() {
    let t = trust();
    let good = entry(&bundle());
    verify::check_checkpoint(&t, &good).unwrap();
    // Its signature.
    let mut e = good.clone();
    let (text, sig) = e.checkpoint.rsplit_once(' ').unwrap();
    let mut raw = B64.decode(sig.trim_end()).unwrap();
    raw[10] ^= 1;
    e.checkpoint = format!("{text} {}\n", B64.encode(raw));
    assert!(matches!(
        verify::check_checkpoint(&t, &e),
        Err(Fail::Checkpoint(_))
    ));
    // A note from another log: its origin isn't the log's.
    let mut e = good.clone();
    e.checkpoint = e
        .checkpoint
        .replacen("rekor.sigstore.dev - ", "rekor.example - ", 1);
    assert!(matches!(
        verify::check_checkpoint(&t, &e),
        Err(Fail::Checkpoint(_))
    ));
    // A checkpoint for another tree: its size, or its root, isn't the proof's.
    let mut e = good.clone();
    e.checkpoint = e.checkpoint.replacen("\n352347495\n", "\n352347496\n", 1);
    assert!(matches!(
        verify::check_checkpoint(&t, &e),
        Err(Fail::Checkpoint(_))
    ));
    let mut e = good.clone();
    e.root_hash[0] ^= 1;
    assert!(matches!(
        verify::check_checkpoint(&t, &e),
        Err(Fail::Checkpoint(_))
    ));
    // Signed by a key that isn't the log's (its hint is another's).
    let mut e = good;
    e.log_id[0] ^= 1;
    let mut t2 = trust();
    t2.tlogs[0].id = e.log_id.clone();
    assert!(matches!(
        verify::check_checkpoint(&t2, &e),
        Err(Fail::Checkpoint(_))
    ));
}

#[test]
fn the_log_entry_is_this_bundle_s() {
    let good = parsed(&bundle());
    verify::check_log_entry(&good).unwrap();
    // Another signature in the envelope than the log has.
    let mut p = good.clone();
    p.sig[8] ^= 1;
    assert!(matches!(
        verify::check_log_entry(&p),
        Err(Fail::LogEntry(_))
    ));
    // Another payload.
    let mut p = good.clone();
    p.payload.push(b' ');
    assert!(matches!(
        verify::check_log_entry(&p),
        Err(Fail::LogEntry(_))
    ));
    // Another certificate.
    let mut p = good;
    let n = p.cert_der.len();
    p.cert_der[n - 5] ^= 1;
    assert!(matches!(
        verify::check_log_entry(&p),
        Err(Fail::LogEntry(_))
    ));
}

#[test]
fn the_certificate_chain_at_the_log_time() {
    let t = trust();
    let p = parsed(&bundle());
    let at = 1_798_856_402;
    verify::check_chain(&t, &p.cert_der, at).unwrap();
    // The certificate is valid for ten minutes: an hour later (or earlier), it isn't.
    assert!(matches!(
        verify::check_chain(&t, &p.cert_der, at + 3600),
        Err(Fail::Chain(_))
    ));
    assert!(matches!(
        verify::check_chain(&t, &p.cert_der, at - 3600),
        Err(Fail::Chain(_))
    ));
    // No CA whose window covers the time.
    let mut t2 = trust();
    for c in &mut t2.cas {
        c.valid_for = ValidFor {
            start: 0,
            end: Some(at - 1),
        };
    }
    assert!(matches!(
        verify::check_chain(&t2, &p.cert_der, at),
        Err(Fail::Unknown(_))
    ));
    // A CA that isn't Fulcio's: its own chain left out.
    let mut t3 = trust();
    for c in &mut t3.cas {
        c.chain.remove(0);
    }
    assert!(matches!(
        verify::check_chain(&t3, &p.cert_der, at),
        Err(Fail::Unknown(_))
    ));
    // The whole: a time moved out of the window can't get past the SET, so the chain is never
    // checked at a time the log didn't sign.
}

#[test]
fn the_certificate_s_sct() {
    let t = trust();
    let p = parsed(&bundle());
    let issuer = verify::check_chain(&t, &p.cert_der, 1_798_856_402).unwrap();
    verify::check_sct(&t, &p.cert_der, &issuer).unwrap();
    // No CT log of the trust root, or none whose window covers the SCT's time.
    let mut t2 = trust();
    t2.ctlogs.clear();
    assert!(matches!(
        verify::check_sct(&t2, &p.cert_der, &issuer),
        Err(Fail::Unknown(_))
    ));
    let mut t3 = trust();
    for l in &mut t3.ctlogs {
        l.valid_for = ValidFor {
            start: 0,
            end: Some(1_798_856_000),
        };
    }
    assert!(matches!(
        verify::check_sct(&t3, &p.cert_der, &issuer),
        Err(Fail::Unknown(_))
    ));
    // Another issuer key in the precertificate's signed data.
    let root = t.cas[1].chain.last().unwrap().clone();
    assert!(matches!(
        verify::check_sct(&t, &p.cert_der, &root),
        Err(Fail::Sct(_))
    ));
}

#[test]
fn the_fulcio_identity() {
    let p = parsed(&bundle());
    verify::check_identity(&p.cert_der, VERSION).unwrap();
    // Another version's tag: the ref and the workflow URI don't match.
    for other in ["0.1.0-beta.34", "0.1.0-beta.3", "0.1.0-beta.33-x"] {
        assert!(
            matches!(
                verify::check_identity(&p.cert_der, other),
                Err(Fail::Identity(_))
            ),
            "{other}"
        );
    }
    assert!(matches!(
        verify::verify(&trust(), BUNDLE, &digest(), "0.1.0-beta.34"),
        Err(Fail::Identity(_))
    ));
}

#[test]
fn the_dsse_signature_and_the_subject() {
    let good = parsed(&bundle());
    verify::check_dsse(&good, &digest()).unwrap();
    let mut p = good.clone();
    p.sig[12] ^= 1;
    assert!(matches!(
        verify::check_dsse(&p, &digest()),
        Err(Fail::Dsse(_))
    ));
    let mut p = good.clone();
    p.payload_type = "text/plain".into();
    assert!(matches!(
        verify::check_dsse(&p, &digest()),
        Err(Fail::Dsse(_))
    ));
    // Another asset's digest: no subject has it.
    let mut other = digest();
    other[0] ^= 1;
    assert!(matches!(
        verify::check_dsse(&good, &other),
        Err(Fail::Dsse(_))
    ));
    assert!(matches!(
        verify::verify(&trust(), BUNDLE, &other, VERSION),
        Err(Fail::Dsse(_))
    ));
    // The aarch64 tarball of the same release is another subject of the same statement.
    let arm = "38cddb7671f8484906a5d91d1fa36ec38f658901fb10f09f0d10c92b33a6a76d";
    let mut d = [0u8; 32];
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(&arm[2 * i..2 * i + 2], 16).unwrap();
    }
    verify::check_dsse(&good, &d).unwrap();
}

#[test]
fn what_this_version_can_t_read_is_unsupported_not_tampered() {
    let mut v = bundle();
    v["mediaType"] = json!("application/vnd.dev.sigstore.bundle.v0.4+json");
    assert!(matches!(
        verify::parse(&bytes(&v)),
        Err(Fail::Unsupported(_))
    ));
    let mut v = bundle();
    set(&mut v, &format!("{E}/kindVersion/version"), json!("0.0.3"));
    assert!(matches!(
        verify::parse(&bytes(&v)),
        Err(Fail::Unsupported(_))
    ));
    // A log the trust root lists but this build doesn't read (a key type it doesn't use).
    let mut t = trust();
    let id = t.tlogs[0].id.clone();
    t.tlogs.clear();
    t.other_tlogs.push(id);
    assert!(matches!(
        verify::check_set(&t, &entry(&bundle())),
        Err(Fail::Unsupported(_))
    ));
    // Not a bundle at all, or too large: a failure.
    assert!(matches!(verify::parse(b"{}"), Err(Fail::Bundle(_))));
    assert!(matches!(
        verify::parse(&vec![b' '; verify::MAX_BUNDLE + 1]),
        Err(Fail::Bundle(_))
    ));
}
