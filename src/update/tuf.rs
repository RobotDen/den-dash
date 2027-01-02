//! A minimal TUF client (The Update Framework 1.0) for one target: Sigstore's `trusted_root.json`,
//! from its TUF repository (`tuf-repo-cdn.sigstore.dev`). It is what keeps the pinned trust root
//! ([`super::trust::PINNED`]) current (ADR 0009, "Verifying").
//!
//! [`refresh`] follows the client workflow of the TUF specification, 5.3 to 5.6, for that target:
//! - **root:** from the trusted `root.json`, each next version (`<n+1>.root.json`) until there is no
//!   more, each signed by a threshold of the previous root's root keys and of its own, and its
//!   version exactly one more;
//! - **timestamp, snapshot, targets:** each signed by a threshold of its role's keys in the root,
//!   its version never below the last one seen, and the versions (and hashes, where given) the
//!   role above it names;
//! - **the target:** `trusted_root.json`'s length and SHA-256 as `targets.json` gives them.
//!
//! Every role's expiry is checked, as the specification says. But which expiry stops updates is
//! decided apart from that (ADR 0009, n1), in [`root_current`]: the updater keeps verifying with its
//! cached trust root while its `root.json` hasn't expired (and each CA and log key's own window
//! covers the time checked: [`super::verify`]). A refresh that fails, `timestamp.json` or
//! `snapshot.json` having expired in a TUF outage of days included, keeps the trust root it has.
//! Only an expired `root.json` that can't be refreshed stops automatic installs (tell only).
//!
//! Signatures are ECDSA P-256 (`ecdsa-sha2-nistp256`, the only scheme Sigstore's root uses) or
//! Ed25519, over the OLPC canonical JSON of `signed`.

use super::trust::Key;
use super::verify::pem_der;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The TUF root pinned in the binary: Sigstore's `root.json` when this build was made.
pub const PINNED_ROOT: &[u8] = include_bytes!("pinned/root.json");
/// The most root versions followed in one refresh.
const MAX_ROOT_STEPS: u64 = 64;
/// The largest of each file read.
pub const MAX_ROOT: usize = 512 * 1024;
pub const MAX_TIMESTAMP: usize = 64 * 1024;
pub const MAX_SNAPSHOT: usize = 1024 * 1024;
pub const MAX_TARGETS: usize = 4 * 1024 * 1024;
pub const MAX_TRUSTED_ROOT: usize = 1024 * 1024;
/// The one target read.
pub const TARGET: &str = "trusted_root.json";

/// What fetches the repository's files: `Ok(None)` for one that isn't there (a 404), which is how
/// the last root version is found.
pub trait Fetch {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TufError {
    /// The repository couldn't be reached, or a file it should have isn't there.
    Fetch(String),
    /// Metadata that doesn't check out: a signature, a threshold, a version, a hash, a length.
    Invalid(String),
    /// A version below the last one seen.
    Rollback(String),
    /// A role other than root has expired.
    Expired(String),
    /// The newest root has expired.
    RootExpired,
}

impl std::fmt::Display for TufError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TufError::Fetch(w) => write!(f, "couldn't fetch the trust root: {w}"),
            TufError::Invalid(w) => write!(f, "the trust root's metadata doesn't check out: {w}"),
            TufError::Rollback(w) => write!(f, "the trust root's metadata went back: {w}"),
            TufError::Expired(w) => write!(f, "the trust root's {w} has expired"),
            TufError::RootExpired => write!(f, "the trust root has expired"),
        }
    }
}

/// The versions last seen, so none goes back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seen {
    pub timestamp: u64,
    pub snapshot: u64,
    pub targets: u64,
}

/// A refresh's result: the newest root, the versions, and the target's bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    pub root: Vec<u8>,
    pub seen: Seen,
    pub trusted_root: Vec<u8>,
}

/// OLPC canonical JSON, as TUF signs it: keys sorted, no spaces, strings with only `"` and `\`
/// escaped, integers only.
pub fn canonical(v: &Value, out: &mut Vec<u8>) -> Result<(), TufError> {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => out.extend_from_slice(i.to_string().as_bytes()),
            (_, Some(u)) => out.extend_from_slice(u.to_string().as_bytes()),
            _ => return Err(TufError::Invalid("a number that isn't an integer".into())),
        },
        Value::String(s) => {
            out.push(b'"');
            for c in s.chars() {
                if c == '"' || c == '\\' {
                    out.push(b'\\');
                }
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            out.push(b'"');
        }
        Value::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                canonical(x, out)?;
            }
            out.push(b']');
        }
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                canonical(&Value::String(k.clone()), out)?;
                out.push(b':');
                canonical(&o[k], out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// One metadata file: its `signed` part (checked to be of `kind`), the canonical bytes signed, and
/// its signatures.
struct Meta {
    signed: Value,
    canonical: Vec<u8>,
    sigs: Vec<(String, Vec<u8>)>,
}

fn invalid(w: impl Into<String>) -> TufError {
    TufError::Invalid(w.into())
}

/// Hex as bytes: an even number of hex digits, and nothing else (no sign, no space, nothing
/// outside ASCII). Decoded byte by byte, never by slicing the string, which panics inside a
/// multi-byte character.
fn unhex(s: &str) -> Option<Vec<u8>> {
    let (pairs, rest) = s.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    pairs
        .iter()
        .map(|&[hi, lo]| Some(digit(hi)? << 4 | digit(lo)?))
        .collect()
}

fn meta(bytes: &[u8], kind: &str) -> Result<Meta, TufError> {
    let v: Value =
        serde_json::from_slice(bytes).map_err(|_| invalid(format!("{kind} isn't JSON")))?;
    let signed = v["signed"].clone();
    if signed["_type"] != kind {
        return Err(invalid(format!("{kind} is of another type")));
    }
    let mut canon = Vec::new();
    canonical(&signed, &mut canon)?;
    let sigs = v["signatures"]
        .as_array()
        .ok_or_else(|| invalid(format!("{kind} has no signatures")))?
        .iter()
        .filter_map(|s| {
            let keyid = s["keyid"].as_str()?.to_string();
            let sig = unhex(s["sig"].as_str()?)?;
            Some((keyid, sig))
        })
        .collect();
    Ok(Meta {
        signed,
        canonical: canon,
        sigs,
    })
}

fn version(m: &Meta) -> Result<u64, TufError> {
    m.signed["version"]
        .as_u64()
        .ok_or_else(|| invalid("no version"))
}

fn expires(m: &Meta) -> Result<i64, TufError> {
    m.signed["expires"]
        .as_str()
        .and_then(super::trust::rfc3339)
        .ok_or_else(|| invalid("no expiry"))
}

/// A root's key, by its id: ECDSA P-256 (PEM SubjectPublicKeyInfo) or Ed25519 (hex).
fn root_key(root: &Value, keyid: &str) -> Option<Key> {
    let k = &root["keys"][keyid];
    let public = k["keyval"]["public"].as_str()?;
    match (k["keytype"].as_str()?, k["scheme"].as_str()?) {
        ("ecdsa" | "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp256") => {
            Key::from_spki(&pem_der(public, "PUBLIC KEY")?).filter(|k| matches!(k, Key::P256(_)))
        }
        ("ed25519", "ed25519") => unhex(public).filter(|r| r.len() == 32).map(Key::Ed25519),
        _ => None,
    }
}

/// Whether a threshold of `role`'s keys in `root` signed `m`. Each key counts once, however
/// many ids or signatures it has.
fn threshold(m: &Meta, root: &Value, role: &str) -> Result<(), TufError> {
    let r = &root["roles"][role];
    let need = r["threshold"]
        .as_u64()
        .filter(|t| *t >= 1)
        .ok_or_else(|| invalid(format!("{role} has no threshold")))?;
    let ids: Vec<&str> = r["keyids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut good: Vec<Vec<u8>> = Vec::new();
    for (keyid, sig) in &m.sigs {
        if !ids.contains(&keyid.as_str()) {
            continue;
        }
        let Some(key) = root_key(root, keyid) else {
            continue;
        };
        if good.iter().any(|g| g.as_slice() == key.raw()) {
            continue;
        }
        let alg: &dyn ring::signature::VerificationAlgorithm = match key {
            Key::Ed25519(_) => &ring::signature::ED25519,
            _ => &ring::signature::ECDSA_P256_SHA256_ASN1,
        };
        if ring::signature::UnparsedPublicKey::new(alg, key.raw())
            .verify(&m.canonical, sig)
            .is_ok()
        {
            good.push(key.raw().to_vec());
        }
    }
    if (good.len() as u64) < need {
        return Err(invalid(format!(
            "{role} is signed by {} of the {need} keys it needs",
            good.len()
        )));
    }
    Ok(())
}

fn need(fetch: &dyn Fetch, path: &str, max: usize) -> Result<Vec<u8>, TufError> {
    fetch
        .get(path, max)
        .map_err(TufError::Fetch)?
        .ok_or_else(|| TufError::Fetch(format!("{path} isn't there")))
}

/// The hashes and length a role above gives for a file, checked.
fn matches_meta(bytes: &[u8], want: &Value, what: &str) -> Result<(), TufError> {
    if let Some(len) = want["length"].as_u64()
        && bytes.len() as u64 != len
    {
        return Err(invalid(format!("{what} has another length")));
    }
    if let Some(h) = want["hashes"]["sha256"].as_str() {
        let got: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if got != h {
            return Err(invalid(format!("{what} has another hash")));
        }
    }
    Ok(())
}

/// Whether `role`'s keys or threshold differ between two roots.
pub fn role_changed(old: &Value, new: &Value, role: &str) -> bool {
    let keys = |r: &Value| -> Vec<Value> {
        let mut ids: Vec<String> = r["roles"][role]["keyids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        ids.sort();
        ids.into_iter().map(|id| r["keys"][&id].clone()).collect()
    };
    old["roles"][role]["threshold"] != new["roles"][role]["threshold"] || keys(old) != keys(new)
}

/// Whether a root is still current at `now`: its expiry hasn't passed. What decides whether the
/// cached trust root may still be used (ADR 0009, n1).
pub fn root_current(root: &[u8], now: i64) -> bool {
    meta(root, "root")
        .and_then(|m| expires(&m))
        .is_ok_and(|e| now < e)
}

/// Refresh the trust root from `trusted` (the last root, or the pinned one), as the module says.
pub fn refresh(
    trusted: &[u8],
    seen: Seen,
    fetch: &dyn Fetch,
    now: i64,
) -> Result<Refreshed, TufError> {
    // The root: each next version, signed by the old root's keys and its own.
    let mut root_bytes = trusted.to_vec();
    let mut root = meta(&root_bytes, "root")?;
    let first = root.signed.clone();
    let mut more = true;
    for _ in 0..MAX_ROOT_STEPS {
        let next_v = version(&root)? + 1;
        let Some(bytes) = fetch
            .get(&format!("{next_v}.root.json"), MAX_ROOT)
            .map_err(TufError::Fetch)?
        else {
            more = false;
            break;
        };
        let next = meta(&bytes, "root")?;
        threshold(&next, &root.signed, "root")?;
        threshold(&next, &next.signed, "root")?;
        if version(&next)? != next_v {
            return Err(invalid(format!("{next_v}.root.json says another version")));
        }
        root = next;
        root_bytes = bytes;
    }
    if more {
        let next_v = version(&root)? + 1;
        more = fetch
            .get(&format!("{next_v}.root.json"), MAX_ROOT)
            .map_err(TufError::Fetch)?
            .is_some();
    }
    if more {
        // Stopped with root versions still to come: an error, so a chain that long is noticed
        // rather than a root short of the newest used.
        return Err(invalid(format!(
            "more than {MAX_ROOT_STEPS} new root versions at once"
        )));
    }
    if expires(&root)? <= now {
        return Err(TufError::RootExpired);
    }
    // TUF 5.3.11: keys of the timestamp or snapshot role rotated, so the versions seen under the
    // old keys no longer hold (a fast-forward attack is recovered from this way).
    let mut seen = seen;
    if role_changed(&first, &root.signed, "timestamp")
        || role_changed(&first, &root.signed, "snapshot")
    {
        seen.timestamp = 0;
        seen.snapshot = 0;
    }
    let consistent = root.signed["consistent_snapshot"] == true;
    let fresh = |m: &Meta, what: &str| -> Result<(), TufError> {
        if expires(m)? <= now {
            return Err(TufError::Expired(what.into()));
        }
        Ok(())
    };

    // The timestamp.
    let ts = meta(&need(fetch, "timestamp.json", MAX_TIMESTAMP)?, "timestamp")?;
    threshold(&ts, &root.signed, "timestamp")?;
    let ts_v = version(&ts)?;
    if ts_v < seen.timestamp {
        return Err(TufError::Rollback(format!(
            "timestamp {ts_v} after {}",
            seen.timestamp
        )));
    }
    fresh(&ts, "timestamp")?;
    let snap_want = &ts.signed["meta"]["snapshot.json"];
    let snap_v = snap_want["version"]
        .as_u64()
        .ok_or_else(|| invalid("the timestamp names no snapshot"))?;
    if snap_v < seen.snapshot {
        return Err(TufError::Rollback(format!(
            "snapshot {snap_v} after {}",
            seen.snapshot
        )));
    }

    // The snapshot.
    let path = if consistent {
        format!("{snap_v}.snapshot.json")
    } else {
        "snapshot.json".into()
    };
    let snap_bytes = need(fetch, &path, MAX_SNAPSHOT)?;
    matches_meta(&snap_bytes, snap_want, "the snapshot")?;
    let snap = meta(&snap_bytes, "snapshot")?;
    threshold(&snap, &root.signed, "snapshot")?;
    if version(&snap)? != snap_v {
        return Err(invalid(
            "the snapshot isn't the version the timestamp names",
        ));
    }
    fresh(&snap, "snapshot")?;
    let tg_want = &snap.signed["meta"]["targets.json"];
    let tg_v = tg_want["version"]
        .as_u64()
        .ok_or_else(|| invalid("the snapshot names no targets"))?;
    if tg_v < seen.targets {
        return Err(TufError::Rollback(format!(
            "targets {tg_v} after {}",
            seen.targets
        )));
    }

    // The targets.
    let path = if consistent {
        format!("{tg_v}.targets.json")
    } else {
        "targets.json".into()
    };
    let tg_bytes = need(fetch, &path, MAX_TARGETS)?;
    matches_meta(&tg_bytes, tg_want, "the targets")?;
    let tg = meta(&tg_bytes, "targets")?;
    threshold(&tg, &root.signed, "targets")?;
    if version(&tg)? != tg_v {
        return Err(invalid("the targets aren't the version the snapshot names"));
    }
    fresh(&tg, "targets")?;

    // The one target.
    let t = &tg.signed["targets"][TARGET];
    let (Some(len), Some(sha)) = (t["length"].as_u64(), t["hashes"]["sha256"].as_str()) else {
        return Err(invalid(format!(
            "the targets don't name {TARGET} with its length and hash"
        )));
    };
    if len as usize > MAX_TRUSTED_ROOT {
        return Err(invalid(format!("{TARGET} is too large")));
    }
    let path = if consistent {
        format!("targets/{sha}.{TARGET}")
    } else {
        format!("targets/{TARGET}")
    };
    let bytes = need(fetch, &path, MAX_TRUSTED_ROOT)?;
    matches_meta(&bytes, t, TARGET)?;
    super::trust::TrustedRoot::parse(&bytes).map_err(invalid)?;
    Ok(Refreshed {
        root: root_bytes,
        seen: Seen {
            timestamp: ts_v,
            snapshot: snap_v,
            targets: tg_v,
        },
        trusted_root: bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::unhex;

    #[test]
    fn hex_is_even_ascii_hex_digits_only() {
        assert_eq!(unhex("00ff7A"), Some(vec![0x00, 0xff, 0x7a]));
        assert_eq!(unhex(""), Some(vec![]));
        for bad in ["0", "0g", "+f", "-1", " f", "f ", "aНb", "Н0", "ÿÿ"] {
            assert_eq!(unhex(bad), None, "{bad:?}");
        }
    }
}
