//! `den-dash update self-test` (ADR 0009): run by the updater on a new version's binary, as root,
//! before that version is kept. The new version is the updater from then on, so it must be able to
//! update again: it must read its own files, verify a bundle, and read a release. Offline, within the
//! caller's 10 seconds, and it opens `state.json` and the settings file read-only and writes
//! nothing anywhere.
//!
//! - **The verifier:** a known-good attestation bundle, embedded at build time (the tarball of
//!   v0.1.0-beta.33 for x86_64), against the pinned trust root: every check of a real install but the
//!   network.
//! - **A release:** an embedded releases list and `release.json`, read by the same code a check uses.
//! - **Its files:** `state.json` and the settings file, read as `update run` reads them. A state it
//!   can't read fails the test (that updater would be stuck); settings it can't read are "off", which
//!   is a working updater.

use super::fetch::{self, ReleaseJson};
use super::state::{self, Channel, State, Version};
use super::trust::{self, TrustedRoot};
use super::verify;
use std::path::Path;

/// The embedded bundle: the attestation of v0.1.0-beta.33's x86_64 tarball.
const BUNDLE: &[u8] = include_bytes!("../../tests/fixtures/update/beta33-x86_64.bundle.json");
/// That tarball's SHA-256.
const DIGEST: &str = "dda84cd8d8dc439041a51a292b8c08965686aa7058b2e9704976bc07da08ed18";
/// Its version.
const VERSION: &str = "0.1.0-beta.33";
/// A releases list and a `release.json`, as GitHub and the release workflow write them.
const RELEASES: &[u8] = include_bytes!("selftest/releases.json");
const RELEASE_JSON: &[u8] = include_bytes!("selftest/release.json");
/// After the sample release settled.
const SAMPLE_NOW: i64 = 1_798_934_400;

/// Each check, in order: Err(which failed, and why).
pub fn run(state_dir: &Path, web_dir: &Path) -> Result<(), String> {
    verifier()?;
    release()?;
    files(state_dir, web_dir)
}

fn verifier() -> Result<(), String> {
    let root =
        TrustedRoot::parse(trust::PINNED).map_err(|e| format!("the pinned trust root: {e}"))?;
    let mut digest = [0u8; 32];
    for (i, b) in digest.iter_mut().enumerate() {
        *b = u8::from_str_radix(&DIGEST[2 * i..2 * i + 2], 16).map_err(|e| e.to_string())?;
    }
    verify::verify(&root, bundle(), &digest, VERSION)
        .map(|_| ())
        .map_err(|e| format!("the embedded bundle didn't verify: {e}"))
}

/// The embedded bundle; a build for the CI harness can embed a broken one (its "a release whose
/// self-test fails" case).
fn bundle() -> &'static [u8] {
    #[cfg(feature = "updater-test-hooks")]
    if option_env!("DEN_DASH_UPDATE_TEST_BROKEN_SELF_TEST").is_some() {
        return b"{}";
    }
    BUNDLE
}

fn release() -> Result<(), String> {
    let running = Version::parse("0.1.0-beta.32").ok_or("a version")?;
    let c = fetch::choose(RELEASES, Channel::Prerelease, &running, &[], SAMPLE_NOW)
        .map_err(|e| format!("the sample releases list: {e}"))?
        .ok_or("the sample releases list: no release taken")?;
    if c.version.as_str() != VERSION {
        return Err(format!("the sample releases list: took v{}", c.version));
    }
    let rj = ReleaseJson::parse(RELEASE_JSON).ok_or("the sample release.json couldn't be read")?;
    if rj.version != c.version || rj.schema == 0 {
        return Err("the sample release.json reads wrong".into());
    }
    Ok(())
}

fn files(state_dir: &Path, web_dir: &Path) -> Result<(), String> {
    // No directory yet (a machine the updater hasn't run on) is fine; one it can't open (a link, not
    // a directory, no permission) is an updater that couldn't read its state (#293 review, n2).
    match super::run::open_dir_io(state_dir) {
        Ok(dir) => {
            let bytes = super::run::read_beneath(&dir, state::STATE_FILE, 1024 * 1024)
                .map_err(|e| format!("state.json: {e}"))?;
            if let Some(b) = bytes {
                State::parse(&b).map_err(|e| format!("state.json can't be read ({e:?})"))?;
            }
        }
        Err(rustix::io::Errno::NOENT) => {}
        Err(e) => return Err(format!("the updater's directory can't be opened: {e}")),
    }
    if let Ok(dir) = super::run::open_dir(web_dir) {
        // Off when it can't be read: that's still an updater that works.
        let b = super::run::read_beneath(&dir, state::SETTINGS_FILE, state::MAX_WEB_FILE as u64)
            .ok()
            .flatten();
        let _ = state::Settings::read_or_off(b.as_deref());
    }
    Ok(())
}
