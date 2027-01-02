//! `den-dash update run` (ADR 0009): the updater's root half, run by `den-dash-update.service` (hourly,
//! after boot, and when the web app writes its request file). It reads the web app's two files as
//! untrusted input, starts the unprivileged fetch unit, acts only on that unit's strict
//! `result.json`, and installs only a release whose provenance checked out:
//!
//! 1. **export**: `den-dash-admin export` into `exports/`, the newest [`KEEP_EXPORTS`] kept;
//! 2. **stage**: the staged tarball, opened once beneath the fetch unit's directory (no symbolic link
//!    on the way), hashed from that open file against the verified digest, and unpacked from the same
//!    file into `stage/<version>/`; the binary must say its version;
//! 3. **swap**: the running binary copied to `den-dash.prev`, the new one renamed over it, and the
//!    service restarted;
//! 4. **confirm**, within [`CONFIRM_SECS`]: active, `/readyz` answering with the new version, the
//!    binary saying it, and its `update self-test` passing;
//! 5. **roll back** when confirm fails: the old binary back, the export restored when the release
//!    changed the schema, and the version skipped.
//!
//! Each step is written to `state.json`'s `phase` before it starts, so a run cut off (a power cut)
//! goes on from it. Root parses nothing that came from the network but the tarball it has verified.
//! Everything it does to the system goes through [`Sys`], so the logic is tested without one.

use super::fetch::{self, Found, Kind, Outcome};
use super::state::{
    self, Available, Channel, Check, Installed, LineKind, Loaded, Mode, Phase, Reason, Request,
    Settings, Skipped, State, Step, Version,
};
use rustix::fs::{AtFlags, FileType, FlockOperation, Mode as FileMode, OFlags};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

/// The web app's data directory, as it really is (`/var/lib/den-dash` links to it).
pub const WEB_DIR: &str = "/var/lib/private/den-dash";
/// The fetch unit's staging directory, as it really is (`/var/lib/den-dash-update-fetch` links to it).
pub const STAGING_DIR: &str = "/var/lib/private/den-dash-update-fetch";
/// What the web app says is going on (ADR 0009, "A quiet moment").
pub const BUSY_FILE: &str = "/run/den-dash/busy";
/// A request (Check now, Install now) is acted on at most once in this long; more are dropped.
pub const MIN_REQUEST_SECS: i64 = 5 * 60;
/// How long the new version has to answer.
pub const CONFIRM_SECS: i64 = 60;
/// How long the updater waits for a quiet moment.
pub const BUSY_WAIT_SECS: i64 = 6 * 3600;
/// How often it looks again meanwhile.
pub const BUSY_EVERY_SECS: u64 = 60;
/// A busy file older than this is stale.
pub const BUSY_FRESH_SECS: i64 = 90;
/// The exports kept.
pub const KEEP_EXPORTS: usize = 3;
const MAX_RESULT: u64 = 64 * 1024;
const MAX_BUSY: u64 = 4 * 1024;
const MAX_STATE: u64 = 1024 * 1024;
const MAX_TARBALL: u64 = 64 * 1024 * 1024;
/// Besides three times the tarball and the export, what an install needs free.
pub const SPARE: u64 = 64 * 1024 * 1024;
const MAX_SUMS: u64 = 64 * 1024;
const MAX_RELEASE_JSON: u64 = 16 * 1024;
const MAX_ATTESTATIONS: u64 = 4 * 1024 * 1024;

/// Where everything is.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The updater's own directory: `state.json`, `exports/`, `stage/`.
    pub state_dir: PathBuf,
    pub web_dir: PathBuf,
    pub staging: PathBuf,
    /// The installed binary, `<prefix>/bin/den-dash`.
    pub bin: PathBuf,
    pub busy: PathBuf,
}

impl Paths {
    /// The one-line install's, for the binary at `bin`.
    pub fn system(bin: PathBuf) -> Self {
        Self {
            state_dir: PathBuf::from(state::STATE_DIR),
            web_dir: PathBuf::from(WEB_DIR),
            staging: PathBuf::from(STAGING_DIR),
            bin,
            busy: PathBuf::from(BUSY_FILE),
        }
    }

    fn prev(&self) -> PathBuf {
        self.bin.with_file_name("den-dash.prev")
    }
}

/// What the updater does to the system, and asks of it.
pub trait Sys {
    fn now(&self) -> i64;
    fn sleep(&self, secs: u64);
    /// `systemctl start --wait den-dash-update-fetch@<channel>.service`: Ok when it exited 0. (Its
    /// `Result` says nothing: an unloaded instance reads "success" even when it was skipped.)
    fn fetch(&self, channel: Channel) -> Result<(), String>;
    /// Whether `den-dash.service` is active.
    fn active(&self) -> bool;
    /// `systemctl <verb> den-dash`: restart, stop or start.
    fn service(&self, verb: &str) -> Result<(), String>;
    /// The version `/readyz` answers with (`x-den-dash-version`), when it answers 200.
    fn ready_version(&self) -> Option<String>;
    /// What `<bin> --version` says, run as an unprivileged user with nothing opened.
    fn version_of(&self, bin: &Path) -> Option<String>;
    /// `<bin> update self-test`, as root, within its own 10 seconds.
    fn self_test(&self, bin: &Path) -> bool;
    /// `den-dash-admin export <to>`.
    fn export(&self, to: &Path) -> Result<(), String>;
    /// `den-dash-admin restore <from>`, the service stopped.
    fn restore(&self, from: &Path) -> Result<(), String>;
    /// Unpack the binary from the open tarball into `into`.
    fn unpack(&self, tarball: File, into: &Path) -> Result<(), String>;
    /// `den-dash update verify-bundle` of this binary on root's copies, in a sandbox with no network
    /// and only the trust root compiled in.
    fn verify_bundle(&self, bundles: &Path, file: &Path, version: &Version) -> Verdict;
    /// One line for the journal, at notice.
    fn notice(&self, text: &str);
    /// The free bytes of the filesystem `path` is on, when it can tell.
    fn free(&self, path: &Path) -> Option<u64>;
}

/// One run of the updater.
pub struct Updater<'a> {
    pub paths: Paths,
    pub sys: &'a dyn Sys,
    /// This binary's version: the one installed.
    pub running: Version,
    /// This binary's schema version.
    pub schema: u32,
}

/// Why a confirm failed: the reason a version is skipped for, and its words.
type Failed = (Reason, &'static str);

/// What `verify-bundle` said: its exit code 0, 1 or 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Verified,
    Rejected,
    CantCheck,
}

/// Why root didn't go on with a release it checked again.
enum Refused {
    /// Something here (the disk, a file it couldn't copy): tried again at the next check.
    Failed(String),
    /// Its files don't fit together or aren't what was attested: skipped.
    Tampered(String),
    /// Its provenance can't be checked here: held.
    Unchecked,
}

impl Updater<'_> {
    /// One run: what it did, in one line.
    pub fn run(&self) -> Result<String, String> {
        let dir = open_dir(&self.paths.state_dir)
            .map_err(|e| format!("{}: {e}", self.paths.state_dir.display()))?;
        rustix::fs::flock(&dir, FlockOperation::NonBlockingLockExclusive)
            .map_err(|_| "another run of the updater is going".to_string())?;
        let mut st = match State::load(read_beneath(&dir, state::STATE_FILE, MAX_STATE)?.as_deref())
        {
            Loaded::Fresh => State::default(),
            Loaded::Read(s) => *s,
            Loaded::Keep(e) => {
                // Never started fresh over, which would forget what it skipped (#281 review, n3).
                let text = format!("the updater's state.json can't be read ({e:?}): nothing done");
                self.sys.notice(&text);
                return Ok(text);
            }
        };
        // An install cut off goes on first. Until it ends, what is installed is its business: the
        // binary running this may be the one being confirmed, or rolled back (#292 review, C1).
        if let Some(p) = st.phase.clone()
            && let Some(done) = self.resume(&mut st, p)?
        {
            return Ok(done);
        }
        if st.installed.as_ref().map(|i| &i.version) != Some(&self.running) {
            st.installed = Some(Installed {
                version: self.running.clone(),
                at: self.sys.now(),
            });
        }
        let web = open_dir(&self.paths.web_dir).ok();
        let settings_bytes = web
            .as_ref()
            .and_then(|d| read_beneath(d, state::SETTINGS_FILE, state::MAX_WEB_FILE as u64).ok())
            .flatten();
        let (settings, ok) = Settings::read_or_off(settings_bytes.as_deref());
        let request = web.as_ref().and_then(take_request);
        st.channel = settings.channel;
        st.mode = settings.mode;
        st.settings_ok = ok;
        let now = self.sys.now();
        if st.mode == Mode::Off {
            return self.done(&mut st, "off".into());
        }
        // Each kind on its own (#292 review, C2): Install now just after Check now (read the steps,
        // then install) is the flow; the same one again within the limit is dropped.
        if let Some(r) = request {
            let last = match r {
                Request::Check => &mut st.last_check_request,
                Request::Install => &mut st.last_install_request,
            };
            if last.is_some_and(|t| (0..MIN_REQUEST_SECS).contains(&(now - t))) {
                return self.done(&mut st, "asked again too soon: dropped".into());
            }
            *last = Some(now);
        }
        // The fetch unit reads the mode, the channel and what is skipped from state.json: saved
        // first, so a run just after the settings changed (Off to Automatic, a first run with no
        // state yet) fetches with them, not with the last run's (which read as "off").
        self.save(&st)?;
        let outcome = self.fetch(settings.channel, now);
        self.apply(&mut st, outcome, request)
    }

    fn done(&self, st: &mut State, text: String) -> Result<String, String> {
        st.last_result = Some(text.clone());
        self.save(st)?;
        Ok(text)
    }

    fn save(&self, st: &State) -> Result<(), String> {
        let path = self.paths.state_dir.join(state::STATE_FILE);
        write_file(&path, st.to_file().as_bytes(), 0o644)
            .map_err(|e| format!("writing {}: {e}", path.display()))
    }

    fn line(
        &self,
        st: &mut State,
        kind: LineKind,
        to: &Version,
        reason: Option<Reason>,
        text: &str,
    ) {
        self.sys.notice(text);
        st.push_line(
            self.sys.now(),
            kind,
            (Some(&self.running), Some(to)),
            reason,
            text,
        );
    }

    /// A line once per version and reason (a hold is said once, not every hour).
    fn line_once(&self, st: &mut State, kind: LineKind, to: &Version, reason: Reason, text: &str) {
        let said = st
            .lines
            .iter()
            .any(|l| l.to.as_ref() == Some(to) && l.reason == Some(reason));
        if !said {
            self.line(st, kind, to, Some(reason), text);
        }
    }

    fn skip(&self, st: &mut State, version: &Version, reason: Reason, text: &str) {
        st.skipped.retain(|s| &s.version != version);
        st.skipped.push(Skipped {
            version: version.clone(),
            reason,
            text: text.into(),
        });
        if st.available.as_ref().is_some_and(|a| &a.version == version) {
            st.available = None;
        }
    }

    /// Start the fetch unit and read what it found: only this run's result, for this channel.
    fn fetch(&self, channel: Channel, started: i64) -> Result<Outcome, String> {
        self.sys
            .fetch(channel)
            .map_err(|e| format!("the check didn't run: {e}"))?;
        let dir =
            open_dir(&self.paths.staging).map_err(|e| format!("the check's directory: {e}"))?;
        let bytes = read_beneath(&dir, fetch::RESULT_FILE, MAX_RESULT)?
            .ok_or("the check left no result")?;
        let out = Outcome::parse(&bytes).ok_or("the check's result can't be read")?;
        let Outcome {
            channel: ran_for,
            at: ran,
            ..
        } = &out;
        if *ran_for != channel || *ran < started {
            return Err("the check's result isn't this run's".into());
        }
        Ok(out)
    }

    fn apply(
        &self,
        st: &mut State,
        outcome: Result<Outcome, String>,
        request: Option<Request>,
    ) -> Result<String, String> {
        let now = self.sys.now();
        let out = match outcome {
            Ok(o) => o,
            Err(e) => {
                st.last_check = Some(Check {
                    at: now,
                    ok: false,
                    result: e.clone(),
                });
                return self.done(st, e);
            }
        };
        if let Some(t) = &out.tampered {
            self.skip(st, &t.version, t.reason, &t.text);
            let text = format!("v{} is skipped: {}", t.version, t.text);
            self.line_once(st, LineKind::Failed, &t.version, t.reason, &text);
        }
        let check = |ok: bool, result: &str| Check {
            at: now,
            ok,
            result: result.into(),
        };
        match (out.outcome, out.available) {
            (Kind::Off, _) => self.done(st, "off".into()),
            (Kind::None, _) => {
                st.last_check = Some(check(true, "up to date"));
                st.available = None;
                self.done(st, "up to date".into())
            }
            (Kind::Available, Some(f)) => {
                let text = format!("v{} is available", f.version);
                st.last_check = Some(check(true, &text));
                st.available = Some(Available {
                    version: f.version.clone(),
                    notes: f.notes.clone(),
                    steps: f.steps.clone(),
                    verified: f.verified,
                    held: None,
                });
                self.decide(st, &f, request)
            }
            (_, _) => {
                let text = out.text.unwrap_or_else(|| "the check failed".into());
                st.last_check = Some(check(false, &text));
                self.done(st, text)
            }
        }
    }

    fn decide(
        &self,
        st: &mut State,
        f: &Found,
        request: Option<Request>,
    ) -> Result<String, String> {
        let v = &f.version;
        if !f.verified {
            // "Can't check" never unlocks an install, asked for or not (ADR 0009, "The policy").
            let text = format!("can't check where v{v} came from: not installed automatically");
            self.line_once(st, LineKind::Held, v, Reason::Unverified, &text);
            return self.done(st, text);
        }
        if f.min_updater.as_ref().is_some_and(|m| *m > self.running) {
            let text = format!("v{v} needs a newer updater: update by hand with the installer");
            held(st, Reason::UpdaterTooOld);
            self.line_once(st, LineKind::Held, v, Reason::UpdaterTooOld, &text);
            return self.done(st, text);
        }
        let asked = request == Some(Request::Install);
        if f.steps.is_some() && !asked {
            let text =
                format!("v{v} is held: it has steps for you. See Settings \u{2192} Updates.");
            held(st, Reason::Steps);
            self.line_once(st, LineKind::Held, v, Reason::Steps, &text);
            return self.done(st, text);
        }
        if asked || st.mode == Mode::Automatic {
            return self.install(st, f);
        }
        self.done(st, format!("v{v} is available"))
    }

    fn set_phase(&self, st: &mut State, p: &mut Phase, step: Step) -> Result<(), String> {
        p.step = step;
        p.since = self.sys.now();
        st.phase = Some(p.clone());
        self.save(st)
    }

    fn install(&self, st: &mut State, f: &Found) -> Result<String, String> {
        let v = &f.version;
        // Free space first (ADR 0009): three times the tarball, the export about to be made, and
        // a spare, on the updater's directory and on the prefix, before anything is copied.
        let need = self.space_needed(f);
        let dirs = [
            Some(self.paths.state_dir.as_path()),
            self.paths.bin.parent(),
        ];
        if dirs
            .into_iter()
            .flatten()
            .any(|d| self.sys.free(d).is_some_and(|free| free < need))
        {
            return self.done(
                st,
                format!(
                    "not enough disk space: need {} MB",
                    need.div_ceil(1_000_000)
                ),
            );
        }
        // Checked again by root first, from its own copies (below): the fetch unit's word is only a
        // claim.
        let staged = match self.check_and_stage(f) {
            Ok(b) => b,
            Err(Refused::Failed(e)) => return self.done(st, format!("v{v} isn't installed: {e}")),
            Err(Refused::Tampered(why)) => {
                let _ = std::fs::remove_dir_all(self.stage_dir(v));
                let text = format!("v{v} is skipped: its provenance didn't check out");
                self.skip(
                    st,
                    v,
                    Reason::ProvenanceFailed,
                    &format!("its provenance didn't check out ({why})"),
                );
                self.line_once(st, LineKind::Failed, v, Reason::ProvenanceFailed, &text);
                return self.done(st, text);
            }
            Err(Refused::Unchecked) => {
                let _ = std::fs::remove_dir_all(self.stage_dir(v));
                if let Some(a) = st.available.as_mut() {
                    a.verified = false;
                }
                let text = format!("can't check where v{v} came from: not installed automatically");
                self.line_once(st, LineKind::Held, v, Reason::Unverified, &text);
                return self.done(st, text);
            }
        };
        if let Err(what) = self.quiet() {
            let text = format!("v{v} waits: the house has been busy ({what}) for 6 hours");
            self.line(st, LineKind::Failed, v, Some(Reason::BusyTimeout), &text);
            return self.done(st, text);
        }
        let mut p = Phase {
            step: Step::Export,
            version: v.clone(),
            from: self.running.clone(),
            since: self.sys.now(),
            export: None,
            schema: f.schema,
            from_schema: Some(self.schema),
        };
        self.set_phase(st, &mut p, Step::Export)?;
        let name = format!("{}-{}.dd", self.sys.now(), self.running);
        let exports = self.paths.state_dir.join("exports");
        let made = std::fs::create_dir_all(&exports)
            .map_err(|e| e.to_string())
            .and_then(|_| set_mode(&exports, 0o700))
            .and_then(|_| self.sys.export(&exports.join(&name)));
        if let Err(e) = made {
            let _ = std::fs::remove_file(exports.join(&name));
            st.phase = None;
            return self.done(st, format!("v{v} isn't installed: the export failed ({e})"));
        }
        prune_exports(&exports, KEEP_EXPORTS);
        p.export = Some(name);
        self.set_phase(st, &mut p, Step::Stage)?;
        if self.sys.version_of(&staged).as_deref() != Some(v.as_str()) {
            st.phase = None;
            let text = format!("Den Dash v{v} didn't start; still on v{}", self.running);
            self.skip(st, v, Reason::WontStart, "it didn't start");
            self.line(st, LineKind::RolledBack, v, Some(Reason::WontStart), &text);
            return self.done(st, text);
        }
        self.set_phase(st, &mut p, Step::Swap)?;
        if let Err(e) = self.swap(&staged) {
            // Before the rename, or the rename itself: the old binary is still the one, and the
            // service was never restarted (#292 second review, n3).
            st.phase = None;
            return self.done(
                st,
                format!("v{v} isn't installed: putting it in place failed ({e})"),
            );
        }
        let _ = self.sys.service("restart");
        self.set_phase(st, &mut p, Step::Confirm)?;
        self.confirmed(st, p)
    }

    /// Confirm the new version, then finish or roll back.
    fn confirmed(&self, st: &mut State, p: Phase) -> Result<String, String> {
        match self.confirm(&p.version) {
            Ok(()) => {
                let v = &p.version;
                st.phase = None;
                st.installed = Some(Installed {
                    version: v.clone(),
                    at: self.sys.now(),
                });
                st.available = None;
                st.skipped.retain(|s| s.version > *v);
                let text = format!("Den Dash updated to v{v} (from v{})", p.from);
                self.sys.notice(&text);
                st.push_line(
                    self.sys.now(),
                    LineKind::Installed,
                    (Some(&p.from), Some(v)),
                    None,
                    &text,
                );
                let _ =
                    std::fs::remove_dir_all(self.paths.state_dir.join("stage").join(v.as_str()));
                self.done(st, text)
            }
            Err(why) => self.rollback(st, p, why),
        }
    }

    fn confirm(&self, v: &Version) -> Result<(), Failed> {
        let deadline = self.sys.now() + CONFIRM_SECS;
        loop {
            if self.sys.active() && self.sys.ready_version().as_deref() == Some(v.as_str()) {
                break;
            }
            if self.sys.now() >= deadline {
                return Err((Reason::NoAnswer, "didn't answer within 60 s"));
            }
            self.sys.sleep(2);
        }
        if self.sys.version_of(&self.paths.bin).as_deref() != Some(v.as_str()) {
            return Err((Reason::WontStart, "it didn't start"));
        }
        if !self.sys.self_test(&self.paths.bin) {
            return Err((Reason::SelfTestFailed, "its updater failed its self-test"));
        }
        Ok(())
    }

    fn rollback(
        &self,
        st: &mut State,
        mut p: Phase,
        (reason, why): Failed,
    ) -> Result<String, String> {
        let (v, old) = (p.version.clone(), p.from.clone());
        self.set_phase(st, &mut p, Step::Rollback)?;
        let _ = self.sys.service("stop");
        let prev = self.paths.prev();
        if self.sys.version_of(&self.paths.bin).as_deref() != Some(old.as_str()) {
            if let Err(e) = std::fs::rename(&prev, &self.paths.bin) {
                tracing::warn!("putting v{old} back: {e}");
            } else {
                // Kept as .prev too, so a rollback cut off and run again still has it.
                let _ = copy_synced(&self.paths.bin, &prev);
            }
        }
        // The release changed the schema: the old version can't open what it left. The old schema is
        // the phase's: the binary rolling back may be the new one, after a power cut (#292 review,
        // C1). A phase without it, from a run that wasn't the old binary: restored to be safe.
        let old_schema = p
            .from_schema
            .or((self.running == p.from).then_some(self.schema));
        let changed = match (p.schema, old_schema) {
            (Some(new), Some(old)) => new != old,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let mut restored = None;
        if changed
            && let Some(name) = &p.export
            && self
                .sys
                .restore(&self.paths.state_dir.join("exports").join(name))
                .is_ok()
        {
            restored = Some(name.split('-').next().unwrap_or(name).to_string());
        }
        let _ = self.sys.service("start");
        let back = self.confirm_old(&old);
        st.phase = None;
        self.skip(st, &v, reason, why);
        if back {
            st.installed = Some(Installed {
                version: old.clone(),
                at: self.sys.now(),
            });
            let mut text = format!("Den Dash v{v} didn't start; back on v{old}");
            if let Some(t) = restored {
                text.push_str(&format!(" (restored the export from {t})"));
            }
            self.sys.notice(&text);
            st.push_line(
                self.sys.now(),
                LineKind::RolledBack,
                (Some(&old), Some(&v)),
                Some(reason),
                &text,
            );
            self.done(st, text)
        } else {
            // It doesn't try again: a person is needed (ADR 0009).
            let export = p.export.as_deref().unwrap_or("none");
            let text = format!(
                "Den Dash v{v} didn't start, and v{old} didn't come back either: a person is needed (the export: {export})"
            );
            self.sys.notice(&text);
            st.push_line(
                self.sys.now(),
                LineKind::Failed,
                (Some(&old), Some(&v)),
                Some(Reason::RollbackFailed),
                &text,
            );
            self.done(st, text)
        }
    }

    fn confirm_old(&self, old: &Version) -> bool {
        let deadline = self.sys.now() + CONFIRM_SECS;
        loop {
            if self.sys.active() && self.sys.ready_version().as_deref() == Some(old.as_str()) {
                return true;
            }
            if self.sys.now() >= deadline {
                return false;
            }
            self.sys.sleep(2);
        }
    }

    /// An install cut off: go on from its step. None: nothing had changed, so the run goes on.
    fn resume(&self, st: &mut State, p: Phase) -> Result<Option<String>, String> {
        match p.step {
            Step::Export | Step::Stage => {
                st.phase = None;
                Ok(None)
            }
            Step::Swap => {
                if self.sys.version_of(&self.paths.bin).as_deref() == Some(p.from.as_str()) {
                    // Cut off before the rename: the old binary is still the one.
                    st.phase = None;
                    let _ = self.sys.service("start");
                    return Ok(None);
                }
                let _ = self.sys.service("restart");
                let mut p = p;
                self.set_phase(st, &mut p, Step::Confirm)?;
                self.confirmed(st, p).map(Some)
            }
            Step::Confirm => self.confirmed(st, p).map(Some),
            Step::Rollback => {
                let why = st
                    .skipped
                    .iter()
                    .find(|s| s.version == p.version)
                    .map(|s| s.reason)
                    .unwrap_or(Reason::NoAnswer);
                let words = match why {
                    Reason::SelfTestFailed => "its updater failed its self-test",
                    Reason::WontStart => "it didn't start",
                    _ => "didn't answer within 60 s",
                };
                self.rollback(st, p, (why, words)).map(Some)
            }
            Step::Other => {
                let text = "an install by a newer updater was cut off: nothing done".to_string();
                self.sys.notice(&text);
                Ok(Some(text))
            }
        }
    }

    /// Wait for a quiet moment: Err(what was busy) after [`BUSY_WAIT_SECS`].
    fn quiet(&self) -> Result<(), String> {
        let deadline = self.sys.now() + BUSY_WAIT_SECS;
        loop {
            let what = match self.busy_now() {
                None => return Ok(()),
                Some(w) => w,
            };
            if self.sys.now() >= deadline {
                return Err(what);
            }
            self.sys.sleep(BUSY_EVERY_SECS);
        }
    }

    /// What is busy now, if anything.
    fn busy_now(&self) -> Option<String> {
        let now = self.sys.now();
        let read = read_nofollow(&self.paths.busy, MAX_BUSY).and_then(|b| parse_busy(&b));
        match read {
            Some((written, list)) if (now - written).abs() <= BUSY_FRESH_SECS => {
                (!list.is_empty()).then(|| list.join(", "))
            }
            // Stale or missing: busy while the service is active (it may be stuck), else nothing
            // can be interrupted.
            _ => self
                .sys
                .active()
                .then(|| "no recent word from Den Dash".to_string()),
        }
    }

    /// Three times the download, plus the export about to be made (the size of the newest one, or
    /// of the live data directory when there is none yet), plus [`SPARE`].
    pub fn space_needed(&self, f: &Found) -> u64 {
        let tarball = open_dir(&self.paths.staging)
            .ok()
            .and_then(|d| {
                open_beneath(&d, &format!("dl/{}/{}", f.version, fetch::tarball_name())).ok()
            })
            .and_then(|fd| rustix::fs::fstat(&fd).ok())
            .map_or(0, |m| m.st_size.max(0) as u64);
        let export = newest_export_size(&self.paths.state_dir.join("exports"))
            .unwrap_or_else(|| dir_size(&self.paths.web_dir));
        tarball
            .saturating_mul(3)
            .saturating_add(export)
            .saturating_add(SPARE)
    }

    fn stage_dir(&self, v: &Version) -> PathBuf {
        self.paths.state_dir.join("stage").join(v.as_str())
    }

    /// The release checked again, by root, and unpacked (ADR 0009, "No network input is parsed as
    /// root"; #292 reviews, n1):
    /// 1. the tarball, `SHA256SUMS`, `release.json` and the attestation bundles are copied out of
    ///    the fetch unit's directory into root's own `stage/<version>/check/` (each opened once,
    ///    beneath that directory, at a path root builds, and hashed as it is copied); nothing is read
    ///    from the fetch unit's directory after that;
    /// 2. root's own digests must be the ones `SHA256SUMS` lists, and the one the result names;
    /// 3. `den-dash update verify-bundle` of this binary, in a sandbox with no network, with only the
    ///    trust root compiled into it, must verify the copies of the tarball and `release.json`;
    /// 4. `release.json`'s copy must say what the result says;
    /// 5. the tarball's copy is unpacked.
    fn check_and_stage(&self, f: &Found) -> Result<PathBuf, Refused> {
        let failed = |e: String| Refused::Failed(e);
        let v = &f.version;
        let dir = open_dir(&self.paths.staging)
            .map_err(|e| failed(format!("the download's directory: {e}")))?;
        let stage = self.stage_dir(v);
        let check = stage.join("check");
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir_all(&check)
            .map_err(|e| failed(format!("making {}: {e}", check.display())))?;
        set_mode(&stage, 0o755).map_err(failed)?;
        set_mode(&check, 0o755).map_err(failed)?;
        let tarball = fetch::tarball_name();
        let mut digests = Vec::new();
        for (name, cap) in [
            (tarball.as_str(), MAX_TARBALL),
            ("SHA256SUMS", MAX_SUMS),
            ("release.json", MAX_RELEASE_JSON),
            (fetch::ATTESTATIONS_FILE, MAX_ATTESTATIONS),
        ] {
            let rel = format!("dl/{v}/{name}");
            let fd = open_beneath(&dir, &rel)
                .map_err(|e| failed(format!("the download: {name}: {e}")))?;
            let d = copy_hashed(fd, cap, &check.join(name))
                .map_err(|e| failed(format!("the download: {name}: {e}")))?;
            digests.push(d);
        }
        drop(dir);
        let (tar_sha, sums_path, rj_sha) = (&digests[0], check.join("SHA256SUMS"), &digests[2]);
        let sums = std::fs::read_to_string(&sums_path)
            .map_err(|_| Refused::Tampered("SHA256SUMS isn't text".into()))?;
        if sums_line(&sums, &tarball).as_deref() != Some(tar_sha.as_str())
            || sums_line(&sums, "release.json").as_deref() != Some(rj_sha.as_str())
        {
            return Err(Refused::Tampered(
                "the download isn't what SHA256SUMS lists".into(),
            ));
        }
        if f.sha256.to_ascii_lowercase() != *tar_sha {
            return Err(failed("the download isn't the one that was checked".into()));
        }
        let bundles = check.join(fetch::ATTESTATIONS_FILE);
        for file in [check.join(&tarball), check.join("release.json")] {
            match self.sys.verify_bundle(&bundles, &file, v) {
                Verdict::Verified => {}
                Verdict::Rejected => {
                    return Err(Refused::Tampered("the attestation doesn't cover it".into()));
                }
                Verdict::CantCheck => return Err(Refused::Unchecked),
            }
        }
        let rj = std::fs::read(check.join("release.json"))
            .ok()
            .and_then(|b| fetch::ReleaseJson::parse(&b))
            .ok_or_else(|| failed("its release.json can't be read".into()))?;
        if rj.version != *v
            || rj.steps.as_deref().map(fetch::clean_steps) != f.steps
            || Some(rj.schema) != f.schema
            || rj.min_updater != f.min_updater
        {
            return Err(failed(
                "the check's result doesn't say what release.json says".into(),
            ));
        }
        let copy = File::open(check.join(&tarball)).map_err(|e| failed(e.to_string()))?;
        self.sys.unpack(copy, &stage).map_err(failed)?;
        let _ = std::fs::remove_dir_all(&check);
        let bin = stage.join("den-dash");
        let m = std::fs::symlink_metadata(&bin)
            .map_err(|_| failed("the release has no den-dash in it".into()))?;
        if !m.file_type().is_file() {
            return Err(failed("the release's den-dash isn't a file".into()));
        }
        set_mode(&bin, 0o755).map_err(failed)?;
        Ok(bin)
    }

    /// The running binary to `den-dash.prev`, the new one renamed over it (always whole).
    fn swap(&self, staged: &Path) -> Result<(), String> {
        let bin = &self.paths.bin;
        copy_synced(bin, &self.paths.prev())?;
        let new = bin.with_file_name("den-dash.new");
        copy_synced(staged, &new)?;
        set_mode(&new, 0o755)?;
        std::fs::rename(&new, bin).map_err(|e| e.to_string())?;
        if let Some(d) = bin.parent() {
            let _ = File::open(d).and_then(|d| d.sync_all());
        }
        Ok(())
    }
}

/// Mark the available release held, and why.
fn held(st: &mut State, why: Reason) {
    if let Some(a) = st.available.as_mut() {
        a.held = Some(why);
    }
}

/// The busy file: `{"written": <unix seconds>, "busy": [...]}`.
fn parse_busy(b: &[u8]) -> Option<(i64, Vec<String>)> {
    #[derive(serde::Deserialize)]
    struct Busy {
        written: i64,
        busy: Vec<String>,
    }
    let b: Busy = serde_json::from_slice(b).ok()?;
    let list = b
        .busy
        .into_iter()
        .filter(|s| s.len() <= 32 && s.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .collect();
    Some((b.written, list))
}

/// The request, read and then removed (`unlinkat`: a link is removed itself, never followed)
/// before it is acted on. Anything but a request is nothing.
fn take_request(dir: &OwnedFd) -> Option<Request> {
    let bytes = read_beneath(dir, state::REQUEST_FILE, state::MAX_WEB_FILE as u64);
    let _ = rustix::fs::unlinkat(dir, state::REQUEST_FILE, AtFlags::empty());
    bytes.ok().flatten().and_then(|b| Request::parse(&b))
}

/// The size of the newest export (their names start with the time), if there is one.
fn newest_export_size(dir: &Path) -> Option<u64> {
    let mut exports: Vec<(String, u64)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            let name = e
                .file_name()
                .into_string()
                .ok()
                .filter(|n| n.ends_with(".dd"))?;
            Some((name, m.len()))
        })
        .collect();
    exports.sort();
    exports.last().map(|(_, size)| *size)
}

/// The bytes of the regular files under `dir`, not following links, at most 100 000 entries.
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            seen += 1;
            if seen > 100_000 {
                return total;
            }
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                todo.push(e.path());
            } else if m.is_file() {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

/// Keep the newest `keep` exports (their names start with the time).
fn prune_exports(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".dd"))
        .collect();
    names.sort();
    let over = names.len().saturating_sub(keep);
    for n in &names[..over] {
        let _ = std::fs::remove_file(dir.join(n));
    }
}

// --- files ------------------------------------------------------------------------------------

/// A directory, not through a symbolic link at its last part.
pub(crate) fn open_dir(p: &Path) -> Result<OwnedFd, String> {
    open_dir_io(p).map_err(|e| e.to_string())
}

/// [`open_dir`], with the error as the system gave it.
pub(crate) fn open_dir_io(p: &Path) -> rustix::io::Result<OwnedFd> {
    rustix::fs::open(
        p,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        FileMode::empty(),
    )
}

/// `rel` beneath `dir`, opened a part at a time with `openat`: each directory with `O_DIRECTORY |
/// O_NOFOLLOW`, the file with `O_NOFOLLOW` (and `O_NONBLOCK`, so a FIFO never blocks), so no symbolic
/// link is followed anywhere on the way, and `.`, `..` and empty parts are refused. (Not `openat2`:
/// the updater unit's system call filter doesn't allow it.)
fn open_beneath(dir: &OwnedFd, rel: &str) -> rustix::io::Result<OwnedFd> {
    use std::os::fd::AsFd as _;
    let parts: Vec<&str> = rel.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(rustix::io::Errno::INVAL);
    }
    let (file, dirs) = parts.split_last().ok_or(rustix::io::Errno::INVAL)?;
    let mut at: Option<OwnedFd> = None;
    for d in dirs {
        let base = at.as_ref().map_or(dir.as_fd(), |f| f.as_fd());
        at = Some(rustix::fs::openat(
            base,
            *d,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            FileMode::empty(),
        )?);
    }
    let base = at.as_ref().map_or(dir.as_fd(), |f| f.as_fd());
    rustix::fs::openat(
        base,
        *file,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NOCTTY | OFlags::NONBLOCK,
        FileMode::empty(),
    )
}

/// A regular file beneath `dir`, at most `cap` bytes: None when there is none; an error for a link,
/// anything but a regular file, or more than `cap`.
pub(crate) fn read_beneath(dir: &OwnedFd, rel: &str, cap: u64) -> Result<Option<Vec<u8>>, String> {
    let fd = match open_beneath(dir, rel) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(format!("{rel}: {e}")),
    };
    read_fd(fd, cap)
        .map(Some)
        .map_err(|e| format!("{rel}: {e}"))
}

fn read_fd(fd: OwnedFd, cap: u64) -> Result<Vec<u8>, String> {
    let meta = rustix::fs::fstat(&fd).map_err(|e| e.to_string())?;
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile {
        return Err("not a regular file".into());
    }
    if meta.st_size as u64 > cap {
        return Err("too large".into());
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > cap {
        return Err("too large".into());
    }
    Ok(bytes)
}

/// A file by path, not through a link at its last part.
fn read_nofollow(p: &Path, cap: u64) -> Option<Vec<u8>> {
    let fd = rustix::fs::open(
        p,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        FileMode::empty(),
    )
    .ok()?;
    read_fd(fd, cap).ok()
}

fn set_mode(p: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
        .map_err(|e| format!("{}: {e}", p.display()))
}

/// `to` written whole (`.tmp`, synced, renamed).
fn write_file(to: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let tmp = to.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, to)
}

/// The open file, at most `cap` bytes (a regular file), copied to a new root-owned `to` (0644) and
/// hashed as it is copied: what root uses after is its copy, whose SHA-256 this is.
fn copy_hashed(fd: OwnedFd, cap: u64, to: &Path) -> Result<String, String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let meta = rustix::fs::fstat(&fd).map_err(|e| e.to_string())?;
    if FileType::from_raw_mode(meta.st_mode) != FileType::RegularFile || meta.st_size as u64 > cap {
        return Err("not a file it can use".into());
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(to)
        .map_err(|e| e.to_string())?;
    let mut from = File::from(fd).take(cap + 1);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut n_all = 0u64;
    loop {
        let n = from.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        n_all += n as u64;
        if n_all > cap {
            return Err("too large".into());
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    out.sync_all().map_err(|e| e.to_string())?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// `name`'s SHA-256 in `SHA256SUMS`, read strictly: lines of 64 lowercase hex digits, two spaces (or
/// a space and `*`) and a file name; exactly one line for `name`, and no line that isn't one.
pub fn sums_line(sums: &str, name: &str) -> Option<String> {
    let mut found = None;
    for l in sums.lines() {
        let (hash, rest) = l.split_at_checked(64)?;
        let file = rest
            .strip_prefix("  ")
            .or_else(|| rest.strip_prefix(" *"))?;
        if !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || file.is_empty()
        {
            return None;
        }
        if file == name {
            if found.is_some() {
                return None;
            }
            found = Some(hash.to_string());
        }
    }
    found
}

/// A copy of `from` at `to`, synced, put there by rename.
fn copy_synced(from: &Path, to: &Path) -> Result<(), String> {
    let tmp = to.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(from, &tmp).map_err(|e| format!("copying {}: {e}", from.display()))?;
    File::open(&tmp)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, to).map_err(|e| e.to_string())
}

// --- the system -------------------------------------------------------------------------------

/// The real system: systemd, the service's `/readyz`, `den-dash-admin` and `tar`.
pub struct System {
    /// This binary: the one whose `verify-bundle` checks a release again.
    pub bin: PathBuf,
    /// `<prefix>/sbin/den-dash-admin`.
    pub admin: PathBuf,
}

/// `den-dash update verify-bundle` of `bin` on root's copies, as a throwaway unprivileged unit with no
/// network, nothing of the household's and nothing of the fetch unit's: it reads only the two files
/// it is given, and the trust root compiled into `bin`.
pub fn verify_command(
    bin: &Path,
    bundles: &Path,
    file: &Path,
    version: &Version,
) -> std::process::Command {
    let mut cmd = std::process::Command::new("systemd-run");
    cmd.args([
        "--quiet",
        "--pipe",
        "--wait",
        "--collect",
        "--service-type=exec",
        "-p",
        "DynamicUser=yes",
        "-p",
        "PrivateNetwork=yes",
        "-p",
        "ProtectHome=yes",
        "-p",
        "RuntimeMaxSec=30",
        "-p",
        "InaccessiblePaths=-/var/lib/private",
    ]);
    // Only in a build for the CI harness: its test trust root, the same file the fetch half uses.
    #[cfg(feature = "updater-test-hooks")]
    if let Some(t) = std::env::var_os("DEN_DASH_UPDATE_TEST_TRUST") {
        let mut p = std::ffi::OsString::from("Environment=DEN_DASH_UPDATE_TEST_TRUST=");
        p.push(t);
        cmd.arg("-p").arg(p);
    }
    cmd.arg(bin)
        .args(["update", "verify-bundle", "--bundle"])
        .arg(bundles)
        .arg("--file")
        .arg(file)
        .arg("--version")
        .arg(version.as_str());
    cmd
}

/// `den-dash-admin <args>` as a transient unit of its own: outside the updater's sandbox, whose
/// read-only `/var/lib/private` a restore can't move the data directory aside in (#292 second
/// review, C1).
fn admin_command(admin: &Path, args: &[&std::ffi::OsStr]) -> std::process::Command {
    let mut cmd = std::process::Command::new("systemd-run");
    cmd.args([
        "--quiet",
        "--pipe",
        "--wait",
        "--collect",
        "--service-type=exec",
        "-p",
        "RuntimeMaxSec=1800",
    ])
    .arg(admin)
    .args(args);
    cmd
}

impl System {
    /// For the binary at `bin` (`<prefix>/bin/den-dash`).
    pub fn for_bin(bin: &Path) -> Self {
        let prefix = bin
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("/usr/local"));
        Self {
            bin: bin.to_path_buf(),
            admin: prefix.join("sbin/den-dash-admin"),
        }
    }
}

/// `verify-bundle`'s answer, from its exit status (which `systemd-run --wait` passes on) and the line
/// it prints, which must agree: 0 and `verified:`, 1 and `rejected:`, 2 and `can't check:`. Only a
/// definite rejection skips a version; anything else (the sandbox not starting, a timeout, no
/// binary) is "can't check": told, not skipped, and tried again at the next check.
pub fn verdict(code: Option<i32>, stdout: &str) -> Verdict {
    let said = stdout.lines().next().unwrap_or("");
    match code {
        Some(0) if said.starts_with("verified: ") => Verdict::Verified,
        Some(1) if said.starts_with("rejected: ") => Verdict::Rejected,
        _ => Verdict::CantCheck,
    }
}

/// Run `cmd` within `secs`: its exit code and what it prints. None: it didn't start, or ran out of
/// time.
fn run_coded(cmd: std::process::Command, secs: u64) -> Option<(Option<i32>, String)> {
    run_status(cmd, secs).map(|(s, out)| (s.code(), out))
}

/// Run `cmd` to its end within `secs` (killed after), with what it prints.
fn run_for(cmd: std::process::Command, secs: u64) -> Option<(bool, String)> {
    run_status(cmd, secs).map(|(s, out)| (s.success(), out))
}

fn run_status(
    mut cmd: std::process::Command,
    secs: u64,
) -> Option<(std::process::ExitStatus, String)> {
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read as it runs, so a child that prints more than a pipe holds never blocks (#292 review, n3).
    let reader = child.stdout.take().map(|mut o| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = (&mut o).take(64 * 1024).read_to_end(&mut out);
            let _ = std::io::copy(&mut o, &mut std::io::sink());
            String::from_utf8_lossy(&out).into_owned()
        })
    });
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader.and_then(|r| r.join().ok()).unwrap_or_default();
                return Some((status, out));
            }
            Ok(None) if start.elapsed().as_secs() < secs => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let s = std::process::Command::new("systemctl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("systemctl: {e}"))?;
    if s.success() {
        Ok(())
    } else {
        Err(format!(
            "systemctl {} exited {}",
            args.join(" "),
            s.code().unwrap_or(-1)
        ))
    }
}

/// The address the service listens on, from its unit's `DEN_DASH_LISTEN`, as one to connect to.
fn listen_addr() -> Option<std::net::SocketAddr> {
    let out = std::process::Command::new("systemctl")
        .args(["show", "-p", "Environment", "--value", "den-dash.service"])
        .output()
        .ok()?;
    let env = String::from_utf8_lossy(&out.stdout);
    let listen = env
        .split_whitespace()
        .find_map(|kv| kv.strip_prefix("DEN_DASH_LISTEN="))
        .unwrap_or("127.0.0.1:8080");
    let mut addr: std::net::SocketAddr = listen.parse().ok()?;
    if addr.ip().is_unspecified() {
        addr.set_ip(if addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    Some(addr)
}

/// `GET /readyz`: the version header of a 200.
fn readyz(addr: std::net::SocketAddr) -> Option<String> {
    use std::time::Duration;
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    s.write_all(b"GET /readyz HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .ok()?;
    let mut head = Vec::new();
    let _ = (&mut s).take(8 * 1024).read_to_end(&mut head);
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let status = lines.next()?;
    if status.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    lines.take_while(|l| !l.is_empty()).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("x-den-dash-version")
            .then(|| v.trim().to_string())
    })
}

impl Sys for System {
    fn now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    fn sleep(&self, secs: u64) {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }

    fn fetch(&self, channel: Channel) -> Result<(), String> {
        let ch = match channel {
            Channel::Prerelease => "prerelease",
            Channel::Stable => "stable",
        };
        systemctl(&[
            "start",
            "--wait",
            &format!("den-dash-update-fetch@{ch}.service"),
        ])
    }

    fn active(&self) -> bool {
        systemctl(&["is-active", "--quiet", "den-dash.service"]).is_ok()
    }

    fn service(&self, verb: &str) -> Result<(), String> {
        systemctl(&[verb, "den-dash.service"])
    }

    fn ready_version(&self) -> Option<String> {
        readyz(listen_addr()?)
    }

    fn version_of(&self, bin: &Path) -> Option<String> {
        // As a throwaway unprivileged user, with no network and nothing of the household's.
        let mut cmd = std::process::Command::new("systemd-run");
        cmd.args([
            "--quiet",
            "--pipe",
            "--wait",
            "--collect",
            "--service-type=exec",
            "-p",
            "DynamicUser=yes",
            "-p",
            "PrivateNetwork=yes",
            "-p",
            "ProtectHome=yes",
            "-p",
            "RuntimeMaxSec=10",
            "-p",
            "InaccessiblePaths=-/var/lib/private",
        ])
        .arg(bin)
        .arg("--version");
        let (ok, out) = run_for(cmd, 15)?;
        // "den-dash 0.1.0-beta.34"
        ok.then(|| out.split_whitespace().last().map(str::to_string))
            .flatten()
    }

    fn self_test(&self, bin: &Path) -> bool {
        let mut cmd = std::process::Command::new(bin);
        cmd.args(["update", "self-test"]);
        matches!(run_for(cmd, 10), Some((true, _)))
    }

    fn export(&self, to: &Path) -> Result<(), String> {
        let cmd = admin_command(&self.admin, &["export".as_ref(), to.as_os_str()]);
        match run_for(cmd, 31 * 60) {
            Some((true, _)) => Ok(()),
            _ => Err("den-dash-admin export failed".into()),
        }
    }

    fn restore(&self, from: &Path) -> Result<(), String> {
        let cmd = admin_command(&self.admin, &["restore".as_ref(), from.as_os_str()]);
        match run_for(cmd, 31 * 60) {
            Some((true, _)) => Ok(()),
            _ => Err("den-dash-admin restore failed".into()),
        }
    }

    fn unpack(&self, tarball: File, into: &Path) -> Result<(), String> {
        // From the open file itself, as standard input: the file that was hashed is the one
        // unpacked. Only the binary is taken, owned by root, with no modes from the archive.
        let s = std::process::Command::new("tar")
            .args([
                "-xz",
                "--no-same-owner",
                "--no-same-permissions",
                "-f",
                "-",
                "-C",
            ])
            .arg(into)
            .arg("den-dash")
            .stdin(tarball)
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("tar: {e}"))?;
        if s.success() {
            Ok(())
        } else {
            Err("the release's tarball couldn't be unpacked".into())
        }
    }

    fn verify_bundle(&self, bundles: &Path, file: &Path, version: &Version) -> Verdict {
        let cmd = verify_command(&self.bin, bundles, file, version);
        match run_coded(cmd, 40) {
            Some((code, out)) => verdict(code, &out),
            None => Verdict::CantCheck,
        }
    }

    fn free(&self, path: &Path) -> Option<u64> {
        fetch::free_bytes(path)
    }

    fn notice(&self, text: &str) {
        // The journal reads the priority prefix: 5 is notice.
        eprintln!("<5>{text}");
    }
}
