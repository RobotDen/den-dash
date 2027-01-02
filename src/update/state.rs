//! The updater's files (D66, ADR 0009), as one set of types for both sides: the updater
//! (`den-dash update run`, root) writes `state.json` and reads the two files the web app writes;
//! the web app reads `state.json` and writes those two. Neither side keeps its own copy of the
//! shape.
//!
//! - **`update-settings.json`** (the web app's data directory): `{"channel", "mode"}`, and nothing
//!   else. [`Settings::parse`] is strict: at most [`MAX_WEB_FILE`] bytes, exactly those two fields,
//!   exactly the values below. Anything else is unreadable, which the updater takes as off
//!   ([`Settings::read_or_off`]).
//! - **`update-request`** (the same directory): one word, `check` or `install`
//!   ([`Request::parse`]); anything else is nothing.
//! - **`state.json`** (`/var/lib/den-dash-update/`, 0644, no secrets; times are unix seconds):
//!   [`State`]. The web app reads it leniently ([`State::parse`]): unknown fields are ignored, a
//!   line it can't read is skipped, and a `format` other than [`FORMAT`] is an updater newer than
//!   it, shown raw and never forwarded.
//!
//! Neither web-written file names a URL, a version or a path, so a web app that was taken over can
//! at most turn updates off, ask for a check, or install the newest release that passes every check.

pub use super::version::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The `state.json` format this build reads and writes.
pub const FORMAT: u32 = 1;
/// The most lines `state.json` keeps; the oldest go first.
pub const MAX_LINES: usize = 20;
/// The longest line's text, in characters.
pub const MAX_LINE_TEXT: usize = 300;
/// The largest settings or request file read, in bytes.
pub const MAX_WEB_FILE: usize = 1024;
/// The settings file's name, in the web app's data directory.
pub const SETTINGS_FILE: &str = "update-settings.json";
/// The request file's name, in the web app's data directory.
pub const REQUEST_FILE: &str = "update-request";
/// Where the updater keeps its state, downloads, exports and trust root.
pub const STATE_DIR: &str = "/var/lib/den-dash-update";
/// The state file's name, in [`STATE_DIR`].
pub const STATE_FILE: &str = "state.json";

/// Which releases count: every one, or only those not marked pre-release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Pre-releases too: the default while Den Dash is in beta.
    #[default]
    Prerelease,
    /// Full releases only.
    Stable,
}

/// What the updater does with what it finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Install what passes the checks, at a quiet moment.
    Automatic,
    /// Check, and show what is available.
    Notify,
    /// No checks. Also what an unreadable settings file means.
    #[default]
    Off,
}

/// The settings file, as the web app writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub channel: Channel,
    pub mode: Mode,
}

impl Settings {
    /// The settings file's contents, read strictly: None for anything but exactly `channel` and
    /// `mode` with their values, in at most [`MAX_WEB_FILE`] bytes.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_WEB_FILE {
            return None;
        }
        // An object only (serde would also take the two values as a list), deserialized from the
        // bytes themselves, so a key given twice is refused rather than the last one winning.
        let first = bytes.iter().find(|b| !b.is_ascii_whitespace())?;
        if *first != b'{' {
            return None;
        }
        serde_json::from_slice(bytes).ok()
    }

    /// As the updater takes them: the settings, and whether they could be read. Unreadable (or
    /// missing: `None`) is off.
    pub fn read_or_off(bytes: Option<&[u8]>) -> (Self, bool) {
        match bytes.and_then(Self::parse) {
            Some(s) => (s, true),
            None => (
                Self {
                    channel: Channel::default(),
                    mode: Mode::Off,
                },
                false,
            ),
        }
    }

    /// What the web app writes.
    pub fn to_file(&self) -> String {
        serde_json::to_string(self).expect("two enums serialize")
    }
}

/// What **Check now** and **Install now** ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Check,
    Install,
}

impl Request {
    /// The request file's contents: exactly `check` or `install`, with at most one newline after
    /// it. Anything else is no request.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_WEB_FILE {
            return None;
        }
        let word = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        match word {
            b"check" => Some(Self::Check),
            b"install" => Some(Self::Install),
            _ => None,
        }
    }

    /// What the web app writes.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Install => "install",
        }
    }
}

/// Why a line was written, or a version skipped: a fixed code, never free text. The events the
/// web app logs carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Held: the release has steps for the operator.
    Steps,
    /// Held: its provenance couldn't be checked, so it isn't installed automatically.
    Unverified,
    /// Rolled back: the new version didn't answer within 60 seconds.
    NoAnswer,
    /// Rolled back: its schema migration failed.
    MigrationFailed,
    /// Rolled back: its updater failed its self-test.
    SelfTestFailed,
    /// Rolled back: it didn't start.
    WontStart,
    /// Failed: the old version didn't come back either.
    RollbackFailed,
    /// Failed: the house was busy for 6 hours.
    BusyTimeout,
    /// Failed (skipped): its provenance didn't check out.
    ProvenanceFailed,
    /// Failed (skipped): its download didn't match its checksum twice.
    ChecksumTwice,
    /// Failed: not enough disk space.
    NoSpace,
    /// Failed: GitHub couldn't be reached.
    Unreachable,
    /// Failed: a download didn't match its checksum once (tried again at the next check).
    ChecksumOnce,
    /// Failed: a release's files don't fit together (its sums, its release.json).
    BadRelease,
    /// Failed: the updater's own state couldn't be read; it tells only.
    StateUnreadable,
    /// Held: the release needs a newer updater than this one (its `min_updater`).
    UpdaterTooOld,
    /// A code this build doesn't know (a newer updater's). Never written.
    #[serde(other)]
    Other,
}

/// What a line reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Installed,
    RolledBack,
    Held,
    Failed,
}

/// One line for the operator: numbered, so the web app forwards each once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// Only goes up.
    pub n: u64,
    pub at: i64,
    pub kind: LineKind,
    pub from: Option<Version>,
    pub to: Option<Version>,
    /// None for an install.
    pub reason: Option<Reason>,
    /// The fixed wording, at most [`MAX_LINE_TEXT`] characters, no control characters.
    pub text: String,
}

/// The last check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub at: i64,
    pub ok: bool,
    pub result: String,
}

/// The release found to install, or held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub version: Version,
    /// The first line of its notes.
    pub notes: String,
    /// Its steps for the operator (`release.json`'s `steps`), or None.
    pub steps: Option<String>,
    /// Whether its provenance checked out. False: it can't be checked, so it is only offered.
    #[serde(default)]
    pub verified: bool,
    /// Why the updater holds it, when it does: `steps` (Install now installs it), or
    /// `updater_too_old` (it never will: update by hand). None: it isn't held.
    #[serde(default)]
    pub held: Option<Reason>,
}

/// The version installed, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version: Version,
    pub at: i64,
}

/// A version the updater won't take, and why, until a newer release comes out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub version: Version,
    pub reason: Reason,
    pub text: String,
}

/// An install's steps, in order; each is written before it starts, so a power cut resumes from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Export,
    Stage,
    Swap,
    Confirm,
    Rollback,
    /// A step a newer updater wrote: this build doesn't resume it, it tells only (and never
    /// starts fresh over it).
    #[serde(other)]
    Other,
}

/// The install in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phase {
    pub step: Step,
    /// The version being installed.
    pub version: Version,
    /// The version it is installed over.
    pub from: Version,
    pub since: i64,
    /// The export made before it (a file name in the updater's `exports/`), once made.
    #[serde(default)]
    pub export: Option<String>,
    /// The schema version the new release leaves (its `release.json`): a rollback restores the
    /// export when it isn't the old version's.
    #[serde(default)]
    pub schema: Option<u32>,
    /// The schema version of the version it is installed over: the one a rollback must get back to.
    #[serde(default)]
    pub from_schema: Option<u32>,
}

/// `state.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub format: u32,
    /// As last read from the settings file.
    pub channel: Channel,
    pub mode: Mode,
    /// False: the settings file couldn't be read, so it was read as off.
    pub settings_ok: bool,
    pub last_check: Option<Check>,
    pub available: Option<Available>,
    pub installed: Option<Installed>,
    #[serde(default)]
    pub skipped: Vec<Skipped>,
    pub phase: Option<Phase>,
    pub last_result: Option<String>,
    /// The last [`MAX_LINES`], oldest first.
    #[serde(default)]
    pub lines: Vec<Line>,
    /// The number of the last line written: it only goes up, whatever is trimmed from `lines`.
    #[serde(default)]
    pub line_seq: u64,
    /// When a Check now was last acted on: at most one every few minutes is.
    #[serde(default)]
    pub last_check_request: Option<i64>,
    /// When an Install now was last acted on: the same, on its own.
    #[serde(default)]
    pub last_install_request: Option<i64>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            format: FORMAT,
            channel: Channel::default(),
            mode: Mode::Off,
            settings_ok: true,
            last_check: None,
            available: None,
            installed: None,
            skipped: Vec::new(),
            phase: None,
            last_result: None,
            lines: Vec::new(),
            line_seq: 0,
            last_check_request: None,
            last_install_request: None,
        }
    }
}

/// Why `state.json` couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateError {
    /// Not the JSON of a state.
    Unreadable,
    /// Another format: an updater newer (or older) than this build.
    Format(u64),
}

/// What the updater found where its state should be (#281 review, n3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded {
    /// No file: a first run, which starts from [`State::default`].
    Fresh,
    Read(Box<State>),
    /// A file it can't use (another format, or unreadable, as after a rollback to an older
    /// updater): it must not start fresh over it, which would forget what it skipped. It tells
    /// only, and leaves the file as it is.
    Keep(StateError),
}

impl State {
    /// `state.json` as the updater reads it: [`Loaded::Keep`] for anything it can't use.
    pub fn load(bytes: Option<&[u8]>) -> Loaded {
        match bytes {
            None => Loaded::Fresh,
            Some(b) => match Self::parse(b) {
                Ok(s) => Loaded::Read(Box::new(s)),
                Err(e) => Loaded::Keep(e),
            },
        }
    }

    /// `state.json`, read leniently: unknown fields are ignored, and a line that can't be read is
    /// left out (the ones after it are still read). Its format must be [`FORMAT`].
    pub fn parse(bytes: &[u8]) -> Result<Self, StateError> {
        let mut v: Value = serde_json::from_slice(bytes).map_err(|_| StateError::Unreadable)?;
        match v.get("format").and_then(Value::as_u64) {
            Some(f) if f == u64::from(FORMAT) => {}
            Some(f) => return Err(StateError::Format(f)),
            None => return Err(StateError::Unreadable),
        }
        let lines: Vec<Line> = match v.as_object_mut().and_then(|o| o.remove("lines")) {
            Some(Value::Array(all)) => all
                .into_iter()
                .filter_map(|l| serde_json::from_value(l).ok())
                .collect(),
            _ => Vec::new(),
        };
        let mut s: Self = serde_json::from_value(v).map_err(|_| StateError::Unreadable)?;
        s.lines = lines;
        Ok(s)
    }

    /// What the updater writes.
    pub fn to_file(&self) -> String {
        serde_json::to_string_pretty(self).expect("a state serializes")
    }

    /// The number the next line gets: one more than the last written (`line_seq`), or than any kept,
    /// whichever is higher, so numbers only ever go up.
    pub fn next_line(&self) -> u64 {
        let kept = self.lines.iter().map(|l| l.n).max().unwrap_or(0);
        self.line_seq.max(kept) + 1
    }

    /// Add a line, numbered after the last, keeping the last [`MAX_LINES`]. Its text is cleaned
    /// of control characters and cut to [`MAX_LINE_TEXT`]. Returns its number.
    pub fn push_line(
        &mut self,
        at: i64,
        kind: LineKind,
        (from, to): (Option<&Version>, Option<&Version>),
        reason: Option<Reason>,
        text: &str,
    ) -> u64 {
        let n = self.next_line();
        let text: String = text
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_LINE_TEXT)
            .collect();
        self.lines.push(Line {
            n,
            at,
            kind,
            from: from.cloned(),
            to: to.cloned(),
            reason,
            text,
        });
        self.line_seq = n;
        let over = self.lines.len().saturating_sub(MAX_LINES);
        self.lines.drain(..over);
        n
    }

    /// The lines numbered above `handled`, oldest first: what the web app hasn't forwarded yet.
    pub fn lines_after(&self, handled: u64) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |l| l.n > handled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The shape both sides agreed (D66), every field set.
    fn full() -> Value {
        json!({
            "format": 1,
            "channel": "prerelease",
            "mode": "automatic",
            "settings_ok": true,
            "last_check": { "at": 1767312000, "ok": true, "result": "up to date" },
            "available": { "version": "0.1.0-beta.34", "notes": "First line.", "steps": null, "verified": true, "held": null },
            "installed": { "version": "0.1.0-beta.33", "at": 1767312000 },
            "skipped": [ { "version": "0.1.0-beta.35", "reason": "self_test_failed", "text": "its updater failed its self-test" } ],
            "phase": { "step": "confirm", "version": "0.1.0-beta.34", "from": "0.1.0-beta.33", "since": 1767312000, "export": "1767312000-0.1.0-beta.33.dd", "schema": 34, "from_schema": 33 },
            "last_result": "Den Dash updated to v0.1.0-beta.34 (from v0.1.0-beta.33)",
            "lines": [
                { "n": 7, "at": 1767312000, "kind": "installed", "from": "0.1.0-beta.33", "to": "0.1.0-beta.34",
                  "reason": null, "text": "Den Dash updated to v0.1.0-beta.34 (from v0.1.0-beta.33)" }
            ],
            "line_seq": 7,
            "last_check_request": 1767311000,
            "last_install_request": null
        })
    }

    #[test]
    fn the_agreed_shape_round_trips() {
        let s = State::parse(full().to_string().as_bytes()).unwrap();
        assert_eq!(s.phase.as_ref().unwrap().step, Step::Confirm);
        assert_eq!(s.skipped[0].reason, Reason::SelfTestFailed);
        assert_eq!(s.lines[0].kind, LineKind::Installed);
        let back: Value = serde_json::from_str(&s.to_file()).unwrap();
        assert_eq!(back, full());
        // A fresh state is format 1, off, with nothing in it, and reads back the same.
        let fresh = State::default();
        assert_eq!(State::parse(fresh.to_file().as_bytes()).unwrap(), fresh);
        // Every code as its snake_case word, and back.
        for (r, word) in [
            (Reason::Steps, "steps"),
            (Reason::Unverified, "unverified"),
            (Reason::NoAnswer, "no_answer"),
            (Reason::MigrationFailed, "migration_failed"),
            (Reason::SelfTestFailed, "self_test_failed"),
            (Reason::WontStart, "wont_start"),
            (Reason::RollbackFailed, "rollback_failed"),
            (Reason::BusyTimeout, "busy_timeout"),
            (Reason::ProvenanceFailed, "provenance_failed"),
            (Reason::ChecksumTwice, "checksum_twice"),
            (Reason::NoSpace, "no_space"),
            (Reason::Unreachable, "unreachable"),
            (Reason::ChecksumOnce, "checksum_once"),
            (Reason::BadRelease, "bad_release"),
            (Reason::StateUnreadable, "state_unreadable"),
            (Reason::UpdaterTooOld, "updater_too_old"),
        ] {
            assert_eq!(serde_json::to_value(r).unwrap(), json!(word));
            assert_eq!(serde_json::from_value::<Reason>(json!(word)).unwrap(), r);
        }
        assert_eq!(
            serde_json::to_value(LineKind::RolledBack).unwrap(),
            json!("rolled_back")
        );
    }

    #[test]
    fn the_state_is_read_leniently_but_only_in_its_own_format() {
        // Unknown fields, a code from a newer updater, and a line that can't be read.
        let mut v = full();
        v["someday"] = json!({ "x": 1 });
        v["skipped"][0]["reason"] = json!("cosmic_rays");
        v["lines"] = json!([
            { "n": 5, "at": 1, "kind": "held", "from": null, "to": "0.1.0-beta.34", "reason": "steps", "text": "held" },
            { "n": 6, "kind": "exploded" },
            { "n": 7, "at": 2, "kind": "installed", "from": "0.1.0-beta.33", "to": "0.1.0-beta.34", "reason": null, "text": "ok", "extra": true },
        ]);
        let s = State::parse(v.to_string().as_bytes()).unwrap();
        assert_eq!(s.skipped[0].reason, Reason::Other);
        assert_eq!(s.lines.iter().map(|l| l.n).collect::<Vec<_>>(), [5, 7]);
        // Lines the web app hasn't handled: above the last one it did, even past a bad one.
        assert_eq!(s.lines_after(5).map(|l| l.n).collect::<Vec<_>>(), [7]);
        assert_eq!(s.next_line(), 8);
        // Another format, none, or not JSON: not read.
        let mut newer = full();
        newer["format"] = json!(2);
        assert_eq!(
            State::parse(newer.to_string().as_bytes()),
            Err(StateError::Format(2))
        );
        let mut none = full();
        none.as_object_mut().unwrap().remove("format");
        assert_eq!(
            State::parse(none.to_string().as_bytes()),
            Err(StateError::Unreadable)
        );
        assert_eq!(State::parse(b"{"), Err(StateError::Unreadable));
        // A field of the wrong kind: not read, rather than half read.
        let mut bad = full();
        bad["mode"] = json!("sometimes");
        assert_eq!(
            State::parse(bad.to_string().as_bytes()),
            Err(StateError::Unreadable)
        );
    }

    #[test]
    fn lines_are_numbered_up_kept_to_twenty_and_cleaned() {
        let mut s = State::default();
        assert_eq!(s.next_line(), 1);
        for i in 0..25 {
            let n = s.push_line(
                i,
                LineKind::Failed,
                (Some(&Version::parse("0.1.0").unwrap()), None),
                Some(Reason::Unreachable),
                "couldn't reach GitHub",
            );
            assert_eq!(n, i as u64 + 1);
        }
        assert_eq!(s.lines.len(), MAX_LINES);
        assert_eq!(s.lines.first().unwrap().n, 6);
        assert_eq!(s.next_line(), 26);
        let n = s.push_line(
            0,
            LineKind::Held,
            (None, Some(&Version::parse("0.2.0").unwrap())),
            Some(Reason::Steps),
            &format!("a\u{7}b\n{}", "x".repeat(400)),
        );
        let l = s.lines.iter().find(|l| l.n == n).unwrap();
        assert!(l.text.starts_with("abx") && l.text.chars().count() == MAX_LINE_TEXT);
        assert!(!l.text.contains(|c: char| c.is_control()));
    }

    #[test]
    fn the_settings_file_is_read_strictly_and_anything_else_is_off() {
        let ok = Settings::parse(br#"{"channel": "stable", "mode": "notify"}"#).unwrap();
        assert_eq!((ok.channel, ok.mode), (Channel::Stable, Mode::Notify));
        assert_eq!(Settings::parse(ok.to_file().as_bytes()), Some(ok));
        let off = (
            Settings {
                channel: Channel::Prerelease,
                mode: Mode::Off,
            },
            false,
        );
        for bad in [
            &br#"{"channel": "stable"}"#[..],
            br#"{"channel": "stable", "mode": "notify", "url": "https://elsewhere.example"}"#,
            br#"{"channel": "nightly", "mode": "automatic"}"#,
            br#"{"channel": "stable", "mode": "Automatic"}"#,
            br#"["stable", "notify"]"#,
            b"",
            b"mode=automatic",
        ] {
            assert_eq!(
                Settings::parse(bad),
                None,
                "{}",
                String::from_utf8_lossy(bad)
            );
            assert_eq!(Settings::read_or_off(Some(bad)), off);
        }
        // Too large, however well formed.
        let big = format!(
            r#"{{"channel": "stable", "mode": "notify"}}{}"#,
            " ".repeat(MAX_WEB_FILE)
        );
        assert_eq!(Settings::parse(big.as_bytes()), None);
        // No file: off, and said so.
        assert_eq!(Settings::read_or_off(None), off);
        assert_eq!(
            Settings::read_or_off(Some(ok.to_file().as_bytes())),
            (ok, true)
        );
    }

    #[test]
    fn a_request_is_one_word_or_nothing() {
        assert_eq!(Request::parse(b"check"), Some(Request::Check));
        assert_eq!(Request::parse(b"install\n"), Some(Request::Install));
        for r in [Request::Check, Request::Install] {
            assert_eq!(Request::parse(r.as_str().as_bytes()), Some(r));
        }
        for bad in [
            &b"Check"[..],
            b"install\n\n",
            b" check",
            b"install 0.1.0-beta.9",
            b"check\r\n",
            b"",
            b"uninstall",
        ] {
            assert_eq!(
                Request::parse(bad),
                None,
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
        assert_eq!(Request::parse("check".repeat(300).as_bytes()), None);
    }

    #[test]
    fn a_key_given_twice_is_refused() {
        assert_eq!(
            Settings::parse(br#"{"channel": "stable", "mode": "off", "mode": "automatic"}"#),
            None
        );
        assert_eq!(
            Settings::parse(br#"  {"channel": "stable", "mode": "notify"}"#).map(|s| s.mode),
            Some(Mode::Notify)
        );
    }

    #[test]
    fn line_numbers_survive_the_lines_being_trimmed_or_lost() {
        let mut s = State::default();
        for i in 0..3 {
            s.push_line(i, LineKind::Installed, (None, None), None, "x");
        }
        assert_eq!(s.line_seq, 3);
        // Every line gone (a newer reader dropped them all, say): the next is still 4.
        s.lines.clear();
        assert_eq!(
            s.push_line(9, LineKind::Held, (None, None), Some(Reason::Steps), "y"),
            4
        );
        let back = State::parse(s.to_file().as_bytes()).unwrap();
        assert_eq!((back.line_seq, back.next_line()), (4, 5));
        // A state from before line_seq: from the lines kept.
        let mut v: Value = serde_json::from_str(&s.to_file()).unwrap();
        v.as_object_mut().unwrap().remove("line_seq");
        assert_eq!(
            State::parse(v.to_string().as_bytes()).unwrap().next_line(),
            5
        );
    }

    #[test]
    fn a_state_it_can_t_use_is_kept_not_started_over() {
        assert_eq!(State::load(None), Loaded::Fresh);
        assert!(matches!(
            State::load(Some(full().to_string().as_bytes())),
            Loaded::Read(_)
        ));
        let mut newer = full();
        newer["format"] = json!(2);
        assert_eq!(
            State::load(Some(newer.to_string().as_bytes())),
            Loaded::Keep(StateError::Format(2))
        );
        assert_eq!(
            State::load(Some(b"{")),
            Loaded::Keep(StateError::Unreadable)
        );
        // A step a newer updater wrote reads as Other, not as a failure to read.
        let mut v = full();
        v["phase"]["step"] = json!("verify_twice");
        let s = State::parse(v.to_string().as_bytes()).unwrap();
        assert_eq!(s.phase.unwrap().step, Step::Other);
    }

    #[test]
    fn versions_are_only_release_tags() {
        for bad in ["v0.1.0", "0.1.0-beta.33/../x", "latest", ""] {
            let mut v = full();
            v["installed"]["version"] = json!(bad);
            assert_eq!(
                State::parse(v.to_string().as_bytes()),
                Err(StateError::Unreadable),
                "{bad}"
            );
        }
        // In a line, the line is left out.
        let mut v = full();
        v["lines"][0]["to"] = json!("not a version");
        assert!(
            State::parse(v.to_string().as_bytes())
                .unwrap()
                .lines
                .is_empty()
        );
    }
}
