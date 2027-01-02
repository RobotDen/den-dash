//! Automatic updates (D66, ADR 0009): the updater, a root-owned subcommand of the installed
//! binary, and the files it shares with the web app.

pub mod fetch;
pub mod net;
#[cfg(target_os = "linux")]
pub mod run;
#[cfg(target_os = "linux")]
pub mod selftest;
pub mod state;
pub mod trust;
pub mod tsa;
pub mod tuf;
pub mod verify;
pub mod version;
