//! `den-dash update fetch` (D66, ADR 0009): which release it takes, what it downloads and checks, and
//! the outcome it leaves for root, through a source of files instead of the network.

use den_dash::update::fetch::{self, Candidate, Fetcher, Kind, Outcome, Unchecked};
use den_dash::update::net::{Got, NetError, Source};
use den_dash::update::state::{self, Channel, Mode, Reason, Version};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;

/// 2027-01-02T03:00:00Z: the real TUF metadata in the fixtures is current.
const NOW: i64 = 1_798_858_800;
const RUNNING: &str = "0.1.0-beta.33";
const NEW: &str = "0.1.0-beta.99";
const RELEASES: &str = "https://api.github.com/repos/RobotDen/den-dash/releases?per_page=20";

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/update/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[derive(Default)]
struct Files {
    files: RefCell<HashMap<String, Vec<u8>>>,
    etags: RefCell<HashMap<String, String>>,
    asked: RefCell<Vec<String>>,
}

impl Source for Files {
    fn get(&self, url: &str, max: usize, etag: Option<&str>) -> Result<Got, NetError> {
        self.asked.borrow_mut().push(url.to_string());
        if let (Some(e), Some(have)) = (etag, self.etags.borrow().get(url))
            && e == have
        {
            return Ok(Got::NotModified);
        }
        match self.files.borrow().get(url) {
            Some(b) if b.len() > max => Err(NetError::TooLarge),
            Some(b) => Ok(Got::Body {
                bytes: b.clone(),
                etag: self.etags.borrow().get(url).cloned(),
            }),
            None => Ok(Got::NotFound),
        }
    }
}

fn release(tag: &str, pre: bool, published: &str, size: u64) -> Value {
    json!({ "tag_name": tag, "draft": false, "prerelease": pre, "published_at": published,
            "body": format!("\n  {tag}: what changed\nmore"),
            "assets": [{ "name": fetch::tarball_name(), "size": size }, { "name": "SHA256SUMS", "size": 100 }] })
}

/// A repository with one new release, `NEW`, whose tarball is `tar`, and Sigstore's TUF files.
fn repo(tar: &[u8], attestations: Option<Value>) -> Files {
    let f = Files::default();
    let base = format!("https://github.com/RobotDen/den-dash/releases/download/v{NEW}/");
    let rj = json!({ "version": NEW, "schema": 34, "steps": null }).to_string();
    let sums = format!(
        "{}  {}\n{}  release.json\n",
        hex(tar),
        fetch::tarball_name(),
        hex(rj.as_bytes())
    );
    let list = json!([
        release(
            &format!("v{NEW}"),
            true,
            "2027-01-02T01:00:00Z",
            tar.len() as u64
        ),
        release("v0.1.0-beta.33", true, "2027-01-02T00:00:00Z", 10),
    ]);
    let mut m = f.files.borrow_mut();
    m.insert(RELEASES.into(), list.to_string().into_bytes());
    m.insert(format!("{base}SHA256SUMS"), sums.into_bytes());
    m.insert(format!("{base}release.json"), rj.into_bytes());
    m.insert(format!("{base}{}", fetch::tarball_name()), tar.to_vec());
    if let Some(a) = attestations {
        m.insert(
            format!(
                "https://api.github.com/repos/RobotDen/den-dash/attestations/sha256:{}",
                hex(tar)
            ),
            a.to_string().into_bytes(),
        );
    }
    for (path, name) in [
        ("timestamp.json", "timestamp.json"),
        ("166.snapshot.json", "166.snapshot.json"),
        ("14.targets.json", "14.targets.json"),
    ] {
        m.insert(
            format!("https://tuf-repo-cdn.sigstore.dev/{path}"),
            fixture(name),
        );
    }
    m.insert(
        "https://tuf-repo-cdn.sigstore.dev/targets/6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.trusted_root.json".into(),
        fixture("6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66.trusted_root.json"),
    );
    drop(m);
    f
}

fn real_bundle() -> Value {
    serde_json::from_slice(&fixture("beta33-x86_64.bundle.json")).unwrap()
}

fn with_state(dir: &Path, mode: Mode, skipped: &[&str]) {
    let mut s = state::State {
        mode,
        channel: Channel::Prerelease,
        ..Default::default()
    };
    s.skipped = skipped
        .iter()
        .map(|x| state::Skipped {
            version: v(x),
            reason: Reason::NoAnswer,
            text: "no".into(),
        })
        .collect();
    std::fs::write(dir.join("state.json"), s.to_file()).unwrap();
}

fn run(dir: &Path, f: &Files, now: i64, free: u64) -> Outcome {
    let free = move |_: &Path| Some(free);
    let fetcher = Fetcher {
        staging: dir.join("staging"),
        state: dir.join("state.json"),
        source: f,
        running: v(RUNNING),
        channel: Channel::Prerelease,
        now,
        free: &free,
    };
    std::fs::create_dir_all(dir.join("staging")).unwrap();
    let out = fetcher.run();
    // What root reads is what was returned.
    let written = std::fs::read(dir.join("staging").join(fetch::RESULT_FILE)).unwrap();
    assert_eq!(Outcome::parse(&written), Some(out.clone()));
    assert_eq!(out.channel, Channel::Prerelease);
    out
}

const GB: u64 = 1 << 30;

#[test]
fn off_asks_nothing_and_nothing_newer_is_none() {
    let d = tempfile::tempdir().unwrap();
    let f = repo(b"tar", None);
    with_state(d.path(), Mode::Off, &[]);
    assert_eq!(run(d.path(), &f, NOW, GB).outcome, Kind::Off);
    assert!(f.asked.borrow().is_empty());
    // Skipped, the only newer one: nothing to take.
    with_state(d.path(), Mode::Notify, &[NEW]);
    assert_eq!(run(d.path(), &f, NOW, GB).outcome, Kind::None);
}

#[test]
fn which_release_is_taken() {
    let running = v("0.1.0-beta.9");
    let list = json!([
        release("v0.1.0-beta.10", true, "2027-01-02T00:00:00Z", 5),
        release("v0.1.0-beta.11", true, "2027-01-02T02:45:00Z", 5),
        release("v0.1.0", false, "2027-01-01T00:00:00Z", 5),
        release("nightly", true, "2027-01-01T00:00:00Z", 5),
        { "tag_name": "v0.2.0", "draft": true, "prerelease": false, "published_at": "2027-01-01T00:00:00Z", "assets": [] },
        { "tag_name": "v0.3.0", "prerelease": false, "published_at": "2027-01-01T00:00:00Z", "assets": [{ "name": "other.tar.gz", "size": 1 }] },
    ])
    .to_string();
    let pick = |channel, skipped: &[Version]| {
        fetch::choose(list.as_bytes(), channel, &running, skipped, NOW)
            .unwrap()
            .map(|c: Candidate| c.version.to_string())
    };
    // beta.11 is too fresh (15 minutes), v0.2.0 a draft, v0.3.0 has no tarball for this machine,
    // "nightly" isn't a release tag: the full release v0.1.0 is the newest.
    assert_eq!(pick(Channel::Prerelease, &[]).as_deref(), Some("0.1.0"));
    assert_eq!(pick(Channel::Stable, &[]).as_deref(), Some("0.1.0"));
    assert_eq!(
        pick(Channel::Prerelease, &[v("0.1.0")]).as_deref(),
        Some("0.1.0-beta.10")
    );
    assert_eq!(pick(Channel::Stable, &[v("0.1.0")]), None);
    // Never a downgrade, nor the running version again.
    let old = fetch::choose(list.as_bytes(), Channel::Prerelease, &v("0.2.0"), &[], NOW).unwrap();
    assert_eq!(old, None);
    assert!(fetch::choose(b"{", Channel::Stable, &running, &[], NOW).is_err());
}

#[test]
fn a_bundle_for_another_release_is_tampering_and_the_version_is_skipped() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    // The real v0.1.0-beta.33 bundle, offered for a tarball it doesn't cover and another version.
    let f = repo(
        b"a tarball",
        Some(json!({ "attestations": [{ "bundle": real_bundle() }] })),
    );
    let out = run(d.path(), &f, NOW, GB);
    assert_eq!(out.outcome, Kind::Failed);
    let t = out.tampered.unwrap();
    assert_eq!((t.version, t.reason), (v(NEW), Reason::ProvenanceFailed));
    assert!(out.available.is_none());
}

#[test]
fn what_can_t_be_checked_is_found_but_not_verified() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    // No attestation for it.
    let f = repo(b"a tarball", None);
    let out = run(d.path(), &f, NOW, GB);
    let a = out.available.unwrap();
    assert_eq!(
        (a.verified, a.unchecked),
        (false, Some(Unchecked::NoAttestation))
    );
    assert_eq!(
        (a.version.as_str(), a.schema, a.steps.as_deref()),
        (NEW, Some(34), None)
    );
    assert_eq!(a.sha256, hex(b"a tarball"));
    assert_eq!(a.notes, format!("v{NEW}: what changed"));
    assert_eq!(
        std::fs::read(
            d.path()
                .join("staging/dl")
                .join(NEW)
                .join(fetch::tarball_name())
        )
        .unwrap(),
        b"a tarball"
    );
    // A bundle in a format this version doesn't read.
    let mut b = real_bundle();
    b["mediaType"] = json!("application/vnd.dev.sigstore.bundle.v0.9+json");
    let f = repo(
        b"a tarball",
        Some(json!({ "attestations": [{ "bundle": b }] })),
    );
    let a = run(d.path(), &f, NOW, GB).available.unwrap();
    assert_eq!(
        (a.verified, a.unchecked),
        (false, Some(Unchecked::Unsupported))
    );
    // A rejection beats a can't-check.
    let mut b2 = real_bundle();
    b2["mediaType"] = json!("application/vnd.dev.sigstore.bundle.v0.9+json");
    let f = repo(
        b"a tarball",
        Some(json!({ "attestations": [{ "bundle": b2 }, { "bundle": real_bundle() }] })),
    );
    assert_eq!(
        run(d.path(), &f, NOW, GB).tampered.unwrap().reason,
        Reason::ProvenanceFailed
    );
}

#[test]
fn the_trust_root_is_kept_while_its_root_is_current_and_then_can_t_be_used() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    // Sigstore's TUF host down: the pinned trust root is used, and the check goes on (to the
    // attestation, which isn't there).
    let f = repo(b"a tarball", None);
    f.files
        .borrow_mut()
        .retain(|k, _| !k.starts_with("https://tuf-repo-cdn"));
    let a = run(d.path(), &f, NOW, GB).available.unwrap();
    assert_eq!(a.unchecked, Some(Unchecked::NoAttestation));
    // After the pinned root's expiry (2027-04-22), with no refresh: it can't check.
    let may = 1_808_956_800; // 2027-04-29T00:00:00Z
    let list = json!([release(&format!("v{NEW}"), true, "2027-04-25T00:00:00Z", 9)]).to_string();
    f.files
        .borrow_mut()
        .insert(RELEASES.into(), list.into_bytes());
    let out = run(d.path(), &f, may + 3600, GB);
    let a = out.available.clone().unwrap_or_else(|| panic!("{out:?}"));
    assert_eq!(a.unchecked, Some(Unchecked::TrustExpired));
    assert!(!a.verified);
}

#[test]
fn a_download_that_doesn_t_match_twice_is_skipped() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    let f = repo(b"a tarball", None);
    let url = format!(
        "https://github.com/RobotDen/den-dash/releases/download/v{NEW}/{}",
        fetch::tarball_name()
    );
    f.files.borrow_mut().insert(url, b"something else".to_vec());
    let out = run(d.path(), &f, NOW, GB);
    assert_eq!(
        (out.outcome, out.reason),
        (Kind::Failed, Some(Reason::ChecksumOnce))
    );
    assert!(out.tampered.is_none());
    let out = run(d.path(), &f, NOW, GB);
    assert_eq!(out.tampered.unwrap().reason, Reason::ChecksumTwice);
    // Nothing that didn't match is kept.
    assert!(
        !d.path()
            .join("staging/dl")
            .join(NEW)
            .join(fetch::tarball_name())
            .exists()
    );
}

#[test]
fn a_release_whose_files_don_t_fit_together_or_no_space_stops_before_the_tarball() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    let f = repo(b"a tarball", None);
    let base = format!("https://github.com/RobotDen/den-dash/releases/download/v{NEW}/");
    // release.json naming another version (summed as such).
    let rj = json!({ "version": "0.1.0-beta.98", "schema": 34, "steps": null }).to_string();
    let sums = format!(
        "{}  {}\n{}  release.json\n",
        hex(b"a tarball"),
        fetch::tarball_name(),
        hex(rj.as_bytes())
    );
    f.files
        .borrow_mut()
        .insert(format!("{base}release.json"), rj.into_bytes());
    f.files
        .borrow_mut()
        .insert(format!("{base}SHA256SUMS"), sums.into_bytes());
    assert_eq!(run(d.path(), &f, NOW, GB).reason, Some(Reason::BadRelease));
    // Too little space: nothing downloaded.
    let f = repo(b"a tarball", None);
    let out = run(d.path(), &f, NOW, 1000);
    assert_eq!(out.reason, Some(Reason::NoSpace));
    assert!(!f.asked.borrow().iter().any(|u| u.ends_with(".tar.gz")));
    // GitHub unreachable.
    let f = Files::default();
    assert_eq!(run(d.path(), &f, NOW, GB).reason, Some(Reason::Unreachable));
}

#[test]
fn the_releases_list_is_asked_with_its_etag() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Notify, &[]);
    let f = repo(b"a tarball", None);
    f.etags
        .borrow_mut()
        .insert(RELEASES.into(), "\"abc\"".into());
    assert_eq!(run(d.path(), &f, NOW, GB).outcome, Kind::Available);
    // Unchanged: answered 304, the cached list is used.
    f.files.borrow_mut().remove(RELEASES);
    assert_eq!(run(d.path(), &f, NOW, GB).outcome, Kind::Available);
}

#[test]
fn root_reads_the_outcome_strictly() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Notify, &[]);
    let f = repo(b"a tarball", None);
    let out = run(d.path(), &f, NOW, GB);
    let mut j: Value = serde_json::to_value(&out).unwrap();
    j["extra"] = json!(1);
    assert_eq!(Outcome::parse(j.to_string().as_bytes()), None);
    let mut j: Value = serde_json::to_value(&out).unwrap();
    j["format"] = json!(2);
    assert_eq!(Outcome::parse(j.to_string().as_bytes()), None);
    let mut j: Value = serde_json::to_value(&out).unwrap();
    j["available"]["version"] = json!("../x");
    assert_eq!(Outcome::parse(j.to_string().as_bytes()), None);
    // Nested too (#290 review, n2).
    let mut j: Value = serde_json::to_value(&out).unwrap();
    j["available"]["extra"] = json!(1);
    assert_eq!(Outcome::parse(j.to_string().as_bytes()), None);
}

/// `NEW`'s release.json replaced by `rj`, summed as such.
fn set_release_json(f: &Files, tar: &[u8], rj: &str) {
    let base = format!("https://github.com/RobotDen/den-dash/releases/download/v{NEW}/");
    let sums = format!(
        "{}  {}\n{}  release.json\n",
        hex(tar),
        fetch::tarball_name(),
        hex(rj.as_bytes())
    );
    let mut m = f.files.borrow_mut();
    m.insert(format!("{base}release.json"), rj.as_bytes().to_vec());
    m.insert(format!("{base}SHA256SUMS"), sums.into_bytes());
}

#[test]
fn release_json_is_read_strictly_and_never_read_as_no_steps() {
    let tar = b"a tarball";
    // Steps a string: held for the operator. Fields it doesn't know: ignored.
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    let f = repo(tar, None);
    set_release_json(
        &f,
        tar,
        &json!({ "version": NEW, "schema": 34, "steps": "run kiosk-setup.sh again", "later": 1 })
            .to_string(),
    );
    let out = run(d.path(), &f, NOW, GB);
    let found = out.available.expect("found");
    assert_eq!(found.steps.as_deref(), Some("run kiosk-setup.sh again"));
    assert_eq!(found.schema, Some(34));
    // Steps absent or null: none.
    for rj in [
        json!({ "version": NEW, "schema": 34 }),
        json!({ "version": NEW, "schema": 34, "steps": null, "min_updater": null }),
    ] {
        let d = tempfile::tempdir().unwrap();
        with_state(d.path(), Mode::Automatic, &[]);
        let f = repo(tar, None);
        set_release_json(&f, tar, &rj.to_string());
        let out = run(d.path(), &f, NOW, GB);
        assert_eq!(out.available.expect("found").steps, None, "{rj}");
    }
    // Anything else is a release it can't read: never `available` with no steps.
    for rj in [
        json!({ "version": NEW, "schema": 34, "steps": ["x"] }),
        json!({ "version": NEW, "schema": 34, "steps": 1 }),
        json!({ "version": NEW, "schema": 34, "steps": true }),
        json!({ "version": NEW, "schema": 34, "steps": { "a": "b" } }),
        json!({ "version": NEW, "schema": "34", "steps": null }),
        json!({ "version": NEW, "schema": 4_294_967_296_u64, "steps": null }),
        json!({ "version": NEW, "steps": null }),
        json!({ "version": NEW, "schema": 34, "steps": null, "min_updater": "latest" }),
        json!({ "version": NEW, "schema": 34, "steps": null, "min_updater": 1 }),
        json!([NEW, 34, null]),
        json!([NEW, null, 34]),
    ] {
        let d = tempfile::tempdir().unwrap();
        with_state(d.path(), Mode::Automatic, &[]);
        let f = repo(tar, None);
        set_release_json(&f, tar, &rj.to_string());
        let out = run(d.path(), &f, NOW, GB);
        assert_eq!(
            (out.outcome, out.reason, out.available.is_some()),
            (Kind::Failed, Some(Reason::BadRelease), false),
            "{rj}"
        );
    }
    // A key given twice is refused too.
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    let f = repo(tar, None);
    set_release_json(
        &f,
        tar,
        &format!(r#"{{"version":"{NEW}","schema":34,"steps":"x","steps":null}}"#),
    );
    assert_eq!(run(d.path(), &f, NOW, GB).reason, Some(Reason::BadRelease));
}

#[test]
fn stable_never_takes_a_pre_release_version_even_unmarked() {
    let list = json!([release("v0.4.0-rc.1", false, "2027-01-01T00:00:00Z", 5)]).to_string();
    let running = v("0.1.0");
    assert_eq!(
        fetch::choose(list.as_bytes(), Channel::Stable, &running, &[], NOW).unwrap(),
        None
    );
    assert!(
        fetch::choose(list.as_bytes(), Channel::Prerelease, &running, &[], NOW)
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_download_that_matched_resets_the_mismatch_count() {
    let d = tempfile::tempdir().unwrap();
    with_state(d.path(), Mode::Automatic, &[]);
    let url = format!(
        "https://github.com/RobotDen/den-dash/releases/download/v{NEW}/{}",
        fetch::tarball_name()
    );
    let tarball = d
        .path()
        .join("staging/dl")
        .join(NEW)
        .join(fetch::tarball_name());
    let f = repo(b"a tarball", None);
    f.files
        .borrow_mut()
        .insert(url.clone(), b"something else".to_vec());
    assert_eq!(
        run(d.path(), &f, NOW, GB).reason,
        Some(Reason::ChecksumOnce)
    );
    // A good download, then (the tarball gone) one more mismatch: once again, not twice.
    f.files
        .borrow_mut()
        .insert(url.clone(), b"a tarball".to_vec());
    assert!(run(d.path(), &f, NOW, GB).reason != Some(Reason::ChecksumOnce));
    std::fs::remove_file(&tarball).unwrap();
    f.files.borrow_mut().insert(url, b"something else".to_vec());
    let out = run(d.path(), &f, NOW, GB);
    assert_eq!(out.reason, Some(Reason::ChecksumOnce));
    assert!(out.tampered.is_none());
}
