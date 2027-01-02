//! The provenance check (D66, ADR 0009): a release asset's Sigstore bundle, as GitHub's
//! attestations API gives it, checked against the Sigstore public-good trust root with our own
//! code on ring, rustls-webpki and x509-cert.
//!
//! Not the `sigstore` crate: its bundle verifier (0.16) leaves out the transparency log's inclusion
//! proof and Signed Entry Timestamp (sigstore-rs#285), and so the log time the certificate is
//! checked at isn't authenticated either. ADR 0009 requires both.
//!
//! [`verify`] runs every check, each in its own function, and fails on the first that doesn't hold:
//! 1. [`check_set`]: the log's Signed Entry Timestamp, signed by a log key of the trust root: this
//!    authenticates the entry's integrated time, the time every other check is made at;
//! 2. [`check_inclusion`]: the RFC 6962 inclusion proof of the entry in the log's tree;
//! 3. [`check_checkpoint`]: the checkpoint that names that tree, signed by the same log key;
//! 4. [`check_log_entry`]: the entry is this bundle's: its payload hash, signature and certificate;
//! 5. [`check_chain`]: the signing certificate chains to a Fulcio CA of the trust root, valid at the
//!    log time, for code signing;
//! 6. [`check_sct`]: the certificate's embedded SCT, signed by a CT log of the trust root;
//! 7. [`check_identity`]: the certificate's Fulcio identity: GitHub Actions' issuer, this repository,
//!    its release workflow, and the tag of the version being installed;
//! 8. [`check_dsse`]: the DSSE envelope's signature by the certificate's key, over an in-toto
//!    statement whose subjects include the asset's SHA-256.
//!
//! Each key and CA is used only within its validity window in the trust root, at the time it is
//! checked at (ADR 0009, n1): a window that doesn't cover it is a failure of that check.

use super::trust::{Key, TrustedRoot};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use der::{Decode, Encode};
use ring::signature::{self, UnparsedPublicKey};
use serde_json::Value;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::ext::pkix::name::GeneralName;

/// Where the signing identity must come from.
pub const ISSUER: &str = "https://token.actions.githubusercontent.com";
/// The repository releases are built in.
pub const REPOSITORY: &str = "https://github.com/RobotDen/den-dash";
/// The workflow that builds and attests them.
pub const WORKFLOW: &str = ".github/workflows/release.yml";
/// The in-toto statement type and the provenance predicate GitHub's attestations carry.
const STATEMENT_V1: &str = "https://in-toto.io/Statement/v1";
const SLSA_V1: &str = "https://slsa.dev/provenance/v1";
const DSSE_TYPE: &str = "application/vnd.in-toto+json";
/// The largest bundle read.
pub const MAX_BUNDLE: usize = 256 * 1024;

/// Fulcio's certificate extensions (the v2 ones, DER-encoded UTF8Strings).
const OID_ISSUER_V2: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.8");
const OID_BUILD_SIGNER_URI: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.9");
const OID_SOURCE_REPOSITORY_URI: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.12");
const OID_SOURCE_REPOSITORY_REF: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.57264.1.14");
/// The embedded SCT list (RFC 6962, 3.3).
const OID_SCT_LIST: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.11129.2.4.2");
const OID_SAN: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("2.5.29.17");
const OID_EC_PUBLIC_KEY: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const OID_P256: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const OID_P384: der::oid::ObjectIdentifier = der::oid::ObjectIdentifier::new_unwrap("1.3.132.0.34");
/// Code signing (1.3.6.1.5.5.7.3.3), as the OID's encoded value.
const EKU_CODE_SIGNING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];

/// Which check failed, and a short why. Every one but [`Fail::Unsupported`] is "its provenance
/// didn't check out": tampering, and the version is skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// A bundle this build can't check (a newer bundle or log entry format, or a log it doesn't
    /// read): the updater only tells, as when provenance can't be checked at all. It is decided
    /// from fields nothing has authenticated, so whoever hands the updater a bundle can bring it
    /// about: it never unlocks an install, automatic or **Install now** (ADR 0009, "The policy").
    Unsupported(String),
    /// The bundle isn't one this verifier reads (its shape, its media type, no log entry).
    Bundle(String),
    /// Something the bundle depends on that this trust root doesn't know, or didn't know at that
    /// time: a log, a CA, a CT log, a key outside its window. After a rotation past the trust root a
    /// genuine bundle gives this, so it is "can't check", never "rejected" (#292 review).
    Unknown(String),
    Set(String),
    Inclusion(String),
    Checkpoint(String),
    LogEntry(String),
    Chain(String),
    Sct(String),
    Identity(String),
    Dsse(String),
    /// A Rekor v2 entry's RFC 3161 timestamp (`super::tsa`).
    Timestamp(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (what, why) = match self {
            Fail::Unsupported(w) => ("a bundle this version can't check", w),
            Fail::Unknown(w) => ("something its trust root doesn't know", w),
            Fail::Timestamp(w) => ("the timestamp", w),
            Fail::Bundle(w) => ("the bundle", w),
            Fail::Set(w) => ("the log's signed entry timestamp", w),
            Fail::Inclusion(w) => ("the log's inclusion proof", w),
            Fail::Checkpoint(w) => ("the log's checkpoint", w),
            Fail::LogEntry(w) => ("the log entry", w),
            Fail::Chain(w) => ("the certificate chain", w),
            Fail::Sct(w) => ("the certificate's SCT", w),
            Fail::Identity(w) => ("the signing identity", w),
            Fail::Dsse(w) => ("the signature", w),
        };
        write!(f, "{what}: {why}")
    }
}

/// The parts of a bundle the checks read, decoded.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub cert_der: Vec<u8>,
    pub payload: Vec<u8>,
    pub payload_type: String,
    pub sig: Vec<u8>,
    pub entry: LogEntry,
    /// A Rekor v2 entry's RFC 3161 timestamps (DER), over the signature.
    pub timestamps: Vec<Vec<u8>>,
}

/// Which log entry: Rekor v1's dsse 0.0.1 (its time from the signed entry timestamp), or a Rekor v2
/// entry, hashedrekord or dsse 0.0.2 (its time from an RFC 3161 timestamp).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    DsseV1,
    HashedRekordV2,
    DsseV2,
}

/// What a bundle carries besides what it signs: the signer's certificate, its one log entry and any
/// timestamps. Read the same for a DSSE bundle and a message signature's.
pub struct Material {
    pub cert_der: Vec<u8>,
    pub entry: LogEntry,
    pub timestamps: Vec<Vec<u8>>,
}

/// The bundle's one transparency log entry.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub kind: EntryKind,
    pub log_index: u64,
    pub log_id: Vec<u8>,
    pub integrated_time: i64,
    pub body: Vec<u8>,
    pub body_b64: String,
    pub set: Vec<u8>,
    pub proof_index: u64,
    pub tree_size: u64,
    pub root_hash: Vec<u8>,
    pub hashes: Vec<Vec<u8>>,
    pub checkpoint: String,
}

fn b64(v: &Value, what: &str) -> Result<Vec<u8>, Fail> {
    v.as_str()
        .and_then(|s| B64.decode(s).ok())
        .ok_or_else(|| Fail::Bundle(format!("{what} isn't base64")))
}

/// A log index: proto3's JSON leaves a 0 out.
fn index(v: &Value, what: &str) -> Result<u64, Fail> {
    if v.is_null() { Ok(0) } else { num(v, what) }
}

fn num(v: &Value, what: &str) -> Result<u64, Fail> {
    // The bundle's JSON writes 64-bit numbers as strings.
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_u64())
        .ok_or_else(|| Fail::Bundle(format!("{what} isn't a number")))
}

/// Read a Sigstore bundle (v0.2 or v0.3, as GitHub's attestations API gives it): a DSSE envelope
/// with one signature, the signing certificate, and one log entry with its inclusion proof,
/// checkpoint and signed entry timestamp.
pub fn parse(bundle: &[u8]) -> Result<Parsed, Fail> {
    let (b, m) = read_material(bundle)?;
    let env = &b["dsseEnvelope"];
    let sigs = env["signatures"]
        .as_array()
        .ok_or_else(|| Fail::Bundle("no DSSE envelope".into()))?;
    if sigs.len() != 1 {
        return Err(Fail::Bundle("not exactly one signature".into()));
    }
    Ok(Parsed {
        cert_der: m.cert_der,
        payload: b64(&env["payload"], "the payload")?,
        payload_type: env["payloadType"].as_str().unwrap_or_default().to_string(),
        sig: b64(&sigs[0]["sig"], "the signature")?,
        entry: m.entry,
        timestamps: m.timestamps,
    })
}

/// A bundle's [`Material`].
pub fn material(bundle: &[u8]) -> Result<Material, Fail> {
    read_material(bundle).map(|(_, m)| m)
}

fn read_material(bundle: &[u8]) -> Result<(Value, Material), Fail> {
    if bundle.len() > MAX_BUNDLE {
        return Err(Fail::Bundle("too large".into()));
    }
    let b: Value = serde_json::from_slice(bundle).map_err(|_| Fail::Bundle("not JSON".into()))?;
    match b["mediaType"].as_str() {
        Some(
            "application/vnd.dev.sigstore.bundle.v0.3+json"
            | "application/vnd.dev.sigstore.bundle+json;version=0.2",
        ) => {}
        Some(m) if m.starts_with("application/vnd.dev.sigstore.bundle") => {
            return Err(Fail::Unsupported(format!("bundle format {m}")));
        }
        _ => return Err(Fail::Bundle("not a Sigstore bundle".into())),
    }
    let vm = &b["verificationMaterial"];
    let cert = if vm["certificate"].is_object() {
        &vm["certificate"]["rawBytes"]
    } else {
        // v0.2: a chain whose first certificate is the signer's.
        &vm["x509CertificateChain"]["certificates"][0]["rawBytes"]
    };
    let cert_der = b64(cert, "the certificate")?;
    let entries = vm["tlogEntries"]
        .as_array()
        .ok_or_else(|| Fail::Bundle("no log entry".into()))?;
    if entries.len() != 1 {
        return Err(Fail::Bundle("not exactly one log entry".into()));
    }
    let e = &entries[0];
    let kind = match (
        e["kindVersion"]["kind"].as_str(),
        e["kindVersion"]["version"].as_str(),
    ) {
        (Some("dsse"), Some("0.0.1")) => EntryKind::DsseV1,
        (Some("hashedrekord"), Some("0.0.2")) => EntryKind::HashedRekordV2,
        (Some("dsse"), Some("0.0.2")) => EntryKind::DsseV2,
        _ => {
            return Err(Fail::Unsupported(
                "a log entry of a kind this version doesn't read".into(),
            ));
        }
    };
    let v1 = kind == EntryKind::DsseV1;
    let p = &e["inclusionProof"];
    let body_b64 = e["canonicalizedBody"]
        .as_str()
        .ok_or_else(|| Fail::Bundle("no log entry body".into()))?
        .to_string();
    let entry = LogEntry {
        kind,
        log_index: index(&e["logIndex"], "the log index")?,
        log_id: b64(&e["logId"]["keyId"], "the log id")?,
        // A Rekor v2 entry has no integrated time: its time is its timestamp's.
        integrated_time: if v1 {
            i64::try_from(num(&e["integratedTime"], "the integrated time")?)
                .map_err(|_| Fail::Bundle("the integrated time is out of range".into()))?
        } else {
            0
        },
        body: B64
            .decode(&body_b64)
            .map_err(|_| Fail::Bundle("the log entry body isn't base64".into()))?,
        body_b64,
        set: if v1 {
            b64(
                &e["inclusionPromise"]["signedEntryTimestamp"],
                "the signed entry timestamp",
            )?
        } else {
            Vec::new()
        },
        proof_index: index(&p["logIndex"], "the proof's index")?,
        tree_size: num(&p["treeSize"], "the tree size")?,
        root_hash: b64(&p["rootHash"], "the root hash")?,
        // proto3's JSON leaves an empty list out: a tree of one has no hashes.
        hashes: match &p["hashes"] {
            Value::Null if p.is_object() => &[][..],
            h => h
                .as_array()
                .map(Vec::as_slice)
                .ok_or_else(|| Fail::Bundle("no inclusion proof".into()))?,
        }
        .iter()
        .map(|h| b64(h, "a proof hash"))
        .collect::<Result<_, _>>()?,
        checkpoint: p["checkpoint"]["envelope"]
            .as_str()
            .ok_or_else(|| Fail::Bundle("no checkpoint".into()))?
            .to_string(),
    };
    let timestamps = vm["timestampVerificationData"]["rfc3161Timestamps"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .map(|t| b64(&t["signedTimestamp"], "a timestamp"))
        .collect::<Result<Vec<_>, _>>()?;
    let m = Material {
        cert_der,
        entry,
        timestamps,
    };
    Ok((b, m))
}

/// Verify `key` signed `msg` with `sig`: ECDSA (P-256 with SHA-256, P-384 with SHA-384; DER
/// signatures) or Ed25519, by the key's kind.
fn key_verifies(key: &Key, msg: &[u8], sig: &[u8]) -> bool {
    let alg: &dyn signature::VerificationAlgorithm = match key {
        Key::P256(_) => &signature::ECDSA_P256_SHA256_ASN1,
        Key::P384(_) => &signature::ECDSA_P384_SHA384_ASN1,
        Key::Ed25519(_) => &signature::ED25519,
    };
    UnparsedPublicKey::new(alg, key.raw())
        .verify(msg, sig)
        .is_ok()
}

/// 1. The Signed Entry Timestamp: a log key whose id is the entry's, valid at the entry's time,
///    signed the entry's canonical JSON (body, integrated time, log id in hex, log index). The
///    integrated time it returns is the authenticated time the other checks use.
pub fn check_set(trust: &TrustedRoot, e: &LogEntry) -> Result<i64, Fail> {
    if trust.other_tlogs.contains(&e.log_id) {
        return Err(Fail::Unsupported("a log this version doesn't read".into()));
    }
    let log = trust
        .tlog(&e.log_id)
        .ok_or_else(|| Fail::Unknown("the log isn't in the trust root".into()))?;
    if !log.valid_for.covers(e.integrated_time) {
        return Err(Fail::Unknown(
            "the log key wasn't valid at the entry's time".into(),
        ));
    }
    let hex: String = e.log_id.iter().map(|b| format!("{b:02x}")).collect();
    // Canonical JSON (RFC 8785): the keys in this order, no spaces.
    let msg = format!(
        "{{\"body\":{},\"integratedTime\":{},\"logID\":\"{hex}\",\"logIndex\":{}}}",
        serde_json::to_string(&e.body_b64).expect("a string serializes"),
        e.integrated_time,
        e.log_index
    );
    if !key_verifies(&log.key, msg.as_bytes(), &e.set) {
        return Err(Fail::Set("its signature doesn't verify".into()));
    }
    Ok(e.integrated_time)
}

fn node(l: &[u8], r: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(l);
    h.update(r);
    h.finalize().into()
}

/// 2. The inclusion proof: the entry's leaf (SHA-256 of 0x00 and its body), at the proof's index,
///    with its hashes, comes to the proof's root (RFC 6962, 2.1.1; RFC 9162, 2.1.3.2).
pub fn check_inclusion(e: &LogEntry) -> Result<(), Fail> {
    let (index, size) = (e.proof_index, e.tree_size);
    if index >= size {
        return Err(Fail::Inclusion("the index is outside the tree".into()));
    }
    let inner = if size == 1 {
        0
    } else {
        64 - (index ^ (size - 1)).leading_zeros() as usize
    };
    let border = (index >> inner).count_ones() as usize;
    if e.hashes.len() != inner + border || e.hashes.iter().any(|h| h.len() != 32) {
        return Err(Fail::Inclusion("the proof has the wrong length".into()));
    }
    let mut leaf = Sha256::new();
    leaf.update([0u8]);
    leaf.update(&e.body);
    let mut acc: [u8; 32] = leaf.finalize().into();
    for (i, h) in e.hashes[..inner].iter().enumerate() {
        acc = if (index >> i) & 1 == 0 {
            node(&acc, h)
        } else {
            node(h, &acc)
        };
    }
    for h in &e.hashes[inner..] {
        acc = node(h, &acc);
    }
    if acc.as_slice() != e.root_hash.as_slice() {
        return Err(Fail::Inclusion("it doesn't come to the root".into()));
    }
    Ok(())
}

/// 3. The checkpoint (a signed note): its tree size and root hash are the proof's, and a signature
///    line whose key hint is the log's signs its text, with the log's key.
pub fn check_checkpoint(trust: &TrustedRoot, e: &LogEntry) -> Result<(), Fail> {
    let log = trust
        .tlog(&e.log_id)
        .ok_or_else(|| Fail::Unknown("the log isn't in the trust root".into()))?;
    let (text, sigs) = e
        .checkpoint
        .split_once("\n\n")
        .ok_or_else(|| Fail::Checkpoint("not a signed note".into()))?;
    let text = format!("{text}\n");
    let mut lines = text.lines();
    let (origin, size, root) = (lines.next(), lines.next(), lines.next());
    // The note is the log's own: its origin is the log's host, with Rekor's " - <tree id>" after it.
    let named = origin.is_some_and(|o| {
        log.origin
            .as_deref()
            .is_some_and(|h| o == h || o.strip_prefix(h).is_some_and(|r| r.starts_with(" - ")))
    });
    if !named {
        return Err(Fail::Checkpoint("its origin isn't the log's".into()));
    }
    if size.and_then(|s| s.parse::<u64>().ok()) != Some(e.tree_size) {
        return Err(Fail::Checkpoint("its tree size isn't the proof's".into()));
    }
    if root.and_then(|r| B64.decode(r).ok()).as_deref() != Some(e.root_hash.as_slice()) {
        return Err(Fail::Checkpoint("its root hash isn't the proof's".into()));
    }
    let hint = e.log_id.get(..4).unwrap_or_default();
    let signed = sigs.lines().any(|l| {
        l.strip_prefix("\u{2014} ")
            .and_then(|rest| rest.rsplit_once(' '))
            .and_then(|(_, s)| B64.decode(s).ok())
            .is_some_and(|raw| {
                raw.len() > 4
                    && &raw[..4] == hint
                    && key_verifies(&log.key, text.as_bytes(), &raw[4..])
            })
    });
    if !signed {
        return Err(Fail::Checkpoint("no signature by the log's key".into()));
    }
    Ok(())
}

/// A Rekor v2 entry's time: one of its RFC 3161 timestamps over `signed` (the bundle's signature)
/// verifies (`super::tsa`). A rejection beats something the trust root doesn't know.
pub fn check_timestamps(
    trust: &TrustedRoot,
    timestamps: &[Vec<u8>],
    signed: &[u8],
) -> Result<i64, Fail> {
    if timestamps.is_empty() {
        return Err(Fail::Timestamp("a Rekor v2 entry with no timestamp".into()));
    }
    let mut unknown = None;
    let mut rejected = None;
    for t in timestamps {
        match super::tsa::check_timestamp(trust, t, signed) {
            Ok(at) => return Ok(at),
            Err(f @ (Fail::Unknown(_) | Fail::Unsupported(_))) => unknown = unknown.or(Some(f)),
            Err(f) => rejected = rejected.or(Some(f)),
        }
    }
    Err(rejected
        .or(unknown)
        .expect("one of them, for a timestamp that didn't verify"))
}

/// A Rekor v2 entry's log key was valid at its timestamp's time (a v1 entry's is checked with its
/// signed entry timestamp).
pub fn check_log_window(trust: &TrustedRoot, e: &LogEntry, at: i64) -> Result<(), Fail> {
    let log = trust
        .tlog(&e.log_id)
        .ok_or_else(|| Fail::Unknown("the log isn't in the trust root".into()))?;
    if !log.valid_for.covers(at) {
        return Err(Fail::Unknown(
            "the log key wasn't valid at the timestamp's time".into(),
        ));
    }
    Ok(())
}

/// 4. The log entry is this bundle's: a dsse 0.0.1 entry whose payload hash is the payload's
///    SHA-256, with exactly the envelope's one signature, by exactly the bundle's certificate. A
///    Rekor v2 entry (hashedrekord or dsse 0.0.2) is checked the same way, in its own shape.
pub fn check_log_entry(p: &Parsed) -> Result<(), Fail> {
    let body: Value = serde_json::from_slice(&p.entry.body)
        .map_err(|_| Fail::LogEntry("its body isn't JSON".into()))?;
    match p.entry.kind {
        EntryKind::DsseV1 => {}
        EntryKind::HashedRekordV2 => return check_hashedrekord_v2(p, &body),
        EntryKind::DsseV2 => return check_dsse_v2(p, &body),
    }
    if body["kind"] != "dsse" || body["apiVersion"] != "0.0.1" {
        return Err(Fail::LogEntry("not a dsse 0.0.1 entry".into()));
    }
    let spec = &body["spec"];
    let want: String = Sha256::digest(&p.payload)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if spec["payloadHash"]["algorithm"] != "sha256" || spec["payloadHash"]["value"] != want {
        return Err(Fail::LogEntry(
            "its payload hash isn't the payload's".into(),
        ));
    }
    let sigs = spec["signatures"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let [s] = sigs else {
        return Err(Fail::LogEntry("not exactly one signature".into()));
    };
    if s["signature"]
        .as_str()
        .and_then(|x| B64.decode(x).ok())
        .as_deref()
        != Some(p.sig.as_slice())
    {
        return Err(Fail::LogEntry("its signature isn't the envelope's".into()));
    }
    let pem = s["verifier"]
        .as_str()
        .and_then(|x| B64.decode(x).ok())
        .and_then(|x| String::from_utf8(x).ok())
        .ok_or_else(|| Fail::LogEntry("its verifier isn't a certificate".into()))?;
    if pem_der(&pem, "CERTIFICATE").as_deref() != Some(p.cert_der.as_slice()) {
        return Err(Fail::LogEntry("its certificate isn't the bundle's".into()));
    }
    Ok(())
}

/// The DER inside the first PEM block labelled `label`.
pub fn pem_der(pem: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = pem.find(&begin)? + begin.len();
    let stop = start + pem[start..].find(&end)?;
    let b: String = pem[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    B64.decode(b).ok()
}

/// 5. The chain: the certificate, for code signing, chains to a Fulcio CA of the trust root that
///    was valid at `at` (the log time), and the chain is valid at `at`. Returns the issuer's
///    certificate (DER), for the SCT.
pub fn check_chain(trust: &TrustedRoot, cert_der: &[u8], at: i64) -> Result<Vec<u8>, Fail> {
    let ee_der = rustls::pki_types::CertificateDer::from(cert_der);
    let ee = webpki::EndEntityCert::try_from(&ee_der)
        .map_err(|e| Fail::Chain(format!("the certificate can't be read ({e:?})")))?;
    let time = rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(
        u64::try_from(at).map_err(|_| Fail::Chain("the time is before 1970".into()))?,
    ));
    let algs = &[
        webpki::ring::ECDSA_P256_SHA256,
        webpki::ring::ECDSA_P256_SHA384,
        webpki::ring::ECDSA_P384_SHA256,
        webpki::ring::ECDSA_P384_SHA384,
    ];
    let mut definite = None;
    for ca in trust.cas.iter().filter(|c| c.valid_for.covers(at)) {
        let Some((root, intermediates)) = ca.chain.split_last() else {
            continue;
        };
        let root_der = rustls::pki_types::CertificateDer::from(root.as_slice());
        let Ok(anchor) = webpki::anchor_from_trusted_cert(&root_der) else {
            continue;
        };
        let inter: Vec<_> = intermediates
            .iter()
            .map(|c| rustls::pki_types::CertificateDer::from(c.as_slice()))
            .collect();
        match ee.verify_for_usage(
            algs,
            &[anchor],
            &inter,
            time,
            webpki::KeyUsage::required(EKU_CODE_SIGNING),
            None,
            None,
        ) {
            Ok(path) => {
                let issuer = path
                    .intermediate_certificates()
                    .next()
                    .map(|c| c.der().as_ref().to_vec())
                    .unwrap_or_else(|| root.clone());
                return Ok(issuer);
            }
            // Not issued by this CA: something another trust root may know. Anything else (expired
            // then, a bad signature, the wrong usage) is a rejection.
            Err(webpki::Error::UnknownIssuer) => {}
            Err(e) => definite = Some(format!("{e:?}")),
        }
    }
    match definite {
        Some(why) => Err(Fail::Chain(why)),
        None => Err(Fail::Unknown(
            "no Fulcio CA of the trust root issued it, valid then".into(),
        )),
    }
}

fn cert(der_bytes: &[u8], f: fn(String) -> Fail) -> Result<Certificate, Fail> {
    Certificate::from_der(der_bytes).map_err(|e| f(format!("the certificate can't be read ({e})")))
}

/// 6. The SCT: the certificate's embedded SCT list has one from a CT log of the trust root, valid
///    at the SCT's own time, whose signature covers the precertificate (the certificate without its
///    SCT list) and its issuer's key (RFC 6962, 3.2).
pub fn check_sct(trust: &TrustedRoot, cert_der: &[u8], issuer_der: &[u8]) -> Result<(), Fail> {
    let c = cert(cert_der, Fail::Sct)?;
    let issuer = cert(issuer_der, Fail::Sct)?;
    let exts = c.tbs_certificate.extensions.clone().unwrap_or_default();
    let list = exts
        .iter()
        .find(|e| e.extn_id == OID_SCT_LIST)
        .ok_or_else(|| Fail::Sct("the certificate has none".into()))?;
    // The extension holds an OCTET STRING with the TLS-encoded list.
    let inner = der::asn1::OctetString::from_der(list.extn_value.as_bytes())
        .map_err(|_| Fail::Sct("its list can't be read".into()))?;
    let scts =
        sct_list(inner.as_bytes()).ok_or_else(|| Fail::Sct("its list can't be read".into()))?;
    let mut tbs = c.tbs_certificate.clone();
    tbs.extensions = Some(
        exts.into_iter()
            .filter(|e| e.extn_id != OID_SCT_LIST)
            .collect(),
    );
    let tbs_der = tbs
        .to_der()
        .map_err(|_| Fail::Sct("the precertificate can't be made".into()))?;
    let issuer_spki = issuer
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|_| Fail::Sct("the issuer's key can't be read".into()))?;
    let issuer_key_hash = Sha256::digest(&issuer_spki);
    let mut tried = false;
    for s in scts {
        let Some(log) = trust.ctlog(&s.log_id) else {
            continue;
        };
        let secs = i64::try_from(s.timestamp / 1000).unwrap_or(i64::MAX);
        if !log.valid_for.covers(secs) || s.version != 0 {
            continue;
        }
        let len = tbs_der.len();
        if len >= 1 << 24 {
            return Err(Fail::Sct("the precertificate is too large".into()));
        }
        let mut msg = vec![0u8, 0u8];
        msg.extend_from_slice(&s.timestamp.to_be_bytes());
        msg.extend_from_slice(&[0, 1]);
        msg.extend_from_slice(&issuer_key_hash);
        msg.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
        msg.extend_from_slice(&tbs_der);
        msg.extend_from_slice(&(s.extensions.len() as u16).to_be_bytes());
        msg.extend_from_slice(&s.extensions);
        if key_verifies(&log.key, &msg, &s.signature) {
            return Ok(());
        }
        tried = true;
    }
    // An SCT from a log it knows, at a time it covers, that doesn't verify: rejected. None from such
    // a log: something this trust root doesn't know.
    if tried {
        Err(Fail::Sct("its SCT doesn't verify".into()))
    } else {
        Err(Fail::Unknown(
            "no SCT from a CT log of the trust root, in its window".into(),
        ))
    }
}

struct Sct {
    version: u8,
    log_id: Vec<u8>,
    timestamp: u64,
    extensions: Vec<u8>,
    signature: Vec<u8>,
}

fn sct_list(b: &[u8]) -> Option<Vec<Sct>> {
    let take = |b: &mut &[u8], n: usize| -> Option<Vec<u8>> {
        if b.len() < n {
            return None;
        }
        let (h, t) = b.split_at(n);
        *b = t;
        Some(h.to_vec())
    };
    let u16_at = |v: &[u8]| usize::from(u16::from_be_bytes([v[0], v[1]]));
    let mut b = b;
    let total = u16_at(&take(&mut b, 2)?);
    if total != b.len() {
        return None;
    }
    let mut out = Vec::new();
    while !b.is_empty() {
        let n = u16_at(&take(&mut b, 2)?);
        let mut s: &[u8] = &take(&mut b, n)?;
        let version = take(&mut s, 1)?[0];
        let log_id = take(&mut s, 32)?;
        let timestamp = u64::from_be_bytes(take(&mut s, 8)?.try_into().ok()?);
        let en = u16_at(&take(&mut s, 2)?);
        let extensions = take(&mut s, en)?;
        let _algs = take(&mut s, 2)?;
        let sn = u16_at(&take(&mut s, 2)?);
        let signature = take(&mut s, sn)?;
        if !s.is_empty() {
            return None;
        }
        out.push(Sct {
            version,
            log_id,
            timestamp,
            extensions,
            signature,
        });
    }
    Some(out)
}

/// A Fulcio extension's value: a DER UTF8String.
fn fulcio_ext(c: &Certificate, oid: der::oid::ObjectIdentifier) -> Option<String> {
    let e = c
        .tbs_certificate
        .extensions
        .as_ref()?
        .iter()
        .find(|e| e.extn_id == oid)?;
    der::asn1::Utf8StringRef::from_der(e.extn_value.as_bytes())
        .ok()
        .map(|s| s.as_str().to_string())
}

/// 7. The identity: issued to GitHub Actions ([`ISSUER`]) for a run in [`REPOSITORY`], of its
///    release workflow at the tag `v<version>`, and its URI SAN is that workflow at that tag.
pub fn check_identity(cert_der: &[u8], version: &str) -> Result<(), Fail> {
    let c = cert(cert_der, Fail::Identity)?;
    let tag = format!("refs/tags/v{version}");
    let signer = format!("{REPOSITORY}/{WORKFLOW}@{tag}");
    let want = [
        (OID_ISSUER_V2, ISSUER.to_string(), "the issuer"),
        (
            OID_SOURCE_REPOSITORY_URI,
            REPOSITORY.to_string(),
            "the repository",
        ),
        (OID_BUILD_SIGNER_URI, signer.clone(), "the workflow"),
        (OID_SOURCE_REPOSITORY_REF, tag, "the ref"),
    ];
    for (oid, value, what) in want {
        if fulcio_ext(&c, oid).as_deref() != Some(value.as_str()) {
            return Err(Fail::Identity(format!("{what} isn't {value}")));
        }
    }
    let san = c
        .tbs_certificate
        .extensions
        .as_ref()
        .and_then(|x| x.iter().find(|e| e.extn_id == OID_SAN))
        .and_then(|e| SubjectAltName::from_der(e.extn_value.as_bytes()).ok())
        .ok_or_else(|| Fail::Identity("no subject alternative name".into()))?;
    let uris: Vec<&str> = san
        .0
        .iter()
        .filter_map(|n| match n {
            GeneralName::UniformResourceIdentifier(u) => Some(u.as_str()),
            _ => None,
        })
        .collect();
    if uris != [signer.as_str()] {
        return Err(Fail::Identity(
            "its URI isn't the release workflow at that tag".into(),
        ));
    }
    Ok(())
}

/// The DSSE pre-authentication encoding (DSSE v1).
/// The v2 verifier's certificate is the bundle's.
fn v2_verifier_is(v: &Value, cert_der: &[u8]) -> Result<(), Fail> {
    if v["x509Certificate"]["rawBytes"]
        .as_str()
        .and_then(|x| B64.decode(x).ok())
        .as_deref()
        != Some(cert_der)
    {
        return Err(Fail::LogEntry("its certificate isn't the bundle's".into()));
    }
    Ok(())
}

fn b64_is(v: &Value, want: &[u8]) -> bool {
    v.as_str().and_then(|x| B64.decode(x).ok()).as_deref() == Some(want)
}

/// Rekor v2's hashedrekord 0.0.2 over a DSSE envelope (rekor-v2 spec, "hashedrekord over DSSE"):
/// the digest is of the envelope's PAE, the signature the envelope's, the verifier the bundle's
/// certificate.
fn check_hashedrekord_v2(p: &Parsed, body: &Value) -> Result<(), Fail> {
    if body["kind"] != "hashedrekord" || body["apiVersion"] != "0.0.2" {
        return Err(Fail::LogEntry("not a hashedrekord 0.0.2 entry".into()));
    }
    let spec = &body["spec"]["hashedRekordV002"];
    let pae = pae(&p.payload_type, &p.payload);
    let digest = match spec["data"]["algorithm"].as_str() {
        Some("SHA2_256") => Sha256::digest(&pae).to_vec(),
        Some("SHA2_384") => sha2::Sha384::digest(&pae).to_vec(),
        Some("SHA2_512") => sha2::Sha512::digest(&pae).to_vec(),
        // One this version doesn't implement: can't check, not rejected (#294 review, C1).
        _ => {
            return Err(Fail::Unsupported(
                "a log entry digested with a hash this version doesn't implement".into(),
            ));
        }
    };
    if !b64_is(&spec["data"]["digest"], &digest) {
        return Err(Fail::LogEntry("its digest isn't the envelope's".into()));
    }
    if !b64_is(&spec["signature"]["content"], &p.sig) {
        return Err(Fail::LogEntry("its signature isn't the envelope's".into()));
    }
    v2_verifier_is(&spec["signature"]["verifier"], &p.cert_der)
}

/// Rekor v2's dsse 0.0.2: the payload's hash, and exactly the envelope's one signature by the
/// bundle's certificate.
fn check_dsse_v2(p: &Parsed, body: &Value) -> Result<(), Fail> {
    if body["kind"] != "dsse" || body["apiVersion"] != "0.0.2" {
        return Err(Fail::LogEntry("not a dsse 0.0.2 entry".into()));
    }
    let spec = &body["spec"]["dsseV002"];
    let digest = Sha256::digest(&p.payload);
    if spec["payloadHash"]["algorithm"] != "SHA2_256"
        || !b64_is(&spec["payloadHash"]["digest"], &digest)
    {
        return Err(Fail::LogEntry(
            "its payload hash isn't the payload's".into(),
        ));
    }
    let sigs = spec["signatures"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let [s] = sigs else {
        return Err(Fail::LogEntry("not exactly one signature".into()));
    };
    if !b64_is(&s["content"], &p.sig) {
        return Err(Fail::LogEntry("its signature isn't the envelope's".into()));
    }
    v2_verifier_is(&s["verifier"], &p.cert_der)
}

pub fn pae(payload_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "DSSEv1 {} {payload_type} {} ",
        payload_type.len(),
        payload.len()
    )
    .into_bytes();
    out.extend_from_slice(payload);
    out
}

/// 8. The DSSE signature: the certificate's key (ECDSA P-256 or P-384) signed the envelope's PAE;
///    the payload is an in-toto v1 statement of SLSA provenance v1, one of whose subjects has
///    `digest` as its SHA-256.
pub fn check_dsse(p: &Parsed, digest: &[u8; 32]) -> Result<(), Fail> {
    if p.payload_type != DSSE_TYPE {
        return Err(Fail::Dsse("the payload isn't an in-toto statement".into()));
    }
    let c = cert(&p.cert_der, Fail::Dsse)?;
    let spki = &c.tbs_certificate.subject_public_key_info;
    let curve = spki
        .algorithm
        .parameters
        .as_ref()
        .and_then(|a| a.decode_as::<der::oid::ObjectIdentifier>().ok());
    let raw = spki.subject_public_key.raw_bytes().to_vec();
    let key = match (spki.algorithm.oid == OID_EC_PUBLIC_KEY, curve) {
        (true, Some(c)) if c == OID_P256 => Key::P256(raw),
        (true, Some(c)) if c == OID_P384 => Key::P384(raw),
        _ => {
            return Err(Fail::Dsse(
                "the certificate's key isn't ECDSA P-256 or P-384".into(),
            ));
        }
    };
    if !key_verifies(&key, &pae(&p.payload_type, &p.payload), &p.sig) {
        return Err(Fail::Dsse("it doesn't verify".into()));
    }
    let st: Value = serde_json::from_slice(&p.payload)
        .map_err(|_| Fail::Dsse("the statement isn't JSON".into()))?;
    if st["_type"] != STATEMENT_V1 || st["predicateType"] != SLSA_V1 {
        return Err(Fail::Dsse(
            "not an in-toto v1 statement of SLSA provenance v1".into(),
        ));
    }
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let covered = st["subject"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|s| s["digest"]["sha256"] == hex.as_str());
    if !covered {
        return Err(Fail::Dsse("no subject has the asset's digest".into()));
    }
    Ok(())
}

/// Every check, in order, for the asset with SHA-256 `digest` of release `version`: Ok only when
/// all hold. Returns the authenticated log time.
pub fn verify(
    trust: &TrustedRoot,
    bundle: &[u8],
    digest: &[u8; 32],
    version: &str,
) -> Result<i64, Fail> {
    let p = parse(bundle)?;
    let at = match p.entry.kind {
        EntryKind::DsseV1 => check_set(trust, &p.entry)?,
        EntryKind::HashedRekordV2 | EntryKind::DsseV2 => {
            check_timestamps(trust, &p.timestamps, &p.sig)?
        }
    };
    check_inclusion(&p.entry)?;
    check_checkpoint(trust, &p.entry)?;
    if p.entry.kind != EntryKind::DsseV1 {
        check_log_window(trust, &p.entry, at)?;
    }
    check_log_entry(&p)?;
    let issuer = check_chain(trust, &p.cert_der, at)?;
    check_sct(trust, &p.cert_der, &issuer)?;
    check_identity(&p.cert_der, version)?;
    check_dsse(&p, digest)?;
    Ok(at)
}
