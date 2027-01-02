//! A stand-in for the updater core's shared types (`crate::update::state`, ADR 0009), with their
//! exact names, fields and signatures, so this side of D66 can be built and tested before they
//! land. Only what the web app uses is here.
//!
//! Replaced by the updater core's shared types: once they are on main, this file goes and
//! `crate::updates::state` points at `crate::update::state` instead (one line in `mod.rs`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FORMAT: u32 = 1;
pub const MAX_LINE_TEXT: usize = 300;
pub const SETTINGS_FILE: &str = "update-settings.json";
pub const REQUEST_FILE: &str = "update-request";
pub const STATE_DIR: &str = "/var/lib/den-dash-update";
pub const STATE_FILE: &str = "state.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Prerelease,
    Stable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Automatic,
    Notify,
    #[default]
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub channel: Channel,
    pub mode: Mode,
}

pub const MAX_WEB_FILE: usize = 1024;

impl Settings {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_WEB_FILE {
            return None;
        }
        match serde_json::from_slice::<Value>(bytes).ok()? {
            v @ Value::Object(_) => serde_json::from_value(v).ok(),
            _ => None,
        }
    }

    pub fn to_file(&self) -> String {
        serde_json::to_string(self).expect("two enums serialize")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Check,
    Install,
}

impl Request {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Install => "install",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Steps,
    Unverified,
    NoAnswer,
    MigrationFailed,
    SelfTestFailed,
    WontStart,
    RollbackFailed,
    BusyTimeout,
    ProvenanceFailed,
    ChecksumTwice,
    NoSpace,
    Unreachable,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Installed,
    RolledBack,
    Held,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub n: u64,
    pub at: i64,
    pub kind: LineKind,
    pub from: Option<String>,
    pub to: Option<String>,
    pub reason: Option<Reason>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub at: i64,
    pub ok: bool,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub version: String,
    pub notes: String,
    pub steps: Option<String>,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub version: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub version: String,
    pub reason: Reason,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Export,
    Stage,
    Swap,
    Confirm,
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phase {
    pub step: Step,
    pub version: String,
    pub from: String,
    pub since: i64,
    #[serde(default)]
    pub export: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub format: u32,
    pub channel: Channel,
    pub mode: Mode,
    pub settings_ok: bool,
    pub last_check: Option<Check>,
    pub available: Option<Available>,
    pub installed: Option<Installed>,
    #[serde(default)]
    pub skipped: Vec<Skipped>,
    pub phase: Option<Phase>,
    pub last_result: Option<String>,
    #[serde(default)]
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateError {
    Unreadable,
    Format(u64),
}

impl State {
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

    pub fn lines_after(&self, handled: u64) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |l| l.n > handled)
    }
}
