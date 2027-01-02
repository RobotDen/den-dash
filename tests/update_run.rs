//! `den-dash update run` (D66, ADR 0009): the root half's decisions and steps, on real directories
//! with a fake system: a clock, a fetch unit that leaves a result, and a service whose binary is a
//! text file naming its version.
#![cfg(target_os = "linux")]

use den_dash::update::run::{self, Paths, Sys, Updater, Verdict};
use den_dash::update::state::{Channel, LineKind, Phase, Reason, State, Step, Version};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

const OLD: &str = "0.1.0-beta.40";
const NEW: &str = "0.1.0-beta.41";
const T0: i64 = 1_800_000_000;
const SCHEMA: u32 = 50;

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// A "binary": a file that says its version, and how it behaves.
fn binary(version: &str, how: &str) -> Vec<u8> {
    format!("den-dash {version}\n{how}\n").into_bytes()
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// What the fake fetch unit leaves.
#[derive(Clone)]
enum Fetch {
    /// Exits non-zero, writes nothing.
    Fails,
    /// Writes nothing (as a skipped unit would), exit 0.
    Skipped,
    /// Writes this result (its `at` and `channel` filled in unless set).
    Result(Value),
}

struct Fake {
    dir: PathBuf,
    clock: Cell<i64>,
    fetch: RefCell<Fetch>,
    /// The service: running, and the binary it was started from.
    running: RefCell<Option<Vec<u8>>>,
    exports: RefCell<Vec<PathBuf>>,
    restores: RefCell<Vec<PathBuf>>,
    notices: RefCell<Vec<String>>,
    fetched: Cell<u32>,
    /// The mode state.json said when the fetch ran (what the fetch unit reads).
    fetch_saw_mode: RefCell<Option<String>>,
    /// The free bytes of a directory, where a test sets them (elsewhere: it can't tell).
    free: RefCell<std::collections::HashMap<PathBuf, u64>>,
}

impl Fake {
    fn paths(&self) -> Paths {
        Paths {
            state_dir: self.dir.join("state"),
            web_dir: self.dir.join("web"),
            staging: self.dir.join("staging"),
            bin: self.dir.join("bin/den-dash"),
            busy: self.dir.join("run/busy"),
        }
    }

    fn bin(&self) -> Vec<u8> {
        std::fs::read(self.dir.join("bin/den-dash")).unwrap()
    }
}

fn says(b: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(b);
    s.lines()
        .next()?
        .strip_prefix("den-dash ")
        .map(str::to_string)
}

impl Sys for Fake {
    fn now(&self) -> i64 {
        self.clock.get()
    }
    fn sleep(&self, secs: u64) {
        self.clock.set(self.clock.get() + secs as i64);
    }
    fn fetch(&self, channel: Channel) -> Result<(), String> {
        self.fetched.set(self.fetched.get() + 1);
        *self.fetch_saw_mode.borrow_mut() = std::fs::read(self.dir.join("state/state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["mode"].as_str().map(str::to_string));
        match self.fetch.borrow().clone() {
            Fetch::Fails => Err("exited 1".into()),
            Fetch::Skipped => Ok(()),
            Fetch::Result(mut r) => {
                if r.get("at").is_none() {
                    r["at"] = json!(self.now());
                }
                if r.get("channel").is_none() {
                    r["channel"] = serde_json::to_value(channel).unwrap();
                }
                std::fs::write(self.dir.join("staging/result.json"), r.to_string()).unwrap();
                self.clock.set(self.clock.get() + 5);
                Ok(())
            }
        }
    }
    fn active(&self) -> bool {
        self.running.borrow().is_some()
    }
    fn service(&self, verb: &str) -> Result<(), String> {
        let bin = self.bin();
        let starts = !String::from_utf8_lossy(&bin).contains("won't-start");
        *self.running.borrow_mut() = match verb {
            "stop" => None,
            _ => starts.then_some(bin),
        };
        Ok(())
    }
    fn ready_version(&self) -> Option<String> {
        let r = self.running.borrow();
        let b = r.as_ref()?;
        if String::from_utf8_lossy(b).contains("no-answer") {
            return None;
        }
        says(b)
    }
    fn version_of(&self, bin: &Path) -> Option<String> {
        says(&std::fs::read(bin).ok()?)
    }
    fn self_test(&self, bin: &Path) -> bool {
        !String::from_utf8_lossy(&std::fs::read(bin).unwrap()).contains("broken-self-test")
    }
    fn export(&self, to: &Path) -> Result<(), String> {
        std::fs::write(to, b"an export").map_err(|e| e.to_string())?;
        self.exports.borrow_mut().push(to.to_path_buf());
        self.clock.set(self.clock.get() + 1);
        Ok(())
    }
    fn restore(&self, from: &Path) -> Result<(), String> {
        self.restores.borrow_mut().push(from.to_path_buf());
        Ok(())
    }
    fn unpack(&self, mut tarball: File, into: &Path) -> Result<(), String> {
        // The fake "tarball" is the binary itself.
        let mut b = Vec::new();
        tarball.read_to_end(&mut b).map_err(|e| e.to_string())?;
        std::fs::write(into.join("den-dash"), b).map_err(|e| e.to_string())
    }
    fn verify_bundle(&self, bundles: &Path, file: &Path, _version: &Version) -> Verdict {
        // The fake bundle file: the digests it vouches for, or "cantcheck".
        let b = std::fs::read_to_string(bundles).unwrap();
        if b.contains("cantcheck") {
            return Verdict::CantCheck;
        }
        let sha = hex(&std::fs::read(file).unwrap());
        if b.lines().any(|l| l == sha) {
            Verdict::Verified
        } else {
            Verdict::Rejected
        }
    }
    fn notice(&self, text: &str) {
        self.notices.borrow_mut().push(text.to_string());
    }
    fn free(&self, path: &Path) -> Option<u64> {
        self.free.borrow().get(path).copied()
    }
}

/// A machine with `OLD` installed and running, and the web app's settings.
fn machine(mode: &str) -> (tempfile::TempDir, Fake) {
    let d = tempfile::tempdir().unwrap();
    for sub in ["state", "web", "staging", "bin", "run"] {
        std::fs::create_dir_all(d.path().join(sub)).unwrap();
    }
    std::fs::write(d.path().join("bin/den-dash"), binary(OLD, "")).unwrap();
    std::fs::write(
        d.path().join("web/update-settings.json"),
        format!(r#"{{"channel":"prerelease","mode":"{mode}"}}"#),
    )
    .unwrap();
    let fake = Fake {
        dir: d.path().to_path_buf(),
        clock: Cell::new(T0),
        fetch: RefCell::new(Fetch::Skipped),
        running: RefCell::new(Some(binary(OLD, ""))),
        exports: RefCell::default(),
        restores: RefCell::default(),
        notices: RefCell::default(),
        fetched: Cell::new(0),
        fetch_saw_mode: RefCell::default(),
        free: RefCell::default(),
    };
    quiet(&fake);
    (d, fake)
}

fn quiet(f: &Fake) {
    std::fs::write(
        f.dir.join("run/busy"),
        json!({ "written": f.now(), "busy": [] }).to_string(),
    )
    .unwrap();
}

/// `NEW` found and downloaded: its "tarball" is `bin`.
fn offer(f: &Fake, bin: &[u8], verified: bool, steps: Option<&str>, schema: u32) {
    offer_version(f, NEW, bin, verified, steps, schema);
}

/// `version` found and downloaded, as the fetch unit leaves it: the tarball, `SHA256SUMS`,
/// `release.json` and the bundles (here, the digests they vouch for), and its result.
fn offer_version(
    f: &Fake,
    version: &str,
    bin: &[u8],
    verified: bool,
    steps: Option<&str>,
    schema: u32,
) {
    let dl = f.dir.join("staging/dl").join(version);
    std::fs::create_dir_all(&dl).unwrap();
    let name = den_dash::update::fetch::tarball_name();
    let rj = json!({ "version": version, "schema": schema, "steps": steps }).to_string();
    std::fs::write(dl.join(&name), bin).unwrap();
    std::fs::write(dl.join("release.json"), &rj).unwrap();
    std::fs::write(
        dl.join("SHA256SUMS"),
        format!(
            "{}  {name}\n{}  release.json\n",
            hex(bin),
            hex(rj.as_bytes())
        ),
    )
    .unwrap();
    let vouched = if verified {
        format!("{}\n{}\n", hex(bin), hex(rj.as_bytes()))
    } else {
        "cantcheck\n".into()
    };
    std::fs::write(dl.join("attestations.jsonl"), vouched).unwrap();
    *f.fetch.borrow_mut() = Fetch::Result(json!({
        "format": 1, "running": OLD, "outcome": "available",
        "available": { "version": version, "notes": "what changed", "tarball": name, "sha256": hex(bin),
                       "steps": steps, "schema": schema, "min_updater": null, "verified": verified,
                       "unchecked": if verified { Value::Null } else { json!("no_attestation") } },
        "tampered": null, "reason": null, "text": null,
    }));
}

/// A run by the binary of `version`, at `schema`.
fn run_as(f: &Fake, version: &str, schema: u32) -> String {
    Updater {
        paths: f.paths(),
        sys: f,
        running: v(version),
        schema,
    }
    .run()
    .unwrap()
}

fn run(f: &Fake) -> String {
    Updater {
        paths: f.paths(),
        sys: f,
        running: v(&says(&f.bin()).unwrap()),
        schema: SCHEMA,
    }
    .run()
    .unwrap()
}

fn state(f: &Fake) -> State {
    State::parse(&std::fs::read(f.dir.join("state/state.json")).unwrap()).unwrap()
}

fn request(f: &Fake, word: &str) {
    std::fs::write(f.dir.join("web/update-request"), word).unwrap();
}

#[test]
fn automatic_installs_a_verified_release_and_keeps_the_old_one() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let said = run(&f);
    assert_eq!(said, format!("Den Dash updated to v{NEW} (from v{OLD})"));
    assert_eq!(says(&f.bin()).as_deref(), Some(NEW));
    assert_eq!(
        says(&std::fs::read(f.dir.join("bin/den-dash.prev")).unwrap()).as_deref(),
        Some(OLD)
    );
    let st = state(&f);
    assert_eq!(st.installed.unwrap().version, v(NEW));
    assert_eq!(st.phase, None);
    assert_eq!(st.available, None);
    let l = st.lines.last().unwrap();
    assert_eq!((l.kind, l.reason), (LineKind::Installed, None));
    assert_eq!(f.exports.borrow().len(), 1);
    assert!(f.notices.borrow().contains(&said));
    // The staged copy is gone.
    assert!(!f.dir.join("state/stage").join(NEW).exists());
}

#[test]
fn can_t_check_never_installs_even_when_asked() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), false, None, SCHEMA);
    request(&f, "install");
    let said = run(&f);
    assert!(
        said.starts_with(&format!("can't check where v{NEW} came from")),
        "{said}"
    );
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    let st = state(&f);
    assert!(!st.available.unwrap().verified);
    assert_eq!(st.lines.last().unwrap().reason, Some(Reason::Unverified));
    assert!(f.exports.borrow().is_empty());
}

#[test]
fn steps_hold_it_once_until_install_now() {
    let (_d, f) = machine("automatic");
    offer(
        &f,
        &binary(NEW, ""),
        true,
        Some("run kiosk-setup.sh again"),
        SCHEMA,
    );
    let said = run(&f);
    assert!(said.contains("is held: it has steps for you"), "{said}");
    f.clock.set(f.now() + 3600);
    run(&f);
    let st = state(&f);
    assert_eq!(
        st.lines
            .iter()
            .filter(|l| l.reason == Some(Reason::Steps))
            .count(),
        1
    );
    assert_eq!(st.available.as_ref().unwrap().held, Some(Reason::Steps));
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // Install now: installed, steps and all.
    f.clock.set(f.now() + 3600);
    quiet(&f);
    request(&f, "install");
    assert!(run(&f).starts_with("Den Dash updated"));
    assert_eq!(says(&f.bin()).as_deref(), Some(NEW));
    assert!(!f.dir.join("web/update-request").exists());
}

#[test]
fn tell_me_only_and_off() {
    let (_d, f) = machine("notify");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    assert_eq!(run(&f), format!("v{NEW} is available"));
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    let (_d, f) = machine("off");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    assert_eq!(run(&f), "off");
    assert_eq!(f.fetched.get(), 0);
}

#[test]
fn a_release_that_doesn_t_answer_is_rolled_back_and_skipped() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, "no-answer"), true, None, SCHEMA);
    let said = run(&f);
    assert_eq!(
        said,
        format!("Den Dash v{NEW} didn't start; back on v{OLD}")
    );
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    let st = state(&f);
    assert_eq!(st.phase, None);
    assert_eq!(st.skipped[0].version, v(NEW));
    assert_eq!(st.skipped[0].reason, Reason::NoAnswer);
    assert_eq!(st.lines.last().unwrap().kind, LineKind::RolledBack);
    assert!(f.restores.borrow().is_empty(), "same schema: no restore");
}

#[test]
fn a_release_that_migrated_is_rolled_back_with_its_export_restored() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, "no-answer"), true, None, SCHEMA + 1);
    let said = run(&f);
    assert!(said.contains("(restored the export from "), "{said}");
    assert_eq!(
        f.restores.borrow().as_slice(),
        f.exports.borrow().as_slice()
    );
}

#[test]
fn a_failed_self_test_or_a_binary_that_won_t_start() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, "broken-self-test"), true, None, SCHEMA);
    run(&f);
    let st = state(&f);
    assert_eq!(st.skipped[0].reason, Reason::SelfTestFailed);
    assert_eq!(st.skipped[0].text, "its updater failed its self-test");
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));

    let (_d, f) = machine("automatic");
    offer(&f, b"not a binary at all", true, None, SCHEMA);
    let said = run(&f);
    assert!(said.contains("didn't start; still on"), "{said}");
    assert_eq!(state(&f).skipped[0].reason, Reason::WontStart);
    assert!(
        !f.dir.join("bin/den-dash.prev").exists(),
        "nothing was swapped"
    );
}

#[test]
fn the_old_version_not_coming_back_needs_a_person() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, "no-answer"), true, None, SCHEMA);
    // The old binary won't start either.
    std::fs::write(f.dir.join("bin/den-dash"), binary(OLD, "won't-start")).unwrap();
    let said = run(&f);
    assert!(said.contains("a person is needed"), "{said}");
    let st = state(&f);
    assert_eq!(st.phase, None, "it doesn't try again");
    assert_eq!(
        st.lines.last().unwrap().reason,
        Some(Reason::RollbackFailed)
    );
}

#[test]
fn it_waits_for_a_quiet_moment_up_to_six_hours() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    std::fs::write(
        f.dir.join("run/busy"),
        json!({ "written": f.now(), "busy": ["timer"] }).to_string(),
    )
    .unwrap();
    // Busy, then stale (the clock moves on and nothing rewrites it): busy while active.
    let said = run(&f);
    assert!(said.contains("has been busy"), "{said}");
    assert_eq!(
        state(&f).lines.last().unwrap().reason,
        Some(Reason::BusyTimeout)
    );
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    assert!(f.now() >= T0 + 6 * 3600);
    // Quiet: it goes ahead.
    quiet(&f);
    assert!(run(&f).starts_with("Den Dash updated"));
    // Stale while the service is stopped: nothing to interrupt.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    std::fs::write(
        f.dir.join("run/busy"),
        json!({ "written": 1, "busy": ["timer"] }).to_string(),
    )
    .unwrap();
    *f.running.borrow_mut() = None;
    assert!(run(&f).starts_with("Den Dash updated"));
}

#[test]
fn only_this_run_s_result_for_this_channel_is_used() {
    let (_d, f) = machine("automatic");
    *f.fetch.borrow_mut() = Fetch::Fails;
    assert!(run(&f).starts_with("the check didn't run"));
    // A skipped unit leaves the last run's file: older than this run, so not used.
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    run_once_then(&f, Fetch::Skipped);
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    if let Fetch::Result(r) = &mut *f.fetch.borrow_mut() {
        r["channel"] = json!("stable");
    }
    assert_eq!(run(&f), "the check's result isn't this run's");
    let (_d, f) = machine("automatic");
    *f.fetch.borrow_mut() = Fetch::Result(json!({ "format": 1, "outcome": "none", "extra": 1 }));
    assert_eq!(run(&f), "the check's result can't be read");
    let (_d, f) = machine("automatic");
    *f.fetch.borrow_mut() = Fetch::Skipped;
    assert_eq!(run(&f), "the check left no result");
}

/// Run with `first`, then again with `then`: the second must not act on the first's file.
fn run_once_then(f: &Fake, then: Fetch) {
    // First: a result with nothing new.
    *f.fetch.borrow_mut() = Fetch::Result(json!({
        "format": 1, "running": OLD, "outcome": "none", "available": null, "tampered": null,
        "reason": null, "text": null }));
    assert_eq!(run(f), "up to date");
    f.clock.set(f.now() + 3600);
    *f.fetch.borrow_mut() = then;
    assert_eq!(run(f), "the check's result isn't this run's");
}

#[test]
fn a_tampered_release_is_skipped_with_one_line() {
    let (_d, f) = machine("automatic");
    *f.fetch.borrow_mut() = Fetch::Result(json!({
        "format": 1, "running": OLD, "outcome": "failed", "available": null,
        "tampered": { "version": NEW, "reason": "provenance_failed", "text": "its provenance didn't check out" },
        "reason": "provenance_failed", "text": "its provenance didn't check out" }));
    run(&f);
    let st = state(&f);
    assert_eq!(st.skipped[0].reason, Reason::ProvenanceFailed);
    assert_eq!(st.lines.last().unwrap().kind, LineKind::Failed);
    assert!(!st.last_check.unwrap().ok);
}

#[test]
fn the_web_app_s_files_are_read_as_untrusted() {
    // A settings file that is a link: read as off, the target never opened.
    let (d, f) = machine("automatic");
    let target = d.path().join("elsewhere.json");
    std::fs::write(&target, r#"{"channel":"prerelease","mode":"automatic"}"#).unwrap();
    std::fs::remove_file(d.path().join("web/update-settings.json")).unwrap();
    std::os::unix::fs::symlink(&target, d.path().join("web/update-settings.json")).unwrap();
    assert_eq!(run(&f), "off");
    assert!(!state(&f).settings_ok);
    // Too large, or unknown values: off.
    for bad in [
        format!(
            "{{\"channel\":\"prerelease\",\"mode\":\"automatic\"{}}}",
            " ".repeat(2000)
        ),
        r#"{"channel":"prerelease","mode":"yes"}"#.to_string(),
    ] {
        let (_d, f) = machine("automatic");
        std::fs::write(f.dir.join("web/update-settings.json"), bad).unwrap();
        assert_eq!(run(&f), "off");
    }
    // A request file that is a link: removed itself, its target left alone, and no request.
    let (d, f) = machine("notify");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let target = d.path().join("keep-me");
    std::fs::write(&target, "install").unwrap();
    std::os::unix::fs::symlink(&target, d.path().join("web/update-request")).unwrap();
    assert_eq!(run(&f), format!("v{NEW} is available"));
    assert!(std::fs::symlink_metadata(d.path().join("web/update-request")).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"install");
    assert_eq!(state(&f).last_install_request, None);
}

#[test]
fn requests_are_rate_limited() {
    let (_d, f) = machine("notify");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    request(&f, "check");
    run(&f);
    assert_eq!(f.fetched.get(), 1);
    f.clock.set(f.now() + 60);
    request(&f, "check");
    assert_eq!(run(&f), "asked again too soon: dropped");
    assert_eq!(f.fetched.get(), 1);
    f.clock.set(f.now() + 300);
    request(&f, "check");
    run(&f);
    assert_eq!(f.fetched.get(), 2);
}

#[test]
fn the_download_is_opened_beneath_the_staging_directory_and_checked() {
    // A download that is a link: refused, never followed.
    let (d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let dl = d
        .path()
        .join("staging/dl")
        .join(NEW)
        .join(den_dash::update::fetch::tarball_name());
    let real = d.path().join("real.tar.gz");
    std::fs::rename(&dl, &real).unwrap();
    std::os::unix::fs::symlink(&real, &dl).unwrap();
    let said = run(&f);
    assert!(said.contains("the download:"), "{said}");
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // A link at a directory on the way: refused too.
    let (d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let real_dir = d.path().join("real-dl");
    std::fs::rename(d.path().join("staging/dl").join(NEW), &real_dir).unwrap();
    std::os::unix::fs::symlink(&real_dir, d.path().join("staging/dl").join(NEW)).unwrap();
    let said = run(&f);
    assert!(said.contains("the download:"), "{said}");
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // A download changed after it was checked: refused.
    let (d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let dl = d
        .path()
        .join("staging/dl")
        .join(NEW)
        .join(den_dash::update::fetch::tarball_name());
    std::fs::write(&dl, binary(NEW, "something else")).unwrap();
    let said = run(&f);
    assert!(said.contains("its provenance didn't check out"), "{said}");
    assert_eq!(state(&f).skipped[0].reason, Reason::ProvenanceFailed);
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // The result's own file name is never used as a path.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    if let Fetch::Result(r) = &mut *f.fetch.borrow_mut() {
        r["available"]["tarball"] = json!("../../bin/den-dash");
    }
    assert!(run(&f).starts_with("Den Dash updated"));
}

#[test]
fn the_last_three_exports_are_kept() {
    let (_d, f) = machine("automatic");
    for i in 0..4 {
        let newer = format!("0.1.0-beta.{}", 41 + i);
        offer_version(&f, &newer, &binary(&newer, ""), true, None, SCHEMA);
        f.clock.set(f.now() + 3600);
        quiet(&f);
        assert!(run(&f).starts_with("Den Dash updated"));
    }
    let n = std::fs::read_dir(f.dir.join("state/exports"))
        .unwrap()
        .count();
    assert_eq!(n, 3);
}

#[test]
fn an_install_cut_off_goes_on_from_its_step() {
    // Cut off in confirm, the new binary in place: confirmed now.
    let (_d, f) = machine("automatic");
    std::fs::write(f.dir.join("bin/den-dash"), binary(NEW, "")).unwrap();
    std::fs::write(f.dir.join("bin/den-dash.prev"), binary(OLD, "")).unwrap();
    f.service("restart").unwrap();
    let st = State {
        phase: Some(Phase {
            step: Step::Confirm,
            version: v(NEW),
            from: v(OLD),
            since: T0,
            export: None,
            schema: Some(SCHEMA),
            from_schema: Some(SCHEMA),
        }),
        ..State::default()
    };
    std::fs::write(f.dir.join("state/state.json"), st.to_file()).unwrap();
    let said = run(&f);
    assert_eq!(said, format!("Den Dash updated to v{NEW} (from v{OLD})"));
    // Cut off in swap before the rename: nothing changed, the run goes on as usual.
    let (_d, f) = machine("notify");
    let st = State {
        phase: Some(Phase {
            step: Step::Swap,
            version: v(NEW),
            from: v(OLD),
            since: T0,
            export: None,
            schema: Some(SCHEMA),
            from_schema: Some(SCHEMA),
        }),
        ..State::default()
    };
    std::fs::write(f.dir.join("state/state.json"), st.to_file()).unwrap();
    *f.fetch.borrow_mut() = Fetch::Result(json!({
        "format": 1, "running": OLD, "outcome": "none", "available": null, "tampered": null,
        "reason": null, "text": null }));
    assert_eq!(run(&f), "up to date");
    assert_eq!(state(&f).phase, None);
    // A phase from a newer updater: told only.
    let (_d, f) = machine("automatic");
    std::fs::write(f.dir.join("state/state.json"), state_with_phase("unpack")).unwrap();
    assert!(run(&f).contains("newer updater"));
}

fn state_with_phase(step: &str) -> String {
    let mut j: Value = serde_json::from_str(&State::default().to_file()).unwrap();
    j["phase"] = json!({ "step": step, "version": NEW, "from": OLD, "since": T0 });
    j.to_string()
}

#[test]
fn a_state_it_can_t_read_is_left_alone() {
    let (_d, f) = machine("automatic");
    std::fs::write(f.dir.join("state/state.json"), r#"{"format": 9}"#).unwrap();
    assert!(run(&f).contains("can't be read"));
    assert_eq!(
        std::fs::read(f.dir.join("state/state.json")).unwrap(),
        br#"{"format": 9}"#
    );
    assert_eq!(f.fetched.get(), 0);
}

#[test]
fn a_release_for_a_newer_updater_is_held_and_never_installed() {
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    if let Fetch::Result(r) = &mut *f.fetch.borrow_mut() {
        r["available"]["min_updater"] = json!("9.0.0");
    }
    request(&f, "install");
    let said = run(&f);
    assert!(said.contains("needs a newer updater"), "{said}");
    let st = state(&f);
    assert_eq!(st.available.unwrap().held, Some(Reason::UpdaterTooOld));
    assert_eq!(st.lines.last().unwrap().reason, Some(Reason::UpdaterTooOld));
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
}

#[test]
fn root_checks_the_release_again_from_its_own_copies() {
    // The bundles don't vouch for the tarball: skipped, whatever the result says.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    std::fs::write(
        f.dir
            .join("staging/dl")
            .join(NEW)
            .join("attestations.jsonl"),
        "deadbeef\n",
    )
    .unwrap();
    let said = run(&f);
    assert!(said.contains("its provenance didn't check out"), "{said}");
    assert_eq!(state(&f).skipped[0].reason, Reason::ProvenanceFailed);
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // They can't be checked here (say, keys this binary's trust root doesn't have): held, never
    // installed, whatever the result's "verified".
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    std::fs::write(
        f.dir
            .join("staging/dl")
            .join(NEW)
            .join("attestations.jsonl"),
        "cantcheck\n",
    )
    .unwrap();
    let said = run(&f);
    assert!(said.starts_with("can't check where"), "{said}");
    let st = state(&f);
    assert!(!st.available.unwrap().verified);
    assert!(
        st.skipped.is_empty(),
        "can't check is never a skip: tried again next time"
    );
    assert!(f.exports.borrow().is_empty());
    // The result names another digest than the download's: refused.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    if let Fetch::Result(r) = &mut *f.fetch.borrow_mut() {
        r["available"]["sha256"] = json!(hex(b"another tarball"));
    }
    let said = run(&f);
    assert!(said.contains("isn't the one that was checked"), "{said}");
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // SHA256SUMS lists another tarball: skipped.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    let sums = f.dir.join("staging/dl").join(NEW).join("SHA256SUMS");
    let s = std::fs::read_to_string(&sums).unwrap();
    std::fs::write(&sums, s.replacen(&hex(&binary(NEW, "")), &hex(b"x"), 1)).unwrap();
    assert!(run(&f).contains("its provenance didn't check out"));
    // The result says "no steps" where release.json has some: refused.
    let (_d, f) = machine("automatic");
    offer(&f, &binary(NEW, ""), true, Some("do this first"), SCHEMA);
    if let Fetch::Result(r) = &mut *f.fetch.borrow_mut() {
        r["available"]["steps"] = Value::Null;
    }
    let said = run(&f);
    assert!(
        said.contains("doesn't say what release.json says"),
        "{said}"
    );
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
}

#[test]
fn the_check_again_runs_without_the_network_or_the_fetch_unit_s_files() {
    let cmd = run::verify_command(
        Path::new("/usr/local/bin/den-dash"),
        Path::new("/var/lib/den-dash-update/stage/0.1.0-beta.41/check/attestations.jsonl"),
        Path::new("/var/lib/den-dash-update/stage/0.1.0-beta.41/check/release.json"),
        &v(NEW),
    );
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    for want in [
        "DynamicUser=yes",
        "PrivateNetwork=yes",
        "InaccessiblePaths=-/var/lib/private",
    ] {
        assert!(args.iter().any(|a| a == want), "{want} in {args:?}");
    }
    // Only root's copies, and no trust root but the one compiled in.
    assert!(
        !args
            .iter()
            .any(|a| a.contains("den-dash-update-fetch") || a.contains("trusted"))
    );
}

#[test]
fn sums_are_read_strictly() {
    let h = "a".repeat(64);
    assert_eq!(
        run::sums_line(&format!("{h}  den-dash.tar.gz\n"), "den-dash.tar.gz"),
        Some(h.clone())
    );
    assert_eq!(
        run::sums_line(&format!("{h} *den-dash.tar.gz\n"), "den-dash.tar.gz"),
        Some(h.clone())
    );
    for bad in [
        format!("{h}  den-dash.tar.gz\n{h}  den-dash.tar.gz\n"),
        format!("{}  den-dash.tar.gz\n", "A".repeat(64)),
        format!("{}  den-dash.tar.gz\n", "a".repeat(63)),
        format!("{h} den-dash.tar.gz\n"),
        format!("{h}  den-dash.tar.gz\nnot a line\n"),
        format!("{h}  other.tar.gz\n"),
    ] {
        assert_eq!(run::sums_line(&bad, "den-dash.tar.gz"), None, "{bad:?}");
    }
}

#[test]
fn install_now_right_after_check_now_is_acted_on() {
    let (_d, f) = machine("notify");
    offer(&f, &binary(NEW, ""), true, Some("read me"), SCHEMA);
    request(&f, "check");
    assert!(run(&f).contains("is held"));
    f.clock.set(f.now() + 60);
    quiet(&f);
    request(&f, "install");
    assert!(run(&f).starts_with("Den Dash updated"));
    // A second Install now within the limit: dropped.
    f.clock.set(f.now() + 60);
    request(&f, "install");
    assert_eq!(run_as(&f, NEW, SCHEMA), "asked again too soon: dropped");
}

#[test]
fn a_rollback_resumed_by_the_new_binary_still_restores_the_export() {
    // Cut off in confirm after a migrating release was swapped in: the new binary runs the resume.
    let (_d, f) = machine("automatic");
    std::fs::write(f.dir.join("bin/den-dash"), binary(NEW, "no-answer")).unwrap();
    std::fs::write(f.dir.join("bin/den-dash.prev"), binary(OLD, "")).unwrap();
    std::fs::create_dir_all(f.dir.join("state/exports")).unwrap();
    std::fs::write(f.dir.join("state/exports/1800000000-x.dd"), "an export").unwrap();
    f.service("restart").unwrap();
    for step in [Step::Confirm, Step::Rollback] {
        let st = State {
            phase: Some(Phase {
                step,
                version: v(NEW),
                from: v(OLD),
                since: T0,
                export: Some("1800000000-x.dd".into()),
                schema: Some(SCHEMA + 1),
                from_schema: Some(SCHEMA),
            }),
            installed: None,
            ..State::default()
        };
        std::fs::write(f.dir.join("state/state.json"), st.to_file()).unwrap();
        std::fs::write(f.dir.join("bin/den-dash"), binary(NEW, "no-answer")).unwrap();
        f.restores.borrow_mut().clear();
        let said = run_as(&f, NEW, SCHEMA + 1);
        assert!(
            said.contains(&format!("back on v{OLD} (restored the export")),
            "{step:?}: {said}"
        );
        assert_eq!(f.restores.borrow().len(), 1, "{step:?}");
        let st = state(&f);
        assert_eq!(st.installed.unwrap().version, v(OLD), "{step:?}");
        let l = st.lines.last().unwrap();
        assert_eq!((l.from.clone(), l.to.clone()), (Some(v(OLD)), Some(v(NEW))));
    }
}

#[test]
fn only_a_definite_rejection_is_one() {
    use Verdict::*;
    for (code, out, want) in [
        (
            Some(0),
            "verified: signed at 1 by the v0.1.0 release workflow\n",
            Verified,
        ),
        (
            Some(1),
            "rejected: the log's signed entry timestamp: its signature doesn't verify\n",
            Rejected,
        ),
        (
            Some(2),
            "can't check: something its trust root doesn't know: the log isn't in the trust root\n",
            CantCheck,
        ),
        // The sandbox not starting (systemd-run exits 1 and the command prints nothing), a file it
        // couldn't read (3), a code and a line that disagree, no exit code (killed), a timeout.
        (Some(1), "", CantCheck),
        (Some(3), "", CantCheck),
        (Some(0), "rejected: x\n", CantCheck),
        (Some(1), "verified: x\n", CantCheck),
        (None, "", CantCheck),
        (Some(127), "", CantCheck),
    ] {
        assert_eq!(run::verdict(code, out), want, "{code:?} {out:?}");
    }
}

/// The fetch unit reads the mode from state.json: a first run (no state yet), or one just after the
/// settings changed, must fetch with the web app's settings, not the last run's (which read "off").
#[test]
fn the_fetch_sees_this_run_s_settings_on_a_first_run_and_after_a_change() {
    let (_d, f) = machine("automatic");
    assert!(!f.dir.join("state/state.json").exists());
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    assert_eq!(run(&f), format!("Den Dash updated to v{NEW} (from v{OLD})"));
    assert_eq!(f.fetch_saw_mode.borrow().as_deref(), Some("automatic"));

    // Off, then Tell me only: the first run after the change already checks.
    let (_d, f) = machine("off");
    assert_eq!(run(&f), "off");
    std::fs::write(
        f.dir.join("web/update-settings.json"),
        r#"{"channel":"prerelease","mode":"notify"}"#,
    )
    .unwrap();
    offer(&f, &binary(NEW, ""), true, None, SCHEMA);
    assert_eq!(run(&f), format!("v{NEW} is available"));
    assert_eq!(f.fetch_saw_mode.borrow().as_deref(), Some("notify"));
}

#[test]
fn free_space_counts_the_tarball_three_times_the_export_and_a_spare() {
    const MIB: u64 = 1024 * 1024;
    let tarball = binary(NEW, "");
    let t = tarball.len() as u64;
    // No export yet: the live data directory is what the export will be the size of.
    let (_d, f) = machine("automatic");
    std::fs::write(f.dir.join("web/den-dash.db"), vec![0u8; 5000]).unwrap();
    offer(&f, &tarball, true, None, SCHEMA);
    let data = den_dash::update::run::dir_size(&f.dir.join("web"));
    assert!(data >= 5000);
    let need = 3 * t + data + run::SPARE;
    // One byte short on the updater's directory: nothing exported, nothing swapped.
    f.free.borrow_mut().insert(f.dir.join("state"), need - 1);
    let said = run(&f);
    assert_eq!(
        said,
        format!(
            "not enough disk space: need {} MB",
            need.div_ceil(1_000_000)
        )
    );
    assert!(f.exports.borrow().is_empty());
    assert_eq!(says(&f.bin()).as_deref(), Some(OLD));
    // Enough there, one byte short on the prefix: the same.
    f.clock.set(f.now() + 3600);
    quiet(&f);
    f.free.borrow_mut().insert(f.dir.join("state"), need);
    f.free.borrow_mut().insert(f.dir.join("bin"), need - 1);
    assert!(run(&f).starts_with("not enough disk space"));
    // Enough on both: installed.
    f.clock.set(f.now() + 3600);
    quiet(&f);
    f.free.borrow_mut().insert(f.dir.join("bin"), need);
    assert!(run(&f).starts_with("Den Dash updated"));

    // With exports there, the newest one's size is what counts, not the data directory's.
    let (_d, f) = machine("automatic");
    std::fs::create_dir_all(f.dir.join("state/exports")).unwrap();
    std::fs::write(
        f.dir.join("state/exports/1700000000-0.1.0-beta.39.dd"),
        vec![0u8; 100],
    )
    .unwrap();
    std::fs::write(
        f.dir.join("state/exports/1800000000-0.1.0-beta.40.dd"),
        vec![0u8; 3 * MIB as usize],
    )
    .unwrap();
    std::fs::write(f.dir.join("web/den-dash.db"), vec![0u8; 10]).unwrap();
    offer(&f, &tarball, true, None, SCHEMA);
    let need = 3 * t + 3 * MIB + run::SPARE;
    f.free.borrow_mut().insert(f.dir.join("state"), need - 1);
    assert!(run(&f).starts_with("not enough disk space"));
    f.clock.set(f.now() + 3600);
    quiet(&f);
    f.free.borrow_mut().insert(f.dir.join("state"), need);
    assert!(run(&f).starts_with("Den Dash updated"));
}
