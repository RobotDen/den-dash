//! RFC 3161 timestamps (ADR 0009, Rekor v2 entries): a Rekor v2 log entry carries no signed entry
//! timestamp, so the time every other check is made at comes from a timestamp authority of the trust
//! root, over the bundle's signature. [`check_timestamp`] checks one:
//! - it is a CMS SignedData over a TSTInfo (RFC 3161), version 1;
//! - its message imprint is the hash of the signature it vouches for;
//! - exactly one signer, whose signed attributes name the TSTInfo content type, carry its digest and
//!   bind the signing certificate (ESS signingCertificateV2);
//! - that certificate chains to a timestamp authority of the trust root whose window covers the time,
//!   valid then and for time stamping, and its key signed the signed attributes.
//!
//! As in [`super::verify`], something the trust root doesn't know (no authority valid then, a
//! certificate none of them issued) is [`Fail::Unknown`]: "can't check", never "rejected".

use super::trust::{Key, TrustedRoot};
use super::verify::Fail;
use cms::cert::CertificateChoices;
use cms::content_info::ContentInfo;
use cms::signed_data::SignedData;
use der::asn1::{ObjectIdentifier, OctetString};
use der::{Decode, Encode};
use ring::signature::{self, UnparsedPublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};

const OID_SIGNED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
const OID_TST_INFO: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.1.4");
const OID_CONTENT_TYPE: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.3");
const OID_MESSAGE_DIGEST: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
const OID_SIGNING_CERT_V1: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.12");
const OID_SIGNING_CERT_V2: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");
const OID_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const OID_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.2");
const OID_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.3");
const OID_ECDSA_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const OID_ECDSA_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");
/// id-kp-timeStamping, as DER content bytes.
const EKU_TIME_STAMPING: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x08];
/// The largest timestamp read.
pub const MAX_TIMESTAMP: usize = 16 * 1024;

/// ESS SigningCertificateV2 (RFC 5035): the certificates the signer vouches for, by hash.
#[derive(der::Sequence)]
struct SigningCertificateV2 {
    certs: Vec<EssCertIdV2>,
    policies: Option<der::Any>,
}

/// Its hash algorithm is DEFAULT sha256, so left out when it is (DER): read as OPTIONAL.
#[derive(der::Sequence)]
struct EssCertIdV2 {
    hash_algorithm: Option<spki::AlgorithmIdentifierOwned>,
    cert_hash: OctetString,
    issuer_serial: Option<der::Any>,
}

fn hash(alg: &ObjectIdentifier, data: &[u8]) -> Option<Vec<u8>> {
    match *alg {
        OID_SHA256 => Some(Sha256::digest(data).to_vec()),
        OID_SHA384 => Some(Sha384::digest(data).to_vec()),
        OID_SHA512 => Some(Sha512::digest(data).to_vec()),
        _ => None,
    }
}

fn bad(w: &str) -> Fail {
    Fail::Timestamp(w.into())
}

/// Something this build can't judge (an algorithm, key, version or encoding it doesn't implement,
/// or DER it won't decode, such as signed attributes out of order): "can't check", never a rejection
/// (#294 review, C1 and n1; #292's rule).
fn cant(w: &str) -> Fail {
    Fail::Unsupported(format!("a timestamp {w}"))
}

/// The time a timestamp over `signed` vouches for (unix seconds), checked as the module says.
pub fn check_timestamp(trust: &TrustedRoot, ts: &[u8], signed: &[u8]) -> Result<i64, Fail> {
    if ts.len() > MAX_TIMESTAMP {
        return Err(bad("too large"));
    }
    // Sigstore bundles carry the whole TimeStampResp: granted (0) or granted with changes (1), then the
    // token, a CMS ContentInfo.
    let resp =
        x509_tsp::TimeStampResp::from_der(ts).map_err(|_| cant("this version can't read"))?;
    if !matches!(
        resp.status.status,
        cmpv2::status::PkiStatus::Accepted | cmpv2::status::PkiStatus::GrantedWithMods
    ) {
        return Err(bad("the timestamp wasn't granted"));
    }
    let ci: ContentInfo = resp
        .time_stamp_token
        .ok_or_else(|| bad("the response has no token"))?;
    if ci.content_type != OID_SIGNED_DATA {
        return Err(bad("not signed data"));
    }
    let sd: SignedData = ci
        .content
        .decode_as()
        .map_err(|_| cant("whose signed data this version can't read"))?;
    if sd.encap_content_info.econtent_type != OID_TST_INFO {
        return Err(bad("it doesn't hold a TSTInfo"));
    }
    let tst_der = sd
        .encap_content_info
        .econtent
        .as_ref()
        .ok_or_else(|| bad("it has no TSTInfo"))?
        .decode_as::<OctetString>()
        .map_err(|_| cant("whose TSTInfo this version can't read"))?;
    let tst_bytes = tst_der.as_bytes();
    let tst = x509_tsp::TstInfo::from_der(tst_bytes)
        .map_err(|_| cant("whose TSTInfo this version can't read"))?;
    if tst.version != x509_tsp::TspVersion::V1 {
        return Err(cant("of a TSTInfo version this version doesn't read"));
    }
    let imprint = hash(&tst.message_imprint.hash_algorithm.oid, signed)
        .ok_or_else(|| cant("imprinted with a hash this version doesn't implement"))?;
    if tst.message_imprint.hashed_message.as_bytes() != imprint.as_slice() {
        return Err(bad("it isn't over the bundle's signature"));
    }
    let at = i64::try_from(tst.gen_time.to_unix_duration().as_secs())
        .map_err(|_| bad("its time is out of range"))?;

    let [si] = sd.signer_infos.0.as_slice() else {
        return Err(bad("not exactly one signer"));
    };
    let attrs = si
        .signed_attrs
        .as_ref()
        .ok_or_else(|| bad("its signer has no signed attributes"))?;
    let attr = |oid: ObjectIdentifier| -> Result<&der::Any, Fail> {
        let a = attrs.iter().filter(|a| a.oid == oid).collect::<Vec<_>>();
        match a.as_slice() {
            [one] => match one.values.as_slice() {
                [v] => Ok(v),
                _ => Err(bad("a signed attribute without exactly one value")),
            },
            _ => Err(bad("a signed attribute missing, or given twice")),
        }
    };
    let ct: ObjectIdentifier = attr(OID_CONTENT_TYPE)?
        .decode_as()
        .map_err(|_| cant("whose content type this version can't read"))?;
    if ct != OID_TST_INFO {
        return Err(bad("its signer signed another content type"));
    }
    let md: OctetString = attr(OID_MESSAGE_DIGEST)?
        .decode_as()
        .map_err(|_| cant("whose message digest this version can't read"))?;
    let want = hash(&si.digest_alg.oid, tst_bytes)
        .ok_or_else(|| cant("digested with a hash this version doesn't implement"))?;
    if md.as_bytes() != want.as_slice() {
        return Err(bad("its signer didn't sign this TSTInfo"));
    }
    // ESS v1 (RFC 2634) binds the certificate by SHA-1, which this version doesn't implement.
    if !attrs.iter().any(|a| a.oid == OID_SIGNING_CERT_V2)
        && attrs.iter().any(|a| a.oid == OID_SIGNING_CERT_V1)
    {
        return Err(cant(
            "binding its certificate the old way (ESS v1, by SHA-1)",
        ));
    }
    let ess: SigningCertificateV2 = attr(OID_SIGNING_CERT_V2)?
        .decode_as()
        .map_err(|_| cant("whose signing certificate this version can't read"))?;
    let ess_cert = ess
        .certs
        .first()
        .ok_or_else(|| bad("its signing certificate names none"))?;
    let signed_attrs = attrs
        .to_der()
        .map_err(|_| cant("whose signed attributes this version can't encode"))?;

    // The certificate the signer names: one it carries, or a trust root authority's own.
    let embedded: Vec<Vec<u8>> = sd
        .certificates
        .iter()
        .flat_map(|s| s.0.iter())
        .filter_map(|c| match c {
            CertificateChoices::Certificate(c) => c.to_der().ok(),
            _ => None,
        })
        .collect();
    let ess_alg = ess_cert
        .hash_algorithm
        .as_ref()
        .map_or(OID_SHA256, |a| a.oid);
    if hash(&ess_alg, b"").is_none() {
        return Err(cant(
            "binding its certificate by a hash this version doesn't implement",
        ));
    }
    let names = |der: &[u8]| hash(&ess_alg, der).as_deref() == Some(ess_cert.cert_hash.as_bytes());
    let mut definite = None;
    let mut cant_tell = false;
    let mut any_tsa = false;
    for tsa in trust.tsas.iter().filter(|t| t.valid_for.covers(at)) {
        any_tsa = true;
        let candidates = embedded
            .iter()
            .chain(tsa.chain.first())
            .filter(|c| names(c));
        for cert in candidates {
            match chains_to(cert, &tsa.chain, at) {
                Ok(()) => {}
                Err(Chained::Unknown) => continue,
                Err(Chained::No(why)) => {
                    definite = Some(why);
                    continue;
                }
            }
            match signed_by(
                cert,
                &si.signature_algorithm.oid,
                &signed_attrs,
                si.signature.as_bytes(),
            ) {
                Signed::Yes => return Ok(at),
                Signed::No => definite = Some("its signature doesn't verify".into()),
                Signed::CantTell => cant_tell = true,
            }
        }
    }
    match definite {
        Some(why) => Err(Fail::Timestamp(why)),
        None if cant_tell => Err(cant(
            "signed with a key or algorithm this version doesn't implement",
        )),
        None if !any_tsa => Err(Fail::Unknown(
            "no timestamp authority of the trust root was valid then".into(),
        )),
        None => Err(Fail::Unknown(
            "its signing certificate isn't one of a timestamp authority of the trust root".into(),
        )),
    }
}

enum Chained {
    /// Not issued by this authority.
    Unknown,
    /// Issued by it, but not usable then (expired, not for time stamping, a bad signature).
    No(String),
}

/// `cert` chains to `chain`'s root, through its intermediates, at `at`, for time stamping. A
/// one-certificate chain is its signing certificate: then `cert` must be it, valid at `at`.
fn chains_to(cert: &[u8], chain: &[Vec<u8>], at: i64) -> Result<(), Chained> {
    let (Some(root), Ok(secs)) = (chain.last(), u64::try_from(at)) else {
        return Err(Chained::Unknown);
    };
    if chain.len() == 1 {
        if cert != root.as_slice() {
            return Err(Chained::Unknown);
        }
        let c = x509_cert::Certificate::from_der(cert)
            .map_err(|_| Chained::No("its certificate can't be read".into()))?;
        let v = &c.tbs_certificate.validity;
        let (from, to) = (
            v.not_before.to_unix_duration().as_secs(),
            v.not_after.to_unix_duration().as_secs(),
        );
        return if (from..=to).contains(&secs) {
            Ok(())
        } else {
            Err(Chained::No("its certificate wasn't valid then".into()))
        };
    }
    let ee_der = rustls::pki_types::CertificateDer::from(cert);
    let ee = webpki::EndEntityCert::try_from(&ee_der)
        .map_err(|e| Chained::No(format!("its certificate can't be read ({e:?})")))?;
    let root_der = rustls::pki_types::CertificateDer::from(root.as_slice());
    let anchor = webpki::anchor_from_trusted_cert(&root_der).map_err(|_| Chained::Unknown)?;
    let inter: Vec<_> = chain[1..chain.len() - 1]
        .iter()
        .map(|c| rustls::pki_types::CertificateDer::from(c.as_slice()))
        .collect();
    let time = rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(secs));
    let algs = &[
        webpki::ring::ECDSA_P256_SHA256,
        webpki::ring::ECDSA_P256_SHA384,
        webpki::ring::ECDSA_P384_SHA256,
        webpki::ring::ECDSA_P384_SHA384,
    ];
    match ee.verify_for_usage(
        algs,
        &[anchor],
        &inter,
        time,
        webpki::KeyUsage::required(EKU_TIME_STAMPING),
        None,
        None,
    ) {
        Ok(_) => Ok(()),
        Err(webpki::Error::UnknownIssuer) => Err(Chained::Unknown),
        Err(e) => Err(Chained::No(format!("its certificate: {e:?}"))),
    }
}

/// Whether a signature verified, or can't be told.
enum Signed {
    Yes,
    No,
    /// A key or algorithm this build doesn't implement.
    CantTell,
}

/// `msg` signed by `cert`'s key, with the signer's algorithm: ECDSA on P-256 or P-384 with SHA-256
/// or SHA-384. Anything else (RSA, P-521, SHA-512, Ed25519) it can't tell.
fn signed_by(cert: &[u8], alg: &ObjectIdentifier, msg: &[u8], sig: &[u8]) -> Signed {
    let Ok(c) = x509_cert::Certificate::from_der(cert) else {
        return Signed::CantTell;
    };
    let Some(key) = c
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .ok()
        .and_then(|d| Key::from_spki(&d))
    else {
        return Signed::CantTell;
    };
    let verifier: &dyn signature::VerificationAlgorithm = match (&key, *alg) {
        (Key::P256(_), OID_ECDSA_SHA256) => &signature::ECDSA_P256_SHA256_ASN1,
        (Key::P256(_), OID_ECDSA_SHA384) => &signature::ECDSA_P256_SHA384_ASN1,
        (Key::P384(_), OID_ECDSA_SHA256) => &signature::ECDSA_P384_SHA256_ASN1,
        (Key::P384(_), OID_ECDSA_SHA384) => &signature::ECDSA_P384_SHA384_ASN1,
        _ => return Signed::CantTell,
    };
    if UnparsedPublicKey::new(verifier, key.raw())
        .verify(msg, sig)
        .is_ok()
    {
        Signed::Yes
    } else {
        Signed::No
    }
}
