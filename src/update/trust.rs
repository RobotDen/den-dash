//! Sigstore's trust root, as `trusted_root.json` gives it (the TUF target Sigstore publishes): the
//! Fulcio CAs, the transparency logs' keys and the CT logs' keys, each with the window it is valid
//! for. The updater pins one in the binary and keeps the last one refreshed through TUF
//! ([`super::tuf`]).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use der::Decode;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The trust root pinned in the binary: Sigstore's public-good `trusted_root.json`, as its TUF
/// repository served it when this build was made.
pub const PINNED: &[u8] = include_bytes!("pinned/trusted_root.json");

/// When a key or CA may be used: from `start`, until `end` if it has one (unix seconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidFor {
    pub start: i64,
    pub end: Option<i64>,
}

impl ValidFor {
    /// Whether `at` is in the window (both ends included).
    pub fn covers(&self, at: i64) -> bool {
        at >= self.start && self.end.is_none_or(|e| at <= e)
    }
}

/// A public key, as the raw point or key the signature algorithms take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    P256(Vec<u8>),
    P384(Vec<u8>),
    Ed25519(Vec<u8>),
}

impl Key {
    pub fn raw(&self) -> &[u8] {
        match self {
            Key::P256(k) | Key::P384(k) | Key::Ed25519(k) => k,
        }
    }

    /// A key from its DER SubjectPublicKeyInfo.
    pub fn from_spki(spki_der: &[u8]) -> Option<Self> {
        let spki = spki::SubjectPublicKeyInfoRef::from_der(spki_der).ok()?;
        let raw = spki.subject_public_key.raw_bytes().to_vec();
        match spki.algorithm.oid.to_string().as_str() {
            "1.2.840.10045.2.1" => {
                let curve = spki
                    .algorithm
                    .parameters?
                    .decode_as::<der::oid::ObjectIdentifier>()
                    .ok()?;
                match curve.to_string().as_str() {
                    "1.2.840.10045.3.1.7" => Some(Key::P256(raw)),
                    "1.3.132.0.34" => Some(Key::P384(raw)),
                    _ => None,
                }
            }
            "1.3.101.112" => Some(Key::Ed25519(raw)),
            _ => None,
        }
    }
}

/// A log (transparency or CT): its id (the SHA-256 of its key's DER), key and window, and the host
/// its checkpoints name as their origin.
#[derive(Debug, Clone)]
pub struct Log {
    pub id: Vec<u8>,
    pub key: Key,
    pub valid_for: ValidFor,
    pub origin: Option<String>,
}

/// A Fulcio CA: its chain, the issuing certificate first and the root last (DER), and its window.
#[derive(Debug, Clone)]
pub struct Ca {
    pub chain: Vec<Vec<u8>>,
    pub valid_for: ValidFor,
}

/// A timestamp authority (RFC 3161), for Rekor v2 entries: its chain, the signing certificate first
/// and the root last (DER), and its window.
#[derive(Debug, Clone)]
pub struct Tsa {
    pub chain: Vec<Vec<u8>>,
    pub valid_for: ValidFor,
}

#[derive(Debug, Clone)]
pub struct TrustedRoot {
    pub cas: Vec<Ca>,
    pub tlogs: Vec<Log>,
    pub ctlogs: Vec<Log>,
    /// The ids of the transparency logs it lists that this build doesn't read.
    pub other_tlogs: Vec<Vec<u8>>,
    pub tsas: Vec<Tsa>,
}

/// An RFC 3339 time in unix seconds (a fraction is dropped).
pub fn rfc3339(s: &str) -> Option<i64> {
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp())
}

fn valid_for(v: &Value) -> Option<ValidFor> {
    Some(ValidFor {
        start: rfc3339(v["start"].as_str()?)?,
        end: match v["end"].as_str() {
            Some(e) => Some(rfc3339(e)?),
            None => None,
        },
    })
}

/// The logs this build reads, and the ids of those it doesn't (a key type it doesn't use, or an id
/// that is neither its key's SHA-256 nor its C2SP key id): an entry from one of those is one it
/// can't check, not one that failed.
fn logs(v: &Value) -> Result<(Vec<Log>, Vec<Vec<u8>>), String> {
    let mut out = Vec::new();
    let mut other = Vec::new();
    for l in v.as_array().into_iter().flatten() {
        let pk = &l["publicKey"];
        let der = pk["rawBytes"]
            .as_str()
            .and_then(|s| B64.decode(s).ok())
            .ok_or("a log key isn't base64")?;
        let id = l["logId"]["keyId"]
            .as_str()
            .and_then(|s| B64.decode(s).ok())
            .ok_or("a log id isn't base64")?;
        let origin = l["baseUrl"]
            .as_str()
            .and_then(|u| {
                u.strip_prefix("https://")
                    .or_else(|| u.strip_prefix("http://"))
            })
            .map(|h| h.split('/').next().unwrap_or(h).to_string());
        // A log's id is its key's SHA-256 (RFC 6962), or, for a Rekor v2 log's Ed25519 key, its C2SP
        // signed-note key id (SHA-256 of the origin, a newline, 0x01 and the key), which its
        // checkpoints' signatures start with. One that is neither, or a key type this build doesn't
        // use, is left out, not trusted.
        let key = Key::from_spki(&der).filter(|k| {
            Sha256::digest(&der).as_slice() == id.as_slice()
                || origin
                    .as_deref()
                    .is_some_and(|o| matches!(k, Key::Ed25519(_)) && c2sp_key_id(o, k) == id)
        });
        let Some(key) = key else {
            other.push(id);
            continue;
        };
        let valid_for = valid_for(&pk["validFor"]).ok_or("a log key has no window")?;
        out.push(Log {
            id,
            key,
            valid_for,
            origin,
        });
    }
    Ok((out, other))
}

/// A C2SP signed-note key id for an Ed25519 key: SHA-256(name, "\n", 0x01, key).
pub fn c2sp_key_id(name: &str, key: &Key) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    h.update(b"\n\x01");
    h.update(key.raw());
    h.finalize().to_vec()
}

fn chain(v: &Value, what: &str) -> Result<Vec<Vec<u8>>, String> {
    let chain = v["certChain"]["certificates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|x| x["rawBytes"].as_str().and_then(|s| B64.decode(s).ok()))
        .collect::<Option<Vec<_>>>()
        .ok_or(format!("a {what} certificate isn't base64"))?;
    if chain.is_empty() {
        return Err(format!("a {what} has no certificates"));
    }
    Ok(chain)
}

impl TrustedRoot {
    /// Read a `trusted_root.json` (media type `application/vnd.dev.sigstore.trustedroot+json;version=0.1`).
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let v: Value = serde_json::from_slice(bytes).map_err(|_| "the trust root isn't JSON")?;
        if v["mediaType"] != "application/vnd.dev.sigstore.trustedroot+json;version=0.1" {
            return Err("not a Sigstore trust root".into());
        }
        let mut cas = Vec::new();
        for c in v["certificateAuthorities"].as_array().into_iter().flatten() {
            let chain = chain(c, "CA")?;
            let valid_for = valid_for(&c["validFor"]).ok_or("a CA has no window")?;
            cas.push(Ca { chain, valid_for });
        }
        let mut tsas = Vec::new();
        for t in v["timestampAuthorities"].as_array().into_iter().flatten() {
            // One with no certificates can vouch for nothing: left out, not lent its window.
            if t["certChain"]["certificates"]
                .as_array()
                .is_none_or(|c| c.is_empty())
            {
                continue;
            }
            let chain = chain(t, "timestamp authority")?;
            let valid_for =
                valid_for(&t["validFor"]).ok_or("a timestamp authority has no window")?;
            tsas.push(Tsa { chain, valid_for });
        }
        let (tlogs, other_tlogs) = logs(&v["tlogs"])?;
        let root = Self {
            cas,
            tlogs,
            ctlogs: logs(&v["ctlogs"])?.0,
            other_tlogs,
            tsas,
        };
        if root.cas.is_empty() || root.tlogs.is_empty() || root.ctlogs.is_empty() {
            return Err("the trust root has no CA, log or CT log".into());
        }
        Ok(root)
    }

    pub fn tlog(&self, id: &[u8]) -> Option<&Log> {
        self.tlogs.iter().find(|l| l.id == id)
    }

    pub fn ctlog(&self, id: &[u8]) -> Option<&Log> {
        self.ctlogs.iter().find(|l| l.id == id)
    }
}
