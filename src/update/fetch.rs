//! `den-dash update fetch` (ADR 0009): the updater's unprivileged half. It runs as its own unit
//! (`den-dash-update-fetch.service`: a `DynamicUser`, the network, and its `StateDirectory` only),
//! and does everything that touches what comes from the network:
//! - the releases list, and which release to take;
//! - the downloads: `release.json`, `SHA256SUMS` and this machine's tarball, each checked against the sums;
//! - the TUF refresh of Sigstore's trust root, and the provenance check of the tarball's bundle (and
//!   that `release.json` is a subject of the same attestation);
//! - and, last, a small [`Outcome`] in [`RESULT_FILE`] for the root half to act on.
//!
//! It reads the root half's `state.json` (channel, mode, what is skipped) and writes nothing outside
//! its staging directory. Root re-hashes the staged tarball against the digest in the result before
//! it installs anything; it parses nothing else of what came from the network.
//!
//! The staging directory (its `StateDirectory`, [`STAGING`]):
//! - `result.json`: the outcome of the last run;
//! - `releases.json`: the last releases list and its ETag (so GitHub's rate limit is never near);
//! - `trust/`: the TUF root, `trusted_root.json` and the versions seen;
//! - `dl/<version>/`: the downloads, and `mismatches` (how many times the tarball didn't match).

use super::net::{Got, NetError, Source};
use super::state::{self, Channel, Loaded, Mode, Reason, Version};
use super::trust::TrustedRoot;
use super::{tuf, verify};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The fetch unit's state directory: the staging directory.
pub const STAGING: &str = "/var/lib/den-dash-update-fetch";
/// The outcome of the last run, in [`STAGING`].
pub const RESULT_FILE: &str = "result.json";
/// The outcome file's format.
pub const RESULT_FORMAT: u32 = 1;
/// How long a release must have been out before it is taken, so one pulled at once never is.
pub const SETTLE_SECS: i64 = 30 * 60;
const RELEASES: &str = "https://api.github.com/repos/RobotDen/den-dash/releases?per_page=20";
const ATTESTATIONS: &str = "https://api.github.com/repos/RobotDen/den-dash/attestations/sha256:";
const DOWNLOADS: &str = "https://github.com/RobotDen/den-dash/releases/download/";
const TUF_BASE: &str = "https://tuf-repo-cdn.sigstore.dev/";
const MAX_RELEASES: usize = 4 * 1024 * 1024;
const MAX_RELEASE_JSON: usize = 16 * 1024;
const MAX_SUMS: usize = 64 * 1024;
const MAX_TARBALL: usize = 64 * 1024 * 1024;
const MAX_ATTESTATIONS: usize = 4 * 1024 * 1024;
/// The attestation bundles for a download, one per line, in `dl/<version>/`, for root to verify again.
pub const ATTESTATIONS_FILE: &str = "attestations.jsonl";
/// Besides three times the tarball, what the staging directory needs free.
const SPARE: u64 = 64 * 1024 * 1024;

/// Why a release's provenance couldn't be checked: it is then only offered, never installed
/// (ADR 0009, "The policy").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unchecked {
    /// GitHub's attestations API couldn't be reached.
    Unreachable,
    /// It has no attestation for the tarball.
    NoAttestation,
    /// A bundle format or log this version can't read.
    Unsupported,
    /// The trust root has expired and couldn't be refreshed.
    TrustExpired,
}

/// The release this run found to install, checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Found {
    pub version: Version,
    /// The first line of its notes.
    pub notes: String,
    /// The tarball's file name in `dl/<version>/`.
    pub tarball: String,
    /// The tarball's SHA-256 (hex), as `SHA256SUMS` has it and, when verified, as the attestation
    /// covers it.
    pub sha256: String,
    /// `release.json`'s steps for the operator, or None.
    pub steps: Option<String>,
    /// The database version the release leaves.
    pub schema: Option<u32>,
    /// The oldest updater that may install it, if `release.json` says.
    pub min_updater: Option<Version>,
    /// Whether its provenance checked out.
    pub verified: bool,
    /// When not, why not.
    pub unchecked: Option<Unchecked>,
}

/// A version this run found tampered with, which root adds to `skipped`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tampered {
    pub version: Version,
    /// `provenance_failed` or `checksum_twice`.
    pub reason: Reason,
    pub text: String,
}

/// What a run found: [`RESULT_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub format: u32,
    /// When it ran (unix seconds).
    pub at: i64,
    /// The version that ran it: the version installed.
    pub running: Version,
    /// The channel root asked for: the unit's instance.
    pub channel: Channel,
    /// `off` (the mode is off, nothing fetched), `none` (nothing newer), `available` or `failed`.
    pub outcome: Kind,
    pub available: Option<Found>,
    pub tampered: Option<Tampered>,
    /// For `failed`: a fixed code, and one line.
    pub reason: Option<Reason>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Off,
    None,
    Available,
    Failed,
}

impl Outcome {
    /// [`RESULT_FILE`] as root reads it: strictly (unknown fields refused), at most 64 KiB.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 64 * 1024 {
            return None;
        }
        let o: Self = serde_json::from_slice(bytes).ok()?;
        (o.format == RESULT_FORMAT).then_some(o)
    }
}

/// `release.json`, read strictly (#290 review, C1): `steps` absent or null is none, a string is the
/// steps, and anything else makes the release unreadable, never "no steps" (which would install it
/// automatically). `schema` is required, `min_updater` absent, null or a version. Fields it doesn't
/// know are ignored, for a newer release's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReleaseJson {
    pub version: Version,
    #[serde(default)]
    pub steps: Option<String>,
    pub schema: u32,
    #[serde(default)]
    pub min_updater: Option<Version>,
}

impl ReleaseJson {
    /// `release.json`'s bytes, as the updater reads them: None for anything it can't read. An object
    /// only: a derived struct would also read a list, field by field (#290 review, n5).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return None;
        }
        serde_json::from_slice(bytes).ok()
    }
}

/// `release.json`'s steps as the result carries them: no control characters but newlines, at most
/// 2000 characters.
pub fn clean_steps(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .take(2000)
        .collect()
}

/// Remove `dl/<version>/` for each version not newer than `running`, or skipped.
fn prune_downloads(dl: &Path, running: &Version, skipped: &[Version]) {
    let Ok(rd) = std::fs::read_dir(dl) else {
        return;
    };
    for e in rd.flatten() {
        let done = e
            .file_name()
            .to_str()
            .and_then(Version::parse)
            .is_some_and(|v| v <= *running || skipped.contains(&v));
        if done && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// One release as GitHub lists it: only what is read.
#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    size: u64,
}

/// The release [§choose§] picked: its version, its notes' first line, and this machine's tarball's
/// size as the list gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub version: Version,
    pub notes: String,
    pub tarball_size: u64,
}

/// The release to take from a releases list: the newest that is a release tag newer than
/// `running`, of the channel, not a draft, not skipped, and out for at least [`SETTLE_SECS`].
pub fn choose(
    releases: &[u8],
    channel: Channel,
    running: &Version,
    skipped: &[Version],
    now: i64,
) -> Result<Option<Candidate>, String> {
    let list: Vec<Value> =
        serde_json::from_slice(releases).map_err(|_| "the releases list isn't JSON".to_string())?;
    let mut best: Option<Candidate> = None;
    let tarball = tarball_name();
    for r in list
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Release>(v).ok())
    {
        let Some(v) = r.tag_name.strip_prefix('v').and_then(Version::parse) else {
            continue;
        };
        let settled = r
            .published_at
            .as_deref()
            .and_then(super::trust::rfc3339)
            .is_some_and(|t| now - t >= SETTLE_SECS);
        if r.draft
            || !settled
            // Stable: neither marked a pre-release nor versioned as one (the flag isn't attested).
            || (channel == Channel::Stable && (r.prerelease || v.contains('-')))
            || v <= *running
            || skipped.contains(&v)
            || best.as_ref().is_some_and(|b| v <= b.version)
        {
            continue;
        }
        let Some(size) = r.assets.iter().find(|a| a.name == tarball).map(|a| a.size) else {
            continue;
        };
        best = Some(Candidate {
            version: v,
            notes: first_line(r.body.as_deref().unwrap_or("")),
            tarball_size: size,
        });
    }
    Ok(best)
}

/// A text's first non-empty line, without control characters, at most 200 characters.
fn first_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

/// This machine's tarball.
pub fn tarball_name() -> String {
    format!(
        "den-dash-{}-unknown-linux-musl.tar.gz",
        std::env::consts::ARCH
    )
}

/// The SHA-256 `SHA256SUMS` gives for `name`.
pub fn sum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (h, n) = l.split_once(char::is_whitespace)?;
        let n = n.trim_start().trim_start_matches('*');
        (n == name && h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| h.to_ascii_lowercase())
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let mut d = [0u8; 32];
    if s.len() != 64 {
        return None;
    }
    for (i, b) in d.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(d)
}

/// Write `bytes` to `path` whole: a `.part` beside it, synced, then renamed.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let part = path.with_extension("part");
    let mut f = std::fs::File::create(&part)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&part, path)
}

/// What the run reads and writes, and how it reaches the network.
pub struct Fetcher<'a> {
    pub staging: PathBuf,
    pub state: PathBuf,
    pub source: &'a dyn Source,
    pub running: Version,
    /// The channel root started it for: its unit's instance, `den-dash-update-fetch@<channel>`.
    pub channel: Channel,
    pub now: i64,
    /// Free bytes in the staging directory (the real one reads the filesystem; tests give a number).
    pub free: &'a dyn Fn(&Path) -> Option<u64>,
}

struct TufSource<'a>(&'a dyn Source);

impl tuf::Fetch for TufSource<'_> {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        match self.0.get(&format!("{TUF_BASE}{path}"), max, None) {
            Ok(Got::Body { bytes, .. }) => Ok(Some(bytes)),
            Ok(Got::NotFound) => Ok(None),
            Ok(Got::NotModified) => Err("an answer it didn't ask for".into()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SeenFile {
    timestamp: u64,
    snapshot: u64,
    targets: u64,
}

/// The Sigstore trusted root to verify with when there is no refreshed one: the one compiled in, or,
/// only in a build with `updater-test-hooks`, the CI harness's stand-in for it. `verify-bundle` (root's
/// check again) uses it too.
pub fn pinned_trusted_root() -> std::borrow::Cow<'static, [u8]> {
    pinned("trusted_root.json", super::trust::PINNED)
}

/// A compiled-in trust file, or the CI harness's stand-in for it (only with `updater-test-hooks`).
fn pinned(name: &str, compiled: &'static [u8]) -> std::borrow::Cow<'static, [u8]> {
    #[cfg(feature = "updater-test-hooks")]
    if let Some(b) = super::net::test_hooks::trust(name) {
        return std::borrow::Cow::Owned(b);
    }
    let _ = name;
    std::borrow::Cow::Borrowed(compiled)
}

impl Fetcher<'_> {
    fn outcome(&self, kind: Kind) -> Outcome {
        Outcome {
            format: RESULT_FORMAT,
            at: self.now,
            running: self.running.clone(),
            channel: self.channel,
            outcome: kind,
            available: None,
            tampered: None,
            reason: None,
            text: None,
        }
    }

    fn failed(&self, reason: Reason, text: impl Into<String>) -> Outcome {
        Outcome {
            reason: Some(reason),
            text: Some(text.into()),
            ..self.outcome(Kind::Failed)
        }
    }

    /// One run: the outcome, also written to [`RESULT_FILE`].
    pub fn run(&self) -> Outcome {
        // The last run's result goes first, so a run that dies before the end leaves none to be
        // mistaken for its own.
        let result = self.staging.join(RESULT_FILE);
        if let Err(e) = std::fs::remove_file(&result)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("removing the last {RESULT_FILE}: {e}");
        }
        let out = self.run_inner();
        let json = serde_json::to_vec_pretty(&out).expect("an outcome serializes");
        if let Err(e) = write_whole(&result, &json) {
            tracing::warn!("writing {RESULT_FILE}: {e}");
        }
        out
    }

    fn get(&self, url: &str, max: usize) -> Result<Vec<u8>, NetError> {
        match self.source.get(url, max, None)? {
            Got::Body { bytes, .. } => Ok(bytes),
            Got::NotFound => Err(NetError::Failed(format!("{url} isn't there"))),
            Got::NotModified => Err(NetError::Failed("an answer it didn't ask for".into())),
        }
    }

    fn run_inner(&self) -> Outcome {
        // What root last wrote: the channel, the mode and what is skipped. A state it can't read is
        // root's to deal with: nothing is fetched.
        let st = match State::read(&self.state) {
            Loaded::Read(s) => *s,
            Loaded::Fresh => state::State::default(),
            Loaded::Keep(_) => {
                return self.failed(
                    Reason::StateUnreadable,
                    "the updater's state couldn't be read",
                );
            }
        };
        if st.mode == Mode::Off {
            return self.outcome(Kind::Off);
        }
        let skipped: Vec<Version> = st.skipped.iter().map(|k| k.version.clone()).collect();

        // Downloads of versions installed or skipped are done with: root only reads this directory.
        prune_downloads(&self.staging.join("dl"), &self.running, &skipped);

        // The releases list, asked with the last ETag.
        let cache = self.staging.join("releases.json");
        let cached: Option<Value> = std::fs::read(&cache)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let etag = cached
            .as_ref()
            .and_then(|c| c["etag"].as_str())
            .map(str::to_string);
        let list = match self.source.get(RELEASES, MAX_RELEASES, etag.as_deref()) {
            Ok(Got::Body { bytes, etag }) => {
                let c =
                    serde_json::json!({ "etag": etag, "body": String::from_utf8_lossy(&bytes) });
                let _ = write_whole(&cache, c.to_string().as_bytes());
                bytes
            }
            Ok(Got::NotModified) => match cached.as_ref().and_then(|c| c["body"].as_str()) {
                Some(b) => b.as_bytes().to_vec(),
                None => {
                    return self.failed(Reason::Unreachable, "GitHub's answer couldn't be used");
                }
            },
            Ok(Got::NotFound) => {
                return self.failed(
                    Reason::Unreachable,
                    "couldn't reach GitHub: no releases list",
                );
            }
            Err(e) => {
                return self.failed(Reason::Unreachable, format!("couldn't reach GitHub: {e}"));
            }
        };
        let channel = self.channel;
        let Candidate {
            version,
            notes,
            tarball_size,
        } = match choose(&list, channel, &self.running, &skipped, self.now) {
            Ok(Some(c)) => c,
            Ok(None) => return self.outcome(Kind::None),
            Err(e) => return self.failed(Reason::Unreachable, e),
        };

        // The downloads, each against the sums.
        let dir = self.staging.join("dl").join(version.as_str());
        if std::fs::create_dir_all(&dir).is_err() {
            return self.failed(Reason::NoSpace, "couldn't make the download directory");
        }
        let base = format!("{DOWNLOADS}v{version}/");
        let tarball = tarball_name();
        let sums = match self.get(&format!("{base}SHA256SUMS"), MAX_SUMS) {
            Ok(b) => {
                let _ = write_whole(&dir.join("SHA256SUMS"), &b);
                String::from_utf8_lossy(&b).into_owned()
            }
            Err(e) => {
                return self.failed(
                    Reason::Unreachable,
                    format!("couldn't download SHA256SUMS: {e}"),
                );
            }
        };
        let (Some(want_tar), Some(want_rj)) =
            (sum_for(&sums, &tarball), sum_for(&sums, "release.json"))
        else {
            return self.failed(
                Reason::BadRelease,
                format!("v{version}'s SHA256SUMS doesn't list {tarball} and release.json"),
            );
        };
        let rj = match self.get(&format!("{base}release.json"), MAX_RELEASE_JSON) {
            Ok(b) if hex(&Sha256::digest(&b)) == want_rj => {
                let _ = write_whole(&dir.join("release.json"), &b);
                b
            }
            Ok(_) => return self.mismatch(&dir, &version, "release.json"),
            Err(e) => {
                return self.failed(
                    Reason::Unreachable,
                    format!("couldn't download release.json: {e}"),
                );
            }
        };
        let rj = match ReleaseJson::parse(&rj) {
            Some(v) => v,
            None => {
                return self.failed(
                    Reason::BadRelease,
                    format!("v{version}'s release.json isn't one this updater can read"),
                );
            }
        };
        if rj.version != version {
            return self.failed(
                Reason::BadRelease,
                format!("v{version}'s release.json names another version"),
            );
        }
        let tar_path = dir.join(&tarball);
        let have = std::fs::read(&tar_path)
            .ok()
            .filter(|b| hex(&Sha256::digest(b)) == want_tar);
        match have {
            Some(_) => {}
            None => {
                if tarball_size == 0 || tarball_size > MAX_TARBALL as u64 {
                    return self.failed(
                        Reason::BadRelease,
                        format!("v{version}'s {tarball} has no usable size"),
                    );
                }
                let needed = 3 * tarball_size + SPARE;
                if (self.free)(&dir).is_some_and(|f| f < needed) {
                    return self.failed(
                        Reason::NoSpace,
                        format!("not enough disk space: need {} MB", needed / 1_000_000),
                    );
                }
                let b = match self.get(&format!("{base}{tarball}"), MAX_TARBALL) {
                    Ok(b) => b,
                    Err(e) => {
                        return self.failed(
                            Reason::Unreachable,
                            format!("couldn't download {tarball}: {e}"),
                        );
                    }
                };
                if hex(&Sha256::digest(&b)) != want_tar {
                    return self.mismatch(&dir, &version, &tarball);
                }
                if write_whole(&tar_path, &b).is_err() {
                    return self.failed(Reason::NoSpace, format!("couldn't write {tarball}"));
                }
            }
        }
        // It matches now: an earlier mismatch doesn't count towards a later one.
        let _ = std::fs::remove_file(dir.join("mismatches"));
        let mut found = Found {
            version: version.clone(),
            notes,
            tarball,
            sha256: want_tar.clone(),
            steps: rj.steps.as_deref().map(clean_steps),
            schema: Some(rj.schema),
            min_updater: rj.min_updater,
            verified: false,
            unchecked: None,
        };

        // The provenance.
        match self.provenance(&version, &want_tar, &want_rj) {
            Ok(()) => found.verified = true,
            Err(Check::Unchecked(u)) => found.unchecked = Some(u),
            Err(Check::Tampered(why)) => {
                return self.tampered(
                    &version,
                    Reason::ProvenanceFailed,
                    format!("its provenance didn't check out ({why})"),
                );
            }
        }
        Outcome {
            available: Some(found),
            ..self.outcome(Kind::Available)
        }
    }

    /// A download that didn't match its checksum: nothing kept, tried again at the next check; the
    /// second time for this version, it is skipped.
    fn mismatch(&self, dir: &Path, version: &Version, what: &str) -> Outcome {
        let m = dir.join("mismatches");
        let n = std::fs::read_to_string(&m)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
            + 1;
        let _ = write_whole(&m, n.to_string().as_bytes());
        if n >= 2 {
            return self.tampered(
                version,
                Reason::ChecksumTwice,
                "its download didn't match its checksum twice",
            );
        }
        self.failed(
            Reason::ChecksumOnce,
            format!("{what} didn't match its checksum: tried again at the next check"),
        )
    }

    fn tampered(&self, version: &Version, reason: Reason, text: impl Into<String>) -> Outcome {
        let text = text.into();
        Outcome {
            tampered: Some(Tampered {
                version: version.clone(),
                reason,
                text: text.clone(),
            }),
            reason: Some(reason),
            text: Some(text),
            ..self.outcome(Kind::Failed)
        }
    }

    /// The trust root to verify with: refreshed through TUF, else the cached one while its root
    /// hasn't expired (ADR 0009, n1).
    fn trust(&self) -> Result<TrustedRoot, Unchecked> {
        let dir = self.staging.join("trust");
        let _ = std::fs::create_dir_all(&dir);
        let cached_root = std::fs::read(dir.join("root.json")).ok();
        let pinned_root = pinned("root.json", tuf::PINNED_ROOT);
        let root = cached_root.as_deref().unwrap_or(&pinned_root);
        let seen: SeenFile = std::fs::read(dir.join("seen.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let seen = tuf::Seen {
            timestamp: seen.timestamp,
            snapshot: seen.snapshot,
            targets: seen.targets,
        };
        match tuf::refresh(root, seen, &TufSource(self.source), self.now) {
            Ok(r) => {
                let _ = write_whole(&dir.join("root.json"), &r.root);
                let _ = write_whole(&dir.join("trusted_root.json"), &r.trusted_root);
                let s = SeenFile {
                    timestamp: r.seen.timestamp,
                    snapshot: r.seen.snapshot,
                    targets: r.seen.targets,
                };
                let _ = write_whole(
                    &dir.join("seen.json"),
                    &serde_json::to_vec(&s).unwrap_or_default(),
                );
                TrustedRoot::parse(&r.trusted_root).map_err(|_| Unchecked::TrustExpired)
            }
            Err(e) => {
                tracing::warn!("{e}; keeping the trust root it has");
                if !tuf::root_current(root, self.now) {
                    return Err(Unchecked::TrustExpired);
                }
                let cached = std::fs::read(dir.join("trusted_root.json")).ok();
                let pinned_trust = pinned("trusted_root.json", super::trust::PINNED);
                let bytes = cached.as_deref().unwrap_or(&pinned_trust);
                TrustedRoot::parse(bytes).map_err(|_| Unchecked::TrustExpired)
            }
        }
    }

    fn provenance(&self, version: &Version, tar_sha: &str, rj_sha: &str) -> Result<(), Check> {
        let trust = self.trust().map_err(Check::Unchecked)?;
        let body =
            match self
                .source
                .get(&format!("{ATTESTATIONS}{tar_sha}"), MAX_ATTESTATIONS, None)
            {
                Ok(Got::Body { bytes, .. }) => bytes,
                Ok(Got::NotFound) => return Err(Check::Unchecked(Unchecked::NoAttestation)),
                Ok(Got::NotModified) | Err(_) => {
                    return Err(Check::Unchecked(Unchecked::Unreachable));
                }
            };
        let list: Value =
            serde_json::from_slice(&body).map_err(|_| Check::Unchecked(Unchecked::Unreachable))?;
        let bundles: Vec<Vec<u8>> = list["attestations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| serde_json::to_vec(&a["bundle"]).ok())
            .take(16)
            .collect();
        if bundles.is_empty() {
            return Err(Check::Unchecked(Unchecked::NoAttestation));
        }
        // Kept beside the download, one per line, for root to verify again itself (ADR 0009).
        let mut lines = Vec::new();
        for b in &bundles {
            lines.extend_from_slice(b);
            lines.push(b'\n');
        }
        let dir = self.staging.join("dl").join(version.as_str());
        let _ = write_whole(&dir.join(ATTESTATIONS_FILE), &lines);
        let (Some(tar), Some(rj)) = (unhex(tar_sha), unhex(rj_sha)) else {
            return Err(Check::Tampered("a checksum that isn't SHA-256".into()));
        };
        // One bundle that verifies is enough; any rejection beats any "can't check".
        let mut rejected = None;
        let mut unsupported = false;
        for b in &bundles {
            match verify::verify(&trust, b, &tar, version) {
                Ok(_) => {
                    // release.json must be a subject of the same attestation.
                    let parsed = verify::parse(b).map_err(|f| Check::Tampered(f.to_string()))?;
                    return verify::check_dsse(&parsed, &rj).map_err(|_| {
                        Check::Tampered("release.json isn't among what was attested".into())
                    });
                }
                Err(verify::Fail::Unsupported(_) | verify::Fail::Unknown(_)) => unsupported = true,
                Err(f) => rejected = rejected.or(Some(f.to_string())),
            }
        }
        match rejected {
            Some(why) => Err(Check::Tampered(why)),
            None if unsupported => Err(Check::Unchecked(Unchecked::Unsupported)),
            None => Err(Check::Unchecked(Unchecked::NoAttestation)),
        }
    }
}

enum Check {
    Unchecked(Unchecked),
    Tampered(String),
}

/// Reading root's state, as the fetch unit may (it is world-readable and holds no secrets).
struct State;

impl State {
    fn read(path: &Path) -> Loaded {
        match std::fs::read(path) {
            Ok(b) if b.len() <= 64 * 1024 => state::State::load(Some(&b)),
            Ok(_) => Loaded::Keep(state::StateError::Unreadable),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::Fresh,
            Err(_) => Loaded::Keep(state::StateError::Unreadable),
        }
    }
}

/// The free bytes of the filesystem `dir` is on.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let s = rustix::fs::statvfs(dir).ok()?;
        Some(s.f_bavail.saturating_mul(s.f_frsize))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        None
    }
}
