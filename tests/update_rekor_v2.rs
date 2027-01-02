//! Rekor v2 entries in the provenance check (D66, ADR 0009): sigstore-conformance's Rekor v2 test
//! vectors (tests/fixtures/update/conformance, from sigstore/sigstore-conformance at b65857f,
//! Apache-2.0), each with the answer it must give, and the DSSE one with one thing changed at a time.
//!
//! Each vector is checked through every check that doesn't depend on who signed it (the signer
//! identity is GitHub's release workflow's, which no conformance bundle is): the RFC 3161
//! timestamp, the inclusion proof, the checkpoint, the log key's window, the log entry (DSSE
//! bundles), the certificate chain at the timestamp's time, and its SCT.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use den_dash::update::trust::TrustedRoot;
use den_dash::update::verify::{self, EntryKind, Fail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/update/conformance")
        .join(name)
}

fn read(name: &str) -> (Vec<u8>, Vec<u8>) {
    let d = dir(name);
    (
        std::fs::read(d.join("bundle.sigstore.json")).unwrap(),
        std::fs::read(d.join("trusted_root.json")).unwrap(),
    )
}

/// Every check but the identity, as the module says: the timestamp's time, or the first failure.
fn check(bundle: &[u8], trust: &[u8]) -> Result<i64, Fail> {
    let trust = TrustedRoot::parse(trust).map_err(Fail::Bundle)?;
    let v: Value = serde_json::from_slice(bundle).map_err(|_| Fail::Bundle("not JSON".into()))?;
    let m = verify::material(bundle)?;
    let sig_field = if v["dsseEnvelope"].is_object() {
        &v["dsseEnvelope"]["signatures"][0]["sig"]
    } else {
        &v["messageSignature"]["signature"]
    };
    let sig = B64
        .decode(sig_field.as_str().unwrap_or_default())
        .unwrap_or_default();
    assert_ne!(m.entry.kind, EntryKind::DsseV1, "a Rekor v2 vector");
    let at = verify::check_timestamps(&trust, &m.timestamps, &sig)?;
    verify::check_inclusion(&m.entry)?;
    verify::check_checkpoint(&trust, &m.entry)?;
    verify::check_log_window(&trust, &m.entry, at)?;
    if v["dsseEnvelope"].is_object() {
        verify::check_log_entry(&verify::parse(bundle)?)?;
    }
    let issuer = verify::check_chain(&trust, &m.cert_der, at)?;
    verify::check_sct(&trust, &m.cert_der, &issuer)?;
    Ok(at)
}

/// Which failure a vector must give.
type Is = fn(&Fail) -> bool;

#[test]
fn the_conformance_vectors_give_their_answers() {
    // Those that verify.
    for name in [
        "rekor2-happy-path",
        "rekor2-dsse-happy-path",
        "rekor2-dsse-sha256-subject-ephemeral-p384-key",
        "rekor2-ephemeral-ecdsa-p384",
        "rekor2-server-ecdsa-p384",
        "rekor2-checkpoint-cosigned",
        "rekor2-checkpoint-multiple-cosigs",
        "rekor2-checkpoint-origin-not-first",
        "rekor2-checkpoint-two-sigs-cosigned",
        "rekor2-checkpoint-two-sigs-from-origin",
        "rekor2-timestamp-with-embedded-cert",
        "rekor2-timestamp-without-embedded-cert",
        "rekor2-timestamp-with-expired-cert-chain",
        "trust-root-tsa-validity-end-inclusive",
    ] {
        let (b, t) = read(name);
        assert!(
            check(&b, &t).is_ok(),
            "{name}: {:?}",
            check(&b, &t).map_err(|e| e.to_string())
        );
    }
    // Those that don't, and which check refuses each.
    let cases: &[(&str, Is)] = &[
        ("rekor2-checkpoint-missing-log-signature_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-checkpoint-missing-origin_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-checkpoint-missing-root-hash_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-checkpoint-missing-size_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-checkpoint-no-matching-signature_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-checkpoint-wrong-trusted-log_fail", |f| {
            matches!(f, Fail::Checkpoint(_))
        }),
        ("rekor2-dsse-invalid-sig_fail", |f| {
            matches!(f, Fail::LogEntry(_))
        }),
        ("rekor2-dsse-mismatch-envelope_fail", |f| {
            matches!(f, Fail::LogEntry(_))
        }),
        ("rekor2-dsse-mismatch-sig_fail", |f| {
            matches!(f, Fail::LogEntry(_))
        }),
        ("rekor2-no-inclusion-proof_fail", |f| {
            matches!(f, Fail::Bundle(_))
        }),
        ("rekor2-no-timestamp_fail", |f| {
            matches!(f, Fail::Timestamp(_))
        }),
        ("rekor2-timestamp-payload-mismatch_fail", |f| {
            matches!(f, Fail::Timestamp(_))
        }),
        ("rekor2-timestamp-outside-tsa-cert-validity_fail", |f| {
            matches!(f, Fail::Timestamp(_))
        }),
        (
            "rekor2-timestamp-untrusted-tsa-with-embedded-cert_fail",
            |f| matches!(f, Fail::Timestamp(_)),
        ),
        (
            "rekor2-timestamp-untrusted-tsa-without-embedded-cert_fail",
            |f| matches!(f, Fail::Timestamp(_)),
        ),
        // No authority of the trust root was valid then: something it doesn't know, can't check.
        (
            "rekor2-timestamp-outside-trust-root-tsa-validity_fail",
            |f| matches!(f, Fail::Unknown(_)),
        ),
        // An entry without certificates doesn't lend the other its window.
        ("rekor2-timestamp-wrong-tsa-validity-borrow_fail", |f| {
            matches!(f, Fail::Unknown(_))
        }),
    ];
    for (name, is) in cases {
        let (b, t) = read(name);
        let f = check(&b, &t).expect_err(name);
        assert!(is(&f), "{name}: {f}");
    }
    // A timestamp that is valid, but at a time the signing certificate wasn't: the chain, at the
    // timestamp's time. (The vector's base64 has a line break in it, which this reader doesn't
    // take: it is taken out here, so that the check meant is the one made.)
    let (b, t) = read("rekor2-timestamp-with-incorrect-time_fail");
    assert!(matches!(check(&b, &t), Err(Fail::Bundle(_))));
    let mut v: Value = serde_json::from_slice(&b).unwrap();
    let ts = &mut v["verificationMaterial"]["timestampVerificationData"]["rfc3161Timestamps"][0]["signedTimestamp"];
    *ts = json!(ts.as_str().unwrap().replace('\n', ""));
    let f = check(&serde_json::to_vec(&v).unwrap(), &t).unwrap_err();
    assert!(matches!(f, Fail::Chain(_)), "{f}");
}

fn happy() -> (Value, Vec<u8>) {
    let (b, t) = read("rekor2-dsse-happy-path");
    (serde_json::from_slice(&b).unwrap(), t)
}

fn check_v(v: &Value, t: &[u8]) -> Result<i64, Fail> {
    check(&serde_json::to_vec(v).unwrap(), t)
}

/// One base64 field's bytes with one bit changed at `at` (from the end when negative).
fn flip(v: &mut Value, pointer: &str, at: isize) {
    let f = v.pointer_mut(pointer).unwrap();
    let mut b = B64.decode(f.as_str().unwrap()).unwrap();
    let i = if at < 0 {
        (b.len() as isize + at) as usize
    } else {
        at as usize
    };
    b[i] ^= 0x01;
    *f = json!(B64.encode(b));
}

const TS: &str =
    "/verificationMaterial/timestampVerificationData/rfc3161Timestamps/0/signedTimestamp";
const ENTRY: &str = "/verificationMaterial/tlogEntries/0";

#[test]
fn each_rekor_v2_check_fails_on_its_own() {
    let (v, t) = happy();
    let at = check_v(&v, &t).unwrap();
    assert_eq!(at, 1_778_700_213);
    // The timestamp's signature (its last bytes).
    let mut w = v.clone();
    flip(&mut w, TS, -3);
    assert!(matches!(check_v(&w, &t), Err(Fail::Timestamp(_))));
    // A timestamp over something else: the envelope's signature changed in the timestamp's eyes
    // means the log entry's too, so the timestamp check, which comes first, is the one that fails.
    let mut w = v.clone();
    flip(&mut w, "/dsseEnvelope/signatures/0/sig", 10);
    assert!(matches!(check_v(&w, &t), Err(Fail::Timestamp(_))));
    // No timestamp authority in the trust root: can't check, never rejected.
    let mut tr: Value = serde_json::from_slice(&t).unwrap();
    tr["timestampAuthorities"] = json!([]);
    let tr = serde_json::to_vec(&tr).unwrap();
    assert!(matches!(check_v(&v, &tr), Err(Fail::Unknown(_))));
    // A proof hash.
    let mut w = v.clone();
    flip(&mut w, &format!("{ENTRY}/inclusionProof/hashes/0"), 0);
    assert!(matches!(check_v(&w, &t), Err(Fail::Inclusion(_))));
    // The checkpoint's signature by the log (the first signature line).
    let mut w = v.clone();
    let cp = w
        .pointer_mut(&format!("{ENTRY}/inclusionProof/checkpoint/envelope"))
        .unwrap();
    let text = cp.as_str().unwrap().to_string();
    let (note, sigs) = text.split_once("\n\n").unwrap();
    let mut lines: Vec<String> = sigs.lines().map(str::to_string).collect();
    let (name, s) = lines[0].rsplit_once(' ').unwrap();
    let mut raw = B64.decode(s).unwrap();
    raw[10] ^= 0x01;
    lines[0] = format!("{name} {}", B64.encode(raw));
    *cp = json!(format!("{note}\n\n{}\n", lines.join("\n")));
    assert!(matches!(check_v(&w, &t), Err(Fail::Checkpoint(_))));
    // The log key's window ends before the timestamp: can't check.
    let mut tr: Value = serde_json::from_slice(&t).unwrap();
    for l in tr["tlogs"].as_array_mut().unwrap() {
        l["publicKey"]["validFor"]["end"] = json!("2026-01-01T00:00:00Z");
    }
    let tr = serde_json::to_vec(&tr).unwrap();
    assert!(matches!(check_v(&v, &tr), Err(Fail::Unknown(_))));
    // The log entry's body: its digest. (The leaf changes with it, so the inclusion proof fails
    // first: the body is authenticated by the log.)
    let mut w = v.clone();
    let body = w
        .pointer_mut(&format!("{ENTRY}/canonicalizedBody"))
        .unwrap();
    let mut b: Value =
        serde_json::from_slice(&B64.decode(body.as_str().unwrap()).unwrap()).unwrap();
    b["spec"]["hashedRekordV002"]["data"]["digest"] = json!(B64.encode([0u8; 32]));
    *body = json!(B64.encode(serde_json::to_vec(&b).unwrap()));
    assert!(matches!(check_v(&w, &t), Err(Fail::Inclusion(_))));
    // An entry kind this version doesn't read.
    let mut w = v.clone();
    *w.pointer_mut(&format!("{ENTRY}/kindVersion/version"))
        .unwrap() = json!("0.0.3");
    assert!(matches!(check_v(&w, &t), Err(Fail::Unsupported(_))));
}

#[test]
fn a_rekor_v2_log_is_trusted_by_its_c2sp_key_id() {
    // The pinned trust root's Rekor v2 log (log2025-1) is read, not left out as one it doesn't read.
    let t = TrustedRoot::parse(den_dash::update::trust::PINNED).unwrap();
    assert!(
        t.tlogs
            .iter()
            .any(|l| l.origin.as_deref() == Some("log2025-1.rekor.sigstore.dev"))
    );
    assert!(t.other_tlogs.is_empty());
    assert!(!t.tsas.is_empty(), "and its timestamp authority");
    // A Rekor v2 log whose id isn't its key's C2SP id: left out.
    let (_, tr) = read("rekor2-dsse-happy-path");
    let mut tr: Value = serde_json::from_slice(&tr).unwrap();
    for l in tr["tlogs"].as_array_mut().unwrap() {
        if l["publicKey"]["keyDetails"] == "PKIX_ED25519" {
            l["baseUrl"] = json!("https://another-origin.example");
        }
    }
    let t = TrustedRoot::parse(&serde_json::to_vec(&tr).unwrap()).unwrap();
    assert!(!t.other_tlogs.is_empty());
}
