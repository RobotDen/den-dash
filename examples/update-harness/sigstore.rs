//! A test Sigstore for the updater's CI harness (ADR 0009, "Testing it in CI"): its own Fulcio CA,
//! transparency log and CT log, a `trusted_root.json` naming them, and Sigstore bundles for a
//! release's assets, shaped exactly as GitHub's attestations API gives them. Den Dash's own
//! verifier checks these like any other bundle: only the trust root is a test one.

use super::keys::{Key, hex, pem};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use der::{Decode, Encode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// GitHub Actions' OIDC issuer, the repository and workflow releases come from: the identity the
/// verifier requires. The test keys sign as it; only the test trust root trusts them.
pub const ISSUER: &str = "https://token.actions.githubusercontent.com";
pub const REPOSITORY: &str = "https://github.com/RobotDen/den-dash";
pub const WORKFLOW: &str = ".github/workflows/release.yml";
/// Another identity, for the release that must be refused.
pub const WRONG_REPOSITORY: &str = "https://github.com/impostor/den-dash";

/// The test log's host, which its checkpoints name as their origin.
pub const LOG_HOST: &str = "rekor.sigstore-test.example";
const CT_HOST: &str = "ctfe.sigstore-test.example";
const FULCIO_URL: &str = "https://fulcio.sigstore-test.example";

/// Fulcio's certificate extensions (v2, DER UTF8Strings) and the embedded SCT list.
const OID_ISSUER_V2: &[u64] = &[1, 3, 6, 1, 4, 1, 57264, 1, 8];
const OID_BUILD_SIGNER_URI: &[u64] = &[1, 3, 6, 1, 4, 1, 57264, 1, 9];
const OID_SOURCE_REPOSITORY_URI: &[u64] = &[1, 3, 6, 1, 4, 1, 57264, 1, 12];
const OID_SOURCE_REPOSITORY_REF: &[u64] = &[1, 3, 6, 1, 4, 1, 57264, 1, 14];
const OID_SCT_LIST: der::oid::ObjectIdentifier =
    der::oid::ObjectIdentifier::new_unwrap("1.3.6.1.4.1.11129.2.4.2");

/// Whom a bundle is signed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    /// The repository's release workflow, at the version's tag.
    Release,
    /// Another repository: a release that must be refused.
    Wrong,
}

/// One thing made wrong in a bundle, for the negative controls: each must fail exactly one of the
/// verifier's checks, and no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // the variants other than Nothing are for tests/update_harness.rs
pub enum Broken {
    /// Nothing: a good bundle.
    Nothing,
    /// The embedded SCT signed by a key that isn't the test CT log's (fails `check_sct`).
    SctKey,
    /// The leaf signed by a key that isn't the test CA's (fails `check_chain`).
    NotCa,
    /// The Signed Entry Timestamp signed by a key that isn't the test log's (fails `check_set`).
    SetKey,
    /// The inclusion proof's hashes in reverse order (fails `check_inclusion`).
    Proof,
}

/// The test Sigstore: its keys, and the times its windows start.
pub struct Sigstore {
    ca: Key,
    ca_cert: Vec<u8>,
    /// The CA as rcgen signs with it.
    ca_rcgen: (rcgen::Certificate, rcgen::KeyPair),
    log: Key,
    ct: Key,
    /// When the CA's and logs' windows start (unix seconds).
    since: i64,
}

fn rfc3339(t: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(t)
        .expect("a time in range")
        .format(&time::format_description::well_known::Rfc3339)
        .expect("RFC 3339 formats")
}

fn offset(t: i64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp(t).expect("a time in range")
}

/// A DER UTF8String.
fn utf8(s: &str) -> Vec<u8> {
    der::asn1::Utf8StringRef::new(s)
        .expect("a UTF-8 string")
        .to_der()
        .expect("it encodes")
}

impl Sigstore {
    /// New keys, with windows from `since`.
    pub fn new(since: i64) -> Self {
        let ca = Key::new();
        let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
        p.distinguished_name = rcgen::DistinguishedName::new();
        p.distinguished_name
            .push(rcgen::DnType::OrganizationName, "sigstore-test.example");
        p.distinguished_name
            .push(rcgen::DnType::CommonName, "test fulcio");
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        p.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        p.not_before = offset(since);
        p.not_after = offset(since + 10 * 365 * 86_400);
        let ca_key = ca.rcgen();
        let ca_rc = p.self_signed(&ca_key).expect("the CA certificate");
        let ca_cert = ca_rc.der().to_vec();
        Self {
            ca,
            ca_cert,
            ca_rcgen: (ca_rc, ca_key),
            log: Key::new(),
            ct: Key::new(),
            since,
        }
    }

    /// The `trusted_root.json` that trusts this Sigstore, in Sigstore's own format.
    pub fn trusted_root(&self) -> Value {
        let window = json!({ "start": rfc3339(self.since) });
        let log = |k: &Key, host: &str| {
            json!({
                "baseUrl": format!("https://{host}"),
                "hashAlgorithm": "SHA2_256",
                "publicKey": {
                    "rawBytes": B64.encode(k.spki_der()),
                    "keyDetails": "PKIX_ECDSA_P256_SHA_256",
                    "validFor": window,
                },
                "logId": { "keyId": B64.encode(k.log_id()) },
            })
        };
        json!({
            "mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1",
            "tlogs": [log(&self.log, LOG_HOST)],
            "certificateAuthorities": [{
                "subject": { "organization": "sigstore-test.example", "commonName": "test fulcio" },
                "uri": FULCIO_URL,
                "certChain": { "certificates": [{ "rawBytes": B64.encode(&self.ca_cert) }] },
                "validFor": window,
            }],
            "ctlogs": [log(&self.ct, CT_HOST)],
            "timestampAuthorities": [],
        })
    }

    /// A Fulcio-style signing certificate for `key`, as `who` at `tag`, valid 10 minutes from `at`,
    /// with an SCT from the test CT log embedded.
    fn leaf(&self, key: &Key, who: Identity, tag: &str, at: i64, broken: Broken) -> Vec<u8> {
        let repo = match who {
            Identity::Release => REPOSITORY,
            Identity::Wrong => WRONG_REPOSITORY,
        };
        let signer = format!("{repo}/{WORKFLOW}@{tag}");
        let mut p = rcgen::CertificateParams::new(Vec::<String>::new()).expect("params");
        p.distinguished_name = rcgen::DistinguishedName::new();
        p.subject_alt_names = vec![rcgen::SanType::URI(
            rcgen::Ia5String::try_from(signer.clone()).expect("an ASCII URI"),
        )];
        p.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::CodeSigning];
        p.not_before = offset(at - 30);
        p.not_after = offset(at + 600);
        p.custom_extensions = vec![
            rcgen::CustomExtension::from_oid_content(OID_ISSUER_V2, utf8(ISSUER)),
            rcgen::CustomExtension::from_oid_content(OID_BUILD_SIGNER_URI, utf8(&signer)),
            rcgen::CustomExtension::from_oid_content(OID_SOURCE_REPOSITORY_URI, utf8(repo)),
            rcgen::CustomExtension::from_oid_content(OID_SOURCE_REPOSITORY_REF, utf8(tag)),
        ];
        let (issuer, issuer_key) = &self.ca_rcgen;
        let pre = p
            .signed_by(&key.rcgen(), issuer, issuer_key)
            .expect("the leaf")
            .der()
            .to_vec();
        self.with_sct(&pre, at, broken)
    }

    /// The test CA's certificate (DER): the issuer a leaf's SCT is made over.
    #[allow(dead_code)] // for tests/update_harness.rs
    pub fn ca_der(&self) -> &[u8] {
        &self.ca_cert
    }

    /// `pre` with an SCT over it (the precertificate, RFC 6962 3.2) as its last extension, signed
    /// again by the CA.
    fn with_sct(&self, pre: &[u8], at: i64, broken: Broken) -> Vec<u8> {
        let c = x509_cert::Certificate::from_der(pre).expect("the leaf reads back");
        let mut tbs = c.tbs_certificate.clone();
        let tbs_der = tbs.to_der().expect("the TBS encodes");
        let issuer = x509_cert::Certificate::from_der(&self.ca_cert).expect("the CA reads back");
        let issuer_spki = issuer
            .tbs_certificate
            .subject_public_key_info
            .to_der()
            .expect("its key encodes");
        let ms = u64::try_from(at).expect("after 1970") * 1000;
        let mut msg = vec![0u8, 0u8];
        msg.extend_from_slice(&ms.to_be_bytes());
        msg.extend_from_slice(&[0, 1]);
        msg.extend_from_slice(&Sha256::digest(&issuer_spki));
        let len = tbs_der.len();
        msg.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
        msg.extend_from_slice(&tbs_der);
        msg.extend_from_slice(&[0, 0]);
        let sig = if broken == Broken::SctKey {
            Key::new().sign(&msg)
        } else {
            self.ct.sign(&msg)
        };
        let mut sct = vec![0u8];
        sct.extend_from_slice(&self.ct.log_id());
        sct.extend_from_slice(&ms.to_be_bytes());
        sct.extend_from_slice(&[0, 0]); // no extensions
        sct.extend_from_slice(&[4, 3]); // SHA-256, ECDSA
        sct.extend_from_slice(&(sig.len() as u16).to_be_bytes());
        sct.extend_from_slice(&sig);
        let mut list = ((sct.len() + 2) as u16).to_be_bytes().to_vec();
        list.extend_from_slice(&(sct.len() as u16).to_be_bytes());
        list.extend_from_slice(&sct);
        let inner = der::asn1::OctetString::new(list)
            .expect("an octet string")
            .to_der()
            .expect("it encodes");
        let mut exts = tbs.extensions.take().unwrap_or_default();
        exts.push(x509_cert::ext::Extension {
            extn_id: OID_SCT_LIST,
            critical: false,
            extn_value: der::asn1::OctetString::new(inner).expect("an octet string"),
        });
        tbs.extensions = Some(exts);
        let signed = tbs.to_der().expect("the TBS encodes");
        let sig = if broken == Broken::NotCa {
            Key::new().sign(&signed)
        } else {
            self.ca.sign(&signed)
        };
        let cert = x509_cert::Certificate {
            tbs_certificate: tbs,
            signature_algorithm: c.signature_algorithm.clone(),
            signature: der::asn1::BitString::from_bytes(&sig).expect("a bit string"),
        };
        cert.to_der().expect("the certificate encodes")
    }

    /// A Sigstore bundle (v0.3, one DSSE envelope, one log entry) attesting `subjects` (file name
    /// and SHA-256) as built by `who` for `version`, logged at `at`.
    pub fn bundle(
        &self,
        subjects: &[(String, [u8; 32])],
        version: &str,
        who: Identity,
        at: i64,
    ) -> Value {
        self.bundle_broken(subjects, version, who, at, Broken::Nothing)
    }

    /// The same, with one thing made wrong (see [`Broken`]).
    pub fn bundle_broken(
        &self,
        subjects: &[(String, [u8; 32])],
        version: &str,
        who: Identity,
        at: i64,
        broken: Broken,
    ) -> Value {
        let key = Key::new();
        let tag = format!("refs/tags/v{version}");
        let cert = self.leaf(&key, who, &tag, at, broken);
        let statement = json!({
            "_type": "https://in-toto.io/Statement/v1",
            "subject": subjects.iter().map(|(n, d)| json!({ "name": n, "digest": { "sha256": hex(d) } })).collect::<Vec<_>>(),
            "predicateType": "https://slsa.dev/provenance/v1",
            "predicate": {
                "buildDefinition": {
                    "buildType": "https://actions.github.io/buildtypes/workflow/v1",
                    "externalParameters": { "workflow": { "ref": tag, "repository": REPOSITORY, "path": WORKFLOW } },
                },
                "runDetails": { "builder": { "id": format!("{REPOSITORY}/{WORKFLOW}@{tag}") } },
            },
        });
        let payload = serde_json::to_vec(&statement).expect("JSON encodes");
        let payload_type = "application/vnd.in-toto+json";
        let mut pae = format!(
            "DSSEv1 {} {payload_type} {} ",
            payload_type.len(),
            payload.len()
        )
        .into_bytes();
        pae.extend_from_slice(&payload);
        let sig = key.sign(&pae);
        let body = json!({
            "apiVersion": "0.0.1",
            "kind": "dsse",
            "spec": {
                "envelopeHash": { "algorithm": "sha256", "value": hex(&Sha256::digest(&payload)) },
                "payloadHash": { "algorithm": "sha256", "value": hex(&Sha256::digest(&payload)) },
                "signatures": [{
                    "signature": B64.encode(&sig),
                    "verifier": B64.encode(pem("CERTIFICATE", &cert)),
                }],
            },
        });
        let body_bytes = serde_json::to_vec(&body).expect("JSON encodes");
        let body_b64 = B64.encode(&body_bytes);
        // The entry in a small tree of other entries.
        let (index, size) = (5u64, 7u64);
        let mut leaves: Vec<Vec<u8>> = (0..size)
            .map(|i| format!("another entry {i}").into_bytes())
            .collect();
        leaves[index as usize] = body_bytes;
        let hashes: Vec<[u8; 32]> = leaves.iter().map(|l| leaf_hash(l)).collect();
        let root = mth(&hashes);
        let mut proof = path(index as usize, &hashes);
        if broken == Broken::Proof {
            proof.reverse();
        }
        let log_index = 1_000_000 + index;
        let log_id = self.log.log_id();
        let set_msg = format!(
            "{{\"body\":{},\"integratedTime\":{at},\"logID\":\"{}\",\"logIndex\":{log_index}}}",
            serde_json::to_string(&body_b64).expect("a string encodes"),
            hex(&log_id)
        );
        let set = if broken == Broken::SetKey {
            Key::new().sign(set_msg.as_bytes())
        } else {
            self.log.sign(set_msg.as_bytes())
        };
        let note = format!(
            "{LOG_HOST} - 1193050959916656506\n{size}\n{}\n",
            B64.encode(root)
        );
        let mut note_sig = log_id[..4].to_vec();
        note_sig.extend_from_slice(&self.log.sign(note.as_bytes()));
        let checkpoint = format!("{note}\n\u{2014} {LOG_HOST} {}\n", B64.encode(note_sig));
        json!({
            "mediaType": "application/vnd.dev.sigstore.bundle.v0.3+json",
            "verificationMaterial": {
                "certificate": { "rawBytes": B64.encode(&cert) },
                "tlogEntries": [{
                    "logIndex": log_index.to_string(),
                    "logId": { "keyId": B64.encode(&log_id) },
                    "kindVersion": { "kind": "dsse", "version": "0.0.1" },
                    "integratedTime": at.to_string(),
                    "inclusionPromise": { "signedEntryTimestamp": B64.encode(&set) },
                    "inclusionProof": {
                        "logIndex": index.to_string(),
                        "rootHash": B64.encode(root),
                        "treeSize": size.to_string(),
                        "hashes": proof.iter().map(|h| B64.encode(h)).collect::<Vec<_>>(),
                        "checkpoint": { "envelope": checkpoint },
                    },
                    "canonicalizedBody": body_b64,
                }],
            },
            "dsseEnvelope": {
                "payload": B64.encode(&payload),
                "payloadType": payload_type,
                "signatures": [{ "sig": B64.encode(&sig), "keyid": "" }],
            },
        })
    }
}

/// GitHub's attestations API answer for a digest: its bundles, as
/// `GET /repos/<owner>/<repo>/attestations/sha256:<digest>` gives them.
pub fn attestations_answer(bundles: &[Value]) -> Value {
    json!({
        "attestations": bundles.iter().map(|b| json!({ "bundle": b, "repository_id": 1 })).collect::<Vec<_>>(),
    })
}

fn leaf_hash(l: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([0u8]);
    h.update(l);
    h.finalize().into()
}

fn node(l: &[u8; 32], r: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([1u8]);
    h.update(l);
    h.update(r);
    h.finalize().into()
}

/// The largest power of two below `n` (n > 1).
fn split(n: usize) -> usize {
    let mut k = 1;
    while k * 2 < n {
        k *= 2;
    }
    k
}

/// RFC 6962's Merkle Tree Hash of leaf hashes.
fn mth(d: &[[u8; 32]]) -> [u8; 32] {
    match d.len() {
        1 => d[0],
        n => {
            let k = split(n);
            node(&mth(&d[..k]), &mth(&d[k..]))
        }
    }
}

/// RFC 6962's audit path for leaf `m`, from the bottom up.
fn path(m: usize, d: &[[u8; 32]]) -> Vec<[u8; 32]> {
    let n = d.len();
    if n == 1 {
        return Vec::new();
    }
    let k = split(n);
    if m < k {
        let mut p = path(m, &d[..k]);
        p.push(mth(&d[k..]));
        p
    } else {
        let mut p = path(m - k, &d[k..]);
        p.push(mth(&d[..k]));
        p
    }
}
