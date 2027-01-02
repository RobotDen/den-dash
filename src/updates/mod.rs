//! The web app's side of automatic updates (D66, ADR 0009). The updater is root's
//! (`den-dash update run`); the web app never gets root. All it does:
//! - writes the **busy file** (`/run/den-dash/busy`, [`busy`]), so the updater restarts Den Dash only
//!   at a quiet moment;
//! - writes the updater's **settings file** and **request file** (Settings -> Updates);
//! - reads the updater's **state file** to show it, and forwards each of its lines once
//!   ([`forward`]): an event, the Settings banner, and `update.notify` to the notify target.
//!
//! Every read of the updater's files, and every write of the two it reads, goes through this
//! module's seam (below), over the updater core's shared types ([`state`]).

pub mod busy;
pub mod forward;

/// The updater core's shared types (`state.json`, the settings and request files).
pub use crate::update::state;

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// The most bytes of `state.json` read: far over what its 20 lines and fields take.
pub const MAX_STATE: u64 = 64 * 1024;

/// Where the files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// Den Dash writes it: what is going on that a restart would interrupt.
    pub busy: PathBuf,
    /// Den Dash writes it; the updater reads it.
    pub settings: PathBuf,
    /// Den Dash writes it (Check now, Install now); the updater reads and deletes it.
    pub request: PathBuf,
    /// The updater writes it; Den Dash reads it.
    pub state: PathBuf,
    /// The number of the last line forwarded (ruling n2): in the web app's own directory, outside
    /// the database, so an export or a restore never moves it back.
    pub forwarded: PathBuf,
}

impl Paths {
    /// Where the one-line install puts them (ADR 0009).
    pub fn installed() -> Self {
        let data = Path::new("/var/lib/den-dash");
        Self {
            busy: PathBuf::from("/run/den-dash/busy"),
            settings: data.join(state::SETTINGS_FILE),
            request: data.join(state::REQUEST_FILE),
            state: Path::new(state::STATE_DIR).join(state::STATE_FILE),
            forwarded: data.join("update-forwarded"),
        }
    }

    /// All of them in one directory (`--update-files`, for development and tests).
    pub fn under(dir: &Path) -> Self {
        Self {
            busy: dir.join("busy"),
            settings: dir.join(state::SETTINGS_FILE),
            request: dir.join(state::REQUEST_FILE),
            state: dir.join(state::STATE_FILE),
            forwarded: dir.join("update-forwarded"),
        }
    }
}

/// What the running web app keeps for updates.
pub struct Updates {
    paths: Mutex<Paths>,
    /// Voice turns open now (from `voice_started` until the answer has been said).
    voice: Arc<AtomicUsize>,
    pub(crate) forward: Mutex<forward::Forwarder>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            paths: Mutex::new(Paths::installed()),
            voice: Arc::default(),
            forward: Mutex::default(),
        }
    }
}

impl Updates {
    pub fn paths(&self) -> Paths {
        self.paths.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Use the files at `paths` (development and tests).
    pub fn set_paths(&self, paths: Paths) {
        *self.paths.lock().unwrap_or_else(|p| p.into_inner()) = paths;
    }

    /// A voice turn opens: it counts as busy until the returned guard is dropped.
    pub fn voice_turn(&self) -> VoiceTurn {
        self.voice.fetch_add(1, Ordering::SeqCst);
        VoiceTurn(self.voice.clone())
    }

    /// Whether a voice turn is open on any display.
    pub fn voice_open(&self) -> bool {
        self.voice.load(Ordering::SeqCst) > 0
    }
}

/// An open voice turn: busy until dropped.
pub struct VoiceTurn(Arc<AtomicUsize>);

impl Drop for VoiceTurn {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// --- the seam: the updater's files ----------------------------------------------------------------

/// What reading `state.json` found.
#[derive(Debug, Clone, PartialEq)]
pub enum StateRead {
    /// No state file: the updater isn't set up on this machine.
    Missing,
    /// There, but not readable (too large, a link, not a state).
    Unreadable,
    /// Another format than this build reads: a newer updater. Nothing is forwarded from it.
    Newer(u64),
    Read(Box<state::State>),
}

/// Read `state.json` at `path`: at most [`MAX_STATE`] bytes, never through a link.
pub fn read_state(path: &Path) -> StateRead {
    match read_capped(path, MAX_STATE) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => StateRead::Missing,
        Err(_) => StateRead::Unreadable,
        Ok(bytes) => match state::State::parse(&bytes) {
            Ok(s) => StateRead::Read(Box::new(s)),
            Err(state::StateError::Format(f)) => StateRead::Newer(f),
            Err(state::StateError::Unreadable) => StateRead::Unreadable,
        },
    }
}

/// The settings file as the web app last wrote it, if it reads.
pub fn read_settings(path: &Path) -> Option<state::Settings> {
    let bytes = read_capped(path, state::MAX_WEB_FILE as u64).ok()?;
    state::Settings::parse(&bytes)
}

/// Write the settings file: exactly the updater's format.
pub fn write_settings(path: &Path, s: &state::Settings) -> std::io::Result<()> {
    write_atomic(path, s.to_file().as_bytes())
}

/// Write the request file: exactly `check` or `install`.
pub fn write_request(path: &Path, r: state::Request) -> std::io::Result<()> {
    write_atomic(path, r.as_str().as_bytes())
}

/// A reason's fixed code, as the events carry it.
pub fn reason_code(r: state::Reason) -> String {
    serde_json::to_value(r)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "other".into())
}

/// A line kind's name (`installed`, `rolled_back`, `held`, `failed`).
pub fn kind_name(k: state::LineKind) -> &'static str {
    match k {
        state::LineKind::Installed => "installed",
        state::LineKind::RolledBack => "rolled_back",
        state::LineKind::Held => "held",
        state::LineKind::Failed => "failed",
    }
}

// --- files ------------------------------------------------------------------------------------------

/// A file's bytes, at most `cap` of them (more is an error), and never through a symbolic link.
pub(crate) fn read_capped(path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    // O_NOFOLLOW: a symbolic link is refused by the open itself (ELOOP), with no check-then-open.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    #[cfg(not(target_os = "linux"))]
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(std::io::Error::other("a symbolic link"));
    }
    let mut bytes = Vec::new();
    open.open(path)?.take(cap + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > cap {
        return Err(std::io::Error::other("too large"));
    }
    Ok(bytes)
}

/// Write `bytes` to `path` whole or not at all: a temporary file beside it, synced, then renamed
/// over it. Readable by others (0644): the updater reads it as root, and nothing in it is secret.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&tmp)?;
    let written = f.write_all(bytes).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = written.and_then(|_| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_json(lines: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "format": 1, "channel": "prerelease", "mode": "automatic", "settings_ok": true,
            "last_check": { "at": 1767312000, "ok": true, "result": "up to date" },
            "available": null, "installed": { "version": "0.1.0-beta.33", "at": 1767310000 },
            "skipped": [], "phase": null, "last_result": "up to date", "lines": lines,
            "a_field_from_a_newer_updater": 1,
        })
    }

    #[test]
    fn the_settings_and_request_files_are_exactly_the_updater_s_format() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::under(dir.path());
        let s = state::Settings {
            channel: state::Channel::Stable,
            mode: state::Mode::Notify,
        };
        write_settings(&p.settings, &s).unwrap();
        assert_eq!(
            std::fs::read_to_string(&p.settings).unwrap(),
            r#"{"channel":"stable","mode":"notify"}"#
        );
        assert_eq!(read_settings(&p.settings), Some(s));
        write_request(&p.request, state::Request::Check).unwrap();
        assert_eq!(std::fs::read(&p.request).unwrap(), b"check");
        write_request(&p.request, state::Request::Install).unwrap();
        assert_eq!(std::fs::read(&p.request).unwrap(), b"install");
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&p.request).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        // Nothing left beside them.
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }

    #[test]
    fn the_state_file_is_read_leniently_within_its_cap_and_never_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::under(dir.path());
        assert_eq!(read_state(&p.state), StateRead::Missing);
        let lines = serde_json::json!([
            { "n": 3, "at": 1, "kind": "installed", "from": "0.1.0-beta.1", "to": "0.1.0-beta.2", "reason": null, "text": "x" },
            { "n": 4, "kind": "exploded" },
            { "n": 5, "at": 2, "kind": "held", "from": null, "to": "0.1.0-beta.3", "reason": "a_code_from_later", "text": "y" },
        ]);
        std::fs::write(&p.state, state_json(lines).to_string()).unwrap();
        let StateRead::Read(s) = read_state(&p.state) else {
            panic!("reads");
        };
        let ns: Vec<u64> = s.lines.iter().map(|l| l.n).collect();
        assert_eq!(ns, [3, 5], "a line that can't be read is left out");
        assert_eq!(s.lines[1].reason, Some(state::Reason::Other));
        assert_eq!(reason_code(state::Reason::Other), "other");
        assert_eq!(
            reason_code(state::Reason::SelfTestFailed),
            "self_test_failed"
        );

        let mut newer = state_json(serde_json::json!([]));
        newer["format"] = 2.into();
        std::fs::write(&p.state, newer.to_string()).unwrap();
        assert_eq!(read_state(&p.state), StateRead::Newer(2));
        std::fs::write(&p.state, "not json").unwrap();
        assert_eq!(read_state(&p.state), StateRead::Unreadable);
        std::fs::write(&p.state, vec![b' '; MAX_STATE as usize + 1]).unwrap();
        assert_eq!(read_state(&p.state), StateRead::Unreadable);

        let target = dir.path().join("elsewhere.json");
        std::fs::write(&target, state_json(serde_json::json!([])).to_string()).unwrap();
        std::fs::remove_file(&p.state).unwrap();
        std::os::unix::fs::symlink(&target, &p.state).unwrap();
        assert_eq!(read_state(&p.state), StateRead::Unreadable);
    }
}
