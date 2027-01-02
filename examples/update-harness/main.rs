//! The updater's CI harness (D66, ADR 0009 "Testing it in CI"): a dev-only tool, never in a
//! release. It makes a test Sigstore and TUF repository and signs a fake release with them, for the
//! fake release server (`.github/scripts/fake_release_server.py`) to serve and a test build of
//! Den Dash (feature `updater-test-hooks`) to check like a real one.
//!
//! ```text
//! cargo run --example update-harness -- gen --release DIR --version V --out DIR [--now UNIX]
//! cargo run --example update-harness -- check --release DIR --version V --out DIR
//! ```
//!
//! `check` reads back what `gen` wrote, with Den Dash's own verifier and TUF client: every good
//! attestation verifies against `trust/trusted_root.json`, every wrong one fails on its identity, and
//! `tuf/` refreshes from `trust/root.json` to that same trust root, while `trust-expired/` can't.
//!
//! `--release` holds the fake release's assets (the tarballs, `release.json` and `SHA256SUMS`);
//! every file `SHA256SUMS` names is a subject of its attestation, as the release workflow attests
//! them. It writes, under `--out`:
//! - `trust/`: `root.json` (the TUF root to start from), `trusted_root.json` (the test pinned
//!   trust root) and `identity.json`: what `DEN_DASH_UPDATE_TEST_TRUST` names;
//! - `trust-expired/`: the same with a `root.json` already expired (the "pinned root past its
//!   expiry" case);
//! - `tls/`: `ca.pem` (`DEN_DASH_UPDATE_TEST_CA`), and the server's `server.pem` and `server-key.pem`;
//! - `tuf/`: the TUF repository, as `tuf-repo-cdn.sigstore.dev` serves its files;
//! - `attestations/good/<sha256>.json` and `attestations/wrong/<sha256>.json`: the attestations API's
//!   answer for each asset, signed as the release workflow and as another repository.

mod keys;
mod sigstore;
mod tls;
mod tuf_repo;

use std::path::{Path, PathBuf};

fn usage() -> ! {
    eprintln!(
        "usage: update-harness gen|check (--release DIR --version V)... --out DIR [--now UNIX]"
    );
    std::process::exit(2)
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).expect("make the directory");
    }
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

/// The files `SHA256SUMS` names, with their SHA-256.
/// A release's assets: each file's name and SHA-256.
type Subjects = Vec<(String, [u8; 32])>;

fn sums(release: &Path) -> Subjects {
    let text =
        std::fs::read_to_string(release.join("SHA256SUMS")).expect("the release's SHA256SUMS");
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let (hex, name) = l.split_once("  ").expect("a `<sha256>  <name>` line");
            let mut d = [0u8; 32];
            for (i, b) in d.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex");
            }
            (name.trim_start_matches('*').to_string(), d)
        })
        .collect()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_default();
    if cmd != "gen" && cmd != "check" {
        usage();
    }
    // One or more releases (each `--release` with the `--version` after it), signed with one set of
    // test keys: the `update run` cases serve several releases of the same version.
    let mut releases: Vec<PathBuf> = Vec::new();
    let mut versions: Vec<String> = Vec::new();
    let mut out = None;
    let mut now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        let v = it.next().unwrap_or_else(|| usage());
        match a.as_str() {
            "--release" => releases.push(PathBuf::from(v)),
            "--version" => versions.push(v.clone()),
            "--out" => out = Some(PathBuf::from(v)),
            "--now" => now = v.parse().unwrap_or_else(|_| usage()),
            _ => usage(),
        }
    }
    let Some(out) = out else { usage() };
    if releases.is_empty() || releases.len() != versions.len() {
        usage();
    }
    // Each release's assets, with the version they are attested for.
    let mut signed: Vec<(Subjects, String)> = releases
        .iter()
        .zip(&versions)
        .map(|(r, v)| (sums(r), v.clone()))
        .collect();
    signed.dedup();
    if cmd == "check" {
        for (subjects, version) in &signed {
            check(&out, subjects, version, now);
        }
        return;
    }

    // The keys' windows start a year back; the release was logged an hour ago.
    let store = sigstore::Sigstore::new(now - 365 * 86_400);
    let trusted_root = serde_json::to_vec_pretty(&store.trusted_root()).expect("JSON encodes");
    let repo = tuf_repo::Repo::new();
    let identity = serde_json::json!({
        "repo": "RobotDen/den-dash",
        "workflow": sigstore::WORKFLOW,
    });
    let identity = serde_json::to_vec_pretty(&identity).expect("JSON encodes");
    for (dir, expires) in [
        ("trust", now + 365 * 86_400),
        ("trust-expired", now - 86_400),
    ] {
        write(&out.join(dir).join("root.json"), &repo.first_root(expires));
        write(&out.join(dir).join("trusted_root.json"), &trusted_root);
        write(&out.join(dir).join("identity.json"), &identity);
    }
    for f in repo.files(&trusted_root, now + 30 * 86_400) {
        write(&out.join("tuf").join(&f.path), &f.bytes);
    }

    let t = tls::make(now - 3600);
    write(&out.join("tls/ca.pem"), t.ca_pem.as_bytes());
    write(&out.join("tls/server.pem"), t.server_pem.as_bytes());
    write(&out.join("tls/server-key.pem"), t.server_key_pem.as_bytes());

    let logged = now - 3600;
    let mut n = 0;
    for (subjects, version) in &signed {
        for (dir, who) in [
            ("good", sigstore::Identity::Release),
            ("wrong", sigstore::Identity::Wrong),
        ] {
            let bundle = store.bundle(subjects, version, who, logged);
            let answer = serde_json::to_vec(&sigstore::attestations_answer(&[bundle]))
                .expect("JSON encodes");
            for (_, d) in subjects {
                write(
                    &out.join("attestations")
                        .join(dir)
                        .join(format!("{}.json", keys::hex(d))),
                    &answer,
                );
            }
        }
        n += subjects.len();
    }
    println!(
        "update-harness: a test Sigstore and TUF repository, and {n} attested assets of {} release(s), in {}",
        signed.len(),
        out.display()
    );
}

/// The files of `dir`, by path under it, for the TUF client.
struct Dir(PathBuf);

impl den_dash::update::tuf::Fetch for Dir {
    fn get(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(self.0.join(path)) {
            Ok(b) if b.len() <= max => Ok(Some(b)),
            Ok(_) => Err(format!("{path} is too large")),
            Err(_) => Ok(None),
        }
    }
}

/// `check`: what `gen` wrote, read back with Den Dash's own verifier and TUF client.
fn check(out: &Path, subjects: &[(String, [u8; 32])], version: &str, now: i64) {
    use den_dash::update::{trust::TrustedRoot, tuf, verify};
    let read = |p: &str| std::fs::read(out.join(p)).unwrap_or_else(|e| panic!("read {p}: {e}"));
    let trusted = read("trust/trusted_root.json");
    let trust = TrustedRoot::parse(&trusted).expect("the test trust root parses");
    for (name, d) in subjects {
        for (dir, good) in [("good", true), ("wrong", false)] {
            let answer: serde_json::Value =
                serde_json::from_slice(&read(&format!("attestations/{dir}/{}.json", keys::hex(d))))
                    .expect("the attestations answer is JSON");
            let bundle = serde_json::to_vec(&answer["attestations"][0]["bundle"]).expect("JSON");
            let got = verify::verify(&trust, &bundle, d, version);
            match (good, &got) {
                (true, Ok(_)) | (false, Err(verify::Fail::Identity(_))) => {}
                _ => panic!("{name} ({dir}): {got:?}"),
            }
        }
    }
    let r = tuf::refresh(
        &read("trust/root.json"),
        tuf::Seen::default(),
        &Dir(out.join("tuf")),
        now,
    )
    .expect("the test TUF repository refreshes");
    assert_eq!(
        r.trusted_root, trusted,
        "the TUF target is the test trust root"
    );
    let expired = read("trust-expired/root.json");
    assert!(
        !tuf::root_current(&expired, now),
        "trust-expired's root is current"
    );
    println!(
        "update-harness: {} assets' attestations verify (the wrong identity's fail), and the TUF repository refreshes",
        subjects.len()
    );
}
