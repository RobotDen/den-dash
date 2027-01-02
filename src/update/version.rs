//! A release's version, as its tag names it (`v<version>`), without the v: semver's
//! `MAJOR.MINOR.PATCH` with an optional pre-release (`0.1.0-beta.33`), and nothing else: no build
//! metadata, no leading zeros, at most 64 characters. Ordered as semver orders them, pre-release
//! numbers as numbers (`beta.10` is after `beta.9`), and a release after its pre-releases.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;

/// The longest version accepted.
pub const MAX_LEN: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version(String);

fn numeric(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'))
}

impl Version {
    /// A version in the release-tag shape, or None.
    pub fn parse(s: &str) -> Option<Self> {
        if s.is_empty() || s.len() > MAX_LEN {
            return None;
        }
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() != 3 || !parts.iter().all(|p| numeric(p) && p.len() <= 9) {
            return None;
        }
        if let Some(pre) = pre {
            let ok = pre.split('.').all(|id| {
                !id.is_empty()
                    && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    && (!id.bytes().all(|b| b.is_ascii_digit()) || numeric(id))
            });
            if !ok {
                return None;
            }
        }
        Some(Self(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn core(&self) -> [u64; 3] {
        let core = self.0.split('-').next().unwrap_or_default();
        let mut out = [0u64; 3];
        for (o, p) in out.iter_mut().zip(core.split('.')) {
            *o = p.parse().unwrap_or(0);
        }
        out
    }

    fn pre(&self) -> Option<&str> {
        self.0.split_once('-').map(|(_, p)| p)
    }
}

impl std::ops::Deref for Version {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for Version {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Version {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}
impl PartialEq<Version> for str {
    fn eq(&self, other: &Version) -> bool {
        other == self
    }
}

impl PartialEq<Version> for &str {
    fn eq(&self, other: &Version) -> bool {
        other == *self
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core()
            .cmp(&other.core())
            .then_with(|| match (self.pre(), other.pre()) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let (mut x, mut y) = (a.split('.'), b.split('.'));
                    loop {
                        match (x.next(), y.next()) {
                            (None, None) => return Ordering::Equal,
                            (None, Some(_)) => return Ordering::Less,
                            (Some(_), None) => return Ordering::Greater,
                            (Some(p), Some(q)) => {
                                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                                    (Ok(m), Ok(n)) => m.cmp(&n),
                                    (Ok(_), Err(_)) => Ordering::Less,
                                    (Err(_), Ok(_)) => Ordering::Greater,
                                    (Err(_), Err(_)) => p.cmp(q),
                                };
                                if o != Ordering::Equal {
                                    return o;
                                }
                            }
                        }
                    }
                }
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Serialize for Version {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).ok_or_else(|| serde::de::Error::custom("not a release version"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn only_the_release_tag_shape() {
        for ok in [
            "0.1.0",
            "0.1.0-beta.33",
            "1.2.3-rc.1",
            "10.0.0-alpha",
            "0.1.0-beta.0",
        ] {
            assert!(Version::parse(ok).is_some(), "{ok}");
        }
        for bad in [
            "",
            "v0.1.0",
            "0.1",
            "0.1.0.1",
            "01.1.0",
            "0.1.0-",
            "0.1.0-beta..1",
            "0.1.0-beta.01",
            "0.1.0+build",
            "0.1.0-be ta",
            "0.1.0-béta",
            "../0.1.0",
            "0.1.0\n",
            "1234567890.0.0",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad:?}");
        }
        assert!(Version::parse(&format!("0.1.0-{}", "a".repeat(60))).is_none());
        assert!(serde_json::from_str::<Version>("\"0.1.0-beta.x/..\"").is_err());
        assert_eq!(
            serde_json::to_string(&v("0.1.0-beta.3")).unwrap(),
            "\"0.1.0-beta.3\""
        );
    }

    #[test]
    fn ordered_as_semver_with_pre_release_numbers_as_numbers() {
        let mut all = vec![
            v("0.1.0-beta.10"),
            v("0.1.0"),
            v("0.1.0-beta.9"),
            v("0.1.0-alpha.1"),
            v("0.2.0-beta.1"),
            v("0.1.0-beta.9.1"),
            v("0.1.0-beta"),
            v("0.1.0-rc.1"),
            v("0.0.9"),
        ];
        all.sort();
        let got: Vec<&str> = all.iter().map(|x| x.as_str()).collect();
        assert_eq!(
            got,
            [
                "0.0.9",
                "0.1.0-alpha.1",
                "0.1.0-beta",
                "0.1.0-beta.9",
                "0.1.0-beta.9.1",
                "0.1.0-beta.10",
                "0.1.0-rc.1",
                "0.1.0",
                "0.2.0-beta.1",
            ]
        );
    }
}
